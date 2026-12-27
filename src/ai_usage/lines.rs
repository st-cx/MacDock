//! Incremental JSONL reader for activity totals. A single embedded image or
//! tool result can dwarf all the usage metadata in a week of logs combined.
use serde::{Deserialize, Serialize};
use std::io::{self, BufRead, BufReader, Read};

const PREFIX: usize = 64 * 1024;

// Deserializing a typed subset makes serde skip prompt bodies, tool outputs,
// instruction blocks and image strings without building a JSON tree for them.
#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Record {
    #[serde(rename = "type")]
    kind: Option<String>,
    timestamp: Option<String>,
    session_id: Option<String>,
    request_id: Option<String>,
    is_sidechain: Option<bool>,
    cwd: Option<String>,
    git_branch: Option<String>,
    custom_title: Option<String>,
    ai_title: Option<String>,
    message: Option<Message>,
    payload: Option<Payload>,
    id: Option<String>,
    #[serde(rename = "thread_name")]
    thread_name: Option<String>,
}

#[derive(Deserialize, Serialize)]
struct Message {
    id: Option<String>,
    model: Option<String>,
    usage: Option<Tokens>,
}

#[derive(Deserialize, Serialize)]
struct Payload {
    #[serde(rename = "type")]
    kind: Option<String>,
    id: Option<String>,
    cwd: Option<String>,
    model: Option<String>,
    git: Option<Git>,
    info: Option<Info>,
    rate_limits: Option<Limits>,
}

#[derive(Deserialize, Serialize)]
struct Git {
    branch: Option<String>,
}

#[derive(Deserialize, Serialize)]
struct Info {
    total_token_usage: Option<Tokens>,
    last_token_usage: Option<Tokens>,
}

#[derive(Deserialize, Serialize)]
struct Tokens {
    input_tokens: Option<u64>,
    cached_input_tokens: Option<u64>,
    cache_creation_input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    total_tokens: Option<u64>,
}

#[derive(Deserialize, Serialize)]
struct Limits {
    plan_type: Option<String>,
    primary: Option<Window>,
    secondary: Option<Window>,
}

#[derive(Deserialize, Serialize)]
struct Window {
    used_percent: Option<f64>,
    window_minutes: Option<i64>,
    resets_at: Option<i64>,
}

// Bound a streaming deserializer to just the current record. Even a malformed
// line must never consume the start of the next record or advance past EOF.
struct Tail<'a, R> {
    src: &'a mut R,
    bytes: u64,
    complete: bool,
}

impl<R: BufRead> Read for Tail<'_, R> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.complete || out.is_empty() {
            return Ok(0);
        }
        let src = self.src.fill_buf()?;
        let chunk = &src[..src.len().min(out.len())];
        let n = match chunk.iter().position(|&b| b == b'\n') {
            Some(i) => {
                self.complete = true;
                i + 1
            }
            None => chunk.len(),
        };
        out[..n].copy_from_slice(&chunk[..n]);
        self.src.consume(n);
        self.bytes += n as u64;
        Ok(n)
    }
}

// Only match the canonical *outer* Codex header, never a simulated record
// inside quoted user text. Unknown formats take the full projection path.
fn irrelevant(prefix: &[u8]) -> bool {
    let Some(stamp) = prefix.strip_prefix(b"{\"timestamp\":\"") else {
        return false;
    };
    let Some(end) = stamp.iter().take(48).position(|&b| b == b'"') else {
        return false;
    };
    let header = &stamp[end..];
    header.starts_with(b"\",\"type\":\"response_item\",")
        || header.starts_with(b"\",\"type\":\"compacted\",")
}

/// Return only committed bytes. Partial final records are retried on append.
pub(super) fn visit(input: impl Read, mut emit: impl FnMut(&str)) -> u64 {
    let mut r = BufReader::with_capacity(PREFIX, input);
    let mut line = Vec::with_capacity(4096);
    let mut done = 0;
    loop {
        line.clear();
        let Ok(n) = (&mut r).take(PREFIX as u64).read_until(b'\n', &mut line) else {
            break;
        };
        if line.last() == Some(&b'\n') {
            if let Ok(s) = std::str::from_utf8(&line) {
                emit(s);
            }
            done += n as u64;
            continue;
        }
        if n < PREFIX {
            break;
        }
        let mut tail = Tail {
            src: &mut r,
            bytes: 0,
            complete: false,
        };
        let projection = if irrelevant(&line) {
            None
        } else {
            let joined = line.as_slice().chain(&mut tail);
            serde_json::from_reader::<_, Record>(BufReader::new(joined)).ok()
        };
        if io::copy(&mut tail, &mut io::sink()).is_err() || !tail.complete {
            break;
        }
        done += n as u64 + tail.bytes;
        if let Some(record) = projection {
            if let Ok(s) = serde_json::to_string(&record) {
                emit(&s);
            }
        }
    }
    done
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai_usage::State;
    use std::path::Path;


    #[test]
    #[ignore = "synthetic CPU benchmark, no files or user data"]
    fn usage_scan_benchmark() {
        use std::io::Write;
        let mut data = Vec::with_capacity(25 * 1024 * 1024);
        let small = "a".repeat(16 * 1024);
        let big = "b".repeat(256 * 1024);
        let ts = "1970-01-01T00:00:10Z";
        writeln!(data, r#"{{"timestamp":"{ts}","type":"session_meta","payload":{{"id":"fixture","cwd":"test"}}}}"#).unwrap();
        writeln!(data, r#"{{"timestamp":"{ts}","type":"turn_context","payload":{{"model":"test-model"}}}}"#).unwrap();
        for n in 1..=64 {
            for _ in 0..8 {
                writeln!(data, r#"{{"timestamp":"{ts}","type":"response_item","payload":{{"type":"message","body":"{small}"}}}}"#).unwrap();
            }
            writeln!(data, r#"{{"timestamp":"{ts}","type":"event_msg","payload":{{"type":"user_message","message":"{big}"}}}}"#).unwrap();
            writeln!(data, r#"{{"timestamp":"{ts}","type":"event_msg","payload":{{"type":"token_count","info":{{"total_token_usage":{{"total_tokens":{n}}},"last_token_usage":{{"input_tokens":10,"cached_input_tokens":4,"output_tokens":1}}}},"rate_limits":{{"primary":{{"used_percent":41.5}}}}}}}}"#).unwrap();
        }
        let start = std::time::Instant::now();
        let mut state = State::new(None);
        let mut projected = 0;
        let n = visit(data.as_slice(), |s| {
            projected += 1;
            state.codex_line(s, Path::new("fixture"));
        });
        let elapsed = start.elapsed().as_micros();
        assert_eq!(n, data.len() as u64);
        assert_eq!(state.codex, vec![(10, 7); 64]);
        assert_eq!(state.rl.len(), 64);
        assert_eq!(state.rl[63].used, 41.5);
        assert_eq!(state.sessions["x:fixture"].model.as_deref(), Some("test-model"));
        println!("usage_scan bytes={n} projected={projected} elapsed_us={elapsed}");
    }

    #[test]
    fn preserves_counters_after_large_ignored_bodies() {
        let body = "a".repeat(PREFIX * 17);
        let rows = [
            format!(
                r#"{{"type":"session_meta","payload":{{"base_instructions":"{body}","id":"fixture","cwd":"test","git":{{"branch":"sample"}}}}}}"#
            ),
            format!(
                r#"{{"timestamp":"1970-01-01T00:00:10Z","type":"event_msg","payload":{{"type":"token_count","ignored":"{body}","info":{{"total_token_usage":{{"total_tokens":10}},"last_token_usage":{{"input_tokens":8,"cached_input_tokens":3,"output_tokens":2}}}},"rate_limits":{{"primary":{{"used_percent":41.5}}}}}}}}"#
            ),
            format!(
                r#"{{"timestamp":"1970-01-01T00:00:15Z","type":"assistant","message":{{"content":[{{"image":"{body}"}}],"id":"1","usage":{{"input_tokens":11,"output_tokens":5}}}},"sessionId":"fixture"}}"#
            ),
        ];
        let input = rows.join("\r\n") + "\r\n";
        let mut st = State::new(None);
        let consumed = visit(input.as_bytes(), |s| {
            assert!(s.len() < 1024);
            st.codex_line(s, Path::new("test-log"));
            st.claude_line(s);
        });
        assert_eq!(consumed, input.len() as u64);
        assert_eq!(st.codex, [(10, 7)]);
        assert_eq!(st.claude, [(15, 16)]);
        assert_eq!(st.rl[0].used, 41.5);
        assert_eq!(st.sessions["x:fixture"].branch.as_deref(), Some("sample"));
    }

    #[test]
    fn malformed_large_records_and_partial_appends_do_not_desync() {
        let body = "a".repeat(2 * PREFIX);
        let first = format!("{{broken{body}\n{{\"id\":\"good\"}}\n");
        let part = format!("{{\"id\":\"2\",\"body\":\"{body}\",\"thread_name\":\"解析\"");
        let input = first.clone() + &part;
        let mut rows = Vec::new();
        let n = visit(input.as_bytes(), |s| rows.push(s.to_owned()));
        assert_eq!(n as usize, first.len());
        assert_eq!(rows.len(), 1);
        let input = input + "}\nnext\n";
        let n2 = visit(&input.as_bytes()[n as usize..], |s| rows.push(s.to_owned()));
        assert_eq!(n + n2, input.len() as u64);
        assert_eq!(rows.len(), 3);
        assert!(rows[1].contains("解析"));
        assert_eq!(rows[2], "next\n");
    }

    #[test]
    fn ignored_attachments_stream_through_fixed_buffers() {
        let header = br#"{"timestamp":"12","type":"response_item","payload":{"image":""#;
        let size = 8 * 1024 * 1024;
        let end = b"\"}}\n{}\n";
        let input = header
            .as_slice()
            .chain(io::repeat(b'a').take(size))
            .chain(end.as_slice());
        let mut seen = 0;
        let n = visit(input, |s| {
            assert_eq!(s, "{}\n");
            seen += 1;
        });
        assert_eq!(seen, 1);
        assert_eq!(n, size + (header.len() + end.len()) as u64);
    }
}

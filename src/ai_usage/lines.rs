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

// Only skip records with an unambiguous outer header. A user message can
// quote a complete example of any record, including a token_count event.
fn irrelevant(prefix: &[u8]) -> bool {
    let Some(stamp) = prefix.strip_prefix(b"{\"timestamp\":\"") else {
        return false;
    };
    let Some(end) = stamp.iter().take(48).position(|&b| b == b'"') else {
        return false;
    };
    if !stamp[..end]
        .iter()
        .all(|b| b.is_ascii_digit() || b"-T:+.Z".contains(b))
    {
        return false;
    }
    let header = &stamp[end..];
    if header.starts_with(b"\",\"type\":\"response_item\",")
        || header.starts_with(b"\",\"type\":\"compacted\",")
    {
        return true;
    }
    let Some(kind) = header.strip_prefix(b"\",\"type\":\"event_msg\",\"payload\":{\"type\":\"")
    else {
        return false;
    };
    let Some(end) = kind.iter().take(64).position(|&b| b == b'"') else {
        return false;
    };
    let name = &kind[..end];
    !name.is_empty()
        && name != b"token_count"
        && name.iter().all(|b| b.is_ascii_lowercase() || *b == b'_')
}

#[derive(Clone, Copy)]
pub(super) enum Source {
    Codex,
    Claude,
    Titles,
}

// A known irrelevant line can be many MiB. Consume it directly from the
// reader, without copying it through the 64 KiB prefix or an additional sink.
// skip_until() alone cannot distinguish a final newline from EOF.
fn skip_complete(r: &mut impl BufRead) -> Option<u64> {
    let mut skipped = 0;
    loop {
        let buf = r.fill_buf().ok()?;
        if buf.is_empty() {
            return None;
        }
        if buf.contains(&b'\n') {
            return Some(skipped + r.skip_until(b'\n').ok()? as u64);
        }
        let len = buf.len();
        r.consume(len);
        skipped += len as u64;
    }
}

/// Return only committed bytes. Partial final records are retried on append.
pub(super) fn visit(input: impl Read, source: Source, mut emit: impl FnMut(&str)) -> u64 {
    let mut r = BufReader::with_capacity(PREFIX, input);
    let mut line = Vec::with_capacity(4096);
    let mut done = 0;
    loop {
        if matches!(source, Source::Codex) {
            let Ok(buf) = r.fill_buf() else { break };
            if buf.is_empty() {
                break;
            }
            if irrelevant(buf) {
                let Some(n) = skip_complete(&mut r) else {
                    break;
                };
                done += n;
                continue;
            }
        }
        // A header split across buffers still goes through the bounded
        // prefix check, with the same decision as a contiguous record.
        line.clear();
        let Ok(n) = (&mut r).take(PREFIX as u64).read_until(b'\n', &mut line) else {
            break;
        };
        let skip = matches!(source, Source::Codex) && irrelevant(&line);
        if line.last() == Some(&b'\n') {
            if !skip {
                if let Ok(s) = std::str::from_utf8(&line) {
                    emit(s);
                }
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
        let projection = if skip {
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
    fn skip_only_complete_known_codex_headers_and_commit_only_complete_records() {
        let canonical = r#"{"timestamp":"2026-01-02T00:00:00.000Z","type":"event_msg","payload":{"type":"user_message","text":"token_count"}}"#;
        let small = r#"{"timestamp":"12","type":"response_item","payload":{}}"#;
        let large = format!("{}{}\n", canonical, " ".repeat(PREFIX * 2));
        let input = format!("{small}\n{large}{canonical}\r\n{small}");
        let offset = visit(input.as_bytes(), Source::Codex, |_| {
            panic!("unnecessary projection")
        });
        assert_eq!(offset as usize, input.len() - small.len());
        let mut count = 0;
        for source in [Source::Claude, Source::Titles] {
            let size = visit(input.as_bytes(), source, |_| count += 1);
            assert_eq!(size, offset);
        }
        assert_eq!(count, 6);
        let mut more = input;
        more.push_str("\n{}\n");
        let next = visit(&more.as_bytes()[offset as usize..], Source::Codex, |line| {
            assert_eq!(line, "{}\n")
        });
        assert_eq!((offset + next) as usize, more.len());

        for s in [
            canonical.replace("user_message", "token_count"),
            canonical.replace("user_message", r"token\u005fcount"),
            canonical.replace("user_message", "x-unknown"),
            canonical.replace("\"type\":\"event_msg\"", "\"type\": \"event_msg\""),
            canonical.replace("user_message", "token_count\""),
            r#"{"text":"not a header","type":"response_item"}"#.into(),
            r#"{"timestamp":"ok","type":"compacted","payload":{}}"#.into(),
        ] {
            assert!(!irrelevant(s.as_bytes()), "{s}");
        }
    }

    #[test]
    fn split_headers_and_newlines_have_the_same_offsets() {
        let skip =
            r#"{"timestamp":"12","type":"event_msg","payload":{"type":"user_message","body":""#;
        for padding in [0, 1, 11, 40, 80, 128, PREFIX - skip.len() - 4] {
            let first = format!("{{}}{}\n", " ".repeat(PREFIX - 3 - padding));
            for len in [0, PREFIX - skip.len() - 4, 2 * PREFIX + 17] {
                let row = format!("{skip}{}\"}}}}", "a".repeat(len));
                for final_nl in ["", "\n", "\r\n"] {
                    let data = format!("{first}{row}{final_nl}");
                    let mut emitted = 0;
                    let committed = visit(data.as_bytes(), Source::Codex, |_| emitted += 1);
                    assert_eq!(emitted, 1);
                    let want = if final_nl.is_empty() {
                        first.len()
                    } else {
                        data.len()
                    };
                    assert_eq!(committed as usize, want);
                }
            }
        }
    }

    #[test]
    fn noncompact_and_reordered_usage_records_keep_their_meaning() {
        let rows = [
            r#"{"payload":{"id":"demo","cwd":"home"}, "type": "session_meta"}"#,
            r#"{"type": "turn_context","payload":{"model":"model"}}"#,
            r#"{"timestamp":"1970-01-01T00:00:01Z","type":"event_msg","payload":{"info":{"total_token_usage":{"total_tokens":12},"last_token_usage":{"input_tokens":12}},"type":"token_count"}}"#,
        ];
        let input = rows.join("\n") + "\n";
        let mut st = State::new(None);
        let n = visit(input.as_bytes(), Source::Codex, |s| {
            st.codex_line(s, Path::new("test"))
        });
        assert_eq!(n as usize, input.len());
        assert_eq!(st.codex, vec![(1, 12)]);
        assert_eq!(st.sessions["x:demo"].model.as_deref(), Some("model"));
    }

    #[test]
    #[ignore = "synthetic CPU benchmark, no files or user data"]
    fn usage_scan_benchmark() {
        use std::io::Write;
        let mut data = Vec::with_capacity(25 * 1024 * 1024);
        let small = "a".repeat(16 * 1024);
        let big = "b".repeat(256 * 1024);
        let ts = "1970-01-01T00:00:10Z";
        writeln!(data, r#"{{"timestamp":"{ts}","type":"session_meta","payload":{{"id":"fixture","cwd":"test"}}}}"#).unwrap();
        writeln!(
            data,
            r#"{{"timestamp":"{ts}","type":"turn_context","payload":{{"model":"test-model"}}}}"#
        )
        .unwrap();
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
        let n = visit(data.as_slice(), Source::Codex, |s| {
            projected += 1;
            state.codex_line(s, Path::new("fixture"));
        });
        let elapsed = start.elapsed().as_micros();
        assert_eq!(n, data.len() as u64);
        assert_eq!(projected, 66);
        assert_eq!(state.codex, vec![(10, 7); 64]);
        assert_eq!(state.rl.len(), 64);
        assert_eq!(state.rl[63].used, 41.5);
        assert_eq!(
            state.sessions["x:fixture"].model.as_deref(),
            Some("test-model")
        );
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
        let consumed = visit(input.as_bytes(), Source::Codex, |s| {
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
        let n = visit(input.as_bytes(), Source::Codex, |s| rows.push(s.to_owned()));
        assert_eq!(n as usize, first.len());
        assert_eq!(rows.len(), 1);
        let input = input + "}\nnext\n";
        let n2 = visit(&input.as_bytes()[n as usize..], Source::Codex, |s| {
            rows.push(s.to_owned())
        });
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
        let n = visit(input, Source::Codex, |s| {
            assert_eq!(s, "{}\n");
            seen += 1;
        });
        assert_eq!(seen, 1);
        assert_eq!(n, size + (header.len() + end.len()) as u64);
    }
}

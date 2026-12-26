//! Claude's real 5-hour / weekly limits (opt-in, `ClaudeUsageOAuth` in config.json).
//!
//! Claude Code keeps its OAuth login in `%USERPROFILE%\.claude\.credentials.json`; the same token can read
//! `GET https://api.anthropic.com/api/oauth/usage` (what Claude Code's own /usage shows). The endpoint is not
//! documented, so any field may go away; everything here fails soft. The token is only ever sent to
//! api.anthropic.com. MacDock never refreshes it (that would rotate the refresh token under Claude Code):
//! when it has expired we wait until Claude Code runs and renews it.

use crate::http::get;
use std::path::Path;

use serde_json::Value;

pub struct Window {
    pub label: &'static str,
    pub window_min: i64,
    pub used: f64,
    pub resets_at: i64,
}

/// Read the token and ask for the usage. Err carries a short reason for the flyout.
pub fn fetch(home: &Path, now: i64) -> Result<Vec<Window>, String> {
    let creds = std::fs::read_to_string(home.join(".claude").join(".credentials.json")).map_err(|_| crate::i18n::t("no Claude Code login").to_string())?;
    let v: Value = serde_json::from_str(&creds).map_err(|_| crate::i18n::t("unreadable credentials").to_string())?;
    let o = &v["claudeAiOauth"];
    let token = o["accessToken"].as_str().ok_or(crate::i18n::t("no OAuth token (API key login?)"))?;
    if o["expiresAt"].as_i64().is_some_and(|ms| ms / 1000 <= now) {
        return Err(crate::i18n::t("login expired; open Claude Code to renew it").into());
    }
    let (status, body) = get("api.anthropic.com", "/api/oauth/usage", &format!("Authorization: Bearer {token}\r\nanthropic-beta: oauth-2025-04-20\r\nAccept: application/json"))?;
    if status == 401 || status == 403 {
        return Err(crate::i18n::t("login rejected; open Claude Code to renew it").into());
    }
    if status == 429 {
        return Err(crate::i18n::t("rate limited, retrying later").into());
    }
    if status != 200 {
        return Err(crate::i18n::fmt!("usage endpoint answered {status}", "用量服务返回状态码 {status}"));
    }
    parse(&body)
}

pub fn parse(body: &str) -> Result<Vec<Window>, String> {
    let v: Value = serde_json::from_str(body).map_err(|_| crate::i18n::t("unexpected answer").to_string())?;
    let mut out = Vec::new();
    for (key, label, min) in [
        ("five_hour", "5-hour", 300),
        ("seven_day", "Weekly", 10080),
        ("seven_day_opus", "Weekly Opus", 10080),
        ("seven_day_sonnet", "Weekly Sonnet", 10080),
    ] {
        let w = &v[key];
        if let Some(used) = w["utilization"].as_f64() {
            let resets_at = w["resets_at"].as_str().and_then(crate::ai_usage::parse_iso).unwrap_or(0);
            out.push(Window { label, window_min: min, used, resets_at });
        }
    }
    if out.is_empty() {
        return Err(crate::i18n::t("no limits in the answer").into());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_usage() {
        let b = r#"{"five_hour":{"utilization":7.0,"resets_at":"2026-11-03T18:09:59.970040+00:00"},
                    "seven_day":{"utilization":65.0,"resets_at":"2026-11-07T05:59:59.970059+00:00"},
                    "seven_day_opus":null}"#;
        let w = parse(b).unwrap();
        assert_eq!(w.len(), 2);
        assert_eq!((w[0].label, w[0].used), ("5-hour", 7.0));
        assert_eq!(w[1].resets_at, crate::ai_usage::parse_iso("2026-11-07T05:59:59Z").unwrap());
    }

    #[test]
    #[ignore] // live call with Jay's login: cargo test --release oauth_live -- --ignored --nocapture
    fn oauth_live() {
        let home = std::path::PathBuf::from(std::env::var("USERPROFILE").unwrap());
        match fetch(&home, crate::ai_usage::now()) {
            Ok(ws) => ws.iter().for_each(|w| println!("{} {}% resets {}", w.label, w.used, w.resets_at)),
            Err(e) => panic!("{e}"),
        }
    }
}

//! Optional checks for this fork. No remote script or shell is involved.
//! A check only retrieves release metadata. Downloads and installation each
//! require an explicit click. The foreground thread never blocks on I/O.
mod install;
pub use install::{cleanup, worker};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::sync::{
    atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering::SeqCst},
    Arc, Mutex, OnceLock,
};
use std::time::Duration;
use windows::Win32::{
    Foundation::{HWND, LPARAM, WPARAM},
    System::Threading::GetCurrentThreadId,
    UI::WindowsAndMessaging::{PostMessageW, PostThreadMessageW, WM_NULL},
};

pub const VERSION: &str = concat!("v", env!("CARGO_PKG_VERSION"));
const MAX_ZIP: usize = 64 << 20;
static MAIN: AtomicU32 = AtomicU32::new(0);
static LISTENER: AtomicIsize = AtomicIsize::new(0);
static AUTO: AtomicBool = AtomicBool::new(false);
static AUTO_INSTALL: AtomicBool = AtomicBool::new(false);
static ARMED: AtomicBool = AtomicBool::new(false);
static TIMER: OnceLock<std::thread::Thread> = OnceLock::new();
static STATE: Mutex<State> = Mutex::new(State {
    generation: 0,
    phase: Phase::Idle,
    offer: None,
    archive: None,
    automatic: false,
    approval: None,
});

#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    pub tag: String,
    pub size: usize,
    pub notes: String,
    url: String,
    digest: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Idle,
    Checking,
    Current,
    Offer,
    Downloading(u8),
    Ready,
    Installing,
    Error(&'static str),
}
struct State {
    generation: u64,
    phase: Phase,
    offer: Option<Release>,
    archive: Option<Arc<Vec<u8>>>,
    // Consent belongs to this job, not to every download on this machine.
    automatic: bool,
    approval: Option<std::process::ChildStdin>,
}

impl State {
    fn cancel_job(&mut self) {
        self.generation += 1;
        self.automatic = false;
        self.approval = None; // EOF aborts the worker, even during shutdown.
        self.archive = None;
        self.phase = if self.offer.is_some() { Phase::Offer } else { Phase::Idle };
    }

    fn set_automatic(&mut self, enabled: bool) {
        if !enabled && self.automatic {
            self.cancel_job();
        } else if enabled && matches!(self.phase, Phase::Offer | Phase::Ready) {
            self.automatic = true;
        }
    }

    fn idle_action(&self) -> Option<Phase> {
        (self.automatic && matches!(self.phase, Phase::Offer | Phase::Ready)).then_some(self.phase)
    }
}

fn state() -> std::sync::MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}
pub fn view() -> (Phase, Option<Release>) {
    let s = state();
    (s.phase, s.offer.clone())
}
pub fn available() -> bool {
    matches!(state().phase, Phase::Offer | Phase::Downloading(_) | Phase::Ready)
}
pub fn listen(h: isize) {
    LISTENER.store(h, SeqCst);
}
pub(crate) fn notify_settings() {
    let h = LISTENER.load(SeqCst);
    if h != 0 {
        unsafe {
            let _ = PostMessageW(HWND(h as _), crate::flyout::WM_FLY_DATA, WPARAM(0), LPARAM(0));
        }
    }
}

pub fn start(enabled: bool, automatic: bool) {
    MAIN.store(unsafe { GetCurrentThreadId() }, SeqCst);
    enable(enabled, automatic);
}
pub fn enable(on: bool, automatic: bool) {
    let automatic = on && automatic;
    let changed = AUTO.swap(on, SeqCst) != on;
    if AUTO_INSTALL.swap(automatic, SeqCst) != automatic {
        state().set_automatic(automatic);
        notify_settings();
    } else if !changed {
        return;
    }
    if let Some(t) = TIMER.get() {
        t.unpark();
        return;
    }
    if on {
        if let Ok(h) = std::thread::Builder::new().name("release-check".into()).spawn(|| loop {
            if !AUTO.load(SeqCst) {
                std::thread::park();
                continue;
            }
            std::thread::park_timeout(Duration::from_secs(60));
            if AUTO.load(SeqCst) {
                check(false);
                std::thread::park_timeout(Duration::from_secs(6 * 3600));
            }
        }) {
            let _ = TIMER.set(h.thread().clone());
        }
    }
}

fn version(tag: &str) -> Option<[u16; 3]> {
    let mut it = tag.strip_prefix('v')?.split('.');
    let mut nums = [0; 3];
    for n in &mut nums {
        let s = it.next()?;
        if s.is_empty() || s.len() > 5 || (s.starts_with('0') && s.len() > 1) || !s.bytes().all(|b| b.is_ascii_digit())
        {
            return None;
        }
        *n = s.parse().ok()?;
    }
    it.next().is_none().then_some(nums)
}
fn sha_valid(hex: &str) -> bool {
    hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}
fn verified(bytes: &[u8], size: usize, digest: &str) -> bool {
    size > 0 && size <= MAX_ZIP && size == bytes.len() && format!("{:x}", Sha256::digest(bytes)) == digest
}

const UNAVAILABLE: &str = "Could not check GitHub. Try again later.";
const INVALID: &str = "This release has no verified Windows x64 package.";
const BROKEN: &str = "Download failed. Check the connection and retry.";
const HASH: &str = "Package verification failed. No files were changed.";
const INSTALL: &str = "Could not install. Check folder permissions and try again.";

fn parse_release(data: &str) -> Result<Option<Release>, &'static str> {
    let v: Value = serde_json::from_str(data).map_err(|_| INVALID)?;
    if v["prerelease"] != false || v["draft"] != false {
        return Err(INVALID);
    }
    let tag = v["tag_name"].as_str().ok_or(INVALID)?;
    if version(tag).ok_or(INVALID)? <= version(VERSION).ok_or(INVALID)? {
        return Ok(None);
    }
    let name = format!("MacDock-V{}-Windows-x64.zip", &tag[1..]);
    let url = format!("/st-cx/MacDock/releases/download/{tag}/{name}");
    let mut assets = v["assets"]
        .as_array()
        .ok_or(INVALID)?
        .iter()
        .filter(|a| a["name"] == name);
    let a = assets.next().ok_or(INVALID)?;
    if assets.next().is_some()
        || a["state"] != "uploaded"
        || a["browser_download_url"] != format!("https://github.com{url}")
    {
        return Err(INVALID);
    }
    let digest = a["digest"]
        .as_str()
        .and_then(|d| d.strip_prefix("sha256:"))
        .filter(|d| sha_valid(d))
        .ok_or(INVALID)?;
    let size = a["size"]
        .as_u64()
        .filter(|&n| n > 0 && n <= MAX_ZIP as u64)
        .ok_or(INVALID)? as usize;
    let notes = v["body"]
        .as_str()
        .unwrap_or("")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .filter(|c| !c.is_control() && !matches!(c,'#'|'*'|'`'|'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
        .take(240)
        .collect();
    Ok(Some(Release {
        tag: tag.into(),
        size,
        notes,
        url,
        digest: digest.into(),
    }))
}
fn latest() -> Result<Option<Release>, &'static str> {
    let (code, data) = crate::http::get(
        "api.github.com",
        "/repos/st-cx/MacDock/releases/latest",
        "Accept: application/vnd.github+json\r\nCache-Control: no-cache\r\n",
    )
    .map_err(|_| UNAVAILABLE)?;
    if code != 200 {
        return Err(UNAVAILABLE);
    }
    parse_release(&data)
}
fn set_if_current(id: u64, update: impl FnOnce(&mut State)) -> bool {
    let mut s = state();
    if id != s.generation {
        return false;
    }
    update(&mut s);
    drop(s);
    notify_settings();
    true
}
fn background(id: u64, f: impl FnOnce() + Send + 'static) {
    if std::thread::Builder::new().name("update".into()).spawn(f).is_err() {
        set_if_current(id, |s| s.phase = Phase::Error(UNAVAILABLE));
    }
}
pub fn check(manual: bool) {
    let mut s = state();
    if !manual && !AUTO.load(SeqCst) {
        return;
    }
    if !matches!(s.phase, Phase::Idle | Phase::Current | Phase::Error(_) | Phase::Offer) {
        return;
    }
    s.generation += 1;
    let id = s.generation;
    s.automatic = !manual && AUTO_INSTALL.load(SeqCst);
    s.phase = Phase::Checking;
    s.offer = None;
    s.archive = None;
    drop(s);
    notify_settings();
    background(id, move || {
        let result = latest();
        set_if_current(id, |s| {
            s.phase = match result {
                Ok(Some(release)) => {
                    s.offer = Some(release);
                    Phase::Offer
                }
                Ok(None) => Phase::Current,
                Err(e) => Phase::Error(e),
            }
        });
    });
}
pub fn cancel() {
    let mut s = state();
    if matches!(s.phase, Phase::Checking | Phase::Downloading(_) | Phase::Ready)
        || (s.automatic && matches!(s.phase, Phase::Offer | Phase::Installing))
    {
        s.cancel_job();
        drop(s);
        notify_settings();
    }
}

// Driven by the primary Dock's normal housekeeping. No idle sampler, wakeups
// or extra requests in manual mode. Check the phase again after the idle test.
pub(crate) fn poll_if_idle(idle: impl FnOnce() -> bool) {
    if !AUTO_INSTALL.load(SeqCst) {
        return;
    }
    let action = state().idle_action();
    if action.is_none() || !idle() {
        return;
    }
    match action {
        Some(Phase::Offer) => download_for(true),
        Some(Phase::Ready) => install_for(true),
        _ => (),
    }
}
pub fn download() {
    download_for(false);
}
fn download_for(auto: bool) {
    let mut s = state();
    if s.phase != Phase::Offer || (auto && (!s.automatic || !AUTO_INSTALL.load(SeqCst))) {
        return;
    }
    s.automatic = auto;
    let Some(a) = s.offer.clone() else { return };
    s.generation += 1;
    let id = s.generation;
    s.phase = Phase::Downloading(0);
    drop(s);
    notify_settings();
    background(id, move || {
        let mut pct = 0;
        let result = crate::http::get_progress(
            "github.com",
            &a.url,
            "Accept: application/octet-stream\r\n",
            a.size,
            |n| {
                let p = (n * 100 / a.size) as u8;
                if pct == p {
                    return state().generation == id;
                }
                pct = p;
                set_if_current(id, |s| s.phase = Phase::Downloading(p))
            },
        );
        let phase = match result {
            Ok((200, data)) if verified(&data, a.size, &a.digest) => {
                set_if_current(id, |s| {
                    s.archive = Some(Arc::new(data));
                    s.phase = Phase::Ready;
                });
                return;
            }
            Ok((200, _)) => Phase::Error(HASH),
            _ => Phase::Error(BROKEN),
        };
        set_if_current(id, |s| s.phase = phase);
    });
}
pub fn install() {
    install_for(false);
}
fn install_for(auto: bool) {
    if !auto && (state().phase != Phase::Ready || !crate::note_editor::allow_exit()) {
        return;
    }
    let mut s = state();
    if s.phase != Phase::Ready || (auto && (!s.automatic || !AUTO_INSTALL.load(SeqCst))) {
        return;
    }
    let (Some(info), Some(bytes)) = (s.offer.clone(), s.archive.take()) else {
        return;
    };
    s.generation += 1;
    let id = s.generation;
    s.automatic = auto;
    s.phase = Phase::Installing;
    drop(s);
    notify_settings();
    background(id, move || {
        let result = install::begin(&info, &bytes, |input| {
            let mut s = state();
            if id != s.generation || s.phase != Phase::Installing {
                return false;
            }
            // Only the UI thread can grant the final restart. WM_NULL just
            // wakes it up after the child verified and tested the new EXE.
            s.approval = Some(input);
            ARMED.store(true, SeqCst);
            if unsafe { PostThreadMessageW(MAIN.load(SeqCst), WM_NULL, WPARAM(0), LPARAM(0)) }.is_err() {
                s.approval = None;
                return false;
            }
            true
        });
        if result.is_err() {
            set_if_current(id, |s| s.phase = Phase::Error(INSTALL));
        }
    });
}

pub(crate) fn idle_long_enough(now: u32, last: u32) -> bool {
    // GetLastInputInfo wraps at 49.7 days and occasionally reports a
    // future tick. Fail closed on a backwards jump.
    (90_000..=i32::MAX as u32).contains(&now.wrapping_sub(last))
}

fn may_restart(automatic: bool, enabled: bool, editor: bool, idle: impl FnOnce() -> bool) -> bool {
    !editor && (!automatic || (enabled && idle()))
}

/// Handle user activity between preflight and replacement. Dropping the
/// control pipe without one explicit byte cannot authorize a file change.
pub(crate) fn finish_if_ready(idle: impl FnOnce() -> bool) -> bool {
    use std::io::Write;
    if !ARMED.swap(false, SeqCst) {
        return false;
    }
    let (mut approval, auto, id) = {
        let mut s = state();
        let Some(input) = s.approval.take() else { return false };
        (input, s.automatic, s.generation)
    };
    if !may_restart(auto, AUTO_INSTALL.load(SeqCst), crate::note_editor::is_open(), idle) {
        set_if_current(id, |s| {
            s.cancel_job();
            s.automatic = auto && AUTO_INSTALL.load(SeqCst);
        });
        return false;
    }
    let s = state();
    s.generation == id && s.phase == Phase::Installing && approval.write_all(&[1]).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn sample() -> Value {
        json!({"tag_name":"v52.1.10","prerelease":false,"draft":false,"body":"## Hello\n中文",
            "assets":[{"name":"MacDock-V52.1.10-Windows-x64.zip","state":"uploaded","size":3,
            "browser_download_url":"https://github.com/st-cx/MacDock/releases/download/v52.1.10/MacDock-V52.1.10-Windows-x64.zip",
            "digest":format!("sha256:{:x}",Sha256::digest(b"zip"))}]})
    }
    #[test]
    fn idle_time_wraps_without_turning_a_future_tick_into_permission() {
        assert!(!idle_long_enough(100, 101));
        assert!(!idle_long_enough(100, u32::MAX - 80_000));
        assert!(idle_long_enough(100, u32::MAX - 90_000));
        assert!(!idle_long_enough(99_999, 10_000));
        assert!(idle_long_enough(100_000, 10_000));
    }
    #[test]
    fn automatic_updates_need_consent_at_both_ends() {
        let mut job = State {
            generation: 8, phase: Phase::Offer, offer: parse_release(&sample().to_string()).unwrap(),
            archive: None, automatic: false, approval: None,
        };
        assert_eq!(job.idle_action(), None);
        job.set_automatic(true);
        assert_eq!(job.idle_action(), Some(Phase::Offer));
        job.phase = Phase::Downloading(5);
        assert_eq!(job.idle_action(), None);
        job.archive = Some(Arc::new(b"zip".to_vec()));
        job.phase = Phase::Ready;
        assert_eq!(job.idle_action(), Some(Phase::Ready));
        job.phase = Phase::Installing;
        job.set_automatic(false);
        assert_eq!(job.generation, 9);
        assert_eq!(job.phase, Phase::Offer);
        assert!(job.archive.is_none() && job.idle_action().is_none());
        job.phase = Phase::Ready;
        job.set_automatic(false);
        assert_eq!(job.phase, Phase::Ready); // independent manual download
        assert!(!may_restart(true, true, false, || false)); // user came back
        assert!(!may_restart(true, false, false, || panic!()));
        assert!(!may_restart(true, true, true, || panic!()));
        assert!(!may_restart(false, false, true, || panic!()));
        assert!(may_restart(true, true, false, || true));
        assert!(may_restart(false, false, false, || panic!()));
    }
    #[test]
    fn official_asset_is_bound_to_the_tag_and_digest() {
        let mut v = sample();
        let release = parse_release(&v.to_string()).unwrap().unwrap();
        assert!(verified(b"zip", release.size, &release.digest));
        assert!(!verified(b"bad", release.size, &release.digest));
        assert!(!verified(b"zi", release.size, &release.digest));
        for (key, value) in [
            ("digest", json!("")),
            ("state", json!("new")),
            ("size", json!(0)),
            ("size", json!(MAX_ZIP + 1)),
            ("browser_download_url", json!("https://example.com/x.zip")),
            ("name", json!("other.zip")),
        ] {
            let mut x = v.clone();
            x["assets"][0][key] = value;
            assert!(parse_release(&x.to_string()).is_err(), "{key}");
        }
        let item = v["assets"][0].clone();
        v["assets"].as_array_mut().unwrap().push(item);
        assert!(parse_release(&v.to_string()).is_err());
    }
    #[test]
    fn only_newer_stable_releases_are_eligible() {
        assert!(version("v50.0.10") > version("v50.0.9"));
        let mut v = sample();
        for tag in [
            "v52.1.10-alpha",
            "v52.1.10/../x",
            "v52.0",
            "v52.0.0.1",
            "v52.+1.0",
            "v52.01.0",
            "β",
        ] {
            v["tag_name"] = json!(tag);
            assert!(parse_release(&v.to_string()).is_err());
        }
        for tag in [VERSION, "v1.0.0"] {
            v["tag_name"] = json!(tag);
            assert_eq!(parse_release(&v.to_string()), Ok(None));
        }
        for key in ["draft", "prerelease"] {
            let mut x = sample();
            x[key] = json!(true);
            assert!(parse_release(&x.to_string()).is_err());
        }
    }
    #[test]
    #[ignore = "contacts the fork after a release"]
    fn current_release() {
        assert_eq!(latest(), Ok(None));
    }
}

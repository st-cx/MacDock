//! Read only the foreground input profile and conversion mode, never text or keystrokes.
//! The bounded worker keeps an unresponsive third-party IME off the UI and hook threads.
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use windows::core::Interface;
use windows::Win32::{
    Foundation::{HWND, LPARAM, WPARAM},
    Globalization::{GetLocaleInfoW, LOCALE_SISO639LANGNAME},
    System::Com::*,
    UI::{
        Input::{
            Ime::*,
            KeyboardAndMouse::{GetKeyboardLayout, HKL},
        },
        TextServices::*,
        WindowsAndMessaging::*,
    },
};

pub(super) struct Monitor {
    send: SyncSender<()>,
    recv: Receiver<(usize, String)>,
}
impl Monitor {
    pub fn start() -> Option<Self> {
        let (send, requests) = sync_channel::<()>(1);
        let (answers, recv) = sync_channel(1);
        std::thread::Builder::new()
            .name("input status".into())
            .spawn(move || {
                let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() };
                let mut cache = None;
                while requests.recv().is_ok() {
                    let fg = unsafe { GetForegroundWindow() };
                    let value = status(fg, &mut cache);
                    if answers.send((fg.0 as usize, value)).is_err() {
                        break;
                    }
                }
                if com {
                    unsafe { CoUninitialize() }
                }
            })
            .ok()?;
        let _ = send.try_send(());
        Some(Self { send, recv })
    }
    pub fn sample(&self) -> Option<String> {
        let fg = unsafe { GetForegroundWindow() }.0 as usize;
        let mut value = None;
        while let Ok((hwnd, s)) = self.recv.try_recv() {
            if hwnd == fg {
                value = Some(s)
            }
        }
        let _ = self.send.try_send(());
        value
    }
}

// An HKL is per thread. Never label another application's layout with our own profile.
fn profile_name(layout: HKL, lang: u16) -> String {
    let mut buf = [0u16; 128];
    let n = unsafe { ImmGetDescriptionW(layout, Some(&mut buf)) } as usize;
    if n > 0 && n <= buf.len() {
        return String::from_utf16_lossy(&buf[..n]);
    }
    let via_tsf = || unsafe {
        let mgr: ITfInputProcessorProfileMgr =
            CoCreateInstance(&CLSID_TF_InputProcessorProfiles, None, CLSCTX_INPROC_SERVER).ok()?;
        let mut p = TF_INPUTPROCESSORPROFILE::default();
        mgr.GetActiveProfile(&GUID_TFCAT_TIP_KEYBOARD, &mut p)
            .ok()?;
        if p.dwProfileType != TF_PROFILETYPE_INPUTPROCESSOR
            || p.langid != lang
            || (!p.hkl.0.is_null() && p.hkl != layout && p.hklSubstitute != layout)
        {
            return None;
        }
        let profiles: ITfInputProcessorProfiles = mgr.cast().ok()?;
        profiles
            .GetLanguageProfileDescription(&p.clsid, p.langid, &p.guidProfile)
            .ok()
            .map(|s| s.to_string())
    };
    via_tsf().unwrap_or_default()
}

fn locale(lang: u16) -> String {
    let mut buf = [0u16; 12];
    let n = unsafe { GetLocaleInfoW(lang as u32, LOCALE_SISO639LANGNAME, Some(&mut buf)) };
    if n <= 1 || n as usize > buf.len() {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..n as usize - 1]).to_uppercase()
}
fn native_mode(hwnd: HWND) -> Option<bool> {
    const IMC_GETCONVERSIONMODE: usize = 1;
    const IMC_GETOPENSTATUS: usize = 5;
    let ime = unsafe { ImmGetDefaultIMEWnd(hwnd) };
    if ime.0.is_null() {
        return None;
    }
    let read = |code| {
        let mut value = 0;
        let ok = unsafe {
            SendMessageTimeoutW(
                ime,
                WM_IME_CONTROL,
                WPARAM(code),
                LPARAM(0),
                SMTO_ABORTIFHUNG | SMTO_BLOCK | SMTO_ERRORONEXIT,
                12,
                Some(&mut value),
            )
        };
        (ok.0 != 0).then_some(value)
    };
    if read(IMC_GETOPENSTATUS)? == 0 {
        return Some(false);
    }
    Some(read(IMC_GETCONVERSIONMODE)? & IME_CMODE_NATIVE.0 as usize != 0)
}

fn label(name: &str, code: &str, mode: Option<bool>) -> String {
    let name: String = name
        .trim()
        .chars()
        .filter(|c| {
            !c.is_control() && !matches!(*c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
        })
        .take(12)
        .collect();
    let base = if name.is_empty() { code } else { &name };
    let mode = match (code, mode) {
        ("ZH", Some(true)) => "中",
        ("ZH", Some(false)) => "英",
        ("JA", Some(true)) => "あ",
        ("KO", Some(true)) => "한",
        ("JA" | "KO", Some(false)) => "A",
        _ => return base.to_owned(),
    };
    format!("{base} · {mode}")
}

struct Profile {
    layout: HKL,
    expires: std::time::Instant,
    name: String,
    code: String,
}
fn status(fg: HWND, cache: &mut Option<Profile>) -> String {
    if fg.0.is_null() {
        return String::new();
    }
    let tid = unsafe { GetWindowThreadProcessId(fg, None) };
    if tid == 0 {
        return String::new();
    }
    let layout = unsafe { GetKeyboardLayout(tid) };
    if layout.0.is_null() {
        return String::new();
    }
    let now = std::time::Instant::now();
    if cache
        .as_ref()
        .is_none_or(|v| v.layout != layout || now >= v.expires)
    {
        let lang = layout.0 as u16;
        let code = locale(lang);
        let name = if matches!(code.as_str(), "ZH" | "JA" | "KO")
            || unsafe { ImmIsIME(layout).as_bool() }
        {
            profile_name(layout, lang)
        } else {
            String::new()
        };
        *cache = Some(Profile {
            layout,
            expires: now + std::time::Duration::from_secs(3),
            name,
            code,
        });
    }
    let p = cache.as_ref().unwrap();
    let mode = if matches!(p.code.as_str(), "ZH" | "JA" | "KO") {
        let mut g = GUITHREADINFO {
            cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        let h = if unsafe { GetGUIThreadInfo(tid, &mut g) }.is_ok() && !g.hwndFocus.0.is_null() {
            g.hwndFocus
        } else {
            fg
        };
        native_mode(h)
    } else {
        None
    };
    label(&p.name, &p.code, mode)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn distinguish_unknown_mode_from_latin() {
        assert_eq!(label("微软拼音", "ZH", None), "微软拼音");
        assert_eq!(label("微软拼音", "ZH", Some(false)), "微软拼音 · 英");
        assert_eq!(label("", "ZH", Some(true)), "ZH · 中");
        assert_eq!(label("", "EN", None), "EN");
        assert_eq!(
            label("あいうえおあいうえおあいうえお", "JA", Some(true)),
            "あいうえおあいうえおあい · あ"
        );
        assert_eq!(label("\u{202e}test\n", "KO", None), "test");
    }
}

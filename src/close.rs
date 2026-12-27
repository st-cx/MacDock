//! One policy for user-initiated closes across the UI threads. Never read
//! settings from disk on a click. An application's own save UI is independent.
use crate::{i18n, shell};
use std::sync::atomic::{AtomicBool, Ordering};
use windows::{
    core::{w, PCWSTR},
    Win32::{
        Foundation::{HWND, LPARAM, WPARAM},
        UI::WindowsAndMessaging::*,
    },
};

static CONFIRM: AtomicBool = AtomicBool::new(true);
static ASKING: AtomicBool = AtomicBool::new(false);

pub fn configure(enabled: bool) {
    CONFIRM.store(enabled, Ordering::Release);
}

fn ask(owner: HWND, question: &str) -> bool {
    let text = shell::wide(question);
    unsafe {
        MessageBoxW(
            owner,
            PCWSTR(text.as_ptr()),
            w!("Dock"),
            MB_OKCANCEL | MB_ICONQUESTION | MB_TOPMOST | MB_DEFBUTTON2,
        ) == IDOK
    }
}

pub fn allow(owner: HWND, question: impl FnOnce() -> String) -> bool {
    let enabled = CONFIRM.load(Ordering::Acquire);
    #[cfg(test)]
    let enabled = testing::enabled(enabled);
    if !enabled {
        return true;
    }
    #[cfg(test)]
    if let Some(answer) = testing::reply() {
        assert!(!question().is_empty());
        return answer;
    }
    // A modal Win32 dialog runs a nested message loop. Do not stack a second
    // confirmation on it, even if it originates on another preview thread.
    if ASKING.swap(true, Ordering::AcqRel) {
        return false;
    }
    let ok = ask(owner, &question());
    ASKING.store(false, Ordering::Release);
    ok
}

pub fn quit_dock(owner: HWND) -> bool {
    allow(owner, || {
        i18n::t("Quit Dock and restore the Windows taskbar?").into()
    })
}

/// The identity from enumeration, never a PID looked up to authorize a click.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Target {
    pub hwnd: HWND,
    pub pid: u32,
}

impl From<&shell::AppWindow> for Target {
    fn from(w: &shell::AppWindow) -> Self {
        Self {
            hwnd: w.hwnd,
            pid: w.pid,
        }
    }
}

impl Target {
    pub fn live(self) -> bool {
        self.pid != 0 && !self.hwnd.is_invalid() && shell::window_pid(self.hwnd) == self.pid
    }

    fn question(self) -> String {
        let mut title = [0u16; 256];
        let n = unsafe { GetWindowTextW(self.hwnd, &mut title) }.max(0) as usize;
        let text: String = String::from_utf16_lossy(&title[..n])
            .chars()
            .take(70)
            .collect();
        if text.is_empty() {
            format!("{}?", i18n::t("Close Window"))
        } else {
            i18n::fill("Close the window “{}”?", &text)
        }
    }
}

pub fn tab(owner: HWND, h: HWND, pid: u32, label: &str) {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
    };
    let target = Target { hwnd: h, pid };
    if !target.live()
        || unsafe { IsHungAppWindow(h) }.as_bool()
        || !allow(owner, || format!("{label}?"))
        || !target.live()
        || unsafe { IsHungAppWindow(h) }.as_bool()
    {
        return;
    }
    shell::activate(h);
    // Never send Ctrl+Shift+W (close the entire window) or type into
    // another application when foreground activation was refused.
    unsafe {
        if [VK_SHIFT, VK_MENU, VK_CONTROL, VK_LWIN, VK_RWIN]
            .iter()
            .any(|k| GetAsyncKeyState(k.0 as i32) < 0)
        {
            return;
        }
        if GetForegroundWindow() == h && shell::window_pid(h) == pid && !IsIconic(h).as_bool() {
            use windows::Win32::UI::Input::KeyboardAndMouse::{
                SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, VIRTUAL_KEY,
            };
            let stroke = |vk, up| INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VIRTUAL_KEY(vk),
                        dwFlags: if up {
                            KEYEVENTF_KEYUP
                        } else {
                            Default::default()
                        },
                        ..Default::default()
                    },
                },
            };
            let key = b'W' as u16;
            let sequence = [
                stroke(VK_CONTROL.0, false),
                stroke(key, false),
                stroke(key, true),
                stroke(VK_CONTROL.0, true),
            ];
            SendInput(&sequence, std::mem::size_of::<INPUT>() as i32);
        }
    }
}

pub enum Request {
    Window(Target),
    App(String, Vec<Target>),
}

#[derive(Clone, Copy)]
pub enum Via {
    Window,
    SystemMenu,
}

impl Request {
    pub fn send(mut self, owner: HWND, via: Via) -> bool {
        let targets: &[Target] = match &mut self {
            Self::Window(t) => {
                if !t.live() || !allow(owner, || t.question()) {
                    return false;
                }
                std::slice::from_ref(t)
            }
            Self::App(app, wins) => {
                let mut seen = std::collections::HashSet::with_capacity(wins.len());
                wins.retain(|t| t.live() && seen.insert(t.hwnd.0 as isize));
                if wins.is_empty()
                    || !allow(owner, || {
                        i18n::t("Close all {n} windows of {app}?")
                            .replace("{n}", &wins.len().to_string())
                            .replace("{app}", app)
                    })
                {
                    return false;
                }
                wins
            }
        };
        // Keep the original delivery route. Neither route kills a process or
        // accepts its prompts. The dialog may have outlived any target.
        let (msg, arg) = match via {
            Via::Window => (WM_CLOSE, WPARAM(0)),
            Via::SystemMenu => (WM_SYSCOMMAND, WPARAM(SC_CLOSE as usize)),
        };
        let mut sent = false;
        let mut rejected = false;
        for t in targets {
            if t.live() {
                if unsafe { PostMessageW(t.hwnd, msg, arg, LPARAM(0)) }.is_ok() {
                    sent = true;
                } else {
                    rejected = true;
                }
            }
        }
        if rejected {
            let text = shell::wide(i18n::t(
                "Windows could not deliver the close request. Quit from the app instead.",
            ));
            unsafe {
                MessageBoxW(
                    owner,
                    PCWSTR(text.as_ptr()),
                    w!("Dock"),
                    MB_OK | MB_ICONWARNING | MB_TOPMOST,
                );
            }
        }
        sent
    }
}

#[cfg(test)]
pub(crate) mod testing {
    use std::cell::Cell;

    // Local to the test thread so concurrently running fixtures never inherit
    // another test's permission to send a close.
    #[derive(Clone, Copy)]
    pub enum Mode {
        Off,
        Reply(bool),
    }
    thread_local! {
        static MODE: Cell<Option<Mode>> = const { Cell::new(None) };
        static QUESTIONS: Cell<usize> = const { Cell::new(0) };
    }
    pub(super) fn enabled(default: bool) -> bool {
        MODE.get().map_or(default, |m| matches!(m, Mode::Reply(_)))
    }
    pub(super) fn reply() -> Option<bool> {
        if let Some(Mode::Reply(value)) = MODE.get() {
            QUESTIONS.set(QUESTIONS.get() + 1);
            return Some(value);
        }
        None
    }
    pub fn fixture(test: impl FnOnce(super::Target, super::Target, super::Target)) {
        use super::*;
        let _desktop = crate::desktop_tests::Desktop::isolated();
        let make = || unsafe {
            let h = CreateWindowExW(
                WS_EX_NOACTIVATE,
                w!("STATIC"),
                w!("fixture"),
                WS_OVERLAPPEDWINDOW,
                10,
                10,
                200,
                150,
                None,
                None,
                None,
                None,
            )
            .unwrap();
            let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
            Target {
                hwnd: h,
                pid: std::process::id(),
            }
        };
        let (panel, a, b) = (make(), make(), make());
        test(panel, a, b);
        for t in [panel, a, b] {
            if t.live() {
                unsafe {
                    DestroyWindow(t.hwnd).unwrap();
                }
            }
        }
    }
    pub fn posted(t: super::Target, msg: u32) -> Option<usize> {
        use super::*;
        let mut item = MSG::default();
        unsafe { PeekMessageW(&mut item, t.hwnd, msg, msg, PM_REMOVE) }
            .as_bool()
            .then_some(item.wParam.0)
    }
    pub fn run<R>(mode: Mode, expected: usize, f: impl FnOnce() -> R) -> R {
        let old = MODE.replace(Some(mode));
        let prev = QUESTIONS.replace(0);
        let r = f();
        MODE.set(old);
        assert_eq!(QUESTIONS.replace(prev), expected);
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use testing::{run, Mode};
    use windows::Win32::Foundation::BOOL;

    #[test]
    fn disabled_is_lazy_and_exit_respects_cancellation() {
        let owner = HWND::default();
        assert!(run(Mode::Off, 0, || allow(owner, || panic!(
            "unneeded title"
        ))));
        for answer in [false, true] {
            assert_eq!(run(Mode::Reply(answer), 1, || quit_dock(owner)), answer);
        }
        assert!(run(Mode::Off, 0, || quit_dock(owner)));
        let target = Target {
            hwnd: owner,
            pid: 0,
        };
        for mode in [Mode::Off, Mode::Reply(true)] {
            assert!(!run(mode, 0, || Request::App("gone".into(), vec![target])
                .send(owner, Via::Window)));
        }
    }

    thread_local! {
        static DIALOG: Cell<(i32, HWND, usize)> = const { Cell::new((0, HWND(std::ptr::null_mut()), 0)) };
    }

    unsafe extern "system" fn dismiss(h: HWND, _: LPARAM) -> BOOL {
        let mut class = [0u16; 32];
        let n = GetClassNameW(h, &mut class) as usize;
        if String::from_utf16_lossy(&class[..n]) != "#32770"
            || shell::window_pid(h) != std::process::id()
        {
            return true.into();
        }
        let (reply, destroy, count) = DIALOG.get();
        DIALOG.set((reply, HWND::default(), count + 1));
        if !destroy.is_invalid() {
            let _ = DestroyWindow(destroy);
        }
        let _ = PostMessageW(h, WM_COMMAND, WPARAM(reply as usize), LPARAM(0));
        false.into()
    }

    unsafe extern "system" fn timer(_: HWND, _: u32, _: usize, _: u32) {
        use windows::Win32::System::Threading::GetCurrentThreadId;
        let _ = EnumThreadWindows(GetCurrentThreadId(), Some(dismiss), LPARAM(0));
    }

    // Only ever enumerate this executing thread on the new non-input desktop.
    #[test]
    #[ignore = "real confirmation dialogs, isolated desktop"]
    fn live_close_toggle_confirms_once_and_rechecks_after_dialog() {
        use crate::{
            config::Config,
            fly_settings::{apply, Key},
        };
        let _desktop = crate::desktop_tests::Desktop::isolated();
        unsafe {
            let make = || {
                let hwnd = CreateWindowExW(
                    WS_EX_TOOLWINDOW,
                    w!("STATIC"),
                    w!("fixture"),
                    WS_POPUP,
                    0,
                    0,
                    50,
                    50,
                    None,
                    None,
                    None,
                    None,
                )
                .unwrap();
                Target {
                    hwnd,
                    pid: std::process::id(),
                }
            };
            let a = make();
            let b = make();
            let other = make();
            let id = SetTimer(None, 0, 32, Some(timer));
            assert_ne!(id, 0);
            let mut config = Config::default();
            let mut toggle = |on: bool| {
                apply(&mut config, Key::ConfirmClose, if on { 1. } else { 0. });
                assert_eq!(config.confirm_close, on);
                configure(config.confirm_close);
            };
            let pending = |target: Target| {
                let mut msg = MSG::default();
                PeekMessageW(&mut msg, target.hwnd, WM_CLOSE, WM_CLOSE, PM_REMOVE).as_bool()
            };
            let send = |reply: i32, stale: HWND, prompts: usize| {
                DIALOG.set((reply, stale, 0));
                let sent = Request::App(
                    "fixture".into(),
                    vec![
                        a,
                        b,
                        a,
                        Target {
                            pid: a.pid + 1,
                            ..other
                        },
                    ],
                )
                .send(HWND::default(), Via::Window);
                assert_eq!(DIALOG.get().2, prompts);
                assert!(!pending(other));
                sent
            };
            toggle(true);
            assert!(!send(IDCANCEL.0, HWND::default(), 1));
            assert!(!pending(a) && !pending(b));
            toggle(false);
            assert!(send(IDCANCEL.0, HWND::default(), 0));
            assert!(pending(a) && pending(b));
            assert!(!pending(a) && !pending(b));
            toggle(true);
            assert!(send(IDOK.0, a.hwnd, 1));
            assert!(!a.live() && pending(b) && !pending(b));
            KillTimer(None, id).unwrap();
            DestroyWindow(b.hwnd).unwrap();
            DestroyWindow(other.hwnd).unwrap();
        }
    }
}

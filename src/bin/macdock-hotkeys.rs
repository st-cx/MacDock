//! Optional, short-lived Alt+Tab handler for elevated foreground windows.
//! The only outbound commands are fixed switcher actions to a verified, local
//! MacDock build. Window activation, file operations and settings stay in the
//! standard-user app. No service, startup entry, key log or input synthesis.
#![cfg_attr(not(test), windows_subsystem = "windows")]

#[path = "../switcher/pair.rs"]
mod pair;
use std::cell::RefCell;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use windows::core::{w, HSTRING, PWSTR};
use windows::Win32::Foundation::{
    CloseHandle, HANDLE, HWND, LPARAM, LRESULT, WAIT_TIMEOUT, WPARAM,
};
use windows::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

#[path = "../switcher/shortcuts.rs"]
mod shortcuts;
use shortcuts::*;

static BACKTICK: AtomicBool = AtomicBool::new(false);
static CONNECTED: AtomicBool = AtomicBool::new(false);
static REFRESH: AtomicBool = AtomicBool::new(false);
static REFRESHED: AtomicBool = AtomicBool::new(false);
type Result<T> = std::result::Result<T, &'static str>;
const UNAVAILABLE: &str = "请从 MacDock 的「设置 → 通用 → 兼容管理员窗口」开启此组件。";
const MISMATCH: &str = "正在运行的 MacDock 与此组件不匹配。请使用同一次发布的主程序和快捷键组件。";

struct Owned(HANDLE);
impl Drop for Owned {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

#[derive(Clone, Copy)]
struct Target {
    hwnd: isize,
    pid: u32,
}

impl Target {
    fn live(self) -> bool {
        let mut id = 0;
        unsafe {
            GetWindowThreadProcessId(HWND(self.hwnd as _), Some(&mut id));
        }
        id != 0 && id == self.pid
    }
    fn ask(self, msg: u32, arg: usize, id: u32) -> Option<usize> {
        if !self.live() {
            return None;
        }
        let mut answer = 0;
        let sent = unsafe {
            SendMessageTimeoutW(
                HWND(self.hwnd as _),
                msg,
                WPARAM(arg),
                LPARAM(id as isize),
                SMTO_ABORTIFHUNG | SMTO_BLOCK | SMTO_ERRORONEXIT,
                220,
                Some(&mut answer),
            )
        };
        (sent.0 != 0).then_some(answer)
    }
    fn status(self, field: usize) -> Option<usize> {
        self.ask(WM_SW_HEALTH, field, 0)
    }
    fn handshake(self, op: usize, id: u32) -> bool {
        self.ask(WM_SW_ASSIST, op, id) == Some(PROTOCOL)
    }
    fn send(self, msg: u32, arg: usize, tag: isize) -> bool {
        if !allowed(msg, arg, tag, std::process::id()) || !self.live() {
            return false;
        }
        unsafe { PostMessageW(HWND(self.hwnd as _), msg, WPARAM(arg), LPARAM(tag)).is_ok() }
    }
}

fn allowed(msg: u32, arg: usize, tag: isize, pid: u32) -> bool {
    assisted_by(tag, pid)
        && match msg {
            WM_SW_TAB => arg <= 1,
            WM_SW_MOVE => arg <= 3,
            WM_SW_CANCEL | WM_SW_COMMIT | WM_SW_CLOSE_ONE | WM_SW_QUIT | WM_SW_HIDE => arg == 0,
            _ => false,
        }
}

fn elevated() -> Result<bool> {
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).map_err(|_| UNAVAILABLE)?;
        let token = Owned(token);
        let mut value = TOKEN_ELEVATION::default();
        let mut bytes = 0;
        GetTokenInformation(
            token.0,
            TokenElevation,
            Some(std::ptr::addr_of_mut!(value).cast()),
            std::mem::size_of_val(&value) as u32,
            &mut bytes,
        )
        .map_err(|_| UNAVAILABLE)?;
        Ok(value.TokenIsElevated != 0)
    }
}

fn verify_main(path: &std::path::Path) -> Result<bool> {
    use std::io::Read;
    let me = std::env::current_exe().map_err(|_| MISMATCH)?;
    fn limited(file: &std::path::Path, cap: u64) -> Result<Vec<u8>> {
        let f = std::fs::File::open(file).map_err(|_| MISMATCH)?;
        let n = f.metadata().map_err(|_| MISMATCH)?.len();
        if n == 0 || n > cap {
            return Err(MISMATCH);
        }
        let mut buf = Vec::with_capacity(n as usize);
        f.take(n).read_to_end(&mut buf).map_err(|_| MISMATCH)?;
        if buf.len() as u64 != n {
            return Err(MISMATCH);
        }
        Ok(buf)
    }
    Ok(pair::contains_component(
        &limited(path, 64 * 1024 * 1024)?,
        &limited(&me, 2 * 1024 * 1024)?,
    ))
}

fn target(expected_pid: Option<u32>) -> Result<(Target, Owned)> {
    unsafe {
        let hwnd =
            FindWindowW(w!("MacDockSwitcher"), w!("MacDock Switcher")).map_err(|_| UNAVAILABLE)?;
        let mut pid = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 || expected_pid.is_some_and(|expected| expected != pid) {
            return Err(UNAVAILABLE);
        }
        let handle = Owned(
            OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
                false,
                pid,
            )
            .map_err(|_| UNAVAILABLE)?,
        );
        let mut buf = vec![0u16; 32768];
        let mut n = buf.len() as u32;
        QueryFullProcessImageNameW(
            handle.0,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut n,
        )
        .map_err(|_| MISMATCH)?;
        let path = PathBuf::from(std::ffi::OsString::from_wide(&buf[..n as usize]));
        if !matches!(path.components().next(),Some(std::path::Component::Prefix(prefix)) if matches!(prefix.kind(),std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_)))
            || !path
                .file_name()
                .is_some_and(|s| s.eq_ignore_ascii_case("macdock.exe"))
            || !path
                .metadata()
                .is_ok_and(|m| m.is_file() && m.len() <= 64 * 1024 * 1024)
            || !verify_main(&path)?
        {
            return Err(MISMATCH);
        }
        let t = Target {
            hwnd: hwnd.0 as isize,
            pid,
        };
        if t.status(12) != Some(PROTOCOL) || t.status(1) != Some(1) {
            return Err(UNAVAILABLE);
        }
        Ok((t, handle))
    }
}

fn down(vk: i32) -> bool {
    unsafe { GetAsyncKeyState(vk) < 0 }
}

#[derive(Default)]
struct Chord {
    keys: Keys,
    serial: u32,
    tag: isize,
}

impl Chord {
    fn apply(
        &mut self,
        key: VIRTUAL_KEY,
        wp: u32,
        alt: bool,
        tick: u32,
        held: impl FnOnce() -> bool,
        post: impl FnOnce(u32, usize, isize) -> bool,
    ) -> bool {
        let active = self.tag != 0;
        if !matches!(
            key,
            VK_MENU
                | VK_LMENU
                | VK_RMENU
                | VK_TAB
                | VK_CONTROL
                | VK_LCONTROL
                | VK_RCONTROL
                | VK_LWIN
                | VK_RWIN
                | VK_SHIFT
                | VK_LSHIFT
                | VK_RSHIFT
                | VK_ESCAPE
                | VK_RETURN
                | VK_LEFT
                | VK_RIGHT
                | VK_HOME
                | VK_END
                | VK_DELETE
                | VK_W
                | VK_F4
                | VK_H
                | VK_Q
        ) {
            return false;
        }
        // Never treat a letter as a shortcut without an active selection.
        let route = self.keys.event(key, wp, alt, tick, active, held);
        match route {
            Route::Pass => false,
            Route::Eat => true,
            Route::Post(msg, arg) => {
                if msg == WM_SW_TAB && !active {
                    self.serial = (self.serial.wrapping_add(1) & 0x7fff_ffff).max(1);
                    self.tag = assisted_tag(std::process::id(), self.serial);
                }
                let tag = self.tag;
                if matches!(msg, WM_SW_COMMIT | WM_SW_CANCEL | WM_SW_QUIT) {
                    self.tag = 0;
                }
                if tag == 0 || !post(msg, arg, tag) {
                    self.keys = Keys::default();
                    self.tag = 0;
                    return false;
                }
                // Alt-down reached the foreground app. Balance it on release.
                !matches!(key, VK_MENU | VK_LMENU | VK_RMENU)
            }
        }
    }
}

thread_local! {static INPUT_STATE: RefCell<Option<(Target,Chord)>>=const{RefCell::new(None)};}

unsafe extern "system" fn on_shortcut(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let pass = || CallNextHookEx(HHOOK::default(), code, wp, lp);
    if code != HC_ACTION as i32 || lp.0 == 0 || !CONNECTED.load(Ordering::Acquire) {
        return pass();
    }
    let e = &*(lp.0 as *const KBDLLHOOKSTRUCT);
    if e.flags.0 & LLKHF_INJECTED.0 != 0 {
        return pass();
    }
    let swallow = INPUT_STATE.with(|cell| {
        let Ok(mut state) = cell.try_borrow_mut() else {
            return false;
        };
        let Some((dest, chord)) = state.as_mut() else {
            return false;
        };
        chord.apply(
            VIRTUAL_KEY(e.vkCode as u16),
            wp.0 as u32,
            e.flags.0 & LLKHF_ALTDOWN.0 != 0,
            e.time,
            || down(VK_MENU.0 as i32),
            |msg, arg, tag| dest.send(msg, arg, tag),
        )
    });
    if swallow {
        LRESULT(1)
    } else {
        pass()
    }
}

fn keyboard(t: Target, ready: std::sync::mpsc::SyncSender<u32>) -> Result<()> {
    unsafe {
        let module = GetModuleHandleW(None).map_err(|_| UNAVAILABLE)?;
        let mut msg = MSG::default();
        let _ = PeekMessageW(&mut msg, HWND::default(), 0, 0, PM_NOREMOVE);
        let mut chord = Chord::default();
        chord.keys.reconcile();
        INPUT_STATE.with(|s| *s.borrow_mut() = Some((t, chord)));
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
        let install = || SetWindowsHookExW(WH_KEYBOARD_LL, Some(on_shortcut), module, 0);
        let mut hook =
            install().map_err(|_| "Windows 没有启用快捷键监听。MacDock 会继续使用普通模式。")?;
        let timer = SetTimer(HWND::default(), 0, 400, None);
        if timer == 0 || ready.send(GetCurrentThreadId()).is_err() {
            let _ = UnhookWindowsHookEx(hook);
            return Err(UNAVAILABLE);
        }
        while GetMessageW(&mut msg, HWND::default(), 0, 0).0 > 0 {
            if msg.message == WM_TIMER && msg.wParam.0 == timer {
                if !t.live() {
                    break;
                }
                if !down(VK_MENU.0 as i32) {
                    INPUT_STATE.with(|cell| {
                        if let Some((_, chord)) = cell.borrow_mut().as_mut() {
                            if chord.tag != 0 {
                                let _ = t.send(WM_SW_COMMIT, 0, chord.tag);
                                chord.tag = 0;
                            }
                            chord.keys.reconcile();
                        }
                    });
                    // The shell may silently remove a slow low-level hook. Only
                    // renew on a reported conflict or desktop transition, never
                    // mid-chord. Keep the old handle if registration fails.
                    if REFRESH.swap(false, Ordering::AcqRel) {
                        if let Ok(new) = install() {
                            let _ = UnhookWindowsHookEx(hook);
                            hook = new;
                            REFRESHED.store(true, Ordering::Release);
                        }
                    }
                }
            }
        }
        let _ = KillTimer(HWND::default(), timer);
        let _ = UnhookWindowsHookEx(hook);
        INPUT_STATE.with(|s| *s.borrow_mut() = None);
    }
    Ok(())
}

fn session(t: Target, handle: Owned) -> Result<()> {
    let id = std::process::id();
    if t.status(13) != Some(0) {
        return Err("已有快捷键组件在运行。");
    }
    let heartbeat = Target {
        hwnd: t.status(18).filter(|&h| h != 0).ok_or(UNAVAILABLE)? as isize,
        pid: t.pid,
    };
    if !heartbeat.live() {
        return Err(UNAVAILABLE);
    }
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let worker = std::thread::Builder::new()
        .name("Alt+Tab".into())
        .spawn(move || keyboard(t, tx))
        .map_err(|_| UNAVAILABLE)?;
    let Ok(tid) = rx.recv_timeout(std::time::Duration::from_secs(3)) else {
        return Err(UNAVAILABLE);
    };
    // ShellExecuteEx can return to the standard app slightly after the
    // new process starts. Do not claim keys until it accepts this child.
    let mut joined = false;
    for _ in 0..80 {
        if t.handshake(HELLO, id) {
            joined = true;
            break;
        }
        if t.status(16) != Some(1) || unsafe { WaitForSingleObject(handle.0, 25) } != WAIT_TIMEOUT {
            break;
        }
    }
    CONNECTED.store(joined, Ordering::Release);
    if joined {
        let mut missed = 0;
        while !worker.is_finished() && unsafe { WaitForSingleObject(handle.0, 300) } == WAIT_TIMEOUT
        {
            // A slow icon, accessibility provider or shell enumeration must
            // not suspend a healthy shortcut listener. The heartbeat has a
            // separate message-only destination in the verified process.
            let op = if missed != 0 {
                RESUMED
            } else if REFRESHED.swap(false, Ordering::AcqRel) {
                RENEWED
            } else {
                PULSE
            };
            match heartbeat.ask(WM_SW_ASSIST, op, id) {
                Some(answer @ (PROTOCOL | RENEW)) => {
                    if answer == RENEW {
                        REFRESH.store(true, Ordering::Release);
                    }
                    missed = 0;
                    CONNECTED.store(true, Ordering::Release);
                }
                None if missed < 2 => {
                    missed += 1;
                    CONNECTED.store(false, Ordering::Release);
                }
                _ => break,
            }
        }
    }
    CONNECTED.store(false, Ordering::Release);
    if !worker.is_finished() {
        unsafe {
            let _ = PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0));
        }
    }
    if joined {
        let _ = t.handshake(LEAVE, id);
    }
    if !joined {
        return Err(UNAVAILABLE);
    }
    worker.join().map_err(|_| UNAVAILABLE)?
}

fn execute(args: &[String]) -> Result<()> {
    if args == ["--check"] {
        let (t, _) = target(None)?;
        println!(
            "{{\"compatible\":true,\"active\":{},\"check_process_elevated\":{}}}",
            t.status(13).ok_or(UNAVAILABLE)? != 0,
            elevated()?
        );
        return Ok(());
    }
    if args.len() != 2 || args[0] != "--session" || !elevated()? {
        return Err(UNAVAILABLE);
    }
    let parent = args[1].parse::<u32>().map_err(|_| UNAVAILABLE)?;
    let (t, process) = target(Some(parent))?;
    if t.status(16) != Some(1) {
        return Err(UNAVAILABLE);
    }
    session(t, process)
}

fn main() {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    if let Err(msg) = execute(&args) {
        if args.is_empty() {
            unsafe {
                MessageBoxW(
                    HWND::default(),
                    &HSTRING::from(msg),
                    w!("MacDock · Alt+Tab"),
                    MB_ICONINFORMATION | MB_OK,
                );
            }
        } else {
            eprintln!("{msg}");
        }
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_fixed_shortcut_actions() {
        let tag = assisted_tag(10, 1);
        assert!(allowed(WM_SW_TAB, 1, tag, 10));
        assert!(!allowed(WM_SW_TAB, 1, tag, 11));
        assert!(!allowed(WM_SW_TAB, 2, tag, 10));
        assert!(!allowed(WM_CLOSE, 0, tag, 10));
        assert!(!allowed(WM_SW_CYCLE, 0, tag, 10));
        assert!(!allowed(WM_SW_QUIT, 1, tag, 10));
    }

    #[test]
    fn tap_and_release_are_one_chord_and_other_input_passes() {
        let mut state = Chord::default();
        let mut posts = Vec::new();
        let mut press = |k, wp, flag, time| {
            state.apply(
                k,
                wp,
                flag,
                time,
                || false,
                |msg, arg, tag| {
                    posts.push((msg, arg, tag));
                    true
                },
            )
        };
        for i in 0..2048 {
            let tick = i * 100;
            assert!(!press(VK_LMENU, WM_SYSKEYDOWN, false, tick));
            assert!(press(VK_TAB, WM_KEYDOWN, false, tick + 1));
            if i % 2 == 0 {
                assert!(press(VK_TAB, WM_KEYUP, false, tick + 2));
            }
            assert!(!press(VK_LMENU, WM_SYSKEYUP, false, tick + 3));
            if i % 2 != 0 {
                assert!(press(VK_TAB, WM_KEYUP, false, tick + 4));
            }
            for k in [VK_A, VK_W, VK_F4, VK_TAB] {
                assert!(!press(k, WM_KEYDOWN, false, tick + 5));
                assert!(!press(k, WM_KEYUP, false, tick + 6));
            }
        }
        assert_eq!(posts.len(), 4096);
        let mut last = 0;
        for pair in posts.chunks_exact(2) {
            assert_eq!(pair[0].0, WM_SW_TAB);
            assert_eq!(pair[1].0, WM_SW_COMMIT);
            assert_eq!(pair[0].2, pair[1].2);
            assert_ne!(last, pair[0].2);
            last = pair[1].2;
        }
    }

    #[test]
    fn no_switcher_means_no_interception() {
        let mut state = Chord::default();
        assert!(!state.apply(VK_TAB, WM_SYSKEYDOWN, true, 10, || false, |_, _, _| false));
        assert_eq!(state.tag, 0);
        assert!(!state.apply(VK_TAB, WM_KEYUP, false, 11, || false, |_, _, _| panic!()));
    }
}

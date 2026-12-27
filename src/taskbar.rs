//! Hides the Windows taskbar while the dock runs and puts it back exactly as it was (port of Taskbar.cs).

use std::cell::Cell;
use std::sync::atomic::{AtomicIsize,Ordering};
use std::path::PathBuf;

use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM};
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::Shell::{SHAppBarMessage, ABM_GETSTATE, ABM_SETSTATE, APPBARDATA};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, GetClassNameW, GetShellWindow, GetWindowThreadProcessId, IsWindowVisible, ShowWindowAsync, SW_HIDE,
    SW_SHOW,
};

pub(crate) mod guard;
static GUARDED:std::sync::atomic::AtomicBool=std::sync::atomic::AtomicBool::new(false);
pub fn set_guard(on:bool){
    GUARDED.store(on,Ordering::Release);
    if !on{guard::disarm();}
}

const ABS_AUTOHIDE: isize = 1;
// A panic can occur on any worker thread. Keep the actual original setting
// process-wide. -1 means we have not touched Explorer.
static ORIGINAL:AtomicIsize=AtomicIsize::new(-1);
fn hidden()->bool{ORIGINAL.load(Ordering::Acquire)>=0}
fn journal()->PathBuf{PathBuf::from(crate::config::dir()).join("taskbar-state.txt")}
fn saved()->Option<isize>{
    let value=std::fs::read_to_string(journal()).ok()?;
    value.trim().parse().ok().filter(|n| (0..=3).contains(n))
}
fn prior_state(current:isize,previous:Option<isize>)->isize{
    // A previous forced exit can leave auto-hide set. Conversely, if the
    // user has since turned auto-hide off, preserve that more recent choice.
    if current&ABS_AUTOHIDE!=0{previous.unwrap_or(current)&3}else{current&3}
}
#[test]
fn recovery_preserves_the_users_autohide_preference(){
    assert_eq!(prior_state(3,None),3);
    assert_eq!(prior_state(3,Some(2)),2);
    assert_eq!(prior_state(0,Some(1)),0);
    assert_eq!(prior_state(1,Some(1)),1);
    assert_eq!(prior_state(1,Some(0)),0);
}

thread_local! {
    /// the show-event hook on Explorer's process and that process id (Explorer restarts get a new one)
    static WATCH: Cell<(isize, u32)> = const { Cell::new((0, 0)) };
}

const EVENT_OBJECT_SHOW: u32 = 0x8002;
const WINEVENT_OUTOFCONTEXT: u32 = 0;

fn is_bar(h: HWND) -> bool {
    let mut buf = [0u16; 32];
    let n = unsafe { GetClassNameW(h, &mut buf) } as usize;
    let c = String::from_utf16_lossy(&buf[..n]);
    c == "Shell_TrayWnd" || c == "Shell_SecondaryTrayWnd"
}

/// Explorer shows the taskbar again on its own (leaving a fullscreen app, minimizing one, display changes):
/// hide it the moment that happens instead of waiting for the next refresh tick, so it never flashes.
unsafe extern "system" fn on_show(_: HWINEVENTHOOK, _: u32, h: HWND, obj: i32, _: i32, _: u32, _: u32) {
    if obj == 0 && !h.0.is_null() && hidden() && !notification_area::active() && is_bar(h) {
        let _ = ShowWindowAsync(h, SW_HIDE);
    }
}

fn watch(main: HWND) {
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(main, Some(&mut pid)) };
    let (hook, cur) = WATCH.get();
    if pid == 0 || (pid == cur && hook != 0) {
        return;
    }
    unwatch();
    let h = unsafe { SetWinEventHook(EVENT_OBJECT_SHOW, EVENT_OBJECT_SHOW, None, Some(on_show), pid, 0, WINEVENT_OUTOFCONTEXT) };
    WATCH.set((h.0 as isize, pid));
}

fn unwatch() {
    let (hook, _) = WATCH.get();
    if hook != 0 {
        unsafe {
            let _ = UnhookWinEvent(HWINEVENTHOOK(hook as *mut _));
        }
    }
    WATCH.set((0, 0));
}

/// Explorer's taskbar must be owned by the process owning the OS shell window; class names alone are spoofable.
fn shell_identity() -> Option<(HWND, u32)> {
    unsafe {
        let shell = GetShellWindow();
        if shell.0.is_null() {
            return None;
        }
        let mut shell_pid = 0u32;
        if GetWindowThreadProcessId(shell, Some(&mut shell_pid)) == 0 || shell_pid == 0 {
            return None;
        }
        Some((shell, shell_pid))
    }
}

fn main_bar() -> Option<(HWND, u32)> {
    let (_, shell_pid) = shell_identity()?;
    unsafe {
        let mut h = HWND::default();
        loop {
            h = FindWindowExW(HWND::default(), h, w!("Shell_TrayWnd"), None).ok()?;
            if h.0.is_null() {
                return None;
            }
            let mut pid = 0u32;
            if GetWindowThreadProcessId(h, Some(&mut pid)) != 0 && pid == shell_pid {
                return Some((h, shell_pid));
            }
        }
    }
}

/// The validated Explorer taskbar and its shell-owner PID.
pub fn explorer_taskbar() -> Option<(HWND, u32)> {
    main_bar()
}

/// The real Explorer taskbar owner, excluding our temporary notification-area host.
pub fn explorer_pid() -> Option<u32> {
    explorer_taskbar().map(|(_, pid)| pid)
}

/// SHAppBarMessage discovers its own receiver, independently of APPBARDATA.hWnd.
/// Only call it if the first tray window is Explorer's or our validated forwarding host.
pub unsafe fn appbar_message(msg: u32, data: &mut APPBARDATA) -> usize {
    let Ok(receiver) = FindWindowExW(HWND::default(), HWND::default(), w!("Shell_TrayWnd"), None) else { return 0 };
    let Some((_, pid)) = shell_identity() else { return 0 };
    let mut owner = 0;
    if GetWindowThreadProcessId(receiver, Some(&mut owner)) == 0 { return 0; }
    if owner != pid && !(owner == std::process::id() && crate::tray::owns_window(receiver)) { return 0; }
    SHAppBarMessage(msg, data)
}

fn bars() -> Vec<HWND> {
    let Some((main, shell_pid)) = explorer_taskbar() else { return Vec::new() };
    let mut v = vec![main];
    let mut h = HWND::default();
    while let Ok(n) = unsafe { FindWindowExW(HWND::default(), h, w!("Shell_SecondaryTrayWnd"), None) } {
        if n.0.is_null() {
            break;
        }
        let mut pid = 0u32;
        let tid = unsafe { GetWindowThreadProcessId(n, Some(&mut pid)) };
        if tid != 0 && pid == shell_pid {
            v.push(n);
        }
        h = n;
    }
    v
}

fn data(h: HWND, state: isize) -> APPBARDATA {
    APPBARDATA { cbSize: std::mem::size_of::<APPBARDATA>() as u32, hWnd: h, lParam: LPARAM(state), ..Default::default() }
}

pub fn hide() {
    notification_area::clear();
    let Some((main, _)) = main_bar() else { return };
    let guarded=GUARDED.load(Ordering::Acquire);
    if guarded && !guard::arm(){
        if hidden(){restore(false);}else{recover_if_needed();}
        return;
    }
    unsafe {
        let mut d = data(main, 0);
        let state = appbar_message(ABM_GETSTATE, &mut d) as isize;
        if !hidden() {
            let original=prior_state(state,saved());
            if crate::config::write_file(&journal(),original.to_string().as_bytes()).is_err() && guarded{
                guard::disarm();
                return;
            }
            ORIGINAL.store(original,Ordering::Release);
        }
        // autohide so the taskbar stops reserving space, then hide it outright. Only send the state when it
        // differs: every ABM_SETSTATE makes Explorer re-show the bar a moment later.
        if state & ABS_AUTOHIDE == 0 {
            let mut d = data(main, state | ABS_AUTOHIDE);
            appbar_message(ABM_SETSTATE, &mut d);
        }
        // async: a busy Explorer must not stall the dock's refresh, which calls this through keep_hidden
        for b in bars() {
            let _ = ShowWindowAsync(b, SW_HIDE);
        }
    }
    watch(main);
}

/// Explorer re-shows the taskbar after restarts or display changes.
pub fn keep_hidden() {
    if hidden() && !notification_area::active() && bars().into_iter().any(|b| unsafe { IsWindowVisible(b) }.as_bool()) {
        hide();
    }
}

/// `force` (the --restore escape hatch) puts the taskbar back even if this process never hid it.
pub fn restore(force: bool) {
    notification_area::clear();
    let original=ORIGINAL.swap(-1,Ordering::AcqRel);
    if original<0 && !force {
        return;
    }
    unwatch();
    let Some((main, _)) = main_bar() else { return };
    unsafe {
        let mut d = data(main,if original>=0 {original} else {saved().unwrap_or(0)});
        if appbar_message(ABM_SETSTATE, &mut d)!=0 {
            let _=std::fs::remove_file(journal());
            guard::disarm();
        }
        for b in bars() {
            let _ = ShowWindowAsync(b, SW_SHOW);
        }
    }
}

/// Run after acquiring the singleton, only when the user wants the Windows taskbar.
pub fn recover_if_needed(){
    if saved().is_some(){restore(true);}
}

// Open Explorer's real area on an explicit user request. Some portable
// applications only register once and never answer TaskbarCreated. Giving
// Explorer a turn also preserves their context menus and elevation boundary.
mod notification_area {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicU64};
    use windows::core::VARIANT;
    use windows::Win32::System::Com::*;
    use windows::Win32::System::SystemInformation::GetTickCount64;
    use windows::Win32::UI::Accessibility::*;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNOACTIVATE;

    static UNTIL:AtomicU64=AtomicU64::new(0);
    static FINDING:AtomicBool=AtomicBool::new(false);
    static GENERATION:AtomicU64=AtomicU64::new(0);
    const DURATION:u64=20_000;
    fn now()->u64{unsafe{GetTickCount64()}}
    pub(super) fn active()->bool{UNTIL.load(Ordering::Acquire)>now()}
    pub(super) fn clear(){
        GENERATION.fetch_add(1,Ordering::AcqRel);
        UNTIL.store(0,Ordering::Release);
    }
    fn fresh(requested:u64,token:u64)->bool{
        token==GENERATION.load(Ordering::Acquire) && now().saturating_sub(requested)<1200
    }

    fn valid(receiver:u32,provider:i32,control:&str)->bool{
        receiver!=0 && provider as u32==receiver && control=="SystemTray.ChevronIcon"
    }

    pub(super) fn show() {
        let Some((bar,pid))=main_bar() else{return};
        let requested=now();
        if hidden(){
            UNTIL.store(requested.saturating_add(DURATION),Ordering::Release);
            // Do not alter the user's preference or clear the recovery journal.
            unsafe{let _=ShowWindowAsync(bar,SW_SHOWNOACTIVATE);}
        }
        // No guessed command IDs, mouse motion, synthetic keystrokes or
        // reading Explorer memory. If the button is unavailable just leave
        // the taskbar accessible so the user can select an icon directly.
        if FINDING.swap(true,Ordering::AcqRel){return}
        let token=GENERATION.load(Ordering::Acquire);
        let handle=bar.0 as usize;
        if std::thread::Builder::new().name("tray-overflow".into()).spawn(move||{
            struct Done;
            impl Drop for Done{fn drop(&mut self){FINDING.store(false,Ordering::Release);}}
            let _done=Done;
            std::thread::sleep(std::time::Duration::from_millis(220));
            if !fresh(requested,token){return}
            let bar=HWND(handle as _);
            unsafe{
                if CoInitializeEx(None,COINIT_MULTITHREADED).is_err(){return}
                let _=expand(bar,pid,requested,token);
                CoUninitialize();
            }
        }).is_err(){FINDING.store(false,Ordering::Release)}
    }

    unsafe fn expand(bar:HWND,pid:u32,requested:u64,token:u64)->windows::core::Result<()>{
        if main_bar()!=Some((bar,pid)) || !IsWindowVisible(bar).as_bool(){return Ok(())}
        let ui:IUIAutomation2=CoCreateInstance(&CUIAutomation8,None,CLSCTX_INPROC_SERVER)?;
        ui.SetConnectionTimeout(250)?;
        ui.SetTransactionTimeout(350)?;
        let root=ui.ElementFromHandle(bar)?;
        let cond=ui.CreatePropertyCondition(UIA_ClassNamePropertyId,&VARIANT::from("SystemTray.ChevronIcon"))?;
        let button=root.FindFirst(TreeScope_Descendants,&cond)?;
        if !valid(pid,button.CurrentProcessId()?,&button.CurrentClassName()?.to_string()) ||
            !button.CurrentIsEnabled()?.as_bool(){return Ok(())}
        let invoke:IUIAutomationInvokePattern=button.GetCurrentPatternAs(UIA_InvokePatternId)?;
        if fresh(requested,token) && main_bar()==Some((bar,pid))
            && (!hidden() || active()) && IsWindowVisible(bar).as_bool() {
            invoke.Invoke()?;
        }
        Ok(())
    }

    #[test]
    fn native_tray_rejects_delayed_or_cancelled_requests(){
        let requested=now();
        let token=GENERATION.load(Ordering::Acquire);
        assert!(fresh(requested,token));
        assert!(!fresh(requested,token.wrapping_add(1)));
        if requested>1200{assert!(!fresh(requested-1200,token));}
    }
    #[test]
    fn native_tray_only_accepts_the_shell_chevron(){
        assert!(valid(123,123,"SystemTray.ChevronIcon"));
        assert!(!valid(0,0,"SystemTray.ChevronIcon"));
        assert!(!valid(123,124,"SystemTray.ChevronIcon"));
        assert!(!valid(123,123,"SystemTray.NotifyIconView"));
    }
}
pub fn open_native_tray(){notification_area::show()}
pub fn end_native_tray(){
    let active=notification_area::active();
    notification_area::clear(); // also cancel pending work when the system bar was already visible
    if active{keep_hidden();}
}

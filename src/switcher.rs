//! macOS-style app switcher on Alt+Tab (like Cmd+Tab): one big icon per running app in a dark frosted panel
//! centred on the screen, the selected app named under its icon. Hold Alt and press Tab / Shift+Tab or the
//! arrow keys to move, release Alt to switch; Esc cancels, Q quits the selected app, H minimizes it; the mouse
//! selects on hover and switches on click. A quick Alt+Tab tap switches to the previous app without ever
//! showing the panel.
//!
//! Alt+` (the key under Esc) brings the next window of the app in front to the front, as Cmd+` does on a Mac; Alt+Shift+`
//! goes back. The app's windows are the ones the switcher groups under one icon.
//!
//! Runs on its own thread, and the low-level keyboard hook (WH_KEYBOARD_LL) on another one that does nothing
//! else, since it must answer within Windows' timeout. The hook only swallows keys and posts messages; the
//! window's thread does the work.
//! The glass is a one-time screen capture under the panel, blurred, through gfx::liquid_glass, with a dark veil.
//! A held shortcut starts one cancellable glass job. Icons come from a loader thread, so
//! neither holds up the panel. The panel fades in and the selection glides between apps (both off with
//! Reduce motion), frames paced to the display by a thread that waits on DwmFlush.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicIsize, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use tiny_skia::{Color, FillRule, Paint, Pixmap, PixmapMut, PixmapPaint, Transform};
use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromPoint, MonitorFromRect, MonitorFromWindow, HMONITOR, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    MONITOR_DEFAULTTOPRIMARY,
};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::{IVirtualDesktopManager, VirtualDesktopManager};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::gfx::{self, Font, Surface};
use crate::shell::{self, AppWindow, Shell};

// DIPs
const ICON: f32 = 82.0;
const CELL_PAD: f32 = 12.0; // selection square around the icon
const PAD: f32 = 16.0; // panel edge to the first cell
const NAME_H: f32 = 30.0; // row under the cells for the selected app's name
const RADIUS: f32 = 26.0;
const MARGIN: f32 = 40.0; // shadow room around the panel
const SHOW_DELAY_MS: u32 = 68; // a quicker Alt+Tab tap switches without flashing the panel
const FADE_MS: f32 = 110.0; // the panel fades in
const SLIDE_MS: f32 = 78.0; // keyboard and single-cell mouse moves
#[derive(Clone, Copy)]
struct Glide {
    from: f32,
    at: Instant,
    pointer: bool,
    ms: f32,
}

impl Glide {
    fn key(from: f32, at: Instant) -> Self {
        Self { from, at, pointer: false, ms: SLIDE_MS }
    }
    fn pointer(from: f32, to: f32, cell: f32, at: Instant, turning: bool) -> Self {
        // Give adjacent icons a full glide. A long jump or quick reversal
        // must not spend the next 78 ms replaying old hover targets.
        let cells = ((to - from).abs() / cell.max(1.) - 1.).clamp(0., 4.);
        let ms = (SLIDE_MS - 5. * cells).min(if turning { 56. } else { SLIDE_MS });
        Self { from, at, pointer: true, ms }
    }
    fn progress(self, now: Instant) -> f32 {
        (now.saturating_duration_since(self.at).as_secs_f32() * 1000. / self.ms).min(1.)
    }
    fn sample(self, now: Instant, to: f32) -> f32 {
        let t = self.progress(now);
        if t >= 1. {return to;}
        // Pointer input needs a non-zero initial velocity on the very first
        // refresh, even when a new event interrupts the previous curve.
        let f = if self.pointer { 1. - (1. - t).powi(3) } else { ease_out(t) };
        self.from + (to - self.from) * f
    }
}
const GLASS_WAIT: Duration = Duration::from_millis(8); // then the panel shows on plain glass rather than wait on
const ICON_CACHE: usize = 48; // icons kept, apps no longer running included, before the cache is trimmed

const WM_MOUSELEAVE:u32=0x02A3;
const TIMER_SHOW: usize = 1;
const TIMER_PREP: usize = 3;
const HOLD_MS:u32=38;
static GLASS_BUSY: AtomicBool = AtomicBool::new(false);
static OPENINGS: AtomicU32 = AtomicU32::new(0);
static VISIBLE_PANELS: AtomicU32 = AtomicU32::new(0);
static GLASS_JOBS: AtomicU32 = AtomicU32::new(0);
const TIMER_POLL: usize = 2; // Alt released but its key-up missed (hook timed out, secure desktop): commit anyway

mod shortcuts;
mod recent;
mod redraw;
#[cfg(test)]
mod redraw_tests;
mod companion;
mod link;

pub(crate) fn companion_note(enabled: bool) -> &'static str {
    companion::note(enabled)
}
use shortcuts::*;
const WM_SW_ICON: u32 = WM_APP + 7;
const WM_SW_FRAME: u32 = WM_APP + 8;
static THIS_SCREEN: AtomicBool = AtomicBool::new(false);
pub(crate) const WM_WINDOW_SEARCH:u32=WM_APP+49;
pub(crate) const WM_STAGE_SWITCH:u32=WM_APP+50;
static DOCK_HOST:AtomicIsize=AtomicIsize::new(0);
// A second Alt release can point back to an already visible source while the
// first restore has not painted. Both picks must reach the same UI thread.
// Never send owned pointers through a window message or hold this lock across
// an activation. At most the last validated selection is pending.
struct StagePick {
    key: isize,
    pid: u32,
    at: Instant,
    siblings: Vec<(isize, u32)>,
}
static PICK: Mutex<Option<StagePick>> = Mutex::new(None);

fn route_stage(front: HWND, wins: &[HWND]) -> bool {
    let host = DOCK_HOST.load(Ordering::Acquire);
    let mut slot = PICK.lock().unwrap_or_else(|e| e.into_inner());
    *slot = None;
    if host == 0 || !crate::stage::active_on_ui_thread() {
        return false;
    }
    let pid = shell::window_pid(front);
    if pid == 0 { return false; }
    let key = front.0 as isize;
    let siblings = wins.iter().skip(1)
        .map(|&h| (h.0 as isize, shell::window_pid(h)))
        .filter(|&(_, pid)| pid != 0).collect();
    *slot = Some(StagePick { key, pid, at: Instant::now(), siblings });
    if unsafe { PostMessageW(HWND(host as *mut _), WM_STAGE_SWITCH, WPARAM(key as usize), LPARAM(pid as isize)) }.is_ok() {
        return true;
    }
    *slot = None;
    false
}

#[cfg(test)]
pub(crate) fn queue_test_selection(wins: &[HWND]) -> bool {
    route_stage(wins[0], wins)
}

pub(crate) fn take_stage(key: isize, pid: u32) -> Option<Vec<HWND>> {
    let item = {
        let mut slot = PICK.lock().unwrap_or_else(|e| e.into_inner());
        if !slot.as_ref().is_some_and(|p| p.key == key && p.pid == pid) { return None; }
        slot.take()?
    };
    let front = HWND(key as *mut _);
    if item.at.elapsed() >= Duration::from_secs(1) || pid == 0 || shell::window_pid(front) != pid {
        return None;
    }
    let mut wins = Vec::with_capacity(1 + item.siblings.len());
    wins.push(front);
    wins.extend(item.siblings.into_iter().filter_map(|(k, owner)| {
        let h = HWND(k as *mut _);
        (owner != 0 && shell::window_pid(h) == owner).then_some(h)
    }));
    Some(wins)
}

/// Preserve Hide and per-application restore semantics for windows which
/// Stage doesn't own, including when Stage was disabled after the key-up.
pub(crate) fn activate_selection(wins: &[HWND]) {
    let Some(&front) = wins.first() else { return };
    let hidden = crate::genie::take_hidden(wins);
    if let Some(&first) = hidden.first() {
        crate::genie::restore_async(first, hidden);
    } else if wins.len() > 1 && wins.iter().all(|&h| unsafe { IsIconic(h).as_bool() }) {
        crate::genie::restore_all(front, wins);
    } else {
        shell::activate(front);
    }
}
static SEARCH_HOST:AtomicIsize=AtomicIsize::new(0);
const SEARCH_BUTTON:usize=usize::MAX;
pub(crate) fn search_enabled()->bool{SEARCH_HOST.load(Ordering::Acquire)!=0}

pub(crate) fn search_host(h:HWND,on:bool) {
    DOCK_HOST.store(h.0 as isize,Ordering::Release);
    SEARCH_HOST.store(if on {h.0 as isize}else{0},Ordering::Release);
}

static PER_WINDOW: AtomicBool = AtomicBool::new(false);
static HWND_SW: AtomicIsize = AtomicIsize::new(0);
// The hook and the panel run independently. Closing a slow previous session
// must never release the shortcuts of the next one.
static SESSION: AtomicIsize = AtomicIsize::new(0);
static SEQUENCE: AtomicIsize = AtomicIsize::new(1);
static ENABLED: AtomicBool = AtomicBool::new(false);
static SPAWNED: AtomicBool = AtomicBool::new(false);
static HOOK_THREAD: AtomicU32 = AtomicU32::new(0);
const WM_SW_TOGGLE:u32=WM_APP+11;
const WM_SW_RECHECK:u32=WM_APP+12;
// Aggregate health of this switcher only. No raw key stream, titles, other
// window handles or history. Read on demand with --switcher-status.
static HOOK_READY:AtomicBool=AtomicBool::new(false);
static CLAIMS:AtomicU32=AtomicU32::new(0);
static QUICK:AtomicU32=AtomicU32::new(0);
static POST_ERRORS:AtomicU32=AtomicU32::new(0);
static LOST_RELEASES:AtomicU32=AtomicU32::new(0);
static NATIVE_SWITCH:AtomicU32=AtomicU32::new(0);
static SHELL_ALT_VIEWS: AtomicU32 = AtomicU32::new(0);

// Some Windows 11 shells never report EVENT_SYSTEM_SWITCHSTART. A matching
// foreground shell view while Alt is held is a second, approximate signal.
// Do not click it, hide it, read titles, or try to dismiss a native view.
pub fn foreground_changed(h: HWND) {
    if !ENABLED.load(Ordering::Acquire) { return; }
    recent::observe(h);
    if !down(VK_MENU.0 as i32)
        || down(VK_CONTROL.0 as i32) || down(VK_LWIN.0 as i32) || down(VK_RWIN.0 as i32) {
        return;
    }
    let mut class = [0u16; 64];
    let len = unsafe { GetClassNameW(h, &mut class) } as usize;
    if !matches!(String::from_utf16_lossy(&class[..len]).as_str(),
        "XamlExplorerHostIslandWindow" | "MultitaskingViewFrame" | "TaskSwitcherWnd") {
        return;
    }
    let shell = unsafe { GetShellWindow() };
    let pid = shell::window_pid(h);
    if pid != 0 && pid == shell::window_pid(shell) {
        SHELL_ALT_VIEWS.fetch_add(1, Ordering::Relaxed);
        recheck();
    }
}
static REPAIRS:AtomicU32=AtomicU32::new(0);
static ASSIST_PID: AtomicU32 = AtomicU32::new(0);
static ASSIST_TICK: AtomicU32 = AtomicU32::new(0);
static ASSIST_TABS: AtomicU32 = AtomicU32::new(0);

fn assist_pid() -> u32 {
    let pid = ASSIST_PID.load(Ordering::Acquire);
    if pid == 0 || !companion::accepts(pid) { return 0; }
    let seen = ASSIST_TICK.load(Ordering::Relaxed);
    let tick = unsafe { windows::Win32::System::SystemInformation::GetTickCount() };
    if tick.wrapping_sub(seen) > 2800 { 0 } else { pid }
}

fn assist_message(op: usize, requested: isize) -> usize {
    let Ok(pid) = u32::try_from(requested) else { return 0 };
    if pid == 0 { return 0; }
    let current = assist_pid();
    match op {
        HELLO if current == 0 || current == pid => (),
        // Sleep advances GetTickCount. Only the still-authorized child
        // that owns this lease may resume it after a long gap.
        PULSE if ASSIST_PID.load(Ordering::Acquire) == pid => (),
        LEAVE if ASSIST_PID.load(Ordering::Acquire) == pid => {
            companion::revoke(pid);
            ASSIST_PID.store(0, Ordering::Release);
            with(|s| if assisted_by(s.session, pid) { s.end(); });
            crate::update::notify_settings();
            recheck();
            return PROTOCOL;
        }
        _ => return 0,
    }
    if !ENABLED.load(Ordering::Acquire) || !companion::accepts(pid) { return 0; }
    let tick = unsafe { windows::Win32::System::SystemInformation::GetTickCount() };
    ASSIST_TICK.store(tick, Ordering::Relaxed);
    if op == HELLO { ASSIST_PID.store(pid, Ordering::Release); }
    PROTOCOL
}

pub(crate) fn active() -> bool {
    SESSION.load(Ordering::Acquire) != 0
}

pub fn native_switch_started(){
    if !ENABLED.load(Ordering::Acquire){return;}
    NATIVE_SWITCH.fetch_add(1,Ordering::Relaxed);
    recheck();
}

pub fn recheck() {
    link::request_check();
    let id=HOOK_THREAD.load(Ordering::Acquire);
    if id!=0 {unsafe {let _=PostThreadMessageW(id,WM_SW_RECHECK,WPARAM(0),LPARAM(0));}}
}
fn health(which:usize)->usize {
    let load=|v:&AtomicU32|v.load(Ordering::Relaxed)as usize;
    match which{
        0=>0x5357,1=>ENABLED.load(Ordering::Acquire) as usize,2=>HOOK_READY.load(Ordering::Acquire)as usize,
        3=>load(&CLAIMS),4=>load(&OPENINGS),5=>load(&VISIBLE_PANELS),6=>load(&QUICK),7=>load(&GLASS_JOBS),
        8=>load(&POST_ERRORS),9=>load(&LOST_RELEASES),10=>load(&NATIVE_SWITCH),11=>load(&REPAIRS),
        12 => PROTOCOL, 13 => assist_pid() as usize, 14 => load(&ASSIST_TABS), 15 => load(&SHELL_ALT_VIEWS),
        16 => companion::wants() as usize, 17 => companion::starting() as usize,
        18 => link::port(), 19 => link::renewals(), 20 => link::recoveries(),
        _=>0,
    }
}
pub fn status()->bool{
    let read=||unsafe{
        let h=FindWindowW(w!("MacDockSwitcher"),w!("MacDock Switcher")).ok()?;
        let mut data=[0usize;21];
        for (n,slot) in data.iter_mut().enumerate(){
            if SendMessageTimeoutW(h,WM_SW_HEALTH,WPARAM(n),LPARAM(0),SMTO_ABORTIFHUNG|SMTO_ERRORONEXIT,600,Some(slot)).0==0{return None;}
        }
        (data[0]==0x5357).then_some(data)
    };
    let Some(d)=read()else{println!("{{\"available\":false}}");return false;};
    println!("{}",serde_json::json!({"available":true,"enabled":d[1]!=0,"hook_installed":d[2]!=0,
        "handled_tab":d[3],"sessions":d[4],"visible":d[5],"quick_switches":d[6],"glass_jobs":d[7],
        "delivery_errors":d[8],"release_recoveries":d[9],"system_switch_events":d[10],"rechecks":d[11],
        "assist_rechecks":d[19], "assist_resumed":d[20],
        "assist_requested":d[16] != 0, "assist_starting":d[17] != 0,
        "assisted":d[13] != 0, "assisted_tab":d[14], "shell_alt_views": d[15]}));
    true
}

#[derive(Debug, Eq, PartialEq)]
enum ReleaseCheck { Wait, Commit, Cancel }

fn release_check(tag: isize, current: isize, owner: u32, held: impl FnOnce() -> bool) -> ReleaseCheck {
    if tag == 0 || tag != current { return ReleaseCheck::Wait; }
    if tag < 0 {
        // The ordinary process can see "not held" while the foreground app
        // is elevated. Only the handler which received the chord can poll
        // its Alt state. A lost companion cancels instead of changing focus.
        return if assisted_by(tag, owner) { ReleaseCheck::Wait } else { ReleaseCheck::Cancel };
    }
    if held() { ReleaseCheck::Wait } else { ReleaseCheck::Commit }
}

#[test]
fn only_the_owner_can_infer_an_alt_release() {
    let tag = assisted_tag(95, 7);
    for _ in 0..500 {
        assert_eq!(release_check(tag, tag, 95, || panic!("wrong integrity level")), ReleaseCheck::Wait);
    }
    assert_eq!(release_check(tag, tag, 0, || false), ReleaseCheck::Cancel);
    assert_eq!(release_check(tag, tag, 94, || true), ReleaseCheck::Cancel);
    assert_eq!(release_check(tag, 19, 95, || false), ReleaseCheck::Wait);
    assert_eq!(release_check(12, 12, 0, || false), ReleaseCheck::Commit);
    assert_eq!(release_check(12, 12, 0, || true), ReleaseCheck::Wait);
}

fn release_session(active:&AtomicIsize, token:isize) {
    if token!=0 {
        let _=active.compare_exchange(token,0,Ordering::AcqRel,Ordering::Relaxed);
    }
}
static BACKTICK: AtomicBool = AtomicBool::new(true); // Alt+` cycles the app's windows (the AltBacktick setting)
static ANIMATING: AtomicBool = AtomicBool::new(false); // the pacer thread posts WM_SW_FRAME each frame
static FRAME_QUEUED: AtomicBool = AtomicBool::new(false); // one WM_SW_FRAME at a time in the queue
static LOADED: Mutex<Vec<(String, u32, Option<Pixmap>)>> = Mutex::new(Vec::new()); // (key, px, icon) from the loader

struct App {
    key: String,
    name: String,
    pids: Vec<u32>, // captured with the window list, never refreshed to authorize a close
    wins: Vec<HWND>, // front first
    icon: String, // the Icon drawn: the app's, shared by all its windows when listed per window
}

impl App {
    fn valid_windows(&self)->Vec<HWND>{
        self.wins.iter().copied().zip(&self.pids)
            .filter_map(|(h,&pid)|(pid!=0 && shell::window_pid(h)==pid).then_some(h)).collect()
    }
}

/// An app's name and icon, kept across Alt+Tabs.
struct Icon {
    name: String,
    src: String,         // what the icon is loaded from: shell:AppsFolder\aumid or the exe
    exe: Option<String>, // tried when `src` gives nothing
    pm: Option<Pixmap>,
    px: u32,    // the size `pm` was made at, 0 before the first load came back
    asked: u32, // the size last asked of the loader
}

struct IconJob {
    key: String,
    src: String,
    exe: Option<String>,
    px: u32,
}

struct Switcher {
    session:isize,
    // Send after releasing STATE. MessageBox may dispatch a new WM_SW_TAB.
    pending_close: Option<crate::close::Request>,
    hwnd: HWND,
    shell: Shell,
    icons: HashMap<String, Icon>,
    icon_px: u32,
    loader: Option<mpsc::Sender<IconJob>>,
    apps: Vec<App>,
    sel: usize,
    search: bool,
    pressed: Option<(u32,usize,bool)>,
    shown: bool,
    s: f32,
    pos: (i32, i32),
    size: (u32, u32),
    cell: f32, // device px
    glass: Option<Pixmap>,
    glass_job: Option<GlassJob>, // held Alt+Tab only
    surface: Option<Surface>,
    labels: std::collections::VecDeque<(usize, u32, Option<Pixmap>)>,
    frame: Option<redraw::Frame>,
    pointer: Option<(i32,i32)>,
    shown_at: Option<Instant>,                    // fading in since
    slide: Option<Glide>,                // the selection gliding from this x since
    vdm: Option<IVirtualDesktopManager>, // None if COM has no virtual desktops: every window is taken as on this one
    mon: isize, // HMONITOR the switcher opens on, picked per Alt+Tab
    this_screen: bool, // list only the windows on `mon`
    per_window: bool, // one entry per window instead of one per app
    vis: usize, // cells on the panel
    first: usize, // index of the first cell on the panel: the others scroll
}

/// Whether a window is listed: on the current virtual desktop, and on the switcher's monitor when only
/// this screen is wanted. Windows on other screens are left where they are; they are just not listed.
fn listed(on_desktop: bool, mon: isize, this_screen: bool, want: isize) -> bool {
    on_desktop && (!this_screen || mon == want)
}

/// The monitor the switcher opens on: the foreground window's, else the cursor's. The desktop and the taskbars
/// count as no window: the desktop spans every screen, so it would always pick the primary one even after a
/// click on the second screen's empty desktop.
fn target_monitor() -> isize {
    unsafe {
        let fg = GetForegroundWindow();
        if !fg.0.is_null() && !is_shell(fg) {
            return MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST).0 as isize;
        }
        let mut p = POINT::default();
        let _ = GetCursorPos(&mut p);
        MonitorFromPoint(p, MONITOR_DEFAULTTOPRIMARY).0 as isize
    }
}

fn is_shell(h: HWND) -> bool {
    let mut cls = [0u16; 64];
    let n = unsafe { GetClassNameW(h, &mut cls) } as usize;
    matches!(String::from_utf16_lossy(&cls[..n]).as_str(), "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd")
}

fn monitor_of(h: HWND) -> isize {
    unsafe {
        if IsIconic(h).as_bool() {
            // a minimized window's own rect sits at -32000: use the place it restores to
            let mut wp = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
            if GetWindowPlacement(h, &mut wp).is_ok() {
                return MonitorFromRect(&wp.rcNormalPosition, MONITOR_DEFAULTTONEAREST).0 as isize;
            }
        }
        MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST).0 as isize
    }
}

fn paint(rgb: (u8, u8, u8), a: u8) -> Paint<'static> {
    let mut p = Paint::default();
    p.set_color(Color::from_rgba8(rgb.2, rgb.1, rgb.0, a)); // BGRA surfaces
    p.anti_alias = true;
    p
}

/// The selected app's name for a panel this wide: at most 39 characters, then cut with an ellipsis
/// until it fits `room` px. A name wider than the panel has nowhere to go, so it is shortened instead.
fn fit_name(name: &str, font: Font, room: f32) -> (String, Option<Pixmap>) {
    let keep: Vec<char> = name.chars().take(40).collect();
    let render=|n:usize|{
        let mut text:String=keep[..n].iter().collect();
        if n<keep.len(){text.push('…');}
        let pm=gfx::text_ex(&text,font,(255,255,255));
        (text,pm)
    };
    let mut hi=keep.len().min(39);
    let full=render(hi);
    if hi<=1 || full.1.as_ref().is_none_or(|p|p.width() as f32<=room){return full;}
    let mut lo=1;
    let mut best=render(lo);
    while lo+1<hi{
        let mid=(lo+hi)/2;
        let next=render(mid);
        if next.1.as_ref().is_some_and(|p|p.width() as f32<=room){lo=mid;best=next;}
        else{hi=mid;}
    }
    best
}

/// The x of the selected app's name: centred under its icon, kept `12 * s` inside the panel edges.
/// `.max(left)` on the right edge keeps a name as wide as the panel from clamping with min > max.
fn name_x(centre: f32, tw: f32, px: f32, pw: f32, s: f32) -> f32 {
    let left = px + 12.0 * s;
    (centre - tw / 2.0).clamp(left, (px + pw - 12.0 * s - tw).max(left))
}

fn app_key(w: &AppWindow) -> String {
    match (&w.aumid, &w.exe) {
        (Some(a), _) => format!("aumid:{}", a.to_lowercase()),
        (None, Some(e)) => format!("exe:{}", e.to_lowercase()),
        _ => format!("hwnd:{}", w.hwnd.0 as isize),
    }
}

fn ease_out(t: f32) -> f32 {
    gfx::reveal(t)
}

/// Shadow + frosted dark glass for a panel at `pos`, `size` (`panel` inside it): what is on screen there
/// now, blurred hard, or plain dark glass without `capture` (or when the capture fails). Runs on its own
/// thread once the chord outlasts the quick-tap interval.
fn render_glass(pos: (i32, i32), size: (u32, u32), s: f32, panel: (f32, f32, f32, f32), capture: bool, live: impl Fn()->bool) -> Option<Pixmap> {
    if !live(){return None;}
    let (w, h) = size;
    let mut pm = match capture.then(|| gfx::capture_screen(pos.0, pos.1, w, h)).flatten() {
        Some(mut p) => {
            if !live(){return None;}
            gfx::blur(&mut p, 30.0 * s);
            p
        }
        None => {
            if !live(){return None;}
            let mut p = Pixmap::new(w, h)?;
            p.fill(Color::from_rgba8(0x30, 0x30, 0x30, 0xFF));
            p
        }
    };
    if !live(){return None;}
    let (x, y, pw, ph) = panel;
    let r = RADIUS * s;
    let (g,gx,gy)=gfx::panel_glass(&pm,x,y,pw,ph,r,12.*s)?;
    if !live(){return None;}
    // The lens has sampled everything it needs. Reuse the source for the
    // finished panel, including the transparent margin around the shadow.
    pm.data_mut().fill(0);
    if let Some(path) = gfx::rrect(x, y + 6.0 * s, pw, ph, r) {
        if let Some((sh, ox, oy)) = gfx::shadow(&path, 18.0 * s, (0, 0, 0, 0x60)) {
            if !live(){return None;}
            pm.draw_pixmap(ox as i32, oy as i32, sh.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
        }
    }
    if !live(){return None;}
    pm.draw_pixmap(gx,gy,g.as_ref(),&PixmapPaint::default(),Transform::identity(),None);
    drop(g);
    gfx::panel_sheen(&mut pm.as_mut(),x,y,pw,ph,r);
    gfx::dock_edge(&mut pm.as_mut(),Transform::identity(),(x,y,pw,ph),r,1.);
    Some(pm)
}

/// The thread that loads icons, so a new app (or a new icon size) never holds up Alt+Tab: a shell icon can
/// take tens of ms, and one of an exe on a drive that went away much longer. Results go to LOADED.
fn icon_loader() -> mpsc::Sender<IconJob> {
    let (tx, rx) = mpsc::channel::<IconJob>();
    std::thread::spawn(move || unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        while let Ok(j) = rx.recv() {
            let pm = shell::icon(&j.src, j.px).or_else(|| j.exe.as_deref().and_then(|e| shell::icon(e, j.px)))
                .map(|p| crate::tile::native(p, j.px));
            let mut loaded=LOADED.lock().unwrap_or_else(|e|e.into_inner());
            let notify=loaded.is_empty();
            loaded.push((j.key,j.px,pm));
            drop(loaded);
            if notify{post(WM_SW_ICON,0);}
        }
    });
    tx
}

/// The animation clock: while ANIMATING, a thread that waits for each display frame (DwmFlush) and posts
/// WM_SW_FRAME, one at a time. The switcher thread itself never blocks on the display, so keys, the mouse
/// and its timers are seen between frames.
fn pacer() -> &'static std::thread::Thread {
    static PACER: OnceLock<std::thread::Thread> = OnceLock::new();
    PACER.get_or_init(|| {
        std::thread::spawn(|| loop {
            while !ANIMATING.load(Ordering::Relaxed) {
                std::thread::park();
            }
            if unsafe { DwmFlush() }.is_err() {
                std::thread::sleep(Duration::from_millis(8));
            }
            if ANIMATING.load(Ordering::Relaxed) && !FRAME_QUEUED.swap(true, Ordering::Relaxed) {
                // a frame that could not be posted must not leave the flag set: later fades would stall
                if unsafe { PostMessageW(Switcher::hwnd(), WM_SW_FRAME, WPARAM(0), LPARAM(0)) }.is_err() {
                    FRAME_QUEUED.store(false, Ordering::Relaxed);
                }
            }
        })
        .thread()
        .clone()
    })
}

fn prepare_allowed(tag:isize,current:isize,shown:bool,apps:usize)->bool{
    tag!=0 && tag==current && !shown && apps>0
}
struct GlassPermit<'a>(&'a AtomicBool);
impl<'a> GlassPermit<'a>{
    fn take(flag:&'a AtomicBool)->Option<Self>{
        flag.compare_exchange(false,true,Ordering::AcqRel,Ordering::Acquire).ok().map(|_|Self(flag))
    }
}
impl Drop for GlassPermit<'_>{fn drop(&mut self){self.0.store(false,Ordering::Release)}}

// A timeout can retire a job while Alt is still held. The session alone
// cannot tell a slow capture that the fallback already owns this panel.
struct GlassJob {
    cancelled: Arc<AtomicBool>,
    result: mpsc::Receiver<Option<Pixmap>>,
}

impl GlassJob {
    fn spawn(render: impl FnOnce(&AtomicBool) -> Option<Pixmap> + Send + 'static) -> Option<Self> {
        let cancelled = Arc::new(AtomicBool::new(false));
        let worker = Arc::clone(&cancelled);
        let (tx, result) = mpsc::sync_channel(1);
        std::thread::Builder::new().name("switcher-glass".into()).spawn(move || {
            let image = render(&worker);
            if !worker.load(Ordering::Acquire) {
                let _ = tx.try_send(image);
            }
        }).ok()?;
        Some(Self { cancelled, result })
    }

    fn finish(self, wait: Duration) -> Option<Pixmap> {
        self.result.recv_timeout(wait).ok().flatten()
    }
}

impl Drop for GlassJob {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
    }
}

#[test]
fn glass_timeout_and_drop_stop_late_work_without_waiting() {
    // Simulate a blocked compositor call. Dropping the receiver must cancel
    // work even though the worker and UI still see the same Alt+Tab session.
    let limit = Duration::from_secs(5);
    for timeout in [true, false] {
        let (started, ready) = mpsc::channel();
        let (resume, blocked) = mpsc::channel();
        let (finished, result) = mpsc::channel();
        let job = GlassJob::spawn(move |cancelled| {
            started.send(()).unwrap();
            blocked.recv_timeout(limit).unwrap();
            let live = || !cancelled.load(Ordering::Acquire);
            let image = render_glass((0,0), (256,160), 1., (40.,40.,176.,80.), false, live);
            finished.send((live(), image.is_some())).unwrap();
            image
        }).unwrap();
        ready.recv_timeout(limit).unwrap();
        if timeout {
            assert!(job.finish(Duration::ZERO).is_none());
        } else {
            drop(job);
        }
        resume.send(()).unwrap();
        assert_eq!(result.recv_timeout(limit).unwrap(), (false, false));
    }
}

#[test]
fn glass_reusing_pixels_matches_separate_output() {
    // A fixed synthetic backdrop exercises the same lens and shadow without
    // ever obtaining a DC or capturing a desktop.
    let (w,h) = (497, 243);
    let (x,y,pw,ph) = (50., 50., 397., 143.);
    let s = 1.25;
    let r = RADIUS*s;
    let mut under = Pixmap::new(w,h).unwrap();
    under.fill(Color::from_rgba8(48,48,48,255));
    let mut reference = Pixmap::new(w,h).unwrap();
    let path = gfx::rrect(x, y + 6.*s, pw, ph, r).unwrap();
    let (shadow, ox, oy) = gfx::shadow(&path, 18.*s, (0,0,0,96)).unwrap();
    let (g,gx,gy) = gfx::panel_glass(&under,x,y,pw,ph,r,12.*s).unwrap();
    reference.draw_pixmap(ox as i32, oy as i32, shadow.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
    reference.draw_pixmap(gx,gy,g.as_ref(),&PixmapPaint::default(),Transform::identity(),None);
    gfx::panel_sheen(&mut reference.as_mut(),x,y,pw,ph,r);
    gfx::dock_edge(&mut reference.as_mut(),Transform::identity(),(x,y,pw,ph),r,1.);
    let job = GlassJob::spawn(move |cancelled| {
        render_glass((0,0), (w,h), s, (x,y,pw,ph), false, || !cancelled.load(Ordering::Acquire))
    }).unwrap();
    let actual = job.finish(Duration::from_secs(5)).unwrap();
    assert!(actual.data() == reference.data());
}

#[test]
fn rapid_releases_skip_preparation_and_glass_has_one_owner(){
    for i in 1..=2048 {
        assert!(!prepare_allowed(i,0,false,20));
        assert!(!prepare_allowed(i,i+1,false,20));
        assert!(!prepare_allowed(i,i,true,20));
        assert!(!prepare_allowed(i,i,false,0));
        assert!(prepare_allowed(i,i,false,20));
    }
    let busy=AtomicBool::new(false);
    let a=GlassPermit::take(&busy).unwrap();
    assert!(GlassPermit::take(&busy).is_none());
    drop(a);
    assert!(GlassPermit::take(&busy).is_some());
    assert!(render_glass((0,0),(u32::MAX, u32::MAX),1.,(0.,0.,0.,0.),true,||false).is_none());
}

impl Switcher {
    fn hwnd() -> HWND {
        HWND(HWND_SW.load(Ordering::Relaxed) as *mut _)
    }

    /// Whether the window belongs in this switcher. A COM error keeps the window: better one extra than none.
    fn lists(&self, h: HWND) -> bool {
        let on_desktop = match &self.vdm {
            Some(v) => unsafe { v.IsWindowOnCurrentVirtualDesktop(h) }.map_or(true, |b| b.as_bool()),
            None => true,
        };
        listed(on_desktop, monitor_of(h), self.this_screen, self.mon)
    }

    /// Snapshot once per chord. Background changes never move the selection while Alt is held.
    /// [`want_icons`](Self::want_icons) asks the loader thread, so a new app never holds up Alt+Tab.
    fn collect(&mut self) -> bool {
        let mut wins: Vec<AppWindow> = self.shell.app_windows().into_iter().filter(|w| self.lists(w.hwnd)).collect();
        let active = recent::arrange(&mut wins);
        self.group(&wins);
        active
    }

    fn group(&mut self, wins: &[AppWindow]) {
        let mut apps: Vec<App> = Vec::with_capacity(wins.len());
        let mut profiled = Vec::new();
        for w in wins {
            let key = app_key(w);
            // Respect the explicit profile used by Dock grouping. Reuse one
            // app icon, but never let Q include another profile's windows.
            let separate = if self.per_window { Some(format!("win:{}", w.hwnd.0 as isize)) }
                else { w.profile_directory.as_ref().map(|profile| format!("{key}#profile:{}", profile.to_lowercase())) };
            if !self.per_window {
                let group = separate.as_deref().unwrap_or(&key);
                if let Some(a) = apps.iter_mut().find(|a| a.key == group) {
                    a.wins.push(w.hwnd);
                    a.pids.push(w.pid);
                    continue;
                }
            }
            let ic = self.icons.entry(key.clone()).or_insert_with(|| {
                let mut name = shell::friendly_name(w.exe.as_deref(), w.aumid.as_deref(), &w.title);
                if name.eq_ignore_ascii_case("explorer") {
                    name = crate::i18n::t("File Explorer").into();
                } else if name.chars().next().is_some_and(|c| c.is_lowercase()) {
                    let mut c = name.chars();
                    name = c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default(); // exe stem "code" -> "Code"
                }
                let src = match (&w.aumid, &w.exe) {
                    (Some(a), _) => format!("shell:AppsFolder\\{a}"),
                    (None, Some(e)) => e.clone(),
                    _ => String::new(),
                };
                Icon { name, src, exe: w.exe.clone(), pm: None, px: 0, asked: 0 }
            });
            let name = if self.per_window && !w.title.trim().is_empty() {
                w.title.trim().to_string()
            } else { ic.name.clone() };
            if !self.per_window {
                if let Some(profile) = &w.profile_directory {
                    profiled.push((apps.len(), profile.as_str()));
                }
            }
            apps.push(App { pids: vec![w.pid], key: separate.unwrap_or_else(|| key.clone()), name, icon: key, wins: vec![w.hwnd] });
        }
        // Show the profile only to disambiguate two concurrent entries.
        for (index, profile) in profiled {
            if apps.iter().enumerate().any(|(i, a)| i != index && a.icon == apps[index].icon) {
                apps[index].name.push_str(" · ");
                apps[index].name.push_str(profile);
            }
        }
        if self.icons.len() > ICON_CACHE {
            self.icons.retain(|k, _| apps.iter().any(|a| &a.icon == k));
        }
        self.apps = apps;
    }

    /// Ask the loader thread for each listed app's icon not made at the current size yet. Until it comes
    /// back, an icon of another size is drawn scaled, and an app with none gets a faint tile.
    fn want_icons(&mut self) {
        let px = self.icon_px;
        if px == 0 {
            return;
        }
        let tx = self.loader.get_or_insert_with(icon_loader);
        // Scrollable lists can contain hundreds of windows. Keep one cell of
        // look-ahead on both sides instead of decoding every offscreen icon.
        let first = self.first.saturating_sub(1);
        let end = (self.first + self.vis + 1).min(self.apps.len());
        for a in &self.apps[first..end] {
            let Some(ic) = self.icons.get_mut(&a.icon) else { continue };
            if ic.px != px && ic.asked != px {
                ic.asked = px;
                let _ = tx.send(IconJob { key: a.icon.clone(), src: ic.src.clone(), exe: ic.exe.clone(), px });
            }
        }
    }

    /// Take the icons the loader made; redraw if one of them is on the panel.
    fn icons_in(&mut self) {
        let got = std::mem::take(&mut *LOADED.lock().unwrap_or_else(|e| e.into_inner()));
        let mut seen = false;
        for (key, px, pm) in got {
            let Some(ic) = self.icons.get_mut(&key) else { continue };
            if pm.is_some() {ic.pm=pm;}
            else if ic.pm.is_none(){ic.pm=gfx::monogram(&ic.name,px);}
            ic.px = px; // a failed load is not asked again at this size; an older icon stays
            seen |= self.apps.iter().skip(self.first).take(self.vis).any(|a| a.icon == key);
        }
        if seen && self.shown {
            self.frame=None;
            self.render();
        }
    }

    /// Size and centre the panel on the switcher's monitor.
    fn place(&mut self) {
        unsafe {
            let mon = HMONITOR(self.mon as *mut _);
            let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
            let _ = GetMonitorInfoW(mon, &mut mi);
            let (mut dx, mut dy) = (96u32, 96u32);
            let _ = GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
            let s = dx as f32 / 96.0;
            let r = mi.rcMonitor;
            let (mw, mh) = ((r.right - r.left) as f32, (r.bottom - r.top) as f32);
            let max_w = mw - 2.0 * (MARGIN + 40.0) * s;
            // a long list does not run off the screen: as many cells as fit are shown, the rest scroll into view
            let fit = ((max_w - 2.0 * PAD * s) / (40.0 * s)).floor().max(1.0);
            let n = (self.apps.len().max(1) as f32).min(fit);
            self.vis = n as usize;
            let mut cell = (ICON + 2.0 * CELL_PAD) * s;
            if 2.0 * PAD * s + n * cell > max_w {
                cell = ((max_w - 2.0 * PAD * s) / n).max(40.0 * s); // many apps: smaller icons, like macOS
            }
            let icon_px = (cell - 2.0 * CELL_PAD * s * (cell / ((ICON + 2.0 * CELL_PAD) * s))).round().max(24.0) as u32;
            self.icon_px = icon_px; // icons of the old size are drawn scaled until the new ones come
            self.s = s;
            self.cell = cell;
            let pw = 2.0 * PAD * s + n * cell;
            let ph = PAD * s + cell + NAME_H * s + PAD * s * 0.5;
            self.size = ((pw + 2.0 * MARGIN * s).ceil() as u32, (ph + 2.0 * MARGIN * s).ceil() as u32);
            self.pos = (
                r.left + ((mw - self.size.0 as f32) / 2.0).round() as i32,
                r.top + ((mh - self.size.1 as f32) / 2.0).round() as i32,
            );
        }
    }

    fn panel(&self) -> (f32, f32, f32, f32) {
        let m = MARGIN * self.s;
        (m, m, self.size.0 as f32 - 2.0 * m, self.size.1 as f32 - 2.0 * m)
    }

    fn cell_origin(&self, i: usize) -> (f32, f32) {
        let (px, py, _, _) = self.panel();
        (px + PAD * self.s + (i as f32 - self.first as f32) * self.cell, py + PAD * self.s)
    }

    fn cell_at(&self, x: f32, y: f32) -> Option<usize> {
        (self.first..(self.first + self.vis).min(self.apps.len())).find(|&i| {
            let (cx, cy) = self.cell_origin(i);
            x >= cx && x < cx + self.cell && y >= cy && y < cy + self.cell
        })
    }

    fn search_center(&self)->(f32,f32) {
        let (x,y,w,_)=self.panel();
        (x+w-20.*self.s,y+PAD*self.s+self.cell+NAME_H*self.s*0.5)
    }

    fn search_at(&self,x:f32,y:f32)->bool{
        let (u,v)=self.search_center();
        self.search && (x-u).hypot(y-v)<=13.*self.s
    }

    fn close_circle(&self, i: usize) -> (f32, f32, f32) {
        let (x,y) = self.cell_origin(i);
        let r = (self.cell * 0.107).clamp(7.5*self.s, 10.*self.s);
        (x+self.cell-r-3.*self.s, y+r+3.*self.s, r)
    }

    fn close_at(&self, x:f32, y:f32) -> Option<usize> {
        let i = self.cell_at(x, y)?;
        let (u, v, r) = self.close_circle(i);
        ((x-u).hypot(y-v) <= r+2.5*self.s).then_some(i)
    }

    /// The selection square's x: gliding from where it was towards the selected cell.
    fn highlight_x(&self, now: Instant) -> f32 {
        let to = self.cell_origin(self.sel).0;
        self.slide.map_or(to, |g|g.sample(now,to))
    }

    fn alpha(&self, now: Instant) -> u8 {
        match self.shown_at {
            Some(at) => {
                let t = (now - at).as_secs_f32() * 1000.0 / FADE_MS;
                if t >= 1.0 { 255 } else { (255.0 * (0.25 + 0.75 * ease_out(t))).round() as u8 }
            }
            None => 255,
        }
    }

    fn animating(&self, now: Instant) -> bool {
        let busy = |at: Instant, ms: f32| (now - at).as_secs_f32() * 1000.0 < ms;
        self.shown_at.is_some_and(|at| busy(at, FADE_MS)) || self.slide.is_some_and(|g|g.progress(now) < 1.)
    }

    /// The selected app's name, made once per selection (and panel width) rather than every frame. With one
    /// app the panel is barely wider than its icon, so a long name is cut to fit first: the room to place it
    /// in must come out positive, and one that is not is a panic (`min > max`, 25 Nov 2026).
    fn ensure_label(&mut self) {
        let Some(a) = self.apps.get(self.sel) else {
            self.labels.clear();
            return;
        };
        if let Some(i) = self.labels.iter().position(|(k,w,_)| *k==self.sel && *w==self.size.0) {
            if i!=0 { self.labels.swap(0,i); }
            return;
        }
        let (_, _, pw, _) = self.panel();
        let font = Font { face: gfx::ui_face(), px: (14.0 * self.s).round() as i32, weight: 600 };
        let name = if a.wins.len() > 1 { format!("{}  ·  {}", a.name, a.wins.len()) } else { a.name.clone() };
        let reserved=if self.search {52.}else{24.};
        let (_, t) = fit_name(&name, font, (pw - reserved * self.s).max(1.0));
        // Keep a short, bounded history for quick back-and-forth sweeps. All
        // titles and pixels are released together at the end of this chord.
        self.labels.push_front((self.sel, self.size.0, t));
        let mut bytes=0;
        let n=self.labels.iter().take(24).take_while(|(_,_,p)|{
            bytes+=p.as_ref().map_or(0,|p|p.data().len());
            bytes<=768*1024
        }).count();
        self.labels.truncate(n.max(1));
    }

    /// Everything over the glass: the selection square, the icons, the selected app's name under the square.
    fn draw(&self, pm: &mut PixmapMut, now: Instant, damage:&redraw::Damage) {
        let s = self.s;
        let cell = self.cell;
        let inset = cell * CELL_PAD / (ICON + 2.0 * CELL_PAD);
        let target = cell - 2.0 * inset;
        let sx = self.highlight_x(now);
        let (tx, sy) = self.cell_origin(self.sel);
        // A soft pool of light marks the actual target on the input frame.
        // It merges continuously into the travelling glass, including when
        // the pointer reverses direction in the middle of a glide.
        let lead = if self.slide.is_some_and(|g|g.pointer) {
            ((tx - sx).abs()/cell.max(1.)).min(1.)
        } else { 0. };
        if lead > 0.01 {
            if let Some(p) = gfx::rrect(tx+2.*s,sy+2.*s,cell-4.*s,cell-4.*s,20.*cell/(ICON+2.*CELL_PAD)) {
                pm.fill_path(&p, &paint((214,236,255),(30.*lead).round() as u8),
                    FillRule::Winding, Transform::identity(), None);
            }
        }
        if let Some(p) = gfx::rrect(sx + 2.0 * s, sy + 2.0 * s, cell - 4.0 * s, cell - 4.0 * s, 20.0 * s * cell / ((ICON + 2.0 * CELL_PAD) * s)) {
            pm.fill_path(&p, &paint((222,238,255), 0x45), FillRule::Winding, Transform::identity(), None);
            pm.stroke_path(&p,&paint((255,255,255),105),&tiny_skia::Stroke{width:s,..Default::default()},Transform::identity(),None);
        }
        for (i, a) in self.apps.iter().enumerate().skip(self.first).take(self.vis) {
            let (cx, cy) = self.cell_origin(i);
            if !damage.cell(i,cx,cell){continue;}
            match self.icons.get(&a.icon).and_then(|ic| ic.pm.as_ref()) {
                Some(ic) => {
                    let proximity=(1.-((cx-sx)/cell).abs()).max(0.) + if i==self.sel {0.39*lead} else {0.};
                    let k = target*(0.94+0.12*proximity) / ic.width().max(ic.height()) as f32;
                    let (iw, ih) = (ic.width() as f32 * k, ic.height() as f32 * k);
                    let (x, y) = (cx + (cell - iw) / 2.0, cy + (cell - ih) / 2.0);
                    if (k - 1.0).abs() < 0.02 {
                        // made at this size: pixel for pixel, sharper and cheaper than a resample
                        pm.draw_pixmap(x.round() as i32, y.round() as i32, ic.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
                    } else {
                        let t = Transform::from_row(k, 0.0, 0.0, k, x, y);
                        let paint = PixmapPaint { quality: tiny_skia::FilterQuality::Bicubic, ..Default::default() };
                        pm.draw_pixmap(0, 0, ic.as_ref(), &paint, t, None);
                    }
                }
                None => {
                    // still loading, or the app has no icon: a faint tile keeps its place
                    if let Some(p) = gfx::rrect(cx + inset, cy + inset, target, target, target * 0.225) {
                        pm.fill_path(&p, &paint((255, 255, 255), 0x18), FillRule::Winding, Transform::identity(), None);
                    }
                }
            }
            let (x,y,r) = self.close_circle(i);
            if let Some(p) = tiny_skia::PathBuilder::from_circle(x, y, r) {
                let selected = i == self.sel;
                let bg = if selected { (238,69,76) } else { (35,40,50) };
                let stroke = tiny_skia::Stroke{ width: 1.45*s, line_cap:tiny_skia::LineCap::Round, ..Default::default() };
                pm.fill_path(&p, &paint(bg, if selected {250} else {212}), FillRule::Winding, Transform::identity(), None);
                pm.stroke_path(&p, &paint((255,255,255), 85), &tiny_skia::Stroke{width:s*0.8,..Default::default()}, Transform::identity(), None);
                let mut cross = tiny_skia::PathBuilder::new();
                let d = r * 0.33;
                for a in [-d, d] { cross.move_to(x-d,y+a); cross.line_to(x+d,y-a); }
                if let Some(path) = cross.finish() {
                    pm.stroke_path(&path, &paint((255,255,255), 255), &stroke, Transform::identity(), None);
                }
            }
        }
        if self.search && damage.full(){
            let (x,y)=self.search_center();
            if let Some(bg)=tiny_skia::PathBuilder::from_circle(x,y,12.*s) {
                pm.fill_path(&bg,&paint((255,255,255),38),FillRule::Winding,Transform::identity(),None);
            }
            let stroke=tiny_skia::Stroke{width:1.7*s,..Default::default()};
            if let Some(ring)=tiny_skia::PathBuilder::from_circle(x-s,y-s,5.*s) {
                pm.stroke_path(&ring,&paint((255,255,255),235),&stroke,Transform::identity(),None);
            }
            let mut handle=tiny_skia::PathBuilder::new();
            handle.move_to(x+2.5*s,y+2.5*s);
            handle.line_to(x+6.*s,y+6.*s);
            if let Some(p)=handle.finish(){
                pm.stroke_path(&p,&paint((255,255,255),235),&stroke,Transform::identity(),None);
            }
        }
        if let Some((t,r))=self.caption(sx) {
            pm.draw_pixmap(r.left,r.top,t.as_ref(),&PixmapPaint::default(),Transform::identity(),None);
        }
    }

    /// One frame straight into the window's surface: the glass copied in, the rest drawn over it.
    fn render(&mut self) {
        if !self.shown {
            return;
        }
        let Some(glass) = self.glass.as_ref() else { return };
        if (glass.width(), glass.height()) != self.size {
            return; // built for another layout; show() and quit_selected() rebuild it with the layout
        }
        if self.surface.as_ref().is_none_or(|sf| (sf.w, sf.h) != self.size) {
            self.frame=None;
            self.surface = Surface::new(self.size.0, self.size.1);
        }
        let Some(mut sf) = self.surface.take() else { return };
        self.ensure_label();
        let now = Instant::now();
        self.paint_frame(&mut sf,now);
        self.surface = Some(sf);
        if self.animating(now) {
            if !ANIMATING.swap(true, Ordering::Relaxed) {
                pacer().unpark();
            }
        } else {
            ANIMATING.store(false, Ordering::Relaxed);
        }
    }

    // Do not allocate a screen-sized capture on a quick tap. A stale worker
    // still owns the permit until its last compositor call returns, even if
    // the old receiver was dropped in end().
    fn prepare_panel(&mut self) {
        let tag = self.session;
        if self.glass_job.is_some() || !prepare_allowed(tag,SESSION.load(Ordering::Acquire),self.shown,self.apps.len()){return;}
        self.want_icons();
        let Some(permit)=GlassPermit::take(&GLASS_BUSY) else{return;};
        let (pos, size, s, panel) = (self.pos, self.size, self.s, self.panel());
        self.glass_job = GlassJob::spawn(move |cancelled| {
            let _permit=permit;
            let live=||!cancelled.load(Ordering::Acquire) && SESSION.load(Ordering::Acquire)==tag;
            if !live(){return None;}
            GLASS_JOBS.fetch_add(1,Ordering::Relaxed);
            render_glass(pos,size,s,panel,true,live)
        });
    }

    fn show(&mut self, fade: bool) {
        if self.shown || self.apps.is_empty() {
            return;
        }
        let tag = self.session;
        let live = || tag != 0 && SESSION.load(Ordering::Acquire) == tag;
        if !live() { self.glass_job = None; return; }
        if self.glass.as_ref().is_none_or(|g| (g.width(), g.height()) != self.size) {
            self.glass = self.glass_job.take().and_then(|job| job.finish(GLASS_WAIT));
        }
        if self.glass.as_ref().is_none_or(|g| (g.width(), g.height()) != self.size) {
            self.glass = render_glass(self.pos, self.size, self.s, self.panel(), false, live);
        }
        if !live(){self.glass=None;return;}
        self.want_icons();
        VISIBLE_PANELS.fetch_add(1,Ordering::Relaxed);
        self.shown = true;
        self.pointer=self.local_pointer();
        self.shown_at = (fade && crate::flyout::motion()).then(Instant::now);
        self.slide = None;
        self.render();
        unsafe {
            let _ = SetWindowPos(self.hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
        }
    }

    fn end(&mut self) {
        release_session(&SESSION,std::mem::take(&mut self.session));
        unsafe {
            let _ = KillTimer(self.hwnd, TIMER_PREP);
            let _ = KillTimer(self.hwnd, TIMER_SHOW);
            let _ = KillTimer(self.hwnd, TIMER_POLL);
            if self.shown {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
                // SW_HIDE alone retains the compositor's entire layered surface.
                if let Some(mut blank) = Surface::new(1, 1) {
                    blank.bytes().fill(0);
                    blank.present_alpha(self.hwnd, 0, 0, 0);
                }
            }
        }
        ANIMATING.store(false, Ordering::Relaxed);
        FRAME_QUEUED.store(false, Ordering::Relaxed); // a frame still queued just draws nothing
        self.shown = false;
        self.pressed = None;
        self.glass = None;
        self.glass_job = None;
        self.surface = None;
        self.labels.clear();
        self.frame = None;
        self.pointer = None;
        self.shown_at = None;
        self.slide = None;
        self.apps.clear();
    }

    fn start(&mut self, back: bool) {
        self.this_screen = THIS_SCREEN.load(Ordering::Relaxed);
        self.search=SEARCH_HOST.load(Ordering::Acquire)!=0;
        self.per_window = PER_WINDOW.load(Ordering::Relaxed);
        self.first = 0;
        self.mon = target_monitor();
        let active = self.collect();
        if self.apps.is_empty() {
            self.end();
            return;
        }
        OPENINGS.fetch_add(1,Ordering::Relaxed);
        self.place();
        let n = self.apps.len();
        self.sel = recent::initial(n, back, active);
        self.reveal();
        if SESSION.load(Ordering::Acquire)!=self.session {
            return; // already queued release. No input, worker, timer or bitmap for this session.
        }
        // Suppress foreground menu activation only while Alt is still down.
        if down(VK_MENU.0 as i32){dummy_key();}
        unsafe {
            SetTimer(self.hwnd, TIMER_PREP, HOLD_MS, None);
            SetTimer(self.hwnd, TIMER_SHOW, SHOW_DELAY_MS, None);
            SetTimer(self.hwnd, TIMER_POLL, 50, None);
        }
    }

    /// Scroll the panel so the selected cell is on it: the first cell moves only as far as it has to.
    fn reveal(&mut self) {
        let n = self.apps.len();
        let vis = self.vis.min(n);
        if vis == 0 {
            self.first = 0;
            return;
        }
        self.first = self.first.min(n - vis);
        if self.sel < self.first {
            self.first = self.sel;
        } else if self.sel >= self.first + vis {
            self.first = self.sel + 1 - vis;
        }
    }

    /// Select app `i`, the square gliding over from where it is now.
    fn select(&mut self, i: usize) {
        if i == self.sel || i >= self.apps.len() {
            return;
        }
        let now = Instant::now();
        if self.shown {self.pointer=self.local_pointer();}
        self.slide = (self.shown && crate::flyout::motion()).then(|| Glide::key(self.highlight_x(now), now));
        self.sel = i;
        let before = self.first;
        self.reveal();
        if self.first != before && (self.shown || self.loader.is_some()) {
            self.want_icons();
        }
        self.render();
    }

    fn step(&mut self, back: bool) {
        let n = self.apps.len();
        if n == 0 {
            return;
        }
        self.select(if back { (self.sel + n - 1) % n } else { (self.sel + 1) % n });
    }

    fn open_search(&mut self) {
        if !self.shown || !self.search {return;}
        let host=SEARCH_HOST.load(Ordering::Acquire);
        self.end();
        if host!=0 {
            unsafe {let _=PostMessageW(HWND(host as *mut _),WM_WINDOW_SEARCH,WPARAM(0),LPARAM(0));}
        }
    }

    // A posted Alt-up can overtake the coalesced mouse move. Reconcile the
    // latest position without painting a frame that would immediately vanish.
    fn release_alt(&mut self) {
        if self.shown {
            let point=self.local_pointer();
            if let Some((_,i,close))=self.pressed {
                if i==SEARCH_BUTTON && point.is_some_and(|(x,y)|self.search_at(x as f32,y as f32)) {
                    self.open_search();
                    return;
                }
                if i==SEARCH_BUTTON || close {
                    self.end(); // never close or activate on a half-completed click
                    return;
                }
            }
            if let Some(p)=point { self.point_to(p); }
        }
        self.commit();
    }

    fn commit(&mut self) {
        if !self.shown&&!self.apps.is_empty(){QUICK.fetch_add(1,Ordering::Relaxed);}
        let wins = self.apps.get(self.sel).map(App::valid_windows).unwrap_or_default();
        self.end();
        let Some(&front) = wins.first() else { return };
        recent::request(front);
        crate::genie::supersede_restore();
        if !route_stage(front, &wins) {
            activate_selection(&wins);
        }
    }

    /// Alt+`: the next window of the app in front comes to the front, in Z-order (the previous one with Shift). The
    /// windows are grouped as the switcher groups them; minimized ones are skipped unless all of them are minimized.
    /// Done here on the switcher thread, since the hook has to answer the key quickly.
    fn cycle_app_windows(&mut self, back: bool) {
        let fg = unsafe { GetForegroundWindow() };
        let wins: Vec<AppWindow> = self.shell.app_windows().into_iter().filter(|w| self.lists(w.hwnd)).collect();
        let Some(cur) = wins.iter().find(|w| w.hwnd == fg) else { return };
        let key = app_key(cur);
        let group: Vec<HWND> = wins.iter().filter(|w| app_key(w) == key).map(|w| w.hwnd).collect();
        let live: Vec<HWND> = group.iter().copied().filter(|&h| !unsafe { IsIconic(h).as_bool() }).collect();
        let cycle = if live.is_empty() { group } else { live };
        let n = cycle.len();
        if n < 2 {
            return;
        }
        // `cycle` is in Z-order with the window in front first. Forward brings up the one at the back of the app's
        // windows (A B C -> C A B -> B C A), so each press reaches a window not seen yet; picking the second one
        // would only swap the top two. Backwards brings up the second one and sends the front one behind the
        // others, which undoes a forward step.
        let next = if back { cycle[1] } else { cycle[n - 1] };
        // Alt is still down: the dummy key says it was used for a shortcut, so the app's menu bar stays shut on release
        dummy_key();
        shell::activate(next);
        if back {
            unsafe {
                let _ = SetWindowPos(fg, cycle[n - 1], 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            }
        }
    }

    // Capture before end(), never substitute a different member for a stale HWND.
    fn close_one(&mut self, i: usize) {
        if !self.shown { return; }
        let Some((hwnd, pid)) = self.apps.get(i).and_then(|a| Some((*a.wins.first()?, *a.pids.first()?))) else { return };
        self.end();
        self.pending_close = Some(crate::close::Request::Window(crate::close::Target { hwnd, pid }));
    }

    fn quit_selected(&mut self) {
        // Q ends the helper's chord. Never close an unseen selection during
        // the quick-switch delay, or commit it on a subsequent Alt release.
        if !self.shown || self.sel >= self.apps.len() {
            self.end();
            return;
        }
        let a = self.apps.swap_remove(self.sel);
        self.end();
        let targets = a.wins.into_iter().zip(a.pids)
            .map(|(hwnd, pid)| crate::close::Target { hwnd, pid }).collect();
        self.pending_close = Some(crate::close::Request::App(a.name, targets));
    }

    fn hide_selected(&mut self) {
        if let Some(a) = self.apps.get(self.sel) {
            let windows=a.valid_windows();
            if !windows.is_empty(){
                crate::genie::remember_hidden(&windows);
                crate::genie::minimize_all(&windows);
            }
        }
    }
}

thread_local! {
    static STATE: std::cell::RefCell<Option<Switcher>> = const { std::cell::RefCell::new(None) };
    // Shell and COM calls can pump our HWND while a selection is being built.
    // Queue just the switcher commands until the outer handler releases it.
    static DEFERRED: std::cell::RefCell<std::collections::VecDeque<Command>> = const {
        std::cell::RefCell::new(std::collections::VecDeque::new())
    };
}

#[derive(Clone, Copy)]
struct Command {
    msg: u32,
    arg: usize,
    session: isize,
}

impl Command {
    fn run(self, s: &mut Switcher) {
        if matches!(self.msg, WM_SW_CLOSE_ONE | WM_SW_QUIT) && (self.session == 0 || self.arg != 0) { return; }
        if self.session < 0 && !assisted_by(self.session, assist_pid()) { return; }
        if self.msg != WM_SW_TAB && self.session != 0 && s.session != self.session {
            return;
        }
        match self.msg {
            WM_SW_TAB => {
                if !ENABLED.load(Ordering::Acquire) { s.end(); return; }
                if self.session < 0 {
                    if !active() || SESSION.load(Ordering::Acquire) < 0 {
                        SESSION.store(self.session, Ordering::Release);
                    } else {
                        return; // don't take over a local chord already in progress
                    }
                    CLAIMS.fetch_add(1, Ordering::Relaxed);
                    ASSIST_TABS.fetch_add(1, Ordering::Relaxed);
                }
                if s.session != self.session || s.apps.is_empty() {
                    if !s.apps.is_empty() { s.end(); }
                    s.session = self.session;
                    s.start(self.arg == 1);
                } else {
                    s.step(self.arg == 1);
                }
            }
            WM_SW_CYCLE => s.cycle_app_windows(self.arg == 1),
            WM_SW_MOVE => match self.arg {
                2 => s.select(0),
                3 => s.select(s.apps.len().saturating_sub(1)),
                _ => s.step(self.arg == 0),
            },
            WM_SW_COMMIT => s.release_alt(),
            WM_SW_CANCEL => s.end(),
            WM_SW_CLOSE_ONE => s.close_one(s.sel),
            WM_SW_QUIT => s.quit_selected(),
            WM_SW_HIDE => s.hide_selected(),
            _ => {}
        }
    }
}

fn with<R>(f: impl FnOnce(&mut Switcher) -> R) -> Option<R> {
    STATE.with(|st| {
        let mut state = st.try_borrow_mut().ok()?;
        let s = state.as_mut()?;
        let result = f(s);
        let mut pending = Vec::new();
        if let Some(request) = s.pending_close.take() { pending.push(request); }
        while let Some(cmd) = DEFERRED.with(|q| q.borrow_mut().pop_front()) {
            cmd.run(s);
            if let Some(request) = s.pending_close.take() { pending.push(request); }
        }
        drop(state);
        for request in pending {
            request.send(HWND::default(), crate::close::Via::Window);
        }
        Some(result)
    })
}

fn key_input(vk: u16, up: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT { wVk: VIRTUAL_KEY(vk), dwFlags: if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) }, ..Default::default() },
        },
    }
}

/// VK 0xE8 is unassigned: it only tells the foreground app that Alt was used for a shortcut.
fn dummy_key() {
    unsafe {
        SendInput(&[key_input(0xE8, false), key_input(0xE8, true)], size_of::<INPUT>() as i32);
    }
}

fn down(vk: i32) -> bool {
    unsafe { GetAsyncKeyState(vk) < 0 }
}

fn post(msg: u32, wp: usize) {
    unsafe {
        let _ = PostMessageW(Switcher::hwnd(), msg, WPARAM(wp), LPARAM(0));
    }
}

thread_local! { static KEYS: std::cell::RefCell<Keys> = Default::default(); }

unsafe extern "system" fn kb_proc(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let pass = || CallNextHookEx(HHOOK::default(), code, wp, lp);
    if code != HC_ACTION as i32 || lp.0 == 0 { return pass(); }
    let k = &*(lp.0 as *const KBDLLHOOKSTRUCT);
    let key = VIRTUAL_KEY(k.vkCode as u16);
    if !ENABLED.load(Ordering::Acquire){return pass();}
    let mut token=SESSION.load(Ordering::Acquire);
    // The optional companion is first in the chain. Alt up passes down
    // the chain too, but only the handler owning the chord may commit it.
    let active=token>0;
    if !active && !matches!(key, VK_MENU | VK_LMENU | VK_RMENU | VK_TAB | VK_OEM_3 |
        VK_SHIFT|VK_LSHIFT|VK_RSHIFT|VK_LWIN|VK_RWIN|VK_LCONTROL|VK_RCONTROL|VK_CONTROL|
        VK_ESCAPE | VK_LEFT | VK_RIGHT | VK_HOME | VK_END | VK_RETURN | VK_DELETE | VK_W | VK_F4 | VK_Q | VK_H) {
        return pass();
    }
    let alt_key=matches!(key,VK_MENU|VK_LMENU|VK_RMENU);
    let route=KEYS.with(|keys|{
        let Ok(mut keys)=keys.try_borrow_mut() else{return Route::Pass;};
        keys.event(key,wp.0 as u32,k.flags.0&LLKHF_ALTDOWN.0!=0,k.time,active,||down(VK_MENU.0 as i32))
    });
    match route {
        Route::Pass => pass(),
        Route::Eat => LRESULT(1),
        Route::Post(msg, arg) => {
            if msg==WM_SW_TAB && !active {
                token=SEQUENCE.fetch_add(1,Ordering::Relaxed);
                if token==0 {token=SEQUENCE.fetch_add(1,Ordering::Relaxed);}
                SESSION.store(token,Ordering::Release);
            }
            if msg==WM_SW_COMMIT || msg==WM_SW_CANCEL {release_session(&SESSION,token);}
            let window = Switcher::hwnd();
            if window.0.is_null() || PostMessageW(window, msg, WPARAM(arg), LPARAM(token)).is_err() {
                release_session(&SESSION,token);
                POST_ERRORS.fetch_add(1,Ordering::Relaxed);
                KEYS.with(|v| *v.borrow_mut() = Keys::default());
                return pass();
            }
            if msg==WM_SW_TAB{CLAIMS.fetch_add(1,Ordering::Relaxed);}
            // Alt-down reached the foreground application. Always balance it.
            if alt_key { pass() } else { LRESULT(1) }
        }
    }
}

#[cfg(test)]
mod routing {
    use super::*;
    #[test]
    fn simultaneous_alt_tab_does_not_depend_on_async_state(){
        let mut keys=Keys::default();
        for n in 0..4096u32{
            let t=(u32::MAX-20).wrapping_add(n*211);
            let alt=if n%2==0{VK_LMENU}else{VK_RMENU};
            let shift=n%3==1;
            if shift{assert_eq!(keys.event(VK_LSHIFT,WM_KEYDOWN,false,t,false,||panic!()),Route::Pass);}
            assert_eq!(keys.event(alt,WM_SYSKEYDOWN,false,t,false,||panic!()),Route::Pass);
            // Deliberately lose both the asynchronous Alt value and the flag.
            assert_eq!(keys.event(VK_TAB,WM_KEYDOWN,false,t.wrapping_add(n%31),false,||panic!()),
                Route::Post(WM_SW_TAB,shift as usize));
            if n%2==0{assert_eq!(keys.event(VK_TAB,WM_SYSKEYUP,false,t,true,||panic!()),Route::Eat);}
            assert_eq!(keys.event(alt,WM_KEYUP,false,t,true,||panic!()),Route::Post(WM_SW_COMMIT,0));
            if n%2!=0{assert_eq!(keys.event(VK_TAB,WM_KEYUP,false,t,false,||panic!()),Route::Eat);}
            if shift{keys.event(VK_LSHIFT,WM_KEYUP,false,t,false,||panic!());}
            assert_eq!(keys.event(VK_TAB,WM_KEYDOWN,false,t,false,||false),Route::Pass);
        }
    }
    #[test]
    fn preserves_other_shortcuts_and_expires_stale_alt(){
        for modifier in [VK_LCONTROL,VK_RCONTROL,VK_LWIN,VK_RWIN]{
            let mut keys=Keys::default();
            assert_eq!(keys.event(modifier,WM_KEYDOWN,false,0,false,||panic!()),Route::Pass);
            keys.event(VK_LMENU,WM_SYSKEYDOWN,false,1,false,||panic!());
            assert_eq!(keys.event(VK_TAB,WM_SYSKEYDOWN,true,2,false,||panic!()),Route::Pass);
            keys.event(modifier,WM_KEYUP,false,3,false,||panic!());
            assert_eq!(keys.event(VK_TAB,WM_KEYDOWN,false,500,false,||false),Route::Pass);
            assert_eq!(keys.event(VK_TAB,WM_SYSKEYDOWN,true,660,false,||panic!()),Route::Post(WM_SW_TAB,0));
        }
    }
    #[test]
    fn delayed_panel_cleanup_does_not_disarm_a_new_session(){
        let active=AtomicIsize::new(12);
        release_session(&active,11);
        assert_eq!(active.load(Ordering::Relaxed),12);
        release_session(&active,12);
        assert_eq!(active.load(Ordering::Relaxed),0);
    }

    #[test]
    fn rapid_alt_tab_balances_key_up_in_either_order() {
        let mut keys = Keys::default();
        for n in 0..200 {
            let alt = if n % 3 == 0 {VK_RMENU} else {VK_LMENU};
            let back = n % 2 == 1;
            assert_eq!(keys.route(alt,true,false,false,false,false,false), Route::Pass);
            assert_eq!(keys.route(VK_TAB,true,false,false,false,back,false), Route::Post(WM_SW_TAB,back as usize));
            if back {assert_eq!(keys.route(VK_TAB,false,true,false,false,true,true),Route::Eat);}
            assert_eq!(keys.route(alt,false,true,false,false,false,true),Route::Post(WM_SW_COMMIT,0));
            if !back {assert_eq!(keys.route(VK_TAB,false,false,false,false,false,false),Route::Eat);}
            assert_eq!(keys.route(VK_TAB,true,false,false,false,false,false),Route::Pass);
        }
    }
    #[test]
    fn close_is_single_shot_and_win_tab_is_untouched() {
        let mut keys = Keys::default();
        assert_eq!(keys.route(VK_TAB,true,true,true,false,false,false),Route::Pass);
        assert_eq!(keys.route(VK_TAB,true,true,false,true,false,false),Route::Pass);
        for k in [VK_W, VK_DELETE, VK_F4] {
            assert_eq!(keys.route(k,true,false,false,false,false,false),Route::Pass);
            assert_eq!(keys.route(k,true,true,false,false,false,true),Route::Post(WM_SW_CLOSE_ONE,0));
            assert_eq!(keys.route(k,true,true,false,false,false,true),Route::Eat);
            assert_eq!(keys.route(k,false,false,false,false,false,false),Route::Eat);
        }
    }
}

unsafe extern "system" fn wndproc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_SW_HEALTH => return LRESULT(health(wp.0) as isize),
        WM_SW_ASSIST => return LRESULT(assist_message(wp.0, lp.0) as isize),
        WM_SW_TAB | WM_SW_CYCLE | WM_SW_MOVE | WM_SW_COMMIT | WM_SW_CANCEL |
        WM_SW_CLOSE_ONE | WM_SW_QUIT | WM_SW_HIDE => {
            let cmd = Command { msg, arg: wp.0, session: lp.0 };
            if with(|s| cmd.run(s)).is_none() && STATE.with(|st| st.try_borrow().is_err()) {
                DEFERRED.with(|q| q.borrow_mut().push_back(cmd));
            }
            return LRESULT(0);
        }
        WM_SW_ICON => {
            with(|s| s.icons_in());
            return LRESULT(0);
        }
        WM_SW_FRAME => {
            FRAME_QUEUED.store(false, Ordering::Relaxed);
            if ANIMATING.load(Ordering::Relaxed) {
                with(|s| {
                    // WM_MOUSEMOVE can sit behind posted animation messages.
                    // Sample once per frame without stealing a keyboard choice.
                    if s.shown && s.pressed.is_none() {
                        if let Some(p) = s.local_pointer() { s.point_to(p); }
                    }
                    s.render();
                });
            }
            return LRESULT(0);
        }
        WM_TIMER if wp.0 == TIMER_PREP => {
            let _ = KillTimer(h,TIMER_PREP);
            with(|s|s.prepare_panel());
            return LRESULT(0);
        }
        WM_TIMER if wp.0 == TIMER_SHOW => {
            let _ = KillTimer(h, TIMER_SHOW);
            with(|s| if s.session!=0 && SESSION.load(Ordering::Acquire)==s.session {s.show(true)});
            return LRESULT(0);
        }
        WM_TIMER if wp.0 == TIMER_POLL => {
            with(|s| {
                if s.apps.is_empty() { return; }
                let owner = if s.session < 0 { assist_pid() } else { 0 };
                match release_check(s.session, SESSION.load(Ordering::Acquire), owner, || down(VK_MENU.0 as i32)) {
                    ReleaseCheck::Commit => {
                        LOST_RELEASES.fetch_add(1, Ordering::Relaxed);
                        s.release_alt();
                    }
                    ReleaseCheck::Cancel => s.end(),
                    ReleaseCheck::Wait => (),
                }
            });
            return LRESULT(0);
        }
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_MOUSEMOVE => {
            let p=(lp.0 as i16 as i32, (lp.0>>16) as i16 as i32);
            with(|s| {
                let latest = s.local_pointer().unwrap_or(p);
                if s.point_to(latest) {s.render();}
            });
            return LRESULT(0);
        }
        WM_LBUTTONDOWN | WM_MBUTTONDOWN | WM_LBUTTONUP | WM_MBUTTONUP => {
            let (x, y) = ((lp.0 & 0xFFFF) as i16 as f32, ((lp.0 >> 16) & 0xFFFF) as i16 as f32);
            with(|s| {
                if !s.shown {return;}
                let down=matches!(msg,WM_LBUTTONDOWN|WM_MBUTTONDOWN);
                let middle=matches!(msg,WM_MBUTTONDOWN|WM_MBUTTONUP);
                let button=if middle{WM_MBUTTONDOWN}else{WM_LBUTTONDOWN};
                let hit=if !middle && s.search_at(x,y){Some((button,SEARCH_BUTTON,false))}
                    else{s.cell_at(x,y).map(|i|(button,i,middle || s.close_at(x,y)==Some(i)))};
                if down {
                    s.pressed=hit;
                    let mut track=TRACKMOUSEEVENT{cbSize:std::mem::size_of::<TRACKMOUSEEVENT>() as u32,dwFlags:TME_LEAVE,hwndTrack:h,..Default::default()};
                    let _=TrackMouseEvent(&mut track);
                    return;
                }
                let Some((_,i,close))=s.pressed.take().filter(|p|Some(*p)==hit) else{return};
                if i==SEARCH_BUTTON{
                    s.open_search();
                }else if close{s.close_one(i);}else{s.sel=i;s.commit();}
            });
            return LRESULT(0);
        }
        WM_CANCELMODE | WM_CAPTURECHANGED | WM_MOUSELEAVE => {with(|s|s.pressed=None);}
        _ => {}
    }
    DefWindowProcW(h, msg, wp, lp)
}

/// Pin options in memory so starting a cycle never reads the profile from disk.
pub fn configure(c: &crate::config::Config) {
    BACKTICK.store(c.alt_backtick, Ordering::Relaxed);
    THIS_SCREEN.store(c.switcher_this_screen, Ordering::Relaxed);
    PER_WINDOW.store(c.switcher_per_window, Ordering::Relaxed);
    let on=c.app_switcher;
    let unchanged = ENABLED.swap(on,Ordering::AcqRel)==on;
    companion::configure(on && c.switcher_elevated);
    if unchanged {return;}
    recent::reset();
    if on { recent::observe(unsafe { GetForegroundWindow() }); }
    if on && !SPAWNED.swap(true,Ordering::AcqRel) {
        start();
    } else if !on {
        SESSION.store(0,Ordering::Release);
        ASSIST_PID.store(0,Ordering::Release);
        if HWND_SW.load(Ordering::Acquire)!=0 {post(WM_SW_CANCEL,0);}
    }
    let tid=HOOK_THREAD.load(Ordering::Acquire);
    if tid!=0 {unsafe {let _=PostThreadMessageW(tid,WM_SW_TOGGLE,WPARAM(0),LPARAM(0));}}
}

fn start() {
    std::thread::spawn(|| unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let Ok(hinst)=GetModuleHandleW(None) else {SPAWNED.store(false,Ordering::Release);return;};
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: hinst.into(),
            lpszClassName: w!("MacDockSwitcher"),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            ..Default::default()
        };
        RegisterClassW(&wc);
        let Ok(hwnd) = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST,
            w!("MacDockSwitcher"), w!("MacDock Switcher"), WS_POPUP, 0, 0, 1, 1, HWND::default(), HMENU::default(), hinst, None,
        ) else {
            SPAWNED.store(false,Ordering::Release);
            return;
        };
        HWND_SW.store(hwnd.0 as isize, Ordering::Release);
        let vdm: Option<IVirtualDesktopManager> = CoCreateInstance(&VirtualDesktopManager, None, CLSCTX_ALL).ok();
        let sw = Switcher {
            session:0, pending_close:None,
            hwnd, shell: Shell::default(), icons: HashMap::new(), icon_px: 0, loader: None, apps: Vec::new(), sel: 0,
            shown: false, s: 1.0, pos: (0, 0), size: (1, 1), cell: 1.0, glass: None, glass_job: None, surface: None,
            labels: Default::default(), frame: None, pointer: None, shown_at: None, slide: None, vdm, mon: target_monitor(), this_screen: true,
            per_window: false, vis: 0, first: 0, search:false, pressed: None,
        };
        STATE.with(|st| *st.borrow_mut() = Some(sw));
        hook_thread();
        // Start the icon loader lazily on the first held shortcut.
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, HWND::default(), 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    });
}

/// The keyboard hook on a thread of its own that does nothing else. Windows calls a low-level hook through
/// its thread's message loop and passes the key on when the hook does not answer in time; while the switcher
/// thread was busy (listing windows, loading icons, capturing the glass, switching apps) a quick second
/// Alt+Tab reached Windows and opened its own switcher. Windows also drops a hook that keeps timing out.
fn hook_thread() {
    std::thread::spawn(|| unsafe {
        let Ok(hinst) = GetModuleHandleW(None) else {return;};
        use windows::Win32::System::Threading::{GetCurrentThread,SetThreadPriority,THREAD_PRIORITY_ABOVE_NORMAL};
        // Affects only this tiny event loop, never painters or the process.
        let _=SetThreadPriority(GetCurrentThread(),THREAD_PRIORITY_ABOVE_NORMAL);
        let install = || SetWindowsHookExW(WH_KEYBOARD_LL, Some(kb_proc), hinst, 0).ok();
        let mut msg = MSG::default();
        let _=PeekMessageW(&mut msg,HWND::default(),0,0,PM_NOREMOVE);
        HOOK_THREAD.store(windows::Win32::System::Threading::GetCurrentThreadId(),Ordering::Release);
        KEYS.with(|v| v.borrow_mut().reconcile());
        let mut hook=if ENABLED.load(Ordering::Acquire){install()}else{None};
        HOOK_READY.store(hook.is_some(),Ordering::Release);
        let _endpoint=link::Endpoint::create();
        if _endpoint.is_some() {companion::ready();}
        let mut requested=false;
        let mut last_check=Instant::now();
        // Windows can silently drop a timed-out low-level hook after sleep or heavy load.
        // Retry failed installs, or renew an inactive hook. Never remove a working hook first.
        let mut timer = SetTimer(HWND::default(), 0, 4_000, None);
        while GetMessageW(&mut msg, HWND::default(), 0, 0).0 > 0 {
            if msg.message==WM_SW_RECHECK || msg.message==WM_SW_TOGGLE || (msg.message==WM_TIMER && msg.wParam.0==timer) {
                requested|=msg.message==WM_SW_RECHECK;
                if !ENABLED.load(Ordering::Acquire) {
                    if let Some(old)=hook.take() {let _=UnhookWindowsHookEx(old);}
                    HOOK_READY.store(false,Ordering::Release);
                    if timer!=0 {let _=KillTimer(HWND::default(),timer);timer=0;}
                    KEYS.with(|v|*v.borrow_mut()=Keys::default());
                    continue;
                }
                if timer==0 {timer=SetTimer(HWND::default(),0,4_000,None);}
                let active = SESSION.load(Ordering::Acquire)!=0;
                let idle = KEYS.with(|k| !std::mem::take(&mut k.borrow_mut().activity));
                if !active&&!down(VK_MENU.0 as i32) {
                    KEYS.with(|v|v.borrow_mut().reconcile());
                    if !idle{last_check=Instant::now();}
                    if assist_pid() != 0 && hook.is_some() { continue; }
                    if !(requested || hook.is_none() || last_check.elapsed()>=Duration::from_secs(16)){continue;}
                    if let Some(new) = install() {
                        if let Some(old) = hook.replace(new) { let _ = UnhookWindowsHookEx(old); }
                        requested=false;
                        last_check=Instant::now();
                        HOOK_READY.store(true,Ordering::Release);
                        REPAIRS.fetch_add(1,Ordering::Relaxed);
                    }
                }
                continue;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        HOOK_THREAD.store(0,Ordering::Release);
        HOOK_READY.store(false,Ordering::Release);
        if timer != 0 { let _ = KillTimer(HWND::default(), timer); }
        if let Some(h) = hook { let _ = UnhookWindowsHookEx(h); }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn demo()->Switcher{
        Switcher {
            session:0, pending_close:None,
            hwnd: HWND::default(), shell: Shell::default(), icons: HashMap::new(), icon_px: 0, loader: None, apps: Vec::new(),
            sel: 0, shown: true, s: 1.0, pos: (0, 0), size: (1, 1), cell: 1.0, glass: None, glass_job: None, surface: None,
            labels: Default::default(), frame: None, pointer: None, shown_at: None, slide: None, vdm: None, mon: target_monitor(), this_screen: true,
            per_window: false, vis: 0, first: 0, search:false, pressed: None,
        }
    }

    #[test]
    fn grouped_quit_separates_explicit_profiles_but_reuses_icons() {
        let make = |id: usize, profile: &str| AppWindow {
            hwnd: HWND(id as *mut _), pid: 11, exe: Some("fixture.exe".into()), aumid: None,
            title: "Test".into(), profile_directory: Some(profile.into()), relaunch: None, window_aumid: None,
        };
        let wins = [make(1, "Profile 1"), make(2, "Profile 2"), make(3, "Profile 1")];
        let mut s = demo();
        s.group(&wins[..1]);
        assert!(!s.apps[0].name.contains("Profile 1"));
        s.group(&wins);
        assert_eq!(s.apps.len(), 2);
        assert_eq!(s.apps[0].wins, [wins[0].hwnd, wins[2].hwnd]);
        assert_eq!(s.apps[1].wins, [wins[1].hwnd]);
        assert_eq!(s.apps[0].icon, s.apps[1].icon);
        assert_ne!(s.apps[0].name, s.apps[1].name);
        s.per_window = true;
        s.group(&wins);
        assert_eq!(s.apps.len(), 3);
    }

    #[test]
    fn rejects_commands_from_a_detached_companion() {
        let mut s=demo();
        s.session=assisted_tag(902, 1);
        s.shown=false;
        Command{msg:WM_SW_CANCEL,arg:0,session:s.session}.run(&mut s);
        assert_eq!(s.session,assisted_tag(902,1));
    }

    #[test]
    fn reentrant_switcher_commands_run_in_order_and_drop_stale_sessions() {
        let mut s = demo();
        s.shown = false;
        s.session = 27;
        for id in 0..4 {
            s.apps.push(App { key: id.to_string(), name: String::new(), icon: String::new(),
                wins: Vec::new(), pids: Vec::new() });
        }
        s.vis = 4;
        STATE.with(|st| *st.borrow_mut() = Some(s));
        with(|s| {
            for (arg, token) in [(3, 27), (2, 26), (0, 27)] {
                unsafe { wndproc(HWND::default(), WM_SW_MOVE, WPARAM(arg), LPARAM(token)); }
            }
            assert_eq!(s.sel, 0);
        });
        assert_eq!(with(|s| s.sel), Some(2));
        assert!(DEFERRED.with(|q| q.borrow().is_empty()));
        STATE.with(|st| *st.borrow_mut() = None);
    }

    #[test]
    #[ignore = "private desktop, direct keyboard and mouse messages only"]
    fn switcher_close_policy_requires_a_shown_matching_session() {
        use crate::close::testing::{fixture, posted, run, Mode};
        fixture(|panel, a, b| unsafe {
            let setup = |shown, session| {
                let mut s = demo();
                s.hwnd = panel.hwnd;
                s.shown = shown;
                s.vis = 1;
                s.size = (220, 240);
                s.cell = 106.;
                s.session = session;
                s.apps.push(App { key: "a".into(), name: "test".into(), icon: String::new(),
                    pids: vec![a.pid, b.pid], wins: vec![a.hwnd, b.hwnd] });
                STATE.with(|st| *st.borrow_mut() = Some(s));
            };
            let send = |msg, arg, lp| { wndproc(panel.hwnd, msg, WPARAM(arg), LPARAM(lp)); };
            setup(false, 41);
            run(Mode::Off, 0, || send(WM_SW_QUIT, 0, 41));
            assert!(with(|s| s.apps.is_empty()).unwrap());
            setup(true, 42);
            for msg in [WM_SW_QUIT, WM_SW_CLOSE_ONE] {
                for (arg, token) in [(0, 0), (0, 41), (1, 42)] {
                    run(Mode::Off, 0, || send(msg, arg, token));
                }
            }
            assert!(with(|s| s.shown).unwrap());
            assert_eq!((posted(a, WM_CLOSE), posted(b, WM_CLOSE)), (None, None));
            for (n, mode, count, ok) in [(43, Mode::Reply(false), 1, false), (44, Mode::Reply(true), 1, true), (45, Mode::Off, 0, true)] {
                for msg in [WM_SW_CLOSE_ONE, WM_SW_QUIT, WM_MBUTTONUP] {
                    setup(true, n);
                    run(mode, count, || {
                        if msg == WM_MBUTTONUP {
                            let pos = 108 | (108 << 16);
                            send(WM_MBUTTONDOWN, 0, pos);
                            send(msg, 0, pos);
                        } else {
                            send(msg, 0, n);
                            send(msg, 0, n);
                        }
                    });
                    assert_eq!(posted(a, WM_CLOSE).is_some(), ok);
                    assert_eq!(posted(b, WM_CLOSE).is_some(), ok && msg == WM_SW_QUIT);
                    assert_eq!((posted(a, WM_CLOSE), posted(b, WM_CLOSE)), (None, None));
                }
            }
            STATE.with(|st| *st.borrow_mut() = None);
        });
    }

    /// Only hidden test windows are touched. Exercise the actual window proc and WM_CLOSE.
    #[test]
    #[ignore="creates hidden Win32 controls"]
    fn close_targets_only_the_matched_visible_session(){
        unsafe{
            let hidden=||CreateWindowExW(WINDOW_EX_STYLE::default(),w!("STATIC"),w!("test"),
                WS_POPUP,0,0,32,32,HWND::default(),HMENU::default(),GetModuleHandleW(None).unwrap(),None).unwrap();
            let panel=hidden();
            let target=hidden();
            let other=hidden();
            let pid=std::process::id();
            let mut s=demo();
            s.hwnd=panel;s.cell=106.;s.vis=1;s.size=(220,240);s.session=57;
            s.apps.push(App{key:"test".into(),name:"test".into(),icon:"test".into(),wins:vec![target,other],pids:vec![pid+1,pid]});
            assert_eq!(s.apps[0].valid_windows(),vec![other]);
            let (x,y,_)=s.close_circle(0);
            let pos=LPARAM((x.round() as isize)|((y.round() as isize)<<16));
            let center=LPARAM(108|(108<<16));
            STATE.with(|st|*st.borrow_mut()=Some(s));
            let send=|msg,lp|wndproc(panel,msg,WPARAM(0),lp);
            let mut m=MSG::default();
            let pending=|m:&mut MSG|PeekMessageW(m,HWND::default(),WM_CLOSE,WM_CLOSE,PM_REMOVE).as_bool();
            send(WM_SW_CLOSE_ONE,LPARAM(56));
            send(WM_LBUTTONDOWN,pos);send(WM_LBUTTONUP,center);
            send(WM_MBUTTONUP,center);
            assert!(with(|s|s.shown).unwrap());assert!(!pending(&mut m));
            with(|s|{s.shown=false;s.close_one(0);s.shown=true;});
            assert!(with(|s|s.shown).unwrap());assert!(!pending(&mut m));
            let saved=with(|s|s.apps.remove(0)).unwrap();
            with(|s|s.apps.push(App{key:"stale".into(),name:"test".into(),icon:"".into(),wins:vec![target],pids:vec![pid+1]}));
            send(WM_SW_CLOSE_ONE,LPARAM(57));
            assert!(!pending(&mut m));
            with(|s|{s.apps.push(saved);s.apps[0].pids[0]=pid;s.shown=true;s.session=58;});
            crate::close::testing::run(crate::close::testing::Mode::Off, 0, || {
                send(WM_LBUTTONDOWN,pos);send(WM_LBUTTONUP,pos);
            });
            assert!(pending(&mut m));assert_eq!(m.hwnd,target);DispatchMessageW(&m);
            assert!(!IsWindow(target).as_bool());
            assert!(IsWindow(other).as_bool());assert!(!pending(&mut m));
            STATE.with(|st|*st.borrow_mut()=None);
            DestroyWindow(panel).unwrap();DestroyWindow(other).unwrap();
        }
    }

    /// Writes target/switcher_glide.png (the square half way from the first app to the third) and
    /// target/switcher.png (settled), over a neutral backdrop. Memo exercises the monogram fallback.
    #[test]
    #[ignore]
    fn switcher_snapshot() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        let mut sw=demo();
        for (name, src) in [
            ("File Explorer", r"C:\Windows\explorer.exe"),
            ("Notepad", r"C:\Windows\System32\notepad.exe"),
            ("Command Prompt", r"C:\Windows\System32\cmd.exe"),
            ("Memo", r"C:\nowhere\missing.exe"),
            ("Registry Editor", r"C:\Windows\regedit.exe"),
        ] {
            let key = format!("exe:{src}");
            sw.icons.insert(key.clone(), Icon { name: name.into(), src: src.into(), exe: None, pm: None, px: 0, asked: 0 });
            sw.apps.push(App { pids: Vec::new(), icon: key.clone(), key, name: name.into(), wins: Vec::new() });
        }
        sw.place();
        let px = sw.icon_px;
        for ic in sw.icons.values_mut() {
            ic.pm = if ic.name=="Memo" {gfx::monogram(&ic.name,px)} else {shell::icon(&ic.src, px).map(|p| crate::tile::native(p, px))};
            ic.px = px;
        }
        sw.glass = render_glass(sw.pos, sw.size, sw.s, sw.panel(), false, || true);
        for i in 0..sw.apps.len() {
            let (x,y,_) = sw.close_circle(i);
            assert_eq!(sw.close_at(x, y), Some(i));
            let (x,y) = sw.cell_origin(i);
            assert_eq!(sw.close_at(x+sw.cell/2., y+sw.cell/2.), None);
        }
        let now = Instant::now();
        sw.slide = Some(Glide::pointer(sw.cell_origin(0).0,sw.cell_origin(2).0,sw.cell,now - Duration::from_millis(16),false));
        sw.sel = 2;
        for (file, slide) in [("switcher_glide", sw.slide), ("switcher", None)] {
            sw.slide = slide;
            sw.ensure_label();
            let mut pm = sw.glass.clone().unwrap();
            sw.draw(&mut pm.as_mut(), now, &redraw::Damage::default());
            let path = format!(r"{}\target\{file}.png", env!("CARGO_MANIFEST_DIR"));
            assert!(gfx::save_png(&path, pm.width(), pm.height(), pm.data()));
        }
    }

    #[test]
    fn listed_keeps_current_desktop_and_optionally_this_screen() {
        // this screen only: a window on the other monitor is out, even on the current desktop
        assert!(listed(true, 1, true, 1));
        assert!(!listed(true, 2, true, 1));
        // all screens: the other monitor's windows are listed
        assert!(listed(true, 2, false, 1));
        // another virtual desktop is out whatever the monitor
        assert!(!listed(false, 1, true, 1));
        assert!(!listed(false, 2, false, 1));
    }

    // 125% display scale, the laptop screen: the panel inset is 40 DIPs and the name sits 12 DIPs in
    const S: f32 = 1.25;
    const PX: f32 = 40.0 * S;

    #[test]
    fn name_x_keeps_a_long_name_inside_a_one_app_panel() {
        // the 25 Nov 2026 crash: one app comes to a 185 px panel, its name to 165 px, and
        // `clamp(px + 12s, px + pw - 12s - tw)` was `clamp(65.0, 55.0)`
        let pw = 185.0;
        assert_eq!(name_x(PX + 16.0 * S + 72.5, 165.0, PX, pw, S), 65.0);
        // a name wider than the whole panel lands on the left inset instead of panicking
        assert_eq!(name_x(PX + 100.0, 300.0, PX, pw, S), 65.0);
    }

    #[test]
    fn name_x_centres_a_short_name_and_stops_at_both_edges() {
        let pw = 500.0;
        assert_eq!(name_x(PX + 100.0, 100.0, PX, pw, S), PX + 50.0); // room to centre: untouched
        assert_eq!(name_x(PX + 20.0, 100.0, PX, pw, S), 65.0); // hugging the left edge
        assert_eq!(name_x(PX + 460.0, 100.0, PX, pw, S), 435.0); // hugging the right edge
    }
}

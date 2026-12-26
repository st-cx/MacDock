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
//! It is built on a thread of its own as soon as Alt+Tab is pressed, and icons come from a loader thread, so
//! neither holds up the panel. The panel fades in and the selection glides between apps (both off with
//! Reduce motion), frames paced to the display by a thread that waits on DwmFlush.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicIsize, Ordering};
use std::sync::{mpsc, Mutex, OnceLock};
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
const SHOW_DELAY_MS: u32 = 90; // a quicker Alt+Tab tap switches without flashing the panel
const FADE_MS: f32 = 110.0; // the panel fades in
const SLIDE_MS: f32 = 105.0; // the selection glides to the next app
const GLASS_WAIT: Duration = Duration::from_millis(8); // then the panel shows on plain glass rather than wait on
const ICON_CACHE: usize = 48; // icons kept, apps no longer running included, before the cache is trimmed

const WM_MOUSELEAVE:u32=0x02A3;
const TIMER_SHOW: usize = 1;
const TIMER_POLL: usize = 2; // Alt released but its key-up missed (hook timed out, secure desktop): commit anyway

const WM_SW_TAB: u32 = WM_APP + 1; // wparam 1 = backwards
const WM_SW_MOVE: u32 = WM_APP + 2; // wparam 0 = left, 1 = right
const WM_SW_COMMIT: u32 = WM_APP + 3;
const WM_SW_CANCEL: u32 = WM_APP + 4;
const WM_SW_QUIT: u32 = WM_APP + 5;
const WM_SW_HIDE: u32 = WM_APP + 6;
const WM_SW_ICON: u32 = WM_APP + 7; // icons came back from the loader thread
const WM_SW_FRAME: u32 = WM_APP + 8; // the display took a frame: draw the next one
const WM_SW_CYCLE: u32 = WM_APP + 9; // Alt+`: wparam 1 = backwards

const WM_SW_CLOSE_ONE: u32 = WM_APP + 10;
static THIS_SCREEN: AtomicBool = AtomicBool::new(false);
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
    hwnd: HWND,
    shell: Shell,
    icons: HashMap<String, Icon>,
    icon_px: u32,
    loader: Option<mpsc::Sender<IconJob>>,
    apps: Vec<App>,
    sel: usize,
    pressed: Option<(u32,usize,bool)>,
    shown: bool,
    s: f32,
    pos: (i32, i32),
    size: (u32, u32),
    cell: f32, // device px
    glass: Option<Pixmap>,
    glass_job: Option<mpsc::Receiver<Option<Pixmap>>>, // the glass being built since Alt+Tab was pressed
    surface: Option<Surface>,
    label: Option<(String, u32, Option<Pixmap>)>, // the selected app's name: (app key, panel width, text)
    shown_at: Option<Instant>,                    // fading in since
    slide: Option<(f32, Instant)>,                // the selection gliding from this x since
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
/// thread from the moment Alt+Tab is pressed (see Switcher::spawn_glass).
fn build_glass(pos: (i32, i32), size: (u32, u32), s: f32, panel: (f32, f32, f32, f32), capture: bool) -> Option<Pixmap> {
    let (w, h) = size;
    let under = match capture.then(|| gfx::capture_screen(pos.0, pos.1, w, h)).flatten() {
        Some(mut p) => {
            gfx::blur(&mut p, 30.0 * s);
            p
        }
        None => {
            let mut p = Pixmap::new(w, h)?;
            p.fill(Color::from_rgba8(0x30, 0x30, 0x30, 0xFF));
            p
        }
    };
    let mut pm = Pixmap::new(w, h)?;
    let (x, y, pw, ph) = panel;
    let r = RADIUS * s;
    if let Some(path) = gfx::rrect(x, y + 6.0 * s, pw, ph, r) {
        if let Some((sh, ox, oy)) = gfx::shadow(&path, 18.0 * s, (0, 0, 0, 0x60)) {
            pm.draw_pixmap(ox as i32, oy as i32, sh.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
        }
    }
    let (g,gx,gy)=gfx::panel_glass(&under,x,y,pw,ph,r,12.*s)?;
    pm.draw_pixmap(gx,gy,g.as_ref(),&PixmapPaint::default(),Transform::identity(),None);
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
            LOADED.lock().unwrap_or_else(|e| e.into_inner()).push((j.key, j.px, pm));
            post(WM_SW_ICON, 0);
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

    /// Running apps, most recently used first (the z-order), one entry per app. Icons are not loaded here:
    /// [`want_icons`](Self::want_icons) asks the loader thread, so a new app never holds up Alt+Tab.
    fn collect(&mut self) {
        let wins: Vec<AppWindow> = self.shell.app_windows().into_iter().filter(|w| self.lists(w.hwnd)).collect();
        let mut apps: Vec<App> = Vec::new();
        for w in &wins {
            let key = app_key(w);
            // per app (the default): a second window of an app joins the entry the first one made
            if !self.per_window {
                if let Some(a) = apps.iter_mut().find(|a| a.key == key) {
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
            if self.per_window {
                // one entry per window, in Z-order: the title names it, the app's icon (shared by its windows)
                // is what it draws. A window with no title is named after its app.
                let title = w.title.trim();
                let name = if title.is_empty() { ic.name.clone() } else { title.to_string() };
                apps.push(App { pids: vec![w.pid], key: format!("win:{}", w.hwnd.0 as isize), name, icon: key, wins: vec![w.hwnd] });
            } else {
                apps.push(App { pids: vec![w.pid], key: key.clone(), name: ic.name.clone(), icon: key, wins: vec![w.hwnd] });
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
        for a in &self.apps {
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
            seen |= self.apps.iter().any(|a| a.icon == key);
        }
        if seen {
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
        match self.slide {
            Some((from, at)) => {
                let t = (now - at).as_secs_f32() * 1000.0 / SLIDE_MS;
                if t >= 1.0 { to } else { from + (to - from) * ease_out(t) }
            }
            None => to,
        }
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
        self.shown_at.is_some_and(|at| busy(at, FADE_MS)) || self.slide.is_some_and(|(_, at)| busy(at, SLIDE_MS))
    }

    /// The selected app's name, made once per selection (and panel width) rather than every frame. With one
    /// app the panel is barely wider than its icon, so a long name is cut to fit first: the room to place it
    /// in must come out positive, and one that is not is a panic (`min > max`, 25 Nov 2026).
    fn ensure_label(&mut self) {
        let Some(a) = self.apps.get(self.sel) else {
            self.label = None;
            return;
        };
        if self.label.as_ref().is_some_and(|(k, w, _)| *k == a.key && *w == self.size.0) {
            return;
        }
        let (_, _, pw, _) = self.panel();
        let font = Font { face: gfx::ui_face(), px: (14.0 * self.s).round() as i32, weight: 600 };
        let name = if a.wins.len() > 1 { format!("{}  ·  {}", a.name, a.wins.len()) } else { a.name.clone() };
        let (_, t) = fit_name(&name, font, (pw - 24.0 * self.s).max(1.0));
        self.label = Some((a.key.clone(), self.size.0, t));
    }

    /// Everything over the glass: the selection square, the icons, the selected app's name under the square.
    fn draw(&self, pm: &mut PixmapMut, now: Instant) {
        let s = self.s;
        let cell = self.cell;
        let inset = cell * CELL_PAD / (ICON + 2.0 * CELL_PAD);
        let target = cell - 2.0 * inset;
        let sx = self.highlight_x(now);
        let sy = self.cell_origin(self.sel).1;
        if let Some(p) = gfx::rrect(sx + 2.0 * s, sy + 2.0 * s, cell - 4.0 * s, cell - 4.0 * s, 20.0 * s * cell / ((ICON + 2.0 * CELL_PAD) * s)) {
            pm.fill_path(&p, &paint((222,238,255), 0x45), FillRule::Winding, Transform::identity(), None);
            pm.stroke_path(&p,&paint((255,255,255),105),&tiny_skia::Stroke{width:s,..Default::default()},Transform::identity(),None);
        }
        for (i, a) in self.apps.iter().enumerate().skip(self.first).take(self.vis) {
            let (cx, cy) = self.cell_origin(i);
            match self.icons.get(&a.icon).and_then(|ic| ic.pm.as_ref()) {
                Some(ic) => {
                    let proximity=(1.-((cx-sx)/cell).abs()).max(0.);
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
        if let Some((_, _, Some(t))) = &self.label {
            let (px, _, pw, _) = self.panel();
            let x = name_x(sx + cell / 2.0, t.width() as f32, px, pw, s);
            let y = sy + cell + (NAME_H * s - t.height() as f32) / 2.0;
            pm.draw_pixmap(x.round() as i32, y.round() as i32, t.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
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
            self.surface = Surface::new(self.size.0, self.size.1);
        }
        let Some(mut sf) = self.surface.take() else { return };
        sf.bytes().copy_from_slice(glass.data());
        self.ensure_label();
        let now = Instant::now();
        self.draw(&mut sf.pixmap(), now);
        sf.present_alpha(self.hwnd, self.pos.0, self.pos.1, self.alpha(now));
        self.surface = Some(sf);
        if self.animating(now) {
            if !ANIMATING.swap(true, Ordering::Relaxed) {
                pacer().unpark();
            }
        } else {
            ANIMATING.store(false, Ordering::Relaxed);
        }
    }

    /// Start building the glass for the current layout on a thread of its own: by the time the panel shows
    /// (SHOW_DELAY_MS later) it is ready, instead of the capture and blur (~40 ms) coming after the delay.
    fn spawn_glass(&mut self) {
        let (pos, size, s, panel) = (self.pos, self.size, self.s, self.panel());
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(build_glass(pos, size, s, panel, true));
        });
        self.glass = None;
        self.glass_job = Some(rx);
    }

    fn show(&mut self, fade: bool) {
        if self.shown || self.apps.is_empty() {
            return;
        }
        if self.glass.as_ref().is_none_or(|g| (g.width(), g.height()) != self.size) {
            self.glass = match self.glass_job.take() {
                Some(rx) => rx.recv_timeout(GLASS_WAIT).ok().flatten(),
                None => build_glass(self.pos, self.size, self.s, self.panel(), true),
            };
        }
        if self.glass.as_ref().is_none_or(|g| (g.width(), g.height()) != self.size) {
            self.glass = build_glass(self.pos, self.size, self.s, self.panel(), false);
        }
        self.shown = true;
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
            let _ = KillTimer(self.hwnd, TIMER_SHOW);
            let _ = KillTimer(self.hwnd, TIMER_POLL);
            if self.shown {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
        }
        ANIMATING.store(false, Ordering::Relaxed);
        FRAME_QUEUED.store(false, Ordering::Relaxed); // a frame still queued just draws nothing
        self.shown = false;
        self.pressed = None;
        self.glass = None;
        self.glass_job = None;
        self.surface = None;
        self.label = None;
        self.shown_at = None;
        self.slide = None;
        self.apps.clear();
    }

    fn start(&mut self, back: bool) {
        self.this_screen = THIS_SCREEN.load(Ordering::Relaxed);
        self.per_window = PER_WINDOW.load(Ordering::Relaxed);
        self.first = 0;
        self.mon = target_monitor();
        self.collect();
        if self.apps.is_empty() {
            self.end();
            return;
        }
        self.place();
        self.want_icons();
        // For rapid taps the release is already queued. Skip capture entirely.
        if SESSION.load(Ordering::Acquire)==self.session { self.spawn_glass(); }
        let n = self.apps.len();
        self.sel = if n == 1 { 0 } else if back { n - 1 } else { 1 };
        self.reveal();
        // an unrelated key between Alt down and Alt up, or the foreground app opens its menu bar on Alt up
        dummy_key();
        unsafe {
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
        self.slide = (self.shown && crate::flyout::motion()).then(|| (self.highlight_x(now), now));
        self.sel = i;
        self.reveal();
        self.render();
    }

    fn step(&mut self, back: bool) {
        let n = self.apps.len();
        if n == 0 {
            return;
        }
        self.select(if back { (self.sel + n - 1) % n } else { (self.sel + 1) % n });
    }

    fn commit(&mut self) {
        let wins = self.apps.get(self.sel).map(App::valid_windows).unwrap_or_default();
        self.end();
        let Some(&front) = wins.first() else { return };
        let hidden = crate::genie::take_hidden(&wins);
        if let Some(&first) = hidden.first() {
            crate::genie::restore_async(first, hidden);
            return;
        }
        // Windows minimized one by one while others stay open are left alone.
        if wins.len() > 1 && wins.iter().all(|&h| unsafe { IsIconic(h).as_bool() }) {
            crate::genie::restore_all(front, &wins);
        } else {
            shell::activate(front);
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

    // Close only the front window of a group. WM_CLOSE lets the app ask to save edits.
    // Never redirect the close if a window disappeared or its handle was recycled.
    fn close_one(&mut self, i:usize) {
        if !self.shown { return; }
        let Some((h, pid)) = self.apps.get(i).and_then(|a| Some((*a.wins.first()?, *a.pids.first()?))) else { return };
        self.end();
        if pid != 0 && shell::window_pid(h) == pid { shell::close(h); }
    }

    fn quit_selected(&mut self) {
        if self.sel >= self.apps.len() {
            return;
        }
        let a = self.apps.remove(self.sel);
        let targets: Vec<_> = a.wins.iter().copied().zip(a.pids.iter().copied()).collect();
        self.end();
        if crate::dock::confirm_close_all(HWND::default(), &a.name, targets.len()) {
            for (h, pid) in targets {
                if pid != 0 && shell::window_pid(h) == pid { shell::close(h); }
            }
        }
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
}

fn with<R>(f: impl FnOnce(&mut Switcher) -> R) -> Option<R> {
    STATE.with(|st| st.try_borrow_mut().ok().and_then(|mut b| b.as_mut().map(f)))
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

// State lives on the hook thread. Windows updates GetAsyncKeyState *after* a hook
// returns. Pair the swallowed downs with their ups even if Alt was released first.
#[derive(Default)]
struct Keys {
    alt: u8,
    owned: [u64; 4],
    activity: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Route { Pass, Eat, Post(u32, usize) }

impl Keys {
    fn route(&mut self, key: VIRTUAL_KEY, pressed: bool, alt_flag: bool, win: bool, ctrl: bool, shift: bool, active: bool) -> Route {
        self.activity = true;
        let alt_bit = match key { VK_LMENU | VK_MENU => 1, VK_RMENU => 2, _ => 0 };
        if alt_bit != 0 {
            if pressed { self.alt |= alt_bit; } else { self.alt &= !alt_bit; }
            return if !pressed && active && self.alt == 0 { Route::Post(WM_SW_COMMIT, 0) } else {Route::Pass};
        }
        if key.0 > 255 { return Route::Pass; }
        let slot = &mut self.owned[key.0 as usize / 64];
        let bit = 1u64 << (key.0 % 64);
        let owned = *slot & bit != 0;
        if !pressed {
            *slot &= !bit;
            return if owned { Route::Eat } else { Route::Pass };
        }
        if owned && matches!(key, VK_DELETE | VK_W | VK_F4 | VK_Q | VK_H | VK_ESCAPE | VK_RETURN) { return Route::Eat; }
        let alt = alt_flag || self.alt != 0;
        let route = match key {
            VK_TAB if !win && !ctrl && alt => (WM_SW_TAB, shift as usize),
            VK_OEM_3 if alt && !ctrl && !win && !active && BACKTICK.load(Ordering::Relaxed) => (WM_SW_CYCLE, shift as usize),
            _ if !active || win || ctrl => return if owned { Route::Eat } else { Route::Pass },
            VK_ESCAPE => (WM_SW_CANCEL, 0),
            VK_LEFT => (WM_SW_MOVE, 0),
            VK_RIGHT => (WM_SW_MOVE, 1),
            VK_HOME => (WM_SW_MOVE, 2),
            VK_END => (WM_SW_MOVE, 3),
            VK_RETURN => (WM_SW_COMMIT, 0),
            VK_DELETE | VK_W | VK_F4 => (WM_SW_CLOSE_ONE, 0),
            VK_Q => (WM_SW_QUIT, 0),
            VK_H => (WM_SW_HIDE, 0),
            _ => return Route::Pass,
        };
        *slot |= bit;
        Route::Post(route.0, route.1)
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
    let active=token!=0;
    if !active && !matches!(key, VK_MENU | VK_LMENU | VK_RMENU | VK_TAB | VK_OEM_3 |
        VK_ESCAPE | VK_LEFT | VK_RIGHT | VK_HOME | VK_END | VK_RETURN | VK_DELETE | VK_W | VK_F4 | VK_Q | VK_H) {
        return pass();
    }
    let pressed = matches!(wp.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
    let alt_key = matches!(key,VK_MENU|VK_LMENU|VK_RMENU);
    let mod_check = pressed && !alt_key && (active || matches!(key, VK_TAB|VK_OEM_3));
    let win = mod_check && (down(VK_LWIN.0 as i32) || down(VK_RWIN.0 as i32));
    let ctrl = mod_check && down(VK_CONTROL.0 as i32);
    let shift = mod_check && down(VK_SHIFT.0 as i32);
    let alt = k.flags.0 & LLKHF_ALTDOWN.0 != 0 || (mod_check && down(VK_MENU.0 as i32));
    let route = KEYS.with(|keys| {
        let Ok(mut keys) = keys.try_borrow_mut() else {return Route::Pass};
        // A secure-desktop transition can lose Alt-up. A subsequent plain Tab must be left alone.
        if !alt && !active && wp.0 as u32 == WM_KEYDOWN && !alt_key {keys.alt = 0;}
        keys.route(key, pressed, alt, win, ctrl, shift, active)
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
                KEYS.with(|v| *v.borrow_mut() = Keys::default());
                return pass();
            }
            // Alt-down reached the foreground application. Always balance it.
            if alt_key { pass() } else { LRESULT(1) }
        }
    }
}

#[cfg(test)]
mod routing {
    use super::*;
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
    if matches!(msg,WM_SW_COMMIT|WM_SW_CANCEL|WM_SW_MOVE|WM_SW_CLOSE_ONE|WM_SW_QUIT|WM_SW_HIDE)
        && lp.0!=0 && with(|s|s.session!=lp.0).unwrap_or(true) {return LRESULT(0);}
    match msg {
        WM_SW_TAB => {
            with(|s| {
                if !ENABLED.load(Ordering::Acquire) {s.end();return;}
                if s.session!=lp.0 || s.apps.is_empty() {
                    if !s.apps.is_empty() {s.end();}
                    s.session=lp.0;
                    s.start(wp.0==1);
                } else {s.step(wp.0==1);}
            });
            return LRESULT(0);
        }
        WM_SW_CYCLE => {
            with(|s| s.cycle_app_windows(wp.0 == 1));
            return LRESULT(0);
        }
        WM_SW_MOVE => {
            with(|s| match wp.0 {2=>s.select(0),3=>s.select(s.apps.len().saturating_sub(1)),_=>s.step(wp.0==0)});
            return LRESULT(0);
        }
        WM_SW_COMMIT => {
            with(|s| s.commit());
            return LRESULT(0);
        }
        WM_SW_CANCEL => {
            with(|s| s.end());
            return LRESULT(0);
        }
        WM_SW_CLOSE_ONE => {
            with(|s| s.close_one(s.sel));
            return LRESULT(0);
        }
        WM_SW_QUIT => {
            with(|s| s.quit_selected());
            return LRESULT(0);
        }
        WM_SW_HIDE => {
            with(|s| s.hide_selected());
            return LRESULT(0);
        }
        WM_SW_ICON => {
            with(|s| s.icons_in());
            return LRESULT(0);
        }
        WM_SW_FRAME => {
            FRAME_QUEUED.store(false, Ordering::Relaxed);
            with(|s| s.render());
            return LRESULT(0);
        }
        WM_TIMER if wp.0 == TIMER_SHOW => {
            let _ = KillTimer(h, TIMER_SHOW);
            with(|s| if s.session!=0 && SESSION.load(Ordering::Acquire)==s.session {s.show(true)});
            return LRESULT(0);
        }
        WM_TIMER if wp.0 == TIMER_POLL => {
            if !down(VK_MENU.0 as i32) {
                with(|s| if !s.apps.is_empty() { s.commit() });
            }
            return LRESULT(0);
        }
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_MOUSEMOVE => {
            let (x, y) = ((lp.0 & 0xFFFF) as i16 as f32, ((lp.0 >> 16) & 0xFFFF) as i16 as f32);
            with(|s| {
                if let Some(i) = s.cell_at(x, y) {
                    s.select(i);
                }
            });
            return LRESULT(0);
        }
        WM_LBUTTONDOWN | WM_MBUTTONDOWN | WM_LBUTTONUP | WM_MBUTTONUP => {
            let (x, y) = ((lp.0 & 0xFFFF) as i16 as f32, ((lp.0 >> 16) & 0xFFFF) as i16 as f32);
            with(|s| {
                let down=matches!(msg,WM_LBUTTONDOWN|WM_MBUTTONDOWN);
                let middle=matches!(msg,WM_MBUTTONDOWN|WM_MBUTTONUP);
                let button=if middle{WM_MBUTTONDOWN}else{WM_LBUTTONDOWN};
                let hit=s.cell_at(x,y).map(|i|(button,i,middle || s.close_at(x,y)==Some(i)));
                if down {
                    s.pressed=hit;
                    let mut track=TRACKMOUSEEVENT{cbSize:std::mem::size_of::<TRACKMOUSEEVENT>() as u32,dwFlags:TME_LEAVE,hwndTrack:h,..Default::default()};
                    let _=TrackMouseEvent(&mut track);
                    return;
                }
                let Some((_,i,close))=s.pressed.take().filter(|p|Some(*p)==hit) else{return};
                if close{s.close_one(i);}else{s.sel=i;s.commit();}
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
    if ENABLED.swap(on,Ordering::AcqRel)==on {return;}
    if on && !SPAWNED.swap(true,Ordering::AcqRel) {
        start();
    } else if !on {
        SESSION.store(0,Ordering::Release);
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
            session:0,
            hwnd, shell: Shell::default(), icons: HashMap::new(), icon_px: 0, loader: None, apps: Vec::new(), sel: 0,
            shown: false, s: 1.0, pos: (0, 0), size: (1, 1), cell: 1.0, glass: None, glass_job: None, surface: None,
            label: None, shown_at: None, slide: None, vdm, mon: target_monitor(), this_screen: true,
            per_window: false, vis: 0, first: 0, pressed: None,
        };
        STATE.with(|st| *st.borrow_mut() = Some(sw));
        hook_thread();
        with(|s| {
            // ask for the running apps' icons now, so the first Alt+Tab has them
            s.collect();
            s.place();
            s.want_icons();
            s.apps.clear();
        });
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
        let install = || SetWindowsHookExW(WH_KEYBOARD_LL, Some(kb_proc), hinst, 0).ok();
        let mut msg = MSG::default();
        let _=PeekMessageW(&mut msg,HWND::default(),0,0,PM_NOREMOVE);
        HOOK_THREAD.store(windows::Win32::System::Threading::GetCurrentThreadId(),Ordering::Release);
        let mut hook=if ENABLED.load(Ordering::Acquire){install()}else{None};
        // Windows can silently drop a timed-out low-level hook after sleep or heavy load.
        // Retry failed installs, or renew an inactive hook. Never remove a working hook first.
        let mut timer = SetTimer(HWND::default(), 0, 15_000, None);
        while GetMessageW(&mut msg, HWND::default(), 0, 0).0 > 0 {
            if msg.message==WM_SW_TOGGLE || (msg.message==WM_TIMER && msg.wParam.0==timer) {
                if !ENABLED.load(Ordering::Acquire) {
                    if let Some(old)=hook.take() {let _=UnhookWindowsHookEx(old);}
                    if timer!=0 {let _=KillTimer(HWND::default(),timer);timer=0;}
                    KEYS.with(|v|*v.borrow_mut()=Keys::default());
                    continue;
                }
                if timer==0 {timer=SetTimer(HWND::default(),0,15_000,None);}
                let active = SESSION.load(Ordering::Acquire)!=0;
                let idle = KEYS.with(|k| !std::mem::take(&mut k.borrow_mut().activity));
                if (hook.is_none() || idle) && !active && !down(VK_MENU.0 as i32) {
                    if let Some(new) = install() {
                        if let Some(old) = hook.replace(new) { let _ = UnhookWindowsHookEx(old); }
                        KEYS.with(|v| *v.borrow_mut() = Keys::default());
                    }
                }
                continue;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        HOOK_THREAD.store(0,Ordering::Release);
        if timer != 0 { let _ = KillTimer(HWND::default(), timer); }
        if let Some(h) = hook { let _ = UnhookWindowsHookEx(h); }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn demo()->Switcher{
        Switcher {
            session:0,
            hwnd: HWND::default(), shell: Shell::default(), icons: HashMap::new(), icon_px: 0, loader: None, apps: Vec::new(),
            sel: 0, shown: true, s: 1.0, pos: (0, 0), size: (1, 1), cell: 1.0, glass: None, glass_job: None, surface: None,
            label: None, shown_at: None, slide: None, vdm: None, mon: target_monitor(), this_screen: true,
            per_window: false, vis: 0, first: 0, pressed: None,
        }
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
            send(WM_LBUTTONDOWN,pos);send(WM_LBUTTONUP,pos);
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
        sw.glass = build_glass(sw.pos, sw.size, sw.s, sw.panel(), false);
        for i in 0..sw.apps.len() {
            let (x,y,_) = sw.close_circle(i);
            assert_eq!(sw.close_at(x, y), Some(i));
            let (x,y) = sw.cell_origin(i);
            assert_eq!(sw.close_at(x+sw.cell/2., y+sw.cell/2.), None);
        }
        let now = Instant::now();
        sw.slide = Some((sw.cell_origin(0).0, now - Duration::from_millis(30)));
        sw.sel = 2;
        for (file, slide) in [("switcher_glide", sw.slide), ("switcher", None)] {
            sw.slide = slide;
            sw.ensure_label();
            let mut pm = sw.glass.clone().unwrap();
            sw.draw(&mut pm.as_mut(), now);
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

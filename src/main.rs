//! MacDock in Rust: dock (and, as the port goes on, menu bar and genie) on plain Win32. Every window's
//! procedure only queues events; the App below handles them and runs one frame loop paced by DwmFlush
//! that sleeps in GetMessage once nothing moves.

#![windows_subsystem = "windows"]
// the json! in config.rs writes out the whole config object: one more key than the default limit allows
#![recursion_limit = "256"]

mod update;
mod http;
mod backdrop;
mod badges;
mod config;
mod close;
mod display;
mod dock;
mod dock_snow;
mod dropfiles;
mod fan;
mod ai_usage;
mod apps;
mod spotlight;
mod window_search;
mod game;
mod frame_clock;
mod claude_oauth;
mod fly_ai;
mod fly_battery;
mod fly_cal;
mod fly_cc;
mod music;
mod fly_settings;
mod fly_tray;
mod launchpad;
mod fly_wifi;
mod flyout;
mod genie;
mod i18n;
mod ime;
mod icon_adjustments;
mod genie_gpu;
mod gfx;
mod menu;
mod menubar;
mod picker;
mod preview;
mod pins;
mod platform;
#[cfg(test)]
mod desktop_tests;
mod power;
mod shell;
mod shelf;
mod snow;
mod switcher;
mod overview;
mod overlay;
mod desktop_slide;
mod stage;
mod spaces;
mod sysctl;
mod net_stats;
mod note_editor;
mod taskbar;
mod tile;
mod tray;

mod widget_cfg;
mod widget_data;
mod widgets;
mod wechat;
mod fly_widgets;
mod hang;
mod winkey;
mod wireless;

use std::cell::RefCell;

use windows::core::w;
use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
use windows::Win32::UI::WindowsAndMessaging::*;

use config::Config;
use dock::{Act, Dock, DockEv};

pub enum Ev {
    Dock(HWND, DockEv),
    Genie(genie::GenieEv),
    Bar(menubar::BarEv),
    /// the flyout window it came from (a closing one still sends a deactivate)
    Fly(isize, flyout::FlyEv),
    Stage(HWND,u32,usize,Option<windows::Win32::Foundation::POINT>),
    Foreground(isize),
    MoveSizeEnd(isize),
    Settings(fly_settings::Change),
    OverviewPick(HWND,u32),
    StageTap(i32,i32,bool),
    StageSwitch(isize,u32),
    DesktopMenu(i32,i32),
    /// Alt+Space
    Spotlight,
    WindowSearch,
    MotionChanged,
    Notices,
}

thread_local! {
    static EVENTS: RefCell<Vec<Ev>> = const { RefCell::new(Vec::new()) };
}

/// Which kind of event, for hang.log: 1 Dock .. 9 Spotlight.
fn ev_kind(e: &Ev) -> u32 {
    match e {
        Ev::Dock(..) => 1,
        Ev::Genie(_) => 2,
        Ev::Bar(_) => 3,
        Ev::Fly(..) => 4,
        Ev::StageTap(..)|Ev::Stage(..)|Ev::StageSwitch(..)=>13,
        Ev::Foreground(_) => 5,
        Ev::MoveSizeEnd(_) => 7,
        Ev::Settings(_) => 8,
        Ev::Spotlight | Ev::WindowSearch | Ev::MotionChanged => 9,
        Ev::Notices=>11,
        Ev::DesktopMenu(..)=>12,
        Ev::OverviewPick(..) => 10,
    }
}

pub fn push(e: Ev) {
    EVENTS.with(|q| q.borrow_mut().push(e));
}

/// Our windows must never take focus from the user's app; a menu may have lifted the flag.
pub fn ensure_no_activate(h: HWND) {
    unsafe {
        let ex = GetWindowLongPtrW(h, GWL_EXSTYLE);
        if ex & WS_EX_NOACTIVATE.0 as isize == 0 {
            SetWindowLongPtrW(h, GWL_EXSTYLE, ex | WS_EX_NOACTIVATE.0 as isize);
        }
    }
}

const EVENT_SYSTEM_FOREGROUND: u32 = 3;
const EVENT_SYSTEM_MOVESIZEEND: u32 = 0xB;
const EVENT_SYSTEM_SWITCHSTART: u32 = 0x14;
const EVENT_SYSTEM_DESKTOPSWITCH: u32 = 0x20;
const WINEVENT_SKIPOWNPROCESS: u32 = 2;

// A native minimize notification carries no intent. In particular it can
// arrive *after* a fullscreen application lost focus and game mode ended.
// Only Dock actions can start a Genie minimize, never a WinEvent.
const OBSERVED_EVENTS: [u32;4] = [EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_MOVESIZEEND,
    EVENT_SYSTEM_SWITCHSTART, EVENT_SYSTEM_DESKTOPSWITCH];

thread_local! {
    static SHOW_DESKTOP: std::cell::Cell<Option<std::time::Instant>> = const { std::cell::Cell::new(None) };
}

fn system_desktop() -> bool {
    // An animated handoff may reach this point a few frames after the click.
    // In particular, never synthesize Win+Ctrl+D when Ctrl has since gone down.
    use windows::Win32::UI::Input::KeyboardAndMouse::*;
    unsafe {
        if [VK_SHIFT,VK_MENU,VK_CONTROL,VK_LWIN,VK_RWIN].iter()
            .any(|k|GetAsyncKeyState(k.0 as i32)<0) {return false;}
        let restore=is_desktop(GetForegroundWindow()) && (desktop_raised() || SHOW_DESKTOP.get().is_some());
        SHOW_DESKTOP.set((!restore).then(std::time::Instant::now));
    }
    menubar::key(&[0x5b,b'D']);
    true
}

#[test]
fn native_minimize_never_enqueues_a_genie_even_after_focus_changes() {
    const MINIMIZE_START:u32=0x16;
    assert!(!OBSERVED_EVENTS.contains(&MINIMIZE_START));
    let h=HWND(1usize as *mut _);
    EVENTS.with_borrow_mut(|q|q.push(Ev::Foreground(h.0 as isize)));
    for time in [0,1,16,300,1500,u32::MAX] {
        unsafe { on_win_event(HWINEVENTHOOK::default(),MINIMIZE_START,h,0,0,0,time); }
    }
    let events=EVENTS.take();
    assert!(matches!(events.as_slice(), [Ev::Foreground(1)]));
}

unsafe extern "system" fn on_win_event(_: HWINEVENTHOOK, ev: u32, h: HWND, obj: i32, _: i32, _: u32, _: u32) {
    if ev == EVENT_SYSTEM_SWITCHSTART { switcher::native_switch_started(); return; }
    if ev == EVENT_SYSTEM_DESKTOPSWITCH { switcher::recheck(); return; }
    if obj != 0 || h.0.is_null() {
        return;
    }
    match ev {
        EVENT_SYSTEM_FOREGROUND => {
            switcher::foreground_changed(h);
            push(Ev::Foreground(h.0 as isize));
        }
        EVENT_SYSTEM_MOVESIZEEND => push(Ev::MoveSizeEnd(h.0 as isize)),
        _ => {}
    }
}

struct App {
    dock: Dock,
    secondary: Vec<Dock>,
    genie: Option<genie::Genie>,
    bar: Option<menubar::MenuBar>,
    fly: Option<flyout::Flyout>,
    /// the Settings window, which lives beside the drop-down flyouts
    win: Option<flyout::Flyout>,
    /// the window in win is Edit Widgets, not Settings
    win_widgets: bool,
    fullscreen: bool,
    /// the full-screen window found at the last look (see fullscreen_window)
    fs_window: Option<isize>,
    /// The menu bar and widgets live on the primary screen even for a side Dock.
    primary_owner: Option<HWND>,
    screens: game::Screens,
    /// the menu bar is out of the way for a full-screen app (it stays up over one with MenuBarFullscreen)
    bar_away: bool,
    explorer_pid: Option<u32>,
    /// menu bar, widgets, Alt+Tab, Claude login as this process started them (changing them needs a restart)
    started: [bool; 3],
    desktop_pending: bool,
    /// Last transition state delivered to the Dock materials, including
    /// monitors attached while a desktop animation is in progress.
    desktop_motion: bool,
}

impl App {
    fn sync_desktop_motion(&mut self) -> bool {
        let active = desktop_slide::active();
        if self.desktop_motion != active {
            self.desktop_motion = active;
            self.dock.desktop_transition(active);
            for dock in &mut self.secondary {
                dock.desktop_transition(active);
            }
        }
        active
    }

    fn safe_to_update(&self) -> bool {
        use windows::Win32::{
            System::SystemInformation::GetTickCount64,
            UI::{Input::KeyboardAndMouse::{GetAsyncKeyState, GetLastInputInfo, LASTINPUTINFO},
                 Shell::IsUserAnAdmin},
        };
        if self.fullscreen || self.fs_window.is_some() || game::active()
            || self.win.is_some() || self.fly.is_some() || self.desktop_pending
            || self.awake() || self.defer_scans() || switcher::active()
            || note_editor::is_open() || shelf::in_use() {
            return false;
        }
        unsafe {
            let mut last = LASTINPUTINFO { cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32, ..Default::default() };
            GetLastInputInfo(&mut last).as_bool()
                && update::idle_long_enough(GetTickCount64() as u32, last.dwTime)
                && GetAsyncKeyState(1) >= 0 && GetAsyncKeyState(2) >= 0
                && !GetForegroundWindow().0.is_null() && fullscreen_window(None).is_none()
                && !IsUserAnAdmin().as_bool()
        }
    }

    fn defer_scans(&self)->bool{
        desktop_slide::active() || overview::opening() || stage::animating() || stage::switching() || self.genie.as_ref().is_some_and(|g|g.busy())
            || self.dock.revealing() || self.secondary.iter().any(Dock::revealing)
    }

    fn awake(&self) -> bool {
        self.dock.awake || desktop_slide::active() || overview::awake() || overview::opening()
            || stage::animating() || flyout::fading()
            || self.secondary.iter().any(|d| d.awake)
            || self.genie.as_ref().is_some_and(|g| g.busy())
            || self.fly.as_ref().is_some_and(|f| f.animating())
            || self.win.as_ref().is_some_and(|f| f.animating())
    }

    /// The dock icon a window belongs to, in screen pixels.
    fn icon_for(&mut self, h: HWND, source: Option<HWND>) -> (genie::R, genie::Pour) {
        use windows::Win32::Graphics::Gdi::{MonitorFromWindow, MONITOR_DEFAULTTONEAREST};
        let mon = unsafe { MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST) };
        let dock = self.secondary.iter_mut().find(|d| source.map_or(d.display.id == mon, |src| d.hwnd == src)).unwrap_or(&mut self.dock);
        let pour = dock.pour();
        let (x, y, w, hh) = dock.icon_rect_for(h);
        let d = dock.dpi;
        (genie::R { x: x * d, y: y * d, w: w * d, h: hh * d }, pour)
    }

    /// Show desktop (Win+D, the three-finger swipe down) lifts the desktop window into the topmost band,
    /// above topmost windows that were lower in it: dock, menu bar and widgets vanish and only the wallpaper
    /// is left. Put ours back on top of it while the desktop is up, and the widgets back down after.
    fn keep_over_desktop(&mut self, fg: HWND) {
        // Explorer can announce Progman before it has actually moved above
        // the widgets. Rely on the explicit command during that transition.
        let desktop=is_desktop(fg);
        let requested=SHOW_DESKTOP.get().is_some_and(|at| at.elapsed().as_millis()<1200);
        let up = desktop && (requested || desktop_raised());
        if !desktop && !requested { SHOW_DESKTOP.set(None); }
        unsafe {
            if up {
                let f = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
                for d in std::iter::once(&self.dock).chain(&self.secondary) {
                    let _ = SetWindowPos(d.hwnd, HWND_TOPMOST, 0, 0, 0, 0, f);
                }
                if let Some(b) = self.bar.as_ref() {
                    let _ = SetWindowPos(b.hwnd, HWND_TOPMOST, 0, 0, 0, 0, f);
                }
            }
        }
        widgets::set_raised(up);
    }

    fn switch_to(&mut self, target: HWND) {
        desktop_slide::cancel();
        if let Some(g) = self.genie.as_mut() { g.yield_to_switch(target); }
        else { genie::supersede_restore(); }
    }

    /// Returns false to quit.
    fn act(&mut self, a: Act, source: HWND) -> bool {
        if matches!(a,Act::DockClick{..}|Act::Minimize{..}|Act::Restore{..}|Act::RecallWeChat(_)) {
            desktop_slide::cancel();
        }
        match a {
            Act::ShowDesktop => {
                // The desktop must not inherit a pending restore, its cover,
                // or a minimize that could be dispatched after the first frame.
                if !desktop_slide::active() {
                    genie::supersede_restore();
                    if let Some(g)=self.genie.as_mut(){g.yield_to_stage();}
                }
                if self.fullscreen {
                    desktop_slide::cancel();
                    system_desktop();
                }else{
                    desktop_slide::toggle();
                }
                // Backdrop events can be queued behind this very click.
                self.sync_desktop_motion();
            }
            Act::DockClick { front, wins, active } => {
                // Respect a reversal before selection. Do not reverse a
                // different window just because it belongs to the same app.
                if self.genie.as_mut().is_some_and(|g| g.reverse_click(&[front])) {
                    return true;
                }
                if active && !stage::reselecting(front) {
                    stage::cancel_switch_for(front);
                    return self.act(Act::Minimize {fg:front, wins:vec![front]},source);
                }
                // Explicit Hide restores only the windows it hid. Stage parks
                // and manual minimizes must never be mixed into that set.
                let hidden = genie::take_hidden(&wins);
                if let Some(&first) = hidden.first() {
                    // Explicit Hide only remembers non-parked windows. The
                    // Genie owns their restore, Stage still protects the source.
                    if stage::activate_direct(first) {
                        self.switch_to(first);
                        return true;
                    }
                    return self.act(Act::Restore {front:first,minimized:hidden},source);
                }
                if stage::activate_direct(front) {
                    self.switch_to(front);
                    return true;
                }
                if !unsafe { IsIconic(front) }.as_bool() {
                    self.switch_to(front);
                    shell::activate(front);
                    return true;
                }
                let minimized = wins.into_iter().filter(|&h|
                    unsafe { IsIconic(h) }.as_bool() && !stage::parked(h)
                ).collect::<Vec<_>>();
                if !minimized.is_empty() {
                    return self.act(Act::Restore {front,minimized},source);
                }
                return true;
            }
            Act::Quit => return false,
            Act::Resize(value,done)=>return self.on_settings(fly_settings::Change::Set(fly_settings::Key::IconSize,value,done)),
            Act::RecallWeChat(session) => {
                if !session.restore() {
                    self.close_flyout();
                    let right = unsafe { GetSystemMetrics(SM_CXSCREEN) } - 10;
                    let top = self.bar.as_ref().map_or(8, |b| b.bottom_px());
                    let content = Box::new(fly_tray::TrayFly::for_wechat(session, &self.dock.cfg.tray_order).pin_controls(&self.dock.cfg));
                    self.fly = Some(flyout::Flyout::open(menubar::Extra::Tray, content, right, top, self.dock.dpi));
                }
            }
            Act::OpenSettings => self.open_settings(),
            Act::OpenLaunchpad => self.open_launchpad(),
            Act::OpenAppFolder(name) => {
                self.close_flyout();
                let cfg=self.dock.config();
                let content=apps::Apps::new(!cfg.motion_reduced()).dock_groups(cfg.folder_pins,Some(name));
                let dpi=self.dock.dpi;
                self.fly=Some(flyout::Flyout::open(menubar::Extra::Launchpad,Box::new(content),0,(80.*dpi) as i32,dpi));
            }
            Act::Fullscreen => self.update_fullscreen(),
            Act::Minimize { fg, wins } => {
                let (icon, pour) = self.icon_for(fg, Some(source));
                match self.genie.as_mut() {
                    Some(g) => g.minimize_from_dock(fg, wins, icon, pour),
                    None => genie::minimize_all(&wins),
                }
            }
            Act::Restore { front, minimized } => {
                let (icon, pour) = self.icon_for(front, Some(source));
                match self.genie.as_mut() {
                    Some(g) => g.restore(front, minimized, icon, pour),
                    None => genie::restore_async(front, minimized),
                }
            }
        }
        true
    }

    fn update_fullscreen(&mut self) {
        let found = fullscreen_window(self.fs_window.map(|h| HWND(h as *mut _)));
        self.fs_window = found.map(|(h, _)| h.0 as isize);
        let full_rect = found.map(|(_, r)| r);
        let fg = unsafe { GetForegroundWindow() };
        let local=if !fg.0.is_null() && shell::window_pid(fg)!=std::process::id(){window_monitor(fg)}else{None};
        self.screens.update(found,local);
        let per_screen=self.dock.cfg.pause_per_screen;
        let changed=self.screens.publish(per_screen);
        stage::fullscreen(full_rect);
        shelf::fullscreen(self.screens.bounds());
        let mut primary=None;
        for d in std::iter::once(&mut self.dock).chain(self.secondary.iter_mut()) {
            d.full_owner=self.screens.owner(d.display.rect);
            if d.display.primary{primary=Some(d.full_owner);}
            d.set_fullscreen(d.full_owner.is_some());
            d.check_overlap();
        }
        let previous=self.primary_owner.is_some();
        self.primary_owner=primary.unwrap_or_else(||self.screens.owner(display::Display::primary().rect));
        let primary_on=self.primary_owner.is_some();
        if primary_on!=previous {
            snow::pause(primary_on);
            widgets::pause(primary_on);
        }
        // A movie remaining on a second display must not disable animations on the active display.
        let on = found.is_some();
        if let Some(g)=self.genie.as_mut(){
            // Retain the low-input single-display path. With an unaffected
            // monitor, reject only captures and flights crossing a busy screen.
            let all=per_screen && self.screens.count()>0 &&
                self.screens.count()>=unsafe{GetSystemMetrics(SM_CMONITORS)}.max(1) as usize;
            g.pause(if per_screen {all || (on && shell::exclusive_fullscreen())}else{on});
            if changed{g.screens_changed();}
        }
        if on != self.fullscreen {
            self.fullscreen = on;
            if !on {
                taskbar::keep_hidden(); // Explorer re-shows it as the fullscreen app leaves
            }
        }
        // The menu bar stays up over a full-screen window (MenuBarFullscreen): a browser in F11 or a video then
        // plays under it. Only a game in exclusive full screen still sends it away: nothing can be drawn over
        // that, and a window shown there can throw the game out of the mode. Looked at every time, not only when
        // full screen starts: a game can switch to exclusive after its window is already up.
        let overlay=self.dock.cfg.menu_auto_hide;
        let bar_away = primary_on && ((!overlay && !self.dock.cfg.menu_bar_fullscreen) || shell::exclusive_fullscreen());
        if bar_away != self.bar_away {
            self.bar_away = bar_away;
            ai_usage::set_paused(bar_away); // its numbers are only shown in the bar
            if let Some(b) = self.bar.as_mut() {
                b.set_hidden(bar_away);
            }
        }
        if let Some(b) = self.bar.as_mut() {
            b.set_over_app((primary_on || overlay) && !bar_away);
            if primary_on && !bar_away {
                // a full-screen window can be topmost itself (a player kept on top): the bar goes above it
                unsafe {
                    let _ = SetWindowPos(b.hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
                }
            }
        }
        // the same refresh asks whether a maximized window sits under the bar (its solid mode, if on)
        if let Some(b) = self.bar.as_mut() {
            b.poll_covered();
        }
    }

    fn close_flyout(&mut self) {
        if let Some(mut f) = self.fly.take() {
            f.close();
        }
        if let Some(b) = self.bar.as_mut() {
            b.set_open_extra(None);
        }
    }

    /// Open a menu bar extra under the item ending at `right_px`, or close it if it is the one open.
    fn toggle_flyout(&mut self, kind: menubar::Extra, right_px: i32) {
        let same = self.fly.as_ref().is_some_and(|f| f.kind == kind);
        if same {
            if let Some(f)=&self.fly {f.restore_focus();}
            self.close_flyout();
            return;
        }
        let origin=self.fly.as_ref().and_then(|f|f.active_origin());
        if let Some(mut f)=self.fly.take() {
            if kind == menubar::Extra::Tray { f.restore_focus(); }
            f.close();
        }
        if kind==menubar::Extra::Settings {
            if let Some(b)=self.bar.as_mut() {b.set_open_extra(None);}
        }
        let content: Box<dyn flyout::Content> = match kind {
            menubar::Extra::Battery => Box::new(fly_battery::BatteryFly::new()),
            menubar::Extra::Wifi => Box::new(fly_wifi::WifiFly::new()),
            menubar::Extra::ControlCenter => Box::new(fly_cc::ControlCenter::new()),
            menubar::Extra::Sound => Box::new(fly_cc::ControlCenter::sound()),
            menubar::Extra::Tray => Box::new(fly_tray::TrayFly::new(&self.dock.cfg.tray_order).pin_controls(&self.dock.cfg)),
            menubar::Extra::Ai => Box::new(fly_ai::AiFly::new()),
            menubar::Extra::Notifications =>Box::new(badges::Center::new()),
            menubar::Extra::Calendar => Box::new(fly_cal::CalFly::new()),
            menubar::Extra::Settings => return self.open_settings(),
            menubar::Extra::Launchpad => self.all_apps(),
            menubar::Extra::Spotlight => Box::new(spotlight::Spotlight::new(!self.dock.config().motion_reduced()).with_window_search(self.dock.cfg.window_search)),
        };
        let Some(b) = self.bar.as_mut() else { return };
        b.set_open_extra(Some(kind));
        let top = b.bottom_px() + if kind.centred() { (40.0 * b.dpi()) as i32 } else { 0 };
        let mut f=flyout::Flyout::open(kind, content, right_px, top, b.dpi());
        f.inherit_origin(origin);
        self.fly=Some(f);
    }

    /// The Settings panel, centred near the top of the screen. It stays up until closed with Esc or a click
    /// outside, so the dock can be watched while sliders move.
    fn open_settings(&mut self) {
        if let Some(w) = self.win.as_mut().filter(|_| !self.win_widgets) {
            return w.raise();
        }
        if let Some(mut w) = self.win.take() {
            w.close();
        }
        self.win_widgets = false;
        self.close_flyout();
        let mut s = fly_settings::Settings::new(self.dock.config());
        s.set_started(self.started);
        let (top, dpi) = match self.bar.as_ref() {
            Some(b) => (b.bottom_px() + (40.0 * b.dpi()) as i32, b.dpi()),
            None => ((80.0 * self.dock.dpi) as i32, self.dock.dpi),
        };
        self.win = Some(flyout::Flyout::open(menubar::Extra::Settings, Box::new(s), 0, top, dpi));
    }

    /// Edit Widgets, in the window slot Settings uses (one of the two at a time).
    fn open_widget_editor(&mut self, sel: usize) {
        if let Some(w) = self.win.as_mut().filter(|_| self.win_widgets) {
            return w.raise();
        }
        if let Some(mut w) = self.win.take() {
            w.close();
        }
        self.close_flyout();
        let (top, dpi) = match self.bar.as_ref() {
            Some(b) => (b.bottom_px() + (40.0 * b.dpi()) as i32, b.dpi()),
            None => ((80.0 * self.dock.dpi) as i32, self.dock.dpi),
        };
        let content = Box::new(fly_widgets::EditWidgets::new(sel));
        self.win = Some(flyout::Flyout::open(menubar::Extra::Settings, content, 0, top, dpi));
        self.win_widgets = true;
        widgets::editing(true);
    }

    /// Spotlight from Alt+Space or the menu bar's magnifier (works without the menu bar too).
    fn open_spotlight(&mut self) {
        if self.bar.is_some() {
            return self.toggle_flyout(menubar::Extra::Spotlight, 0);
        }
        // the same key again closes it, as with the menu bar (a Windows key pressed by mistake is one more tap)
        let open = self.fly.as_ref().is_some_and(|f| f.kind == menubar::Extra::Spotlight);
        self.close_flyout();
        if open {
            return;
        }
        let content = Box::new(spotlight::Spotlight::new(!self.dock.config().motion_reduced()).with_window_search(self.dock.cfg.window_search));
        self.fly = Some(flyout::Flyout::open(menubar::Extra::Spotlight, content, 0, (80.0 * self.dock.dpi) as i32, self.dock.dpi));
    }

    /// Launchpad from the dock's menu (works without the menu bar too).
    fn open_launchpad(&mut self) {
        if self.bar.is_some() {
            return self.toggle_flyout(menubar::Extra::Launchpad, 0);
        }
        self.close_flyout();
        let dpi = self.dock.dpi;
        let content = self.all_apps();
        self.fly = Some(flyout::Flyout::open(menubar::Extra::Launchpad, content, 0, (80.0 * dpi) as i32, dpi));
    }

    /// Every app, in the style picked in Settings: the Apps window (macOS 26) or the full-screen Launchpad.
    fn all_apps(&self) -> Box<dyn flyout::Content> {
        let c = self.dock.config();
        if c.launchpad_style == "classic" {
            Box::new(launchpad::Launchpad::new(!c.motion_reduced()))
        } else {
            Box::new(apps::Apps::new(!c.motion_reduced()).dock_groups(c.folder_pins,None))
        }
    }

    fn on_settings(&mut self, ch: fly_settings::Change) -> bool {
        use fly_settings::{Change, Key};
        let old = self.dock.config().clone();
        let mut done = true;
        match ch {
            Change::ClockPattern(text)=>{
                if let Some(p)=config::clock_pattern(&text){
                    self.dock.update_config(|cfg|cfg.clock_pattern=p);
                    if let Some(b)=self.bar.as_mut(){b.configure_status(&self.dock.cfg);b.redraw();}
                }
            }
            Change::Pins(list) => {
                self.dock.replace_pins(list);
                self.sync_config(self.dock.hwnd, true);
                return true;
            }
            Change::Open => {
                self.open_settings();
                return true;
            }
            Change::EditWidgets(sel) => {
                self.open_widget_editor(sel);
                return true;
            }
            Change::Restart => {
                return !restart();
            }
            Change::OpenConfig => {
                shell::launch(&config::path());
                return true;
            }
            Change::ResetAnimations => {
                self.dock.update_config(fly_settings::reset_animations);
            }
            Change::ResetAll => {
                if self.dock.cfg.clock_pattern!=config::CLOCK_DEFAULT{
                    self.on_settings(Change::ClockPattern(config::CLOCK_DEFAULT.into()));
                }
                // one change at a time, so each gets the same follow-up as when it is set by hand
                for (k, v) in fly_settings::defaults_differing(self.dock.config()) {
                    self.on_settings(Change::Set(k, v, true));
                }
                return true;
            }
            Change::Set(k, v, d) => {
                done = d;
                if k == Key::SwitcherElevated && v >= 0.5 && !old.switcher_elevated {
                    let prompt = shell::wide(i18n::t("Start a separate Alt+Tab component as administrator whenever MacDock starts? Windows may ask for permission. The component exits when you turn this off or quit MacDock. MacDock itself keeps its current permissions."));
                    let owner = self.win.as_ref().map(|w|w.hwnd).unwrap_or_default();
                    let ok = unsafe { MessageBoxW(owner, windows::core::PCWSTR(prompt.as_ptr()),
                        w!("MacDock · Alt+Tab"), MB_YESNO | MB_DEFBUTTON2 | MB_ICONQUESTION) == IDYES };
                    if !ok {
                        if let Some(w) = self.win.as_mut() { w.sync_settings(&old); }
                        return true;
                    }
                }
                let changed = fly_settings::apply(&mut self.dock.cfg, k, v);
                if done { self.dock.cfg.save(); }
                self.dock.config_dirty |= changed || done;
                if !changed && !done {
                    return true;
                }
                let c = self.dock.config().clone();
                match k {
                    Key::ConfirmClose => close::configure(c.confirm_close),
                    Key::WidgetFrost if done => widgets::set_frost(c.widget_frost),
                    Key::DropShelf if !c.drop_shelf=>shelf::clear(),
                    Key::StagePair => stage::set_pair(c.stage_pair),
                    Key::StageSidebar => stage::set_sidebar(c.stage_sidebar),
                    Key::StageIconsOnly => stage::set_icons_only(c.stage_icons_only),
                    Key::Stage => {
                        if c.stage_manager!=stage::enabled(){stage::toggle();}
                        if c.stage_manager!=stage::enabled(){self.dock.update_config(|cfg|cfg.stage_manager=stage::enabled());}
                        self.update_fullscreen();
                    }
                    Key::UpdateCheck | Key::AutoInstall => update::enable(c.update_check, c.auto_install),
                    Key::WinSpotlight => winkey::set(c.win_spotlight),
                    Key::SpotlightHotkey => {
                        if old.spotlight_hotkey!=c.spotlight_hotkey && !set_spotlight_hotkey(c.spotlight_hotkey){
                            self.dock.update_config(|cfg|cfg.spotlight_hotkey=old.spotlight_hotkey);
                            let msg=shell::wide(i18n::t("Alt+Space is unavailable. Check other keyboard shortcuts."));
                            unsafe{MessageBoxW(self.win.as_ref().map(|w|w.hwnd).unwrap_or_default(),windows::core::PCWSTR(msg.as_ptr()),w!("MacDock"),MB_OK|MB_ICONWARNING);}
                        }
                    }
                    Key::Switcher | Key::SwitcherElevated | Key::AltBacktick | Key::ThisScreen | Key::PerWindow => switcher::configure(&c),
                    Key::MenuBarFullscreen | Key::PausePerScreen => self.update_fullscreen(),
                    Key::Genie | Key::FollowMotion | Key::ReduceMotion => {
                        if k==Key::FollowMotion{config::refresh_motion();}
                        self.sync_motion();
                    }
                    Key::InterfaceFont => {
                        gfx::set_interface_font(&c.interface_font);
                        if let Some(b) = self.bar.as_mut() { b.redraw(); }
                    }
                    Key::Language => {
                        i18n::set(&c.language);
                        if let Some(w) = &self.win {
                            let title = shell::wide(i18n::t("Dock Settings"));
                            unsafe { let _ = SetWindowTextW(w.hwnd, windows::core::PCWSTR(title.as_ptr())); }
                        }
                        if let Some(b) = self.bar.as_mut() {
                            b.redraw();
                        }
                    }
                    Key::HideTaskbar | Key::TaskbarGuard => {
                        taskbar::set_guard(c.taskbar_guard && c.hide_taskbar);
                        if c.hide_taskbar {
                            taskbar::hide();
                        } else {
                            taskbar::restore(false);
                        }
                    }
                    Key::MenuMaterial => if let Some(b) = self.bar.as_mut() { b.set_material(c.menu_material); },
                    Key::MenuLogo => if let Some(b) = self.bar.as_mut() { b.set_logo(&c.menu_logo); b.redraw(); },
                    Key::BarAutoHide | Key::InputState | Key::ClockFormat | Key::ShowVolume | Key::NetSpeed | Key::InlineTray | Key::TrayFavorites => {
                        if let Some(b)=self.bar.as_mut() {b.configure_status(&c);b.redraw();}
                        if k==Key::BarAutoHide{self.update_fullscreen();}
                        if matches!(k,Key::InlineTray|Key::TrayFavorites) && !self.fullscreen {tray::refresh_favorites();}
                    }
                    Key::MenuBarSolid => {
                        if let Some(b) = self.bar.as_mut() { b.set_solid_option(c.menu_bar_solid); }
                    }
                    Key::BatteryPct | Key::AiUsage | Key::TrayIcons => {
                        let (o, on) = match k {
                            Key::BatteryPct => (menubar::BarOpt::BatteryPercent, c.battery_percent),
                            Key::AiUsage => (menubar::BarOpt::AiUsage, c.ai_usage),
                            _ => (menubar::BarOpt::TrayIcons, c.tray_icons),
                        };
                        if let Some(b) = self.bar.as_mut() {
                            b.set_option(o, on);
                        }
                        if k == Key::AiUsage {
                            if on && c.menu_bar {
                                ai_usage::start(c.claude_limit_5h, c.claude_usage_oauth, || {});
                            } else {
                                ai_usage::disable();
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        self.dock.settings_changed(&old, done);
        if old.secondary_docks != self.dock.cfg.secondary_docks || old.dock_position != self.dock.cfg.dock_position {
            self.reconcile_displays();
        }
        stage::set_dock_inset(self.dock.stage_inset());
        self.sync_config(self.dock.hwnd, done);
        self.apply_genie_timing();
        if done { snow::sync(&self.dock.cfg); }
        true
    }

    fn reconcile_displays(&mut self) {
        self.refresh_displays(false);
    }

    fn refresh_displays(&mut self, settled: bool) {
        // a side dock is one strip, on the monitor at that edge of the desktop. A bottom dock stays on
        // the primary, and SecondaryDocks adds the others.
        let edge = config::DockEdge::parse(&self.dock.cfg.dock_position);
        let primary = display::dock_monitor(edge);
        if settled && primary == self.dock.display {
            self.dock.apply_display();
        } else {
            self.dock.place_on(primary);
        }
        stage::set_dock_inset(self.dock.stage_inset());
        let wanted = if edge.vertical() || !self.dock.cfg.secondary_docks { Vec::new() } else { display::secondary() };
        self.secondary.retain_mut(|dock| {
            if let Some(d) = wanted.iter().find(|d| d.id == dock.display.id) {
                if settled || *d != dock.display { dock.display = *d; dock.apply_display(); }
                true
            } else {
                destroy_dock(dock);
                false
            }
        });
        for d in wanted {
            if self.secondary.iter().any(|dock| dock.display.id == d.id) { continue; }
            let hwnd = dock::create_window();
            dropfiles::register(hwnd);
            let mut dock = Dock::new(hwnd, self.dock.cfg.clone(), d);
            if self.desktop_motion { dock.desktop_transition(true); }
            dock.start();
            self.secondary.push(dock);
        }
        overlay::set_docks(std::iter::once(self.dock.hwnd).chain(self.secondary.iter().map(|d|d.hwnd)));
    }

    // Propagate a saved change before another screen handles input and saves its copy.
    fn sync_config(&mut self, source: HWND, relayout: bool) {
        let cfg = if source == self.dock.hwnd {
            if !std::mem::take(&mut self.dock.config_dirty) {return;}
            if self.secondary.is_empty() && (self.win.is_none() || self.win_widgets){return;}
            self.dock.cfg.clone()
        } else {
            let Some(d) = self.secondary.iter_mut().find(|d| d.hwnd == source) else { return };
            if !std::mem::take(&mut d.config_dirty) { return; }
            self.dock.mirror_config(&d.cfg, relayout);
            self.dock.cfg.clone()
        };
        if let Some(w)=self.win.as_mut().filter(|_| !self.win_widgets){w.sync_settings(&cfg);}
        for d in &mut self.secondary { if d.hwnd != source { d.mirror_config(&cfg, relayout); } }
    }

    fn sync_motion(&mut self){
        let reduced=self.dock.cfg.motion_reduced();
        widgets::reduce_motion(reduced);
        if let Some(b)=self.bar.as_mut(){b.set_reduce_motion(reduced);}
        if self.dock.cfg.play_transitions(){
            if self.genie.is_none(){
                let mut g=genie::Genie::new();
                g.start();
                self.genie=Some(g);
                self.update_fullscreen();
            }
        }else if let Some(mut g)=self.genie.take(){g.stop();}
        self.apply_genie_timing();
        snow::sync(&self.dock.cfg);
        for d in std::iter::once(&mut self.dock).chain(self.secondary.iter_mut()){d.wake();}
    }

    fn apply_genie_timing(&mut self) {
        let c = self.dock.config();
        switcher::search_host(self.dock.hwnd,c.window_search);
        flyout::set_motion(!c.motion_reduced());
        crate::backdrop::PANEL_LIVE.store(c.live_glass && platform::features().live_glass, std::sync::atomic::Ordering::Relaxed);
        let secs = (c.genie_secs(false), c.genie_secs(true));
        if let Some(g) = self.genie.as_mut() {
            g.secs = secs;
            g.simple_zoom=c.simple_zoom;
        }
    }

    fn handle(&mut self, e: Ev) -> bool {
        match e {
            Ev::Dock(source, de) => {
                // The periodic desktop render can stall the entire animation.
                // Leave explicit wallpaper changes alone.
                if matches!(de, DockEv::WallpaperCheck) {
                    if source == self.dock.hwnd && self.fly.is_none() && !self.defer_scans()
                        && !overview::awake() && !switcher::active() && !flyout::fading() {
                        let sig = gfx::wallpaper_sig();
                        gfx::wallpaper_probe(|| {
                            self.dock.check_wallpaper(sig);
                            for d in &mut self.secondary { d.check_wallpaper(sig); }
                        });
                    }
                    return true;
                }
                let primary = source == self.dock.hwnd;
                if primary && matches!(de, DockEv::Edge) && geometry_changed() {
                    self.update_fullscreen();
                }
                if !primary && matches!(de, DockEv::DisplayChanged) {
                    // A DPI change can be delivered only to the window on the affected monitor.
                    self.dock.handle(DockEv::DisplayChanged);
                    return true;
                }
                if primary && matches!(de, DockEv::DisplaySettled) {
                    desktop_slide::cancel();
                    self.dock.handle(de);
                    gfx::forget_desktop();
                    flyout::forget_backdrop();
                    picker::hide();
                    self.refresh_displays(true);
                    stage::displays_settled();
                    self.update_fullscreen();
                    return true;
                }
                if primary && matches!(de, DockEv::Backdrop(true)) {
                    for d in &mut self.secondary { d.handle(DockEv::Backdrop(true)); }
                }
                if primary && matches!(de, DockEv::Refresh) {
                    if self.fly.is_none() && self.win.is_none() {flyout::release_closed_panels();}

                    if let Some(pid) = taskbar::explorer_pid() {
                        if self.explorer_pid != Some(pid) {
                            self.explorer_pid = Some(pid);
                            if let Some(g) = &mut self.genie { g.handle(genie::GenieEv::Display); }
                            gfx::forget_desktop();
                            flyout::forget_backdrop();
                            if let Some(b) = self.bar.as_mut() {
                                b.shell_restarted();
                            }
                            self.dock.shell_restarted();
                            for d in &mut self.secondary { d.shell_restarted(); }
                        }
                        if let Some(b) = self.bar.as_mut() {
                            b.ensure_reservation();
                        }
                        self.dock.ensure_reservation();
                        for d in &mut self.secondary { d.ensure_reservation(); }
                    }
                    // Explorer's ABN_FULLSCREENAPP is unreliable with its taskbar hidden: ask on every refresh
                    self.update_fullscreen();
                    update::poll_if_idle(|| self.safe_to_update());
                    widgets::check_weather_animation();
                    // Share weather data with the first configured weather card.
                    if snow::sync(self.dock.config()) {
                        self.dock.wake();
                        for d in &mut self.secondary { d.wake(); }
                    }
                }
                let press=matches!(de,DockEv::Down(..));
                let release=matches!(de,DockEv::Up(..) | DockEv::DiscardPress | DockEv::CancelPress);
                let action = if primary { self.dock.handle(de) } else {
                    let Some(d) = self.secondary.iter_mut().find(|d| d.hwnd == source) else { return true };
                    d.handle(de)
                };
                if press {
                    if let Some(g)=self.genie.as_mut(){
                        g.cancel_press();
                        let dock=if primary{Some(&self.dock)}else{self.secondary.iter().find(|d|d.hwnd==source)};
                        if let Some(d)=dock{
                            if let Some((h, single))=d.motion_press_target(){
                                if let Some(icon)=d.live_target(h){g.prime_press(h,icon,d.pour(),single);}
                            }
                        }
                    }
                }
                self.sync_config(source, true);
                let keep=action.is_none_or(|a|self.act(a,source));
                if release{if let Some(g)=self.genie.as_mut(){g.cancel_press();}}
                return keep;
            }
            Ev::Stage(h,msg,wp,_) if stage::geometry(h,msg,wp)=>self.update_fullscreen(),
            Ev::Stage(h,msg,wp,p)=>stage::event(h,msg,wp,p,self.genie.as_mut()),
            Ev::Foreground(h) => {
                shell::observe_placement(HWND(h as *mut _));
                stage::foreground(HWND(h as *mut _));
                desktop_slide::foreground_changed(HWND(h as *mut _));
                // another window came to the front: a full-screen app arrived or was left. The refresh timer
                // asks too, but only every 3 s while the dock is away
                self.update_fullscreen();
                for d in &mut self.secondary { d.on_foreground(HWND(h as *mut _)); }
                // Keep the desktop below any in-flight Dock transition.
                self.desktop_pending=is_desktop(HWND(h as *mut _));
                if !self.desktop_pending {self.keep_over_desktop(HWND(h as *mut _));}
                if !unsafe { IsIconic(HWND(h as *mut _)) }.as_bool() {
                    let _ = genie::take_hidden(&[HWND(h as *mut _)]);
                }
                self.dock.on_foreground(HWND(h as *mut _));
                if let Some(b) = self.bar.as_mut() {
                    b.on_foreground(HWND(h as *mut _));
                }
                if let Some(g) = self.genie.as_mut() {
                    g.on_foreground_or_moved(HWND(h as *mut _));
                }
            }
            Ev::MoveSizeEnd(h) => {
                self.update_fullscreen();
                stage::moved(HWND(h as *mut _));
                if let Some(g) = self.genie.as_mut() {
                    g.on_foreground_or_moved(HWND(h as *mut _));
                }
            }
            Ev::Bar(be) => {
                let Some(b) = self.bar.as_mut() else { return true };
                b.auto_hide_dock = self.dock.auto_hide();
                b.effect = fly_settings::EFFECTS.iter().position(|&s| s == self.dock.config().precipitation).unwrap_or(0);
                match b.handle(be, &self.dock) {
                    Some(menubar::BarAct::Quit) => return false,

                    Some(menubar::BarAct::ToggleAutoHide) => {
                        let on = !self.dock.auto_hide();
                        self.dock.set_auto_hide(on);
                    }
                    Some(menubar::BarAct::Fullscreen) => self.update_fullscreen(),
                    Some(menubar::BarAct::Option(o, on)) => {
                        let c = self.dock.update_config(|c| match o {
                            menubar::BarOpt::BatteryPercent => c.battery_percent = on,
                            menubar::BarOpt::AiUsage => c.ai_usage = on,
                            menubar::BarOpt::TrayIcons => c.tray_icons = on,
                        });
                        if o == menubar::BarOpt::AiUsage {
                            if on {
                                ai_usage::start(c.claude_limit_5h, c.claude_usage_oauth, || {});
                            } else {
                                ai_usage::disable();
                            }
                        }
                    }
                    Some(menubar::BarAct::Flyout(kind, r)) => self.toggle_flyout(kind, r),
                    Some(menubar::BarAct::Overview) => overview::open(),
                    Some(menubar::BarAct::OpenSettings) => self.open_settings(),
                    None => {}
                }
            }
            Ev::Fly(h, fe) if self.win.as_ref().is_some_and(|w| w.hwnd.0 as isize == h) => {
                // the Settings window: only its red light (or Esc) ends it
                if let Some(cmd) = self.win.as_mut().and_then(|w| w.handle(fe)) {
                    if matches!(cmd, flyout::Cmd::Close) {
                        if let Some(mut w) = self.win.take() {
                            w.close();
                        }
                    }
                }
            }
            Ev::Fly(h, fe) => {
                if let Some(cmd) = self.fly.as_mut().filter(|f| f.hwnd.0 as isize == h).and_then(|f| f.handle(fe)) {
                    if !matches!(cmd, flyout::Cmd::Manage(..) | flyout::Cmd::Pin(_) | flyout::Cmd::RenameFolder(..)
                        | flyout::Cmd::PreviewPin(..) | flyout::Cmd::PinAt(..) | flyout::Cmd::TrayOrder(_) | flyout::Cmd::TrayPins(_)) {
                        self.close_flyout();
                    }
                    match cmd {
                        flyout::Cmd::ActivateWindow(h,pid) => window_search::activate(h,pid),
                        flyout::Cmd::Launch(t) => {
                            let mon=display::cursor_work_area().0;
                            let point=windows::Win32::Foundation::POINT{x:(mon.left+mon.right)/2,y:(mon.top+mon.bottom)/2};
                            let id=display::at_point(point).id;
                            self.secondary.iter_mut().find(|d|d.display.id==id).unwrap_or(&mut self.dock).library_start(&t);
                            shell::launch(&t);
                        }
                        flyout::Cmd::NativeTray => taskbar::open_native_tray(),
                        flyout::Cmd::TrayPins(pins) => {
                            if self.dock.cfg.tray_favorites && self.dock.cfg.tray_pins!=pins{
                                self.dock.update_config(|c| c.set_tray_pins(pins));
                                self.sync_config(self.dock.hwnd,false);
                                if let Some(b)=self.bar.as_mut(){b.configure_status(&self.dock.cfg);b.redraw();}
                            }
                        }
                        flyout::Cmd::TrayOrder(order) => {
                            if self.dock.cfg.tray_order != order {
                                self.dock.update_config(|c| c.tray_order = order);
                                self.sync_config(self.dock.hwnd, false);
                            }
                        }
                        flyout::Cmd::Overview => overview::open(),
                        flyout::Cmd::Stage => return self.on_settings(fly_settings::Change::Set(fly_settings::Key::Stage,if stage::enabled(){0.}else{1.},true)),
                        flyout::Cmd::Notices => push(Ev::Notices),
                        flyout::Cmd::PreviewPin(x,y)=>{
                            if let Some(d)=std::iter::once(&mut self.dock).chain(self.secondary.iter_mut()).find(|d|d.accepts_pin(x,y)){
                                d.peek(0.9);
                            }
                        }
                        flyout::Cmd::PinAt(t,x,y)=>{
                            if std::iter::once(&self.dock).chain(self.secondary.iter()).any(|d|d.accepts_pin(x,y)){
                                self.close_flyout();
                                self.dock.pin(&t);
                                self.sync_config(self.dock.hwnd,true);
                                for d in std::iter::once(&mut self.dock).chain(self.secondary.iter_mut()){
                                    if d.accepts_pin(x,y){d.peek(1.5);}
                                }
                            }
                        }
                        flyout::Cmd::RenameFolder(old,new)=>{
                            self.dock.rename_app_folder(&old,&new);
                            self.sync_config(self.dock.hwnd,true);
                        }
                        flyout::Cmd::Pin(t) => {
                            self.dock.pin(&t);
                            self.sync_config(self.dock.hwnd, true);
                        }
                        flyout::Cmd::Manage(t, c) => {
                            let pinned = self.dock.cfg.pinned.iter().any(|p| shell::eq_ic(p, &t));
                            match apps::manage(HWND(h as *mut _), &t, c, pinned) {
                                apps::MenuChange::TogglePin => {
                                    if pinned { self.dock.unpin_spec(&t); } else { self.dock.pin(&t); }
                                    self.sync_config(self.dock.hwnd, true);
                                }
                                apps::MenuChange::RenameFolder => {
                                    if let Some(f)=self.fly.as_mut(){f.rename_folder(&t);}
                                }
                                apps::MenuChange::Metadata => {
                                    if let Some(f) = self.fly.as_mut() { f.apps_changed(); }
                                }
                                apps::MenuChange::Dismissed => {}
                            }
                        }
                        flyout::Cmd::Copy(s) => {
                            shell::copy_text(&s);
                        }
                        flyout::Cmd::Settings => self.open_settings(),
                        flyout::Cmd::OpenWifi => {
                            if let Some((_, r)) = self.bar.as_ref().and_then(|b| b.extra_span(menubar::Extra::Wifi)) {
                                self.toggle_flyout(menubar::Extra::Wifi, r);
                            }
                        }
                        _ => {}
                    }
                }
            }
            Ev::Settings(ch) => return self.on_settings(ch),
            Ev::StageSwitch(key,pid) => {
                if let Some(wins) = switcher::take_stage(key, pid) {
                    let h = wins[0];
                    self.switch_to(h);
                    if !stage::activate_direct(h) {
                        switcher::activate_selection(&wins);
                    }
                }
            }
            Ev::OverviewPick(h,pid) => {
                if pid!=0 && shell::window_pid(h)==pid {
                    self.switch_to(h);
                    if stage::activate_parked(h) { return true; }
                    if unsafe { IsIconic(h) }.as_bool() {
                        let (icon,pour)=self.icon_for(h,None);
                        if let Some(g)=self.genie.as_mut() { g.restore(h,vec![h],icon,pour); }
                        else { genie::restore_async(h,vec![h]); }
                    } else { shell::activate(h); }
                }
            }
            Ev::DesktopMenu(x,y)=>{
                self.close_flyout();
                let (_,dpi)=display::cursor_work_area();
                use menu::Entry;
                let entries=[Entry::named("桌面概览"),Entry::named("应用程序"),Entry::named("搜索").gesture("Alt+Space"),
                    Entry::Sep,Entry::named("编辑小组件…"),Entry::named("通知中心").gesture("Ctrl+Alt+N"),
                    Entry::Sep,Entry::named("程序坞设置…")];
                match menu::popup(self.dock.hwnd,&entries,menu::Anchor::Point(x,y),dpi) {
                    Some(0)=>overview::open(),
                    Some(1)=>self.open_launchpad(),
                    Some(2)=>self.open_spotlight(),
                    Some(4)=>self.open_widget_editor(0),
                    Some(5)=>push(Ev::Notices),
                    Some(7)=>self.open_settings(),
                    _=>{}
                }
            }
            Ev::Spotlight => self.open_spotlight(),
            Ev::MotionChanged=>{if self.dock.cfg.follow_motion && config::refresh_motion(){self.sync_motion();}}
            Ev::WindowSearch => {
                if self.dock.cfg.window_search{
                    self.close_flyout();
                    let content=Box::new(spotlight::Spotlight::windows(!self.dock.cfg.motion_reduced()));
                    let dpi=self.dock.dpi;
                    self.fly=Some(flyout::Flyout::open(menubar::Extra::Spotlight,content,0,(80.*dpi) as i32,dpi));
                }
            }
            Ev::Notices=>{
                let right=unsafe{GetSystemMetrics(SM_CXSCREEN)}-10;
                if self.bar.is_some(){self.toggle_flyout(menubar::Extra::Notifications,right);}
                else {
                    let same=self.fly.as_ref().is_some_and(|f|f.kind==menubar::Extra::Notifications);
                    self.close_flyout();
                    if !same {self.fly=Some(flyout::Flyout::open(menubar::Extra::Notifications,Box::new(badges::Center::new()),right,8,self.dock.dpi));}
                }
            }
            Ev::StageTap(x,y,down)=>stage::tap(POINT{x,y},down),
            Ev::Genie(ge) => {
                if genie::maintenance(&ge) && (self.defer_scans() || switcher::active() ||
                    overview::awake() || flyout::fading()) {
                    // Both maintenance timers are periodic. Leave them armed.
                    return true;
                }
                if let Some(g) = self.genie.as_mut() {
                    g.handle(ge);
                }
            }
        }
        self.sync_config(self.dock.hwnd, true);
        true
    }
}

fn destroy_dock(d: &mut Dock) {
    d.shutdown();
    dropfiles::unregister(d.hwnd);
    unsafe { let _ = DestroyWindow(d.hwnd); }
}

#[cfg(test)]
mod monitor_tests {
    use super::*;

    #[test]
    #[ignore = "requires an interactive Windows desktop with an extended display"]
    fn secondary_toggle_preserves_primary_and_does_not_quit() {
        let displays = display::secondary();
        assert!(!displays.is_empty(), "connect an extended display");
        unsafe { let _ = windows::Win32::System::Ole::OleInitialize(None); }
        let hwnd = dock::create_window();
        let mut cfg = Config::default();
        cfg.auto_hide = true; // do not reserve work area or alter the running shell in this test
        cfg.hide_taskbar = false;
        cfg.badges = false;
        let mut app = App { dock: Dock::new(hwnd, cfg, display::Display::primary()), secondary: Vec::new(),
            genie: None, bar: None, fly: None, win: None, win_widgets: false, fullscreen: false, fs_window: None, primary_owner:None, screens:game::Screens::default(), bar_away: false, explorer_pid: None, desktop_pending:false, desktop_motion:false, started: [false; 3] };
        app.reconcile_displays();
        assert_eq!(app.secondary.len(), displays.len());
        let first = app.secondary[0].hwnd;
        app.reconcile_displays();
        assert_eq!(app.secondary[0].hwnd, first);
        app.dock.cfg.secondary_docks = false;
        app.reconcile_displays();
        assert!(app.secondary.is_empty());
        unsafe {
            assert!(!IsWindow(first).as_bool());
            assert!(IsWindow(hwnd).as_bool());
            assert!(!PeekMessageW(&mut MSG::default(), HWND::default(), WM_QUIT, WM_QUIT, PM_NOREMOVE).as_bool());
            DestroyWindow(hwnd).unwrap();
            windows::Win32::System::Ole::OleUninitialize();
        }
    }
}

/// Start a fresh copy that waits for this one to quit (the caller then returns false to end the loop).
fn restart()->bool {
    if !note_editor::allow_exit() {return false;}
    let Ok(exe)=std::env::current_exe() else{return false;};
    let mut cmd=std::process::Command::new(exe);
    cmd.arg("--restart");
    if stage::enabled(){cmd.arg("--stage");}
    cmd.spawn().is_ok()
}

/// Below medium integrity (a Low Mandatory Label on the exe or its folder carries over to the process).
fn low_integrity() -> bool {
    use windows::Win32::Security::{GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TokenIntegrityLevel, TOKEN_MANDATORY_LABEL, TOKEN_QUERY};
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    unsafe {
        let mut tok = windows::Win32::Foundation::HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut tok).is_err() {
            return false;
        }
        let mut buf = [0u8; 128];
        let mut n = 0u32;
        let ok = GetTokenInformation(tok, TokenIntegrityLevel, Some(buf.as_mut_ptr() as *mut _), buf.len() as u32, &mut n).is_ok();
        let _ = windows::Win32::Foundation::CloseHandle(tok);
        if !ok {
            return false;
        }
        let label = &*(buf.as_ptr() as *const TOKEN_MANDATORY_LABEL);
        let count = *GetSidSubAuthorityCount(label.Label.Sid) as u32;
        *GetSidSubAuthority(label.Label.Sid, count - 1) < 0x2000
    }
}

fn class_of(h: HWND) -> String {
    let mut cls = [0u16; 64];
    let n = unsafe { GetClassNameW(h, &mut cls) } as usize;
    String::from_utf16_lossy(&cls[..n])
}

fn is_desktop(h: HWND) -> bool {
    // Called every desktop animation tick. Both names are seven UTF-16
    // units; leave room for an extra unit so a longer prefix cannot match.
    let mut buf = [0u16; 9];
    let length = unsafe { GetClassNameW(h, &mut buf) };
    length == 7 &&
        (buf[..7].iter().copied().eq("Progman".encode_utf16()) ||
         buf[..7].iter().copied().eq("WorkerW".encode_utf16()))
}

/// The desktop sits above every app window (show desktop is on), not at the bottom as usual. The first
/// visible, uncloaked, non-topmost window from the top tells: the desktop itself, or an app.
fn desktop_raised() -> bool {
    use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
    unsafe {
        let me = std::process::id();
        let mut h = GetTopWindow(None).unwrap_or_default();
        while !h.0.is_null() {
            let ex = GetWindowLongPtrW(h, GWL_EXSTYLE);
            let mut cloaked = 0u32;
            let _ = DwmGetWindowAttribute(h, DWMWA_CLOAKED, &mut cloaked as *mut u32 as *mut _, 4);
            if IsWindowVisible(h).as_bool() && cloaked == 0 && shell::window_pid(h) != me {
                if is_desktop(h) {
                    // The last app was minimized: a normal bottom-band desktop
                    // is now first among visible windows. That isn't Win+D.
                    return ex & WS_EX_TOPMOST.0 as isize != 0;
                }
                if !IsIconic(h).as_bool() && ex & WS_EX_TOPMOST.0 as isize == 0 && ex & WS_EX_TOOLWINDOW.0 as isize == 0 {
                    return false;
                }
            }
            h = GetWindow(h, GW_HWNDNEXT).unwrap_or_default();
        }
        false
    }
}

/// Retain a video on another display while focusing an app elsewhere.
/// A local ordinary window always takes precedence over a previous owner.
fn screen_owner<T:Copy>(front:Option<T>,previous:Option<T>,local:bool,still_full:impl FnOnce(T)->bool)->Option<T>{
    front.or_else(||if local{None}else{previous.filter(|&p|still_full(p))})
}

#[test]
fn fullscreen_is_kept_only_on_the_display_with_the_video(){
    assert_eq!(screen_owner(Some(2),Some(1),true,|_|panic!()),Some(2));
    assert_eq!(screen_owner(None,Some(1),true,|_|panic!()),None);
    assert_eq!(screen_owner(None,Some(1),false,|_|true),Some(1));
    assert_eq!(screen_owner(None,Some(1),false,|_|false),None);
    assert_eq!(screen_owner(None,None::<i32>,false,|_|panic!()),None);
}

/// The full-screen window in front, with its rect. `last` is the one found the time before: while a window of
/// ours is in front (a dock menu takes the focus while it is open, Settings) or none is (between two windows), it
/// still counts for as long as it is there and full screen. Otherwise right-clicking the dock while it is up over
/// a full-screen app would end game mode under it, and menu bar and widgets would flash up over the app.
fn fullscreen_window(last: Option<HWND>) -> Option<(HWND, RECT)> {
    use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
    unsafe {
        let fg = GetForegroundWindow();
        if fg.0.is_null() || shell::window_pid(fg) == std::process::id() {
            let h = last.filter(|&h| IsWindowVisible(h).as_bool() && !IsIconic(h).as_bool())?;
            let mut cloaked = 0u32;
            let _ = DwmGetWindowAttribute(h, DWMWA_CLOAKED, &mut cloaked as *mut u32 as *mut _, 4);
            if cloaked != 0 {
                return None; // on another virtual desktop now
            }
            return fullscreen_rect(h).map(|r| (h, r));
        }
        fullscreen_rect(fg).map(|r| (fg, r))
    }
}

fn window_monitor(h: HWND) -> Option<RECT> {
    use windows::Win32::Graphics::Gdi::*;
    if h.0.is_null() { return None; }
    unsafe {
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), &mut mi).as_bool().then_some(mi.rcMonitor)
    }
}

// F11 changes the *same* window. Piggyback on the existing edge timer, including
// while the full-screen dock is asleep. Avoid process lookup unless geometry changes.
fn geometry_changed() -> bool {
    use std::cell::Cell;
    thread_local! { static LAST: Cell<Option<(isize, RECT, isize)>> = const {Cell::new(None)}; }
    unsafe {
        let h = GetForegroundWindow();
        let mut r = RECT::default();
        if h.0.is_null() || GetWindowRect(h, &mut r).is_err() { return false; }
        let style = GetWindowLongPtrW(h,GWL_STYLE);
        let state = (h.0 as isize, r, style);
        if LAST.replace(Some(state)) == Some(state) { return false; }
        shell::observe_placement(h);
        true
    }
}

fn covers_screen(r: RECT, monitor: RECT, style: u32) -> bool {
    // Avoid treating an ordinary maximized window or its invisible borders as F11.
    if style & WS_CAPTION.0 == WS_CAPTION.0 || style & WS_MINIMIZE.0 != 0 { return false; }
    if style & WS_THICKFRAME.0 != 0 && style & WS_MAXIMIZE.0 != 0 && style & WS_POPUP.0 == 0 { return false; }
    [(r.left,monitor.left), (r.top,monitor.top), (r.right,monitor.right), (r.bottom,monitor.bottom)]
        .iter().all(|(a,b)| a.abs_diff(*b) <= 2)
}

#[test]
fn fullscreen_distinguishes_f11_from_maximize() {
    let m = RECT {left:-1920, top:-120, right:0, bottom:960};
    assert!(covers_screen(m,m,WS_POPUP.0 | WS_MAXIMIZE.0));
    assert!(covers_screen(RECT{top:-119,right:2,..m},m,WS_POPUP.0));
    assert!(!covers_screen(m,m,WS_OVERLAPPEDWINDOW.0 | WS_MAXIMIZE.0));
    assert!(!covers_screen(m,m,WS_THICKFRAME.0 | WS_MAXIMIZE.0));
    assert!(!covers_screen(RECT{bottom:907,..m},m,WS_POPUP.0));
    assert!(!covers_screen(m,m,WS_MINIMIZE.0));
}

/// Return canonical monitor coordinates, never a physical frame rounded by DPI.
fn fullscreen_rect(fg: HWND) -> Option<RECT> {
    use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute,DWMWA_CLOAKED,DWMWA_EXTENDED_FRAME_BOUNDS};
    unsafe {
        if fg.0.is_null() || !IsWindowVisible(fg).as_bool() || IsIconic(fg).as_bool()
            || GetWindowLongPtrW(fg, GWL_EXSTYLE) & WS_EX_TOOLWINDOW.0 as isize != 0 { return None; }
        let style = GetWindowLongPtrW(fg, GWL_STYLE) as u32;
        if style & WS_CAPTION.0 == WS_CAPTION.0 { return None; }
        let monitor = window_monitor(fg)?;
        let mut rect = RECT::default();
        GetWindowRect(fg, &mut rect).ok()?;
        if !covers_screen(rect, monitor, style) {
            DwmGetWindowAttribute(fg,DWMWA_EXTENDED_FRAME_BOUNDS, &mut rect as *mut RECT as _,std::mem::size_of::<RECT>() as u32).ok()?;
            if !covers_screen(rect, monitor, style) { return None; }
        }
        let mut cloaked = 0u32;
        let _ = DwmGetWindowAttribute(fg, DWMWA_CLOAKED, &mut cloaked as *mut u32 as _, 4);
        if cloaked != 0 { return None; }
        const OVERLAYS: [&str; 9] = [
            "ScreenClippingHost.exe", "SnippingTool.exe", "ScreenSketch.exe", "ShareX.exe", "Lightshot.exe",
            "Greenshot.exe", "PowerToys.ScreenRuler.exe", "PowerToys.PowerOCR.exe", "PowerToys.ColorPickerUI.exe",
        ];
        if shell::exe_name(shell::window_pid(fg)).is_some_and(|n| OVERLAYS.iter().any(|o| shell::eq_ic(o, &n))) {
            return None;
        }
        let mut cls = [0u16; 64];
        let n = GetClassNameW(fg, &mut cls) as usize;
        let cls = String::from_utf16_lossy(&cls[..n]);
        if ["Progman", "WorkerW", "Shell_TrayWnd"].contains(&cls.as_str()) {
            return None;
        }
        Some(monitor)
    }
}

/// Alt+Space opens Spotlight (macOS has Cmd+Space; Win+Space is taken by the keyboard layouts). A hotkey belongs to the
/// thread that registers it, so this runs on the main thread (at start and on each change), whose queue gets WM_HOTKEY.
/// Another app may already hold Alt+Space (Flow Launcher does): then the registration just fails and Spotlight is still on the menu bar.
fn set_spotlight_hotkey(on: bool)->bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::{RegisterHotKey, UnregisterHotKey, MOD_ALT, MOD_NOREPEAT, VK_SPACE};
    unsafe {
        if on {
            RegisterHotKey(HWND::default(), 1, MOD_ALT | MOD_NOREPEAT, VK_SPACE.0 as u32).is_ok()
        } else {
            UnregisterHotKey(HWND::default(), 1).is_ok()
        }
    }
}

fn main() {
    if std::env::args_os().nth(1).is_some_and(|s|s=="--taskbar-guard"){
        taskbar::guard::run();
        return;
    }
    if std::env::args_os().nth(1).is_some_and(|s|s=="--switcher-status") {
        std::process::exit(if switcher::status(){0}else{1});
    }
    if std::env::args_os().nth(1).is_some_and(|s|s=="--apply-update") {
        std::process::exit(if update::worker().is_ok(){0}else{1});
    }
    if std::env::args_os().nth(1).is_some_and(|s|s=="--self-test") {
        std::process::exit(if platform::self_test() {0} else {1});
    }
    if std::env::args_os().nth(1).is_some_and(|s|s=="--version") {
        use std::io::Write;
        let _=writeln!(std::io::stdout(),"MacDock {}",update::VERSION);
        return;
    }
    if std::env::args_os().nth(1).is_some_and(|v|v=="--gpu-meter-pipe") {
        power::serve_gpu();
        return;
    }
    if std::env::args_os().any(|a| a == "--restore") {
        // escape hatch if the dock was killed while the taskbar was hidden
        stage::recover();
        taskbar::restore(true);
        genie::restore_system_animation();
        return;
    }
    update::cleanup();
    // no console in a windows-subsystem exe: keep the last panic where it can be read
    std::panic::set_hook(Box::new(|info| {
        let _ = std::fs::create_dir_all(config::dir());
        let bt = std::backtrace::Backtrace::force_capture();
        let _ = std::fs::write(format!("{}\\panic.log", config::dir()), format!("{info}\n{bt}"));
        stage::recover();
        taskbar::restore(false);
        genie::recover_motion();
    }));
    // one dock at a time; the C# build uses the same name, so the two never run together
    // after "Restart MacDock" the old process may still be shutting down: wait for it a few seconds
    let tries = if std::env::args_os().any(|a| a == "--restart") { 200 } else { 1 }; // up to 20 s
    // Owning the mutex is what counts, not its name existing: a copy stuck on its way out (one thread caught in a
    // driver, 25 Nov 2026) still holds the name open after the thread that owned it is gone, and that is
    // WAIT_ABANDONED here, free to take, where testing the name alone kept every new copy out until a reboot.
    let mut _single = None;
    for i in 0..tries {
        if let Ok(m) = unsafe { CreateMutexW(None, false, w!("MacDock.Singleton")) } {
            use windows::Win32::Foundation::{WAIT_ABANDONED, WAIT_OBJECT_0};
            let w = unsafe { windows::Win32::System::Threading::WaitForSingleObject(m, 0) };
            if w == WAIT_OBJECT_0 || w == WAIT_ABANDONED {
                _single = Some(Ok::<_, windows::core::Error>(m));
                break;
            }
            unsafe {
                let _ = windows::Win32::Foundation::CloseHandle(m);
            }
        }
        if i + 1 < tries {
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }
    if _single.is_none() {
        return;
    }
    stage::recover();
    let mut cfg = Config::load();
    config::refresh_motion();
    stage::recover_interrupted(&mut cfg);
    if std::env::args_os().any(|a|a=="--no-stage"){cfg.stage_manager=false;}
    if std::env::args_os().any(|a|a=="--stage-icons"){cfg.stage_icons_only=true;}
    i18n::set(&cfg.language);
    gfx::load_fonts();
    gfx::set_interface_font(&cfg.interface_font);
    if low_integrity() {
        // Explorer refuses AppBars from a low-integrity process and %APPDATA% is read-only to it: this happens
        // when the exe sits in a folder with a Low Mandatory Label (e.g. a sandboxed build folder)
        unsafe {
            MessageBoxW(
                None,
                windows::core::PCWSTR(shell::wide(i18n::t("MacDock is running at low integrity, so it cannot reserve screen space or save settings.

Copy macdock.exe to a normal folder (for example %LOCALAPPDATA%\\Programs\\MacDock) and start it from there.")).as_ptr()),
                w!("Dock"),
                MB_OK | MB_ICONWARNING,
            );
        }
    }
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let _ = windows::Win32::System::Ole::OleInitialize(None); // drag and drop onto the dock
    }
    let _wallpaper_scope = gfx::wallpaper_ui();
    close::configure(cfg.confirm_close);
    switcher::configure(&cfg);
    taskbar::set_guard(cfg.taskbar_guard && cfg.hide_taskbar);
    if cfg.hide_taskbar {
        taskbar::hide();
    }else{
        taskbar::recover_if_needed();
    }
    let hwnd = dock::create_window();
    dropfiles::register(hwnd);
    let genie = cfg.play_transitions().then(genie::Genie::new);
    let bar = cfg.menu_bar.then(|| {
        let mut b = menubar::MenuBar::new(menubar::create_window(), cfg.tray_icons, cfg.ai_usage, cfg.battery_percent);
        b.set_logo(&cfg.menu_logo);
        b.configure_status(&cfg);
        b.set_solid_option(cfg.menu_bar_solid);
        b.set_reduce_motion(cfg.motion_reduced());
        b
    });
    if cfg.menu_bar && cfg.ai_usage {
        ai_usage::start(cfg.claude_limit_5h, cfg.claude_usage_oauth, || {});
    }
    widgets::set_frost(cfg.widget_frost);
    let want_widgets = cfg.desktop_widgets;
    let started = [cfg.menu_bar, want_widgets, cfg.claude_usage_oauth];
    let mut app = App { dock: Dock::new(hwnd, cfg, display::Display::primary()), secondary: Vec::new(), genie, bar, fly: None, win: None, win_widgets: false, fullscreen: false, fs_window: None, primary_owner:None, screens:game::Screens::default(), bar_away: false, explorer_pid: taskbar::explorer_pid(), desktop_pending:false, desktop_motion:false, started };
    app.apply_genie_timing();
    if app.dock.config().launchpad_style == "classic" {
        flyout::warm_backdrop(); // only the full-screen Launchpad draws over it (~8 MB at 1080p)
    }
    if let Some(b) = app.bar.as_mut() {
        b.start(); // reserve the top strip before the dock measures the work area
    }
    app.dock.start();
    app.reconcile_displays();
    if want_widgets {
        widgets::reduce_motion(app.dock.cfg.motion_reduced());
        widgets::start(); // after the bar and dock reserved their strips, so the work area is final
    }
    // Hover previews belong to Dock, independently of Alt+Tab.
    fan::start();
    picker::start();
    winkey::set(app.dock.config().win_spotlight);
    snow::sync(app.dock.config());

    hang::watch(hwnd);
    update::start(app.dock.cfg.update_check, app.dock.cfg.auto_install);
    stage::set_icons_only(app.dock.cfg.stage_icons_only);
    stage::set_pair(app.dock.cfg.stage_pair);
    stage::set_sidebar(app.dock.cfg.stage_sidebar);
    if !std::env::args_os().any(|a|a=="--no-stage") && (app.dock.cfg.stage_manager || std::env::args_os().any(|a|a=="--stage" || a=="--stage-icons")) {
        stage::startup();
        app.dock.cfg.stage_manager=stage::enabled();
    }
    if std::env::args_os().any(|a| a == "--settings") {
        app.open_settings();
    }
    if let Some(g) = app.genie.as_mut() {
        g.start();
    }
    app.update_fullscreen();
    if !app.fullscreen && app.bar.is_some(){tray::refresh_favorites();}
    let hooks: Vec<HWINEVENTHOOK> = OBSERVED_EVENTS
        .iter()
        .map(|&e| unsafe { SetWinEventHook(e, e, None, Some(on_win_event), 0, 0, WINEVENT_SKIPOWNPROCESS) })
        .collect();

    unsafe {
        if app.dock.cfg.spotlight_hotkey && !set_spotlight_hotkey(true){
            app.dock.cfg.spotlight_hotkey=false;
            if let Some(w)=app.win.as_mut().filter(|_|!app.win_widgets){w.sync_settings(&app.dock.cfg);}
        }
        // Optional target for Windows precision touchpad gesture mapping.
        use windows::Win32::UI::Input::KeyboardAndMouse::{RegisterHotKey,MOD_CONTROL,MOD_ALT,MOD_NOREPEAT,VK_F3};
        let notices_key=RegisterHotKey(HWND::default(),3,MOD_CONTROL|MOD_ALT|MOD_NOREPEAT,b'N' as u32).is_ok();
        let overview_key=RegisterHotKey(HWND::default(),2,MOD_CONTROL|MOD_ALT|MOD_NOREPEAT,VK_F3.0 as u32).is_ok();
        let mut msg = MSG::default();
        let mut scans = Vec::new();
        let mut events = Vec::new();
        let mut clock=frame_clock::FrameClock::new();
        'run: loop {
            // The last frame can end a flight without another Windows message.
            let animating = app.sync_desktop_motion() || stage::animating() || app.genie.as_ref().is_some_and(|g|g.busy());
            widgets::window_motion(animating);
            // Run before blocking in GetMessage after the last animation frame.
            if app.desktop_pending && !animating && !stage::switching() {
                app.desktop_pending=false;
                app.keep_over_desktop(GetForegroundWindow());
            }
            if !scans.is_empty() && !app.defer_scans() {
                for source in scans.drain(..) {
                    if source == app.dock.hwnd || app.secondary.iter().any(|d| d.hwnd == source) {
                        push(Ev::Dock(source, DockEv::Refresh));
                    }
                }
            }
            let empty=EVENTS.with(|q|q.borrow().is_empty());
            if empty && app.awake() {
                hang::mark(hang::FLUSH, 0, 0);
                clock.ready(true);
            } else if empty {
                // asleep: block until something happens
                hang::mark(hang::IDLE, 0, 0);
                match GetMessageW(&mut msg, HWND::default(), 0, 0).0 {
                    -1=>break,
                    0 if note_editor::allow_exit()=>break,
                    0=>continue,
                    _=>{}
                }
                if msg.message == WM_HOTKEY {
                    if msg.wParam.0==1 || (msg.wParam.0==winkey::SPOTLIGHT_TAP && app.dock.cfg.win_spotlight) {push(Ev::Spotlight);}
                    else if overview_key && msg.wParam.0==2 {overview::open();}
                    else if notices_key && msg.wParam.0==3 {push(Ev::Notices);}
                }
                hang::mark(hang::DISPATCH, msg.message, msg.hwnd.0 as isize);
                if !note_editor::handle_key(&msg) {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            // Do not let a flood of window messages monopolize a display frame.
            // Never drop input or timer messages: resume the pump on the next frame.
            let pumping = app.defer_scans().then(std::time::Instant::now);
            while PeekMessageW(&mut msg, HWND::default(), 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    if note_editor::allow_exit() {break 'run;}
                    continue;
                }
                if msg.message == WM_HOTKEY {
                    if msg.wParam.0==1 || (msg.wParam.0==winkey::SPOTLIGHT_TAP && app.dock.cfg.win_spotlight) {push(Ev::Spotlight);}
                    else if overview_key && msg.wParam.0==2 {overview::open();}
                    else if notices_key && msg.wParam.0==3 {push(Ev::Notices);}
                }
                hang::mark(hang::DISPATCH, msg.message, msg.hwnd.0 as isize);
                if !note_editor::handle_key(&msg) {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                if pumping.is_some_and(|t|t.elapsed().as_micros() >= 1800) { break; }
            }
            loop {
                EVENTS.with(|q| std::mem::swap(&mut events, &mut *q.borrow_mut()));
                if events.is_empty() {
                    break;
                }
                for e in events.drain(..) {
                    // Defer shell enumeration until the entire animation burst ends.
                    if let Ev::Dock(source, DockEv::Refresh) = &e {
                        if app.defer_scans() {
                            if !scans.contains(source) { scans.push(*source); }
                            continue;
                        }
                    }
                    hang::mark(hang::EVENT, ev_kind(&e), 0);
                    if !app.handle(e) && note_editor::allow_exit() {
                        break 'run;
                    }
                }
            }
            if update::finish_if_ready(|| app.safe_to_update()) { break 'run; }
            // Input can also cancel the flight before another frame is drawn.
            let sliding = app.sync_desktop_motion();
            if app.desktop_pending && !sliding && !stage::animating() && !stage::switching() && !app.genie.as_ref().is_some_and(|g|g.busy()) {
                app.desktop_pending=false;
                app.keep_over_desktop(GetForegroundWindow());
            }
            if app.awake() && clock.ready(false) {
                let t0 = std::time::Instant::now();
                hang::mark(hang::FRAME, 0, 0);
                let mut warm = app.dock.awake && app.dock.frame_and_motion_hint();
                for d in &mut app.secondary {
                    if d.awake { warm |= d.frame_and_motion_hint(); }
                }
                if warm {
                    if let Some(g) = app.genie.as_mut() { g.warm_device(); }
                }
                if stage::animating() { stage::frame(); }
                flyout::fade_frame();
                // an opening or moving flyout steps with the screen too
                for f in [app.fly.as_mut(), app.win.as_mut()].into_iter().flatten() {
                    if f.animating() {
                        f.anim_tick();
                    }
                }
                if overview::opening(){overview::opening_frame(app.fullscreen || overview::awake() || app.genie.as_ref().is_some_and(|g|g.busy()));}
                if desktop_slide::active() {
                    desktop_slide::frame(app.fullscreen || overview::awake(),
                        std::iter::once(&mut app.dock).chain(app.secondary.iter_mut()));
                }
                overview::frame();
                let t1 = std::time::Instant::now();
                hang::mark(hang::GENIE, 0, 0);
                if let Some(g) = app.genie.as_mut() {
                    g.track_icon(std::iter::once(&app.dock).chain(app.secondary.iter()));
                    g.frame();
                }
                clock.submitted((t1 - t0).as_secs_f64() * 1e3);
            }
        }
        desktop_slide::cancel();
        tray::finish_refresh();
        stage::off();
        overview::opening_frame(true);
        overview::close();
        for h in hooks {
            let _ = UnhookWinEvent(h);
        }
        if let Some(g) = app.genie.as_mut() {
            g.stop();
        }
        app.close_flyout();
        if let Some(b) = app.bar.as_mut() {
            b.shutdown();
        }
        for d in &mut app.secondary { destroy_dock(d); }
        app.dock.shutdown();
        gfx::forget_desktop();
        dropfiles::unregister(hwnd);
        taskbar::restore(false);
        let _ = DestroyWindow(hwnd);
    }
    // Our own clean-up is done (taskbar back, AppBars removed, config saved as it changed), so end here without the
    // DLL detach a return from main runs. On 25 Nov 2026 a quit for an update left this thread spinning at 100% of
    // a core in user mode after main returned, unkillable ("no running instance of the task") and holding the
    // mutex, so neither the update nor any later start could run until a reboot. ExitProcess kills the other
    // threads before DLL_PROCESS_DETACH, and a graphics driver's detach waiting on one of them is the usual way
    // that happens. Release the mutex first so a restart waiting on it starts at once.
    if let Some(Ok(m)) = _single {
        unsafe {
            let _ = windows::Win32::System::Threading::ReleaseMutex(m);
            let _ = windows::Win32::Foundation::CloseHandle(m);
        }
    }
    unsafe {
        use windows::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
        let _ = TerminateProcess(GetCurrentProcess(), 0);
    }
}

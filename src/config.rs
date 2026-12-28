//! This fork keeps %APPDATA%\MacDock-StCX\config.json separate from upstream.

use serde_json::{json, Map, Value};

/// Empty until the first manual reordering. Bound stale entries across sessions.
pub const ORDER_LIMIT: usize = 256;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MenuMaterial {
    #[default]
    Original,
    Frosted,
    Sheer,
    Solid,
}

impl MenuMaterial {
    pub const OPTIONS: [Self; 4] = [Self::Original, Self::Frosted, Self::Sheer, Self::Solid];
}

#[derive(Clone)]
pub struct Config {
    pub pinned: Vec<String>,
    pub dock_order: Vec<u64>,
    /// Opaque presentation keys only. Never used for launching or input.
    pub tray_order: Vec<[u64; 3]>,
    pub tray_pins: Vec<[u64; 3]>,
    // Remember whether pinning, rather than a user setting, revealed the icons.
    pub(crate) tray_auto_shown: bool,
    pub icon_size: f64,
    pub magnify: f64,
    /// Gap between the dock and the screen edge it sits on, in DIPs (0: the plate touches the edge).
    pub dock_gap: f64,
    /// Percent of the existing per-edge spacing. Independent of screen inset.
    pub icon_spacing: f64,
    /// Which screen edge the dock sits on: "left", "bottom" or "right".
    pub dock_position: String,
    pub hide_taskbar: bool,
    pub menu_bar: bool,
    pub menu_material: MenuMaterial,
    pub menu_auto_hide: bool,
    pub show_input: bool,
    pub clock_format: String,
    pub clock_pattern: String,
    pub show_trash: bool,
    pub confirm_close: bool,
    pub dock_opacity: f64,
    pub dock_material: String,
    pub reflections: bool,
    pub genie: bool,
    /// Put every app icon on a macOS-style squircle tile.
    pub icon_tiles: bool,
    /// Slide the dock away until the pointer touches the bottom edge (no space reserved for it).
    pub auto_hide: bool,
    pub quick_actions: bool,
    pub music_controls: bool,
    pub wheel_volume: bool,
    pub menu_logo: String,
    pub show_volume: bool,
    pub net_speed: bool,
    pub inline_tray: bool,
    pub widget_frost: f64,
    /// Red unread badges from window titles and Action Center toasts.
    pub badges: bool,
    /// Host the notification-area icons behind a ^ item in the menu bar.
    pub tray_icons: bool,
    /// A maximized window under the menu bar turns the bar solid (dark or light by theme), as macOS does; off keeps
    /// the bar as it is over every window.
    pub menu_bar_solid: bool,
    /// Claude Code / Codex token burn and limits in the menu bar, read from their local logs.
    pub ai_usage: bool,
    /// Tokens per 5-hour Claude block that count as 100% (Claude Code logs no limit itself). None = no %.
    pub claude_limit_5h: Option<u64>,
    /// Ask Anthropic's usage endpoint (with Claude Code's own login) for Claude's real 5-hour / weekly limits.
    pub claude_usage_oauth: bool,
    /// Dock item key → image or exe the user picked as its icon (right-click → Change Icon…).
    pub icon_overrides: Map<String, Value>,
    /// Up to 3 apps that ran unpinned and quit, newest first, shown after a divider like macOS
    /// ({Key, Launch, Exe, Aumid, Name}).
    pub recent: Vec<Value>,
    pub show_recents: bool,
    /// Ask GitHub for a newer MacDock release at start and every 6 hours (nothing installs without a click).
    pub update_check: bool,
    pub auto_install: bool,
    /// Hovering an app with two or more windows fans their snapshots out above its icon.
    pub window_fan: bool,
    /// A tap of the Windows key opens Spotlight instead of Start.
    pub win_spotlight: bool,
    /// Alt+Space opens Spotlight. On by default as it always was; off leaves the key to launchers such as Flow Launcher.
    pub spotlight_hotkey: bool,
    /// Christmas touches (snow, festive dock dots, calendar countdown): "auto" (December only), "on", "off"
    pub seasonal: String,
    /// snow drifting through the menu bar while the Christmas theme is on
    pub snow: bool,
    pub precipitation: String,
    /// A Downloads folder item before the Trash; click lists the newest files.
    pub downloads_stack: bool,
    /// A Batteries tile before Downloads: the charge of wireless mice, keyboards and headsets (wireless.rs).
    pub dock_batteries: bool,
    /// The battery percentage next to the battery icon (off like macOS; still shown at 20% or less).
    pub battery_percent: bool,
    /// Show a dock on secondary monitors, in addition to the primary monitor.
    pub secondary_docks: bool,
    pub stage_manager: bool,
    pub stage_sidebar: bool,
    pub stage_icons_only: bool,
    /// macOS-style widgets on the desktop (clock, date, battery, system).
    pub desktop_widgets: bool,
    // the widget layout is its own "Widgets" object (widget_cfg.rs), written by the widget window
    /// macOS-style Alt+Tab: one icon per app in a frosted panel (replaces the Windows switcher).
    pub app_switcher: bool,
    /// Opt in on this installation. Only the paired Alt+Tab component requests elevation.
    pub switcher_elevated: bool,
    /// Alt+Tab lists only the windows on the monitor it opens on (and the current virtual desktop always).
    pub switcher_this_screen: bool,
    /// Alt+Tab lists each window on its own (titled, in Z-order) instead of one icon per app.
    pub switcher_per_window: bool,
    /// Alt+` cycles through the windows of the app in front while the Alt+Tab switcher is on (Alt+Shift+` goes back).
    pub alt_backtick: bool,
    /// Duration, in milliseconds, for each direction.
    pub genie_ms: f64,
    pub restore_ms: f64,
    /// Multiplier on how fast icons grow and shrink under the pointer.
    pub magnify_speed: f64,
    /// How long a hidden dock lingers after the pointer leaves, in ms.
    pub hide_delay_ms: f64,
    /// Multiplier on how fast an auto-hiding dock slides in and out.
    pub hide_speed: f64,
    /// Snap instead of animating: magnification, auto-hide and a very short minimize.
    pub reduce_motion: bool,
    pub drag_windows: bool,
    pub folder_pins: bool,
    pub drag_downloads: bool,
    pub stage_pair: bool,
    pub tray_favorites: bool,
    pub pause_per_screen: bool,
    pub drop_shelf: bool,
    pub window_search: bool,
    pub overlap_hide: bool,
    pub dock_overflow: bool,
    pub guard_pins: bool,
    pub taskbar_guard: bool,
    pub simple_zoom: bool,
    pub follow_motion: bool,
    /// The dock's glass shows the app windows behind it, captured live (backdrop.rs). Off: the wallpaper only,
    /// for GPUs or drivers that struggle with window capture.
    pub live_glass: bool,
    /// An app's icon bounces while it starts, as on macOS (#18: some want it still).
    pub launch_bounce: bool,
    /// An app asking for attention (a new message) keeps bouncing until it is opened, instead of five times (#32).
    pub attention_repeat: bool,
    /// A colour laid over the dock's glass: "none" (clear, the default), "auto" (dark in Windows dark mode,
    /// light otherwise), "dark", "light" or "color" (dock_tint_color).
    pub dock_tint: String,
    /// For "color": blue, purple, pink, orange, green, or any "#RRGGBB".
    pub dock_tint_color: String,
    /// How strong the tint is, 0 to 1.
    pub dock_tint_strength: f64,
    /// Interface language: "auto" (follow Windows), "en", "id" or "zh-CN".
    pub language: String,
    pub interface_font: String,
    /// All apps: "apps" (the macOS 26 Apps window, the default) or "classic" (the full-screen Launchpad).
    pub launchpad_style: String,
    /// While a full-screen app is in front (a browser in F11, a video, a borderless game), resting the pointer on
    /// the bottom edge slides the dock up over it, as on macOS. Off (the default): the dock stays away until that
    /// app leaves.
    pub fullscreen_reveal: bool,
    /// "fan": rotating full-bleed cards, "framed": upright inset cards,
    /// "picker": horizontal live previews with titles and close buttons.
    pub window_preview: String,
    /// An app with two windows gets two running dots, with three or more three (off, the default: always one, as
    /// on macOS).
    pub window_dots: bool,
    /// Clicking the icon of the app in front goes to its next window when it has several (off, the default: the
    /// click minimizes them all, as it does for an app with one window).
    pub click_cycles: bool,
    /// The menu bar stays where it is, on top, while a full-screen app is in front (off, the default: it goes
    /// away with the dock until that app leaves). Exclusive full screen, which nothing can be drawn over, still
    /// sends it away.
    pub menu_bar_fullscreen: bool,
    /// Keys we don't know (written by a newer build) survive a save.
    extra: Map<String, Value>,
}

/// Allowed ranges (min, max) of the numeric settings.
pub const ICON_SIZE: (f64, f64) = (16.0, 128.0);
pub const MAGNIFY: (f64, f64) = (1.0, 3.0);
pub const MATERIALS: [&str;3]=["glass","frost","solid"];
pub const CLOCKS: [&str;6]=["auto","24h","seconds","12h","date","custom"];
pub const CLOCK_DEFAULT:&str="MM-dd ddd HH:mm:ss";

pub fn clock_pattern(s:&str)->Option<String>{
    let s=s.trim();
    if s.is_empty() || s.chars().count()>36 || s.chars().any(|c|c.is_control() || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')) {return None}
    Some(s.into())
}

pub const GENIE_MS: (f64, f64) = (150.0, 1500.0);
pub const HIDE_DELAY_MS: (f64, f64) = (0.0, 2000.0);
pub const SPEED: (f64, f64) = (0.25, 4.0);
/// Settings slider range for the gap under the dock, in DIPs
pub const DOCK_GAP: (f64, f64) = (0.0, 24.0);
pub const ICON_SPACING: (f64, f64) = (50.0, 200.0);

/// Stable choice values, in the order Settings shows them.
pub const LOGOS: [&str; 3] = ["windows", "apple", "custom"];
pub const PREVIEW_STYLES: [&str; 3] = ["fan", "framed", "picker"];
pub const POSITIONS: [&str; 3] = ["left", "bottom", "right"];

/// Screen edge the dock sits on.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DockEdge {
    Left,
    Bottom,
    Right,
}

impl DockEdge {
    pub fn parse(s: &str) -> Self {
        match s {
            "left" => Self::Left,
            "right" => Self::Right,
            _ => Self::Bottom,
        }
    }

    #[cfg(test)]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Bottom => "bottom",
            Self::Right => "right",
        }
    }

    /// Icons stack vertically on a side edge.
    pub fn vertical(self) -> bool {
        !matches!(self, Self::Bottom)
    }

    /// Which way magnification grows: left is +X, right is −X, bottom is −Y (up).
    #[cfg(test)]
    pub fn cross_sign(self) -> f64 {
        match self {
            Self::Left => 1.0,
            Self::Right | Self::Bottom => -1.0,
        }
    }
}

/// Centers of items laid out along the dock, in DIPs from the start of the content.
#[cfg(test)]
pub fn along_centers(widths: &[f64], gap: f64) -> Vec<f64> {
    let mut x = 0.0;
    let mut out = Vec::with_capacity(widths.len());
    for &w in widths {
        out.push(x + w / 2.0);
        x += w + gap;
    }
    out
}

/// Cross-axis position of an icon's top-left (x on a side dock, y on the bottom).
/// `outer` is the plate edge that touches the screen side: the bottom, the left, or the right.
/// A larger icon stays on that edge and grows inward (`cross_sign`).
pub fn icon_cross(edge: DockEdge, outer: f64, pad: f64, size: f64, bounce: f64) -> f64 {
    match edge {
        DockEdge::Left => outer + pad + bounce,
        DockEdge::Right | DockEdge::Bottom => outer - pad - size - bounce,
    }
}

static WINDOWS_MOTION:std::sync::atomic::AtomicBool=std::sync::atomic::AtomicBool::new(true);

pub fn refresh_motion()->bool{
    use windows::Win32::UI::WindowsAndMessaging::*;
    use windows::Win32::Foundation::BOOL;
    let mut on=BOOL(1);
    if unsafe{SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION,0,Some((&mut on as *mut BOOL).cast()),SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0))}.is_err(){return false;}
    WINDOWS_MOTION.swap(on.as_bool(),std::sync::atomic::Ordering::Relaxed)!=on.as_bool()
}

impl Config {
    pub(crate) fn set_tray_pins(&mut self, pins: Vec<[u64; 3]>) {
        if self.tray_pins.is_empty() && !pins.is_empty() && !self.inline_tray {
            self.inline_tray = true;
            self.tray_auto_shown = true;
        } else if pins.is_empty() && self.tray_auto_shown {
            self.inline_tray = false;
            self.tray_auto_shown = false;
        }
        self.tray_pins = pins;
    }

    pub(crate) fn show_inline_tray(&self) -> bool {
        self.inline_tray && (!self.tray_auto_shown || self.tray_favorites)
    }

    /// Resolution is runtime only. Never copy Windows preferences into the user's profile.
    pub fn system_motion_off(&self)->bool{
        self.follow_motion && !WINDOWS_MOTION.load(std::sync::atomic::Ordering::Relaxed)
    }
    pub fn motion_reduced(&self)->bool{self.reduce_motion || self.system_motion_off()}
    pub fn play_transitions(&self)->bool{self.genie && !self.system_motion_off()}

    /// Per-frame smoothing factor for a rate (1/s) scaled by a speed setting; 1 = jump there now.
    pub fn ease(&self, dt: f64, rate: f64, speed: f64) -> f64 {
        if self.motion_reduced() {
            1.0
        } else {
            1.0 - (-dt * rate * speed).exp()
        }
    }

    /// Genie length in seconds for a minimize (false) or a restore (true).
    /// The Christmas theme is on now: always, never, or (auto) through December.
    pub fn festive(&self) -> bool {
        match self.seasonal.as_str() {
            "on" => true,
            "off" => false,
            _ => unsafe { windows::Win32::System::SystemInformation::GetLocalTime() }.wMonth == 12,
        }
    }

    /// Resolved mode shared by all displays.
    pub fn snowing(&self) -> bool {
        !self.motion_reduced() && crate::snow::snowing()
    }

    pub fn genie_secs(&self, restore: bool) -> f64 {
        if self.motion_reduced() { 0.15 } else if restore {self.restore_ms / 1000.} else { self.genie_ms / 1000.0 }
    }
}

pub fn dir() -> String {
    // A test build keeps to a folder of its own: Config::from_value saves a config that has no AppsInDock yet, so
    // a round-trip test would otherwise replace the config.json of whoever runs `cargo test`, and the dock they
    // have running would pick that up (seen.json, the logs and the widget notes live here too).
    if cfg!(test) {
        return std::env::temp_dir().join(format!("macdock-test-{}", std::process::id())).to_string_lossy().into_owned();
    }
    format!("{}\\MacDock-StCX", std::env::var("APPDATA").unwrap_or_default())
}

pub fn path() -> String {
    format!("{}\\config.json", dir())
}

/// The dock's Apps item (macOS 26's Launchpad icon): opens the Apps window, or the full-screen Launchpad.
pub const APPS_ITEM: &str = "macdock:apps";

/// Values of DockTint, in the order Settings shows them.
pub const TINTS: [&str; 5] = ["none", "auto", "dark", "light", "color"];
/// Named DockTintColor values, in the order Settings shows them (macOS accent colours).
pub const TINT_COLORS: [(&str, (u8, u8, u8)); 5] =
    [("blue", (10, 132, 255)), ("purple", (191, 90, 242)), ("pink", (255, 55, 95)), ("orange", (255, 159, 10)), ("green", (48, 209, 88))];

#[cfg(test)]
mod tint_tests {
    use super::*;
    #[test]
    fn tint_defaults_clear_and_parses_colours() {
        let mut c = Config::default();
        assert_eq!(c.dock_tint_rgba(true), None, "clear glass by default, as in 0.7.0");
        c.dock_tint = "auto".into();
        assert_eq!(c.dock_tint_rgba(true), Some((36, 31, 28, 89)));
        assert_eq!(c.dock_tint_rgba(false), Some((249, 247, 245, 89)));
        c.dock_tint = "color".into();
        c.dock_tint_color = "#FF8000".into();
        c.dock_tint_strength = 1.0;
        assert_eq!(c.dock_tint_rgba(false), Some((255, 128, 0, 255)));
        c.dock_tint_strength = 0.0;
        assert_eq!(c.dock_tint_rgba(false), None);
        assert_eq!(tint_rgb("Purple"), Some((191, 90, 242)));
        assert_eq!(tint_rgb("#12345"), None);
        assert_eq!(tint_rgb("nope"), None);
        let v = Config::from_value(Some(serde_json::json!({"DockTint": "dark", "DockTintColor": "#00ff00", "DockTintStrength": 3.0, "AppsInDock": true}))).unwrap();
        assert_eq!((v.dock_tint.as_str(), v.dock_tint_color.as_str(), v.dock_tint_strength), ("dark", "#00ff00", 1.0));
        let back = Config::from_value(Some(v.to_value())).unwrap();
        assert_eq!(back.dock_tint, "dark");
    }
}

/// A DockTintColor as RGB: a name from TINT_COLORS or "#RRGGBB".
pub fn tint_rgb(s: &str) -> Option<(u8, u8, u8)> {
    if let Some(&(_, c)) = TINT_COLORS.iter().find(|(n, _)| n.eq_ignore_ascii_case(s)) {
        return Some(c);
    }
    let h = s.strip_prefix('#')?;
    if h.len() != 6 || !h.is_ascii() {
        return None;
    }
    let p = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).ok();
    Some((p(0)?, p(2)?, p(4)?))
}

impl Config {
    /// The colour laid over the dock's glass (RGBA), or None for clear glass.
    pub fn dock_tint_rgba(&self, system_dark: bool) -> Option<(u8, u8, u8, u8)> {
        const DARK: (u8, u8, u8) = (36, 31, 28);
        const LIGHT: (u8, u8, u8) = (249, 247, 245);
        let rgb = match self.dock_tint.as_str() {
            "auto" => if system_dark { DARK } else { LIGHT },
            "dark" => DARK,
            "light" => LIGHT,
            "color" => tint_rgb(&self.dock_tint_color)?,
            _ => return None,
        };
        let a = (self.dock_tint_strength.clamp(0.0, 1.0) * 255.0).round() as u8;
        (a > 0).then_some((rgb.0, rgb.1, rgb.2, a))
    }
}

impl Default for Config {
    fn default() -> Self {
        Config {
            pinned: [
                r"shell:AppsFolder\Microsoft.Windows.Explorer",
                APPS_ITEM,
                r"shell:AppsFolder\Chrome",
                r"shell:AppsFolder\Microsoft.OutlookForWindows_8wekyb3d8bbwe!Microsoft.OutlookforWindows",
                r"shell:AppsFolder\Microsoft.WindowsTerminal_8wekyb3d8bbwe!App",
                r"shell:AppsFolder\Microsoft.VisualStudioCode",
                r"shell:AppsFolder\com.squirrel.Discord.Discord",
                r"shell:AppsFolder\windows.immersivecontrolpanel_cw5n1h2txyewy!microsoft.windows.immersivecontrolpanel",
            ]
            .iter()
            .map(|s| s.to_string())
            .collect(),
            dock_order: Vec::new(),
            tray_order: Vec::new(),
            tray_pins: Vec::new(),
            tray_auto_shown: false,
            icon_size: 38.0,
            magnify: 1.55,
            dock_gap: 5.0,
            icon_spacing: 100.,
            dock_position: "bottom".into(),
            hide_taskbar: true,
            menu_bar: true,
            menu_material: MenuMaterial::Original,
            menu_auto_hide:false,
            show_input:false,
            clock_format:"auto".into(),
            clock_pattern:CLOCK_DEFAULT.into(),
            show_trash:true,
            confirm_close:true,
            dock_opacity:1.,
            dock_material:"glass".into(),
            reflections:false,
            genie: true,
            icon_tiles: false,
            auto_hide: false,
            quick_actions: true,
            music_controls: true,
            wheel_volume: true,
            menu_logo: "windows".into(),
            show_volume: true,
            net_speed: false,
            inline_tray: false,
            widget_frost: 65.0,
            badges: true,
            tray_icons: true,
            menu_bar_solid: false,
            ai_usage: false, // Local agent logs are opt-in.
            claude_limit_5h: None,
            claude_usage_oauth: false,
            icon_overrides: Map::new(),
            recent: Vec::new(),
            show_recents: true,
            update_check: false,
            auto_install: false,
            window_fan: true,
            win_spotlight: false,
            spotlight_hotkey: true, // as it has always been; Flow Launcher and the like can ask for the key off
            seasonal: "auto".into(),
            snow: true,
            precipitation: "weather".into(),
            downloads_stack: true,
            dock_batteries: true,
            desktop_widgets: true,
            app_switcher: true,
            switcher_elevated: false,
            switcher_this_screen: false, // opt in: existing multi-monitor setups keep the all-screens list
            switcher_per_window: false, // opt in: the one-icon-per-app list stays the default
            alt_backtick: true,
            battery_percent: false,
            secondary_docks: true,
            stage_manager: false,
            stage_sidebar: false,
            stage_icons_only: false,
            genie_ms: 500.0,
            restore_ms: 500.0,
            magnify_speed: 1.0,
            hide_delay_ms: 350.0,
            hide_speed: 1.0,
            reduce_motion: false,
            drag_windows: true,
            folder_pins: true,
            drag_downloads: true,
            stage_pair: true,
            tray_favorites: true,
            pause_per_screen: true,
            drop_shelf: false,
            window_search: true,
            overlap_hide: false,
            dock_overflow: false,
            guard_pins: false,
            taskbar_guard: false,
            simple_zoom: false,
            follow_motion: false,
            live_glass: true,
            launch_bounce: true,
            attention_repeat: false,
            dock_tint: "none".into(),
            dock_tint_color: "blue".into(),
            dock_tint_strength: 0.35,
            language: "auto".into(),
            interface_font: "auto".into(),
            launchpad_style: "apps".into(),
            // the window and full-screen options are opt in: an upgraded dock acts as it did until they are turned on
            fullscreen_reveal: false,
            window_preview: "fan".into(),
            window_dots: false,
            click_cycles: false,
            menu_bar_fullscreen: false, // a full-screen video keeps the whole screen unless asked
            extra: Map::new(),
        }
    }
}

// Serialize read/modify/replace, including independent writes by the widget and Apps windows.
static WRITER: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub fn write_file(path: &std::path::Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(parent) = path.parent() { std::fs::create_dir_all(parent)?; }
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = path.with_extension(format!("{}.{}.tmp", std::process::id(), seq));
    let mut file = std::fs::File::create_new(&tmp)?;
    let result = file.write_all(data).and_then(|_| file.flush());
    drop(file);
    let result = result.and_then(|_| std::fs::rename(&tmp, path));
    if result.is_err() { let _ = std::fs::remove_file(tmp); }
    result
}

fn write_atomic(s: &str) {
    // Never truncate a good config if the destination is temporarily locked.
    let _ = write_file(std::path::Path::new(&path()), s.as_bytes());
}

fn initial_profile(previous: Option<Value>) -> Value {
    let mut first = Config::default().to_value();
    if let Some(Value::Object(old)) = previous {
        for key in ["Pinned", "Language", "SecondaryDocks", "WindowFan", "ShowRecents",
                    "HideTaskbar", "MenuBar", "DesktopWidgets", "Badges", "DownloadsStack",
                    "DockBatteries", "BatteryPercent", "ReduceMotion", "Precipitation",
                    "WinKeySpotlight", "SpotlightHotkey", "ClickCycles", "WindowDots"] {
            if let Some(v) = old.get(key) { first[key] = v.clone(); }
        }
    }
    first["AppsInDock"] = Value::Bool(true);
    first
}

impl Config {
    pub fn load() -> Config {
        if let Some(c) = Self::from_value(read_disk()) { return c; }
        let path = std::path::PathBuf::from(path());
        if path.exists() {
            // Keep malformed input available for recovery, including when the user edits JSON manually.
            let _ = std::fs::copy(&path, path.with_extension(format!("{}.invalid", std::process::id())));
        }
        let previous = if cfg!(test) || path.exists() { None } else {
            std::env::var_os("APPDATA").map(std::path::PathBuf::from)
                .and_then(|p| std::fs::read_to_string(p.join("MacDock-Preview-V2").join("config.json")).ok())
                .and_then(|s| serde_json::from_str(s.trim_start_matches('\u{feff}')).ok())
        };
        let c = Self::from_value(Some(initial_profile(previous))).unwrap_or_default();
        c.save();
        c
    }

    fn from_value(value: Option<Value>) -> Option<Config> {
        let mut c = Config::default();
        let Some(Value::Object(mut v)) = value else { return None };
        let mut b = |k: &str, d: &mut bool| {
            if let Some(x) = v.remove(k).and_then(|x| x.as_bool()) {
                *d = x;
            }
        };
        b("HideTaskbar", &mut c.hide_taskbar);
        b("MenuBar", &mut c.menu_bar);
        b("MenuBarAutoHide",&mut c.menu_auto_hide);
        b("ShowInputMethod",&mut c.show_input);
        b("ShowRecycleBin",&mut c.show_trash);
        b("ConfirmClose",&mut c.confirm_close);
        b("DockReflections",&mut c.reflections);
        b("Genie", &mut c.genie);
        b("IconTiles", &mut c.icon_tiles);
        b("AutoHide", &mut c.auto_hide);
        b("QuickActions", &mut c.quick_actions);
        b("MusicControls", &mut c.music_controls);
        b("WheelVolume", &mut c.wheel_volume);
        b("ShowVolume", &mut c.show_volume);
        b("NetSpeed", &mut c.net_speed);
        b("InlineTray", &mut c.inline_tray);
        b("TrayPinsAutoShown", &mut c.tray_auto_shown);
        b("Badges", &mut c.badges);
        b("TrayIcons", &mut c.tray_icons);
        b("MenuBarSolidWhenMaximized", &mut c.menu_bar_solid);
        b("AiUsage", &mut c.ai_usage);
        b("ClaudeUsageOAuth", &mut c.claude_usage_oauth);
        b("ShowRecents", &mut c.show_recents);
        b("StCXUpdateCheck", &mut c.update_check); // Never inherit opt-in for a different repository.
        b("StCXAutoInstall", &mut c.auto_install);
        c.auto_install &= c.update_check;
        b("WindowFan", &mut c.window_fan);
        b("WinKeySpotlight", &mut c.win_spotlight);
        b("SpotlightHotkey", &mut c.spotlight_hotkey);
        b("Snow", &mut c.snow);
        b("DownloadsStack", &mut c.downloads_stack);
        b("DockBatteries", &mut c.dock_batteries);
        b("BatteryPercent", &mut c.battery_percent);
        b("SecondaryDocks", &mut c.secondary_docks);
        b("StageManager", &mut c.stage_manager);
        b("StageSidebar", &mut c.stage_sidebar);
        b("StageIconsOnly",&mut c.stage_icons_only);
        b("DesktopWidgets", &mut c.desktop_widgets);
        b("AppSwitcher", &mut c.app_switcher);
        b("SwitcherElevated", &mut c.switcher_elevated);
        b("SwitcherThisScreen", &mut c.switcher_this_screen);
        b("SwitcherPerWindow", &mut c.switcher_per_window);
        b("AltBacktick", &mut c.alt_backtick);
        b("ReduceMotion", &mut c.reduce_motion);
        b("DragWindows", &mut c.drag_windows);
        b("FolderPins", &mut c.folder_pins);
        b("DragDownloads", &mut c.drag_downloads);
        b("StagePair", &mut c.stage_pair);
        b("TrayFavorites", &mut c.tray_favorites);
        b("PausePerScreen", &mut c.pause_per_screen);
        b("DropShelf", &mut c.drop_shelf);
        b("WindowSearch", &mut c.window_search);
        b("OverlapHide", &mut c.overlap_hide);
        b("DockOverflow", &mut c.dock_overflow);
        b("GuardPins", &mut c.guard_pins);
        b("TaskbarGuard", &mut c.taskbar_guard);
        b("SimpleZoom", &mut c.simple_zoom);
        b("FollowMotion", &mut c.follow_motion);
        // "DockLiquidGlass" is the name people guessed for it (#12); LiveGlass wins when both are there
        b("DockLiquidGlass", &mut c.live_glass);
        b("LiveGlass", &mut c.live_glass);
        b("LaunchBounce", &mut c.launch_bounce);
        b("BounceUntilOpened", &mut c.attention_repeat);
        b("FullscreenReveal", &mut c.fullscreen_reveal);
        b("WindowDots", &mut c.window_dots);
        b("ClickCycles", &mut c.click_cycles);
        b("MenuBarFullscreen", &mut c.menu_bar_fullscreen);
        if let Some(Value::String(style)) = v.remove("MenuBarMaterial") {
            c.menu_material = serde_json::from_value(Value::String(style)).unwrap_or_default();
        }
        if let Some(Value::String(s))=v.remove("ClockFormat"){
            if CLOCKS.contains(&s.as_str()){c.clock_format=s;}
        }
        if let Some(Value::String(s))=v.remove("ClockPattern"){
            if let Some(valid)=clock_pattern(&s){c.clock_pattern=valid;}
        }
        if let Some(Value::String(s))=v.remove("DockMaterial"){
            if MATERIALS.contains(&s.as_str()){c.dock_material=s;}
        }
        c.menu_logo = v.remove("MenuLogo").and_then(|x| x.as_str().map(String::from))
            .filter(|s| LOGOS.contains(&s.as_str())).unwrap_or(c.menu_logo);
        c.precipitation = v.remove("Precipitation").and_then(|v| v.as_str().map(String::from))
            .filter(|s| matches!(s.as_str(), "weather" | "rain" | "snow" | "off"))
            .unwrap_or_else(|| if c.snow { "weather".into() } else { "off".into() });
        if let Some(s) = v.remove("Seasonal").and_then(|x| x.as_str().map(String::from)) {
            if ["auto", "on", "off"].contains(&s.as_str()) {
                c.seasonal = s;
            }
        }
        let mut f = |k: &str, d: &mut f64, lo: f64, hi: f64| {
            if let Some(x) = v.remove(k).and_then(|x| x.as_f64()) {
                *d = x.clamp(lo, hi);
            }
        };
        f("WidgetFrost", &mut c.widget_frost, 0., 100.);
        f("GenieDuration", &mut c.genie_ms, GENIE_MS.0, GENIE_MS.1);
        // Existing profiles used one value for both directions.
        c.restore_ms=c.genie_ms;
        f("RestoreDuration",&mut c.restore_ms,GENIE_MS.0,GENIE_MS.1);
        f("DockOpacity",&mut c.dock_opacity,0.,1.);
        f("MagnifySpeed", &mut c.magnify_speed, SPEED.0, SPEED.1);
        f("AutoHideDelay", &mut c.hide_delay_ms, HIDE_DELAY_MS.0, HIDE_DELAY_MS.1);
        f("AutoHideSpeed", &mut c.hide_speed, SPEED.0, SPEED.1);
        f("DockTintStrength", &mut c.dock_tint_strength, 0.0, 1.0);
        if let Some(Value::String(face)) = v.remove("InterfaceFont") {
            c.interface_font = face;
        }
        if let Some(l) = v.remove("Language").and_then(|x| x.as_str().map(String::from)) {
            if crate::i18n::LANGUAGES.iter().any(|&(code, _)| code == l) {
                c.language = l;
            }
        }
        if let Some(s) = v.remove("DockTint").and_then(|x| x.as_str().map(String::from)) {
            if TINTS.contains(&s.as_str()) {
                c.dock_tint = s;
            }
        }
        if let Some(s) = v.remove("DockTintColor").and_then(|x| x.as_str().map(String::from)) {
            if tint_rgb(&s).is_some() {
                c.dock_tint_color = s;
            }
        }
        if let Some(l) = v.remove("LaunchpadStyle").and_then(|x| x.as_str().map(String::from)) {
            if ["apps", "classic"].contains(&l.as_str()) {
                c.launchpad_style = l;
            }
        }
        if let Some(l) = v.remove("WindowPreview").and_then(|x| x.as_str().map(String::from)) {
            if PREVIEW_STYLES.contains(&l.as_str()) {
                c.window_preview = l;
            }
        }
        if let Some(l) = v.remove("DockPosition").and_then(|x| x.as_str().map(String::from)) {
            if POSITIONS.contains(&l.as_str()) {
                c.dock_position = l;
            }
        }
        if let Some(Value::Array(r)) = v.remove("Recent") {
            c.recent = r.into_iter().filter(|x| x["Key"].is_string() && crate::apps::recent_window(x)).take(3).collect();
        }
        c.claude_limit_5h = v.remove("ClaudeLimit5h").and_then(|x| x.as_u64()).filter(|x| *x > 0);
        if let Some(Value::Object(o)) = v.remove("IconOverrides") {
            c.icon_overrides = o;
        }
        if let Some(Value::Array(pins))=v.remove("TrayPins"){
            for item in pins.into_iter().take(ORDER_LIMIT){
                if let Ok(token)=serde_json::from_value::<[u64;3]>(item) {
                    if crate::tray::pins::valid(token) && !c.tray_pins.contains(&token){c.tray_pins.push(token);}
                    if c.tray_pins.len()==crate::tray::pins::MAX{break;}
                }
            }
        }
        c.tray_auto_shown &= c.inline_tray && !c.tray_pins.is_empty();
        if let Some(Value::Array(order)) = v.remove("TrayOrder") {
            for value in order.into_iter().take(ORDER_LIMIT) {
                if let Ok(key) = serde_json::from_value::<[u64; 3]>(value) {
                    if (key[0] != 0 || key[1] != 0) && !c.tray_order.contains(&key) {
                        c.tray_order.push(key);
                    }
                }
            }
        }
        if let Some(Value::Array(order)) = v.remove("DockOrder") {
            for key in order.iter().filter_map(Value::as_u64).take(ORDER_LIMIT) {
                if !c.dock_order.contains(&key) { c.dock_order.push(key); }
            }
        }
        if let Some(Value::Array(p)) = v.remove("Pinned") {
            c.pinned = p.iter().filter_map(|s| s.as_str().map(String::from)).collect();
        }
        if let Some(x) = v.remove("IconSize").and_then(|x| x.as_f64()) {
            c.icon_size = x.clamp(ICON_SIZE.0, ICON_SIZE.1);
        }
        if let Some(x) = v.remove("Magnify").and_then(|x| x.as_f64()) {
            c.magnify = x.clamp(MAGNIFY.0, MAGNIFY.1);
        }
        if let Some(x) = v.remove("IconSpacing").and_then(|x| x.as_f64()) {
            c.icon_spacing = x.round().clamp(ICON_SPACING.0, ICON_SPACING.1);
        }
        if let Some(x) = v.remove("DockGap").and_then(|x| x.as_f64()) {
            c.dock_gap = x.clamp(DOCK_GAP.0, DOCK_GAP.1);
        }
        c.extra = v;
        // docks set up before the Apps item existed get it once, after Finder (File Explorer) as on macOS;
        // removed later, it stays removed
        if !c.extra.contains_key("AppsInDock") {
            if !c.pinned.iter().any(|p| p == APPS_ITEM) {
                c.pinned.insert(c.pinned.len().min(1), APPS_ITEM.into());
            }
            c.extra.insert("AppsInDock".into(), Value::Bool(true));
            c.save();
        }
        Some(c)
    }

    /// A string setting this build has no field for (read-only, kept as it is on save).
    pub fn extra_str(&self, key: &str) -> Option<String> {
        self.extra.get(key).and_then(|v| v.as_str()).map(String::from)
    }

    fn to_value(&self) -> Value {
        let mut m = self.extra.clone();
        let fields = json!({
            "Pinned": self.pinned,
            "IconSize": self.icon_size,
            "Magnify": self.magnify,
            "HideTaskbar": self.hide_taskbar,
            "MenuBar": self.menu_bar,
            "Genie": self.genie,
            "IconTiles": self.icon_tiles,
            "AutoHide": self.auto_hide,
            "Badges": self.badges,
            "TrayIcons": self.tray_icons,
            "AiUsage": self.ai_usage,
            "ClaudeLimit5h": self.claude_limit_5h,
            "ClaudeUsageOAuth": self.claude_usage_oauth,
            "IconOverrides": self.icon_overrides,
            "Recent": self.recent,
            "ShowRecents": self.show_recents,
            "StCXUpdateCheck": self.update_check,
            "WindowFan": self.window_fan,
            "WinKeySpotlight": self.win_spotlight,
            "SpotlightHotkey": self.spotlight_hotkey,
            "Seasonal": self.seasonal,
            "Snow": self.snow,
            "Precipitation": self.precipitation,
            "DownloadsStack": self.downloads_stack,
            "DockBatteries": self.dock_batteries,
            "BatteryPercent": self.battery_percent,
            "SecondaryDocks": self.secondary_docks,
            "StageManager": self.stage_manager,
            "StageSidebar": self.stage_sidebar,
            "DesktopWidgets": self.desktop_widgets,
            "AppSwitcher": self.app_switcher,
            "SwitcherElevated": self.switcher_elevated,
            "SwitcherThisScreen": self.switcher_this_screen,
            "SwitcherPerWindow": self.switcher_per_window,
            "AltBacktick": self.alt_backtick,
            "GenieDuration": self.genie_ms,
            "MagnifySpeed": self.magnify_speed,
            "AutoHideDelay": self.hide_delay_ms,
            "AutoHideSpeed": self.hide_speed,
            "ReduceMotion": self.reduce_motion,
            "LiveGlass": self.live_glass,
            "LaunchBounce": self.launch_bounce,
            "BounceUntilOpened": self.attention_repeat,
            "DockTint": self.dock_tint,
            "DockTintColor": self.dock_tint_color,
            "DockTintStrength": self.dock_tint_strength,
            "Language": self.language,
            "InterfaceFont": self.interface_font,
            "LaunchpadStyle": self.launchpad_style,
            "FullscreenReveal": self.fullscreen_reveal,
            "WindowPreview": self.window_preview,
            "WindowDots": self.window_dots,
            "ClickCycles": self.click_cycles,
            "MenuBarFullscreen": self.menu_bar_fullscreen,
        });
        if let Value::Object(f) = fields {
            m.extend(f);
        }
        // written apart: one more key in the json! above overflows the macro's recursion limit
        m.insert("StageIconsOnly".into(),json!(self.stage_icons_only));
        if !self.tray_pins.is_empty(){m.insert("TrayPins".into(),json!(self.tray_pins));}
        if !self.tray_order.is_empty() {
            m.insert("TrayOrder".into(), json!(self.tray_order));
        }
        if !self.dock_order.is_empty() {
            m.insert("DockOrder".into(), json!(self.dock_order));
        }
        m.insert("QuickActions".into(), json!(self.quick_actions));
        if !self.music_controls { m.insert("MusicControls".into(), json!(false)); }
        m.insert("WheelVolume".into(), json!(self.wheel_volume));
        m.insert("MenuLogo".into(), json!(self.menu_logo));
        m.insert("ShowVolume".into(), json!(self.show_volume));
        m.insert("NetSpeed".into(), json!(self.net_speed));
        m.insert("InlineTray".into(), json!(self.inline_tray));
        if self.tray_auto_shown && self.inline_tray && !self.tray_pins.is_empty() {
            m.insert("TrayPinsAutoShown".into(), json!(true));
        }
        m.insert("WidgetFrost".into(), json!(self.widget_frost));
        m.insert("DockGap".into(), json!(self.dock_gap));
        if self.icon_spacing != 100. {
            m.insert("IconSpacing".into(), json!(self.icon_spacing));
        }
        m.insert("DockPosition".into(), json!(self.dock_position));
        m.insert("MenuBarSolidWhenMaximized".into(), json!(self.menu_bar_solid));
        if self.menu_material != MenuMaterial::Original {
            m.insert("MenuBarMaterial".into(), json!(self.menu_material));
        }
        m.insert("MenuBarAutoHide".into(),json!(self.menu_auto_hide));
        m.insert("ShowInputMethod".into(),json!(self.show_input));
        m.insert("ClockFormat".into(),json!(self.clock_format));
        m.insert("ClockPattern".into(),json!(self.clock_pattern));
        m.insert("ShowRecycleBin".into(),json!(self.show_trash));
        m.insert("ConfirmClose".into(),json!(self.confirm_close));
        m.insert("RestoreDuration".into(),json!(self.restore_ms));
        m.insert("DockOpacity".into(),json!(self.dock_opacity));
        m.insert("DockMaterial".into(),json!(self.dock_material));
        m.insert("DockReflections".into(),json!(self.reflections));
        if !self.drag_windows { m.insert("DragWindows".into(),json!(self.drag_windows)); }
        if !self.folder_pins { m.insert("FolderPins".into(),json!(self.folder_pins)); }
        if !self.drag_downloads { m.insert("DragDownloads".into(),json!(self.drag_downloads)); }
        if !self.stage_pair { m.insert("StagePair".into(),json!(self.stage_pair)); }
        if !self.tray_favorites { m.insert("TrayFavorites".into(),json!(self.tray_favorites)); }
        if !self.pause_per_screen { m.insert("PausePerScreen".into(),json!(self.pause_per_screen)); }
        if self.drop_shelf { m.insert("DropShelf".into(),json!(self.drop_shelf)); }
        if !self.window_search { m.insert("WindowSearch".into(),json!(self.window_search)); }
        if self.overlap_hide { m.insert("OverlapHide".into(),json!(self.overlap_hide)); }
        if self.dock_overflow { m.insert("DockOverflow".into(),json!(self.dock_overflow)); }
        if self.guard_pins { m.insert("GuardPins".into(),json!(self.guard_pins)); }
        if self.taskbar_guard { m.insert("TaskbarGuard".into(),json!(self.taskbar_guard)); }
        if self.update_check && self.auto_install { m.insert("StCXAutoInstall".into(),json!(true)); }
        if self.simple_zoom { m.insert("SimpleZoom".into(),json!(self.simple_zoom)); }
        if self.follow_motion { m.insert("FollowMotion".into(),json!(self.follow_motion)); }
        Value::Object(m)
    }

    pub fn save(&self) {
        let _guard = WRITER.lock().unwrap_or_else(|e| e.into_inner());
        let mut val = self.to_value();
        // the widget window writes its layout on its own: keep what is on disk, not the copy read at start
        if let Some(Value::Object(disk_map)) = read_disk() {
            if let Value::Object(ref mut m) = val {
                for key in ["Widgets", "WidgetItems", "WidgetPosition", "WidgetOffset"] {
                    match disk_map.get(key) {
                        Some(v) => m.insert(key.to_string(), v.clone()),
                        None => m.remove(key),
                    };
                }
            }
        }
        let _ = std::fs::create_dir_all(dir());
        if let Ok(s) = serde_json::to_string_pretty(&val) {
            write_atomic(&s);
        }
    }

}

/// config.json as it is on disk now.
pub fn read_disk() -> Option<Value> {
    std::fs::read_to_string(path()).ok().and_then(|s| serde_json::from_str::<Value>(s.trim_start_matches('\u{feff}')).ok())
}

/// Set one top-level key in config.json, leaving the rest as it is on disk.
pub fn save_key(key: &str, value: Value) {
    let _guard = WRITER.lock().unwrap_or_else(|e| e.into_inner());
    let mut disk = read_disk().unwrap_or_else(|| Config::default().to_value());
    if let Value::Object(ref mut m) = disk {
        m.insert(key.into(), value);
    }
    let _ = std::fs::create_dir_all(dir());
    if let Ok(s) = serde_json::to_string_pretty(&disk) {
        write_atomic(&s);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ai_usage_is_opt_in_and_preserves_the_users_choice() {
        let fresh = Config::default();
        assert!(!fresh.ai_usage && !fresh.claude_usage_oauth);
        assert_eq!(fresh.to_value()["AiUsage"], Value::Bool(false));
        for settings in [
            json!({"AppsInDock": true}),
            json!({"AppsInDock": true, "AiUsage": null}),
            json!({"AppsInDock": true, "AiUsage": "true"}),
        ] {
            assert!(!Config::from_value(Some(settings)).unwrap().ai_usage);
        }
        for on in [false, true] {
            let cfg = Config::from_value(Some(json!({"AppsInDock": true, "AiUsage": on}))).unwrap();
            assert_eq!(cfg.ai_usage, on);
            let reloaded = Config::from_value(Some(cfg.to_value())).unwrap();
            assert_eq!(reloaded.ai_usage, on);
            assert!(!reloaded.claude_usage_oauth);
        }
    }

    #[test]
    fn spotlight_hotkey_and_alt_backtick_round_trip() {
        // a config from before these settings keeps Alt+Space and Alt+` on, as they were or as the feature's default
        let old = Config::from_value(Some(json!({ "AppsInDock": true }))).unwrap();
        assert!(old.spotlight_hotkey && old.alt_backtick);
        let saved = old.to_value();
        assert_eq!(saved["SpotlightHotkey"], Value::Bool(true));
        assert_eq!(saved["AltBacktick"], Value::Bool(true));

        let off = Config::from_value(Some(json!({ "SpotlightHotkey": false, "AltBacktick": false, "AppsInDock": true }))).unwrap();
        assert!(!off.spotlight_hotkey && !off.alt_backtick);
        let again = Config::from_value(Some(off.to_value())).unwrap();
        assert!(!again.spotlight_hotkey && !again.alt_backtick);
    }

    #[test]
    fn window_and_fullscreen_settings_default_off_and_round_trip() {
        // a config written before these existed (every 0.8.0 one) gets the defaults, which keep the dock as it was,
        // and keeps everything else
        let old = Config::from_value(Some(json!({ "AutoHide": true, "IconSize": 48.0, "AppsInDock": true }))).unwrap();
        assert!(!old.fullscreen_reveal && !old.window_dots && !old.click_cycles && !old.menu_bar_fullscreen);
        assert_eq!(old.window_preview, "fan");
        assert!(old.auto_hide);
        assert_eq!(old.icon_size, 48.0);
        let saved = old.to_value();
        assert_eq!(saved["FullscreenReveal"], Value::Bool(false));
        assert_eq!(saved["WindowDots"], Value::Bool(false));
        assert_eq!(saved["ClickCycles"], Value::Bool(false));
        assert_eq!(saved["MenuBarFullscreen"], Value::Bool(false));
        assert_eq!(saved["WindowPreview"], Value::String("fan".into()));

        // each one turned on survives a save and a load
        let set = Config::from_value(Some(json!({
            "FullscreenReveal": true, "WindowPreview": "picker", "WindowDots": true, "ClickCycles": true,
            "MenuBarFullscreen": true, "AppsInDock": true,
        }))).unwrap();
        assert!(set.fullscreen_reveal && set.window_dots && set.click_cycles && set.menu_bar_fullscreen);
        assert_eq!(set.window_preview, "picker");
        let again = Config::from_value(Some(set.to_value())).unwrap();
        assert!(again.fullscreen_reveal && again.window_dots && again.click_cycles && again.menu_bar_fullscreen);
        assert_eq!(again.window_preview, "picker");
        for value in PREVIEW_STYLES {
            let loaded = Config::from_value(Some(json!({"WindowPreview":value}))).unwrap();
            assert_eq!(loaded.window_preview, value);
            assert_eq!(loaded.to_value()["WindowPreview"], value);
        }
        // a value this build does not know falls back to the default instead of breaking the hover
        let odd = Config::from_value(Some(json!({ "WindowPreview": "grid", "AppsInDock": true }))).unwrap();
        assert_eq!(odd.window_preview, "fan");
    }

    #[test]
    fn tests_never_write_the_real_config() {
        let real = format!("{}\\MacDock", std::env::var("APPDATA").unwrap_or_default()).to_ascii_lowercase();
        assert!(!dir().to_ascii_lowercase().starts_with(&real));
        assert!(path().starts_with(&dir()));
    }

    #[test]
    fn interface_font_round_trips() {
        let mut cfg = Config::default();
        assert_eq!(cfg.interface_font, "auto");
        cfg.interface_font = "测试字体".into();
        assert_eq!(Config::from_value(Some(cfg.to_value())).unwrap().interface_font, "测试字体");
    }

    #[test]
    fn language_choices_round_trip() {
        for &(code, _) in crate::i18n::LANGUAGES {
            let mut cfg = Config::default();
            cfg.language = code.into();
            assert_eq!(Config::from_value(Some(cfg.to_value())).unwrap().language, code);
        }
    }

    #[test]
    fn fork_updates_require_separate_consent(){
        let mut value=Config::default().to_value();
        value["AppsInDock"]=Value::Bool(true);
        value["UpdateCheck"]=Value::Bool(true);
        assert!(!Config::from_value(Some(value.clone())).unwrap().update_check);
        value["StCXUpdateCheck"]=Value::Bool(true);
        let cfg=Config::from_value(Some(value)).unwrap();
        assert!(cfg.update_check && cfg.to_value()["StCXUpdateCheck"]==true);
        assert!(!cfg.auto_install && cfg.to_value().get("StCXAutoInstall").is_none());
        for (check, automatic, enabled) in [(false,true,false),(true,false,false),(true,true,true)] {
            let v=json!({"StCXUpdateCheck":check,"StCXAutoInstall":automatic,"YunineUpdateCheck":true,"AutoUpdate":true});
            let a=Config::from_value(Some(v)).unwrap();
            assert_eq!(a.auto_install,enabled);
            assert_eq!(Config::from_value(Some(a.to_value())).unwrap().auto_install,enabled);
        }
    }
    #[test]
    fn stage_is_opt_in_and_survives_clean_save(){
        assert!(!Config::default().stage_manager);
        for on in [true,false]{
            let mut c=Config::default();
            c.stage_manager=on; c.stage_sidebar=on; c.stage_icons_only=on;
            let mut v=c.to_value();
            v["AppsInDock"]=Value::Bool(true);
            let saved=Config::from_value(Some(v)).unwrap();
            assert_eq!((saved.stage_manager,saved.stage_sidebar,saved.stage_icons_only),(on,on,on));
        }
    }
    #[test]
    fn secondary_docks_default_true_and_round_trip() {
        let default = Config::default();
        assert!(default.secondary_docks);
        assert_eq!(default.to_value()["SecondaryDocks"], Value::Bool(true));

        let parsed = Config::from_value(Some(json!({ "SecondaryDocks": false, "AppsInDock": true }))).unwrap();
        assert!(!parsed.secondary_docks);
        let legacy = Config::from_value(Some(json!({ "MenuBar": true, "AppsInDock": true }))).unwrap();
        assert!(legacy.secondary_docks);
        assert_eq!(Config::from_value(Some(json!({ "SecondaryDocks": "false", "AppsInDock": true }))).unwrap().secondary_docks, true);
        let legacy_saved = legacy.to_value();
        assert_eq!(legacy_saved["SecondaryDocks"], Value::Bool(true));
    }

    #[test]
    fn menu_material_roundtrips_without_rewriting_legacy_profiles() {
        let legacy = json!({
            "MenuBarSolidWhenMaximized": true, "MenuBarAutoHide": true,
            "DockMaterial": "frost", "Pinned": ["abc.exe"], "AppsInDock": true,
            "OtherSetting": 17
        });
        let original = Config::from_value(Some(legacy)).unwrap();
        assert_eq!(original.menu_material, MenuMaterial::Original);
        let saved = original.to_value();
        assert!(saved.get("MenuBarMaterial").is_none());
        for (style, name) in MenuMaterial::OPTIONS.into_iter().zip(["original","frosted","sheer","solid"]) {
            let mut c = original.clone();
            c.menu_material = style;
            let mut json = c.to_value();
            let copy = Config::from_value(Some(json.clone())).unwrap();
            assert_eq!(copy.menu_material, style);
            if style != MenuMaterial::Original {
                assert_eq!(json.as_object_mut().unwrap().remove("MenuBarMaterial"), Some(json!(name)));
            }
            assert_eq!(json, saved);
            assert!(copy.menu_bar_solid && copy.menu_auto_hide);
        }
        for invalid in [json!(true), json!(["solid"]), json!("Solid"), json!({"solid": null})] {
            let mut bad = saved.clone();
            bad["MenuBarMaterial"] = invalid;
            assert_eq!(Config::from_value(Some(bad)).unwrap().to_value(), saved);
        }
    }

    #[test]
    fn menu_bar_solid_is_off_by_default_and_saved_under_its_name() {
        assert!(!Config::default().menu_bar_solid);
        let on = Config::from_value(Some(json!({ "MenuBarSolidWhenMaximized": true, "AppsInDock": true }))).unwrap();
        assert!(on.menu_bar_solid);
        assert_eq!(on.to_value()["MenuBarSolidWhenMaximized"], Value::Bool(true));
    }

    #[test]
    fn dock_position_round_trips_and_unknown_falls_back() {
        assert_eq!(Config::default().dock_position, "bottom");
        assert_eq!(DockEdge::parse("bottom").as_str(), "bottom");
        assert_eq!(Config::default().to_value()["DockPosition"], Value::String("bottom".into()));
        for pos in ["left", "bottom", "right"] {
            let parsed = Config::from_value(Some(json!({ "DockPosition": pos, "AppsInDock": true }))).unwrap();
            assert_eq!(parsed.dock_position, pos);
            let again = Config::from_value(Some(parsed.to_value())).unwrap();
            assert_eq!(again.dock_position, pos);
        }
        let odd = Config::from_value(Some(json!({ "DockPosition": "top", "AppsInDock": true }))).unwrap();
        assert_eq!(odd.dock_position, "bottom");
        let legacy = Config::from_value(Some(json!({ "IconSize": 40.0, "AppsInDock": true }))).unwrap();
        assert_eq!(legacy.dock_position, "bottom");
        assert_eq!(legacy.icon_size, 40.0);
    }

    #[test]
    fn cross_axis_grows_inward() {
        assert_eq!(DockEdge::Left.cross_sign(), 1.0);
        assert_eq!(DockEdge::Right.cross_sign(), -1.0);
        assert_eq!(DockEdge::Bottom.cross_sign(), -1.0);
        assert!(DockEdge::Left.vertical() && DockEdge::Right.vertical() && !DockEdge::Bottom.vertical());
        assert_eq!(along_centers(&[40.0, 40.0], 8.0), vec![20.0, 68.0]);
        // a bigger icon stays on the screen edge and extends inward
        let left_small = icon_cross(DockEdge::Left, 6.0, 8.0, 40.0, 0.0);
        let left_big = icon_cross(DockEdge::Left, 6.0, 8.0, 70.0, 0.0);
        assert_eq!(left_small, left_big);
        assert!(left_big + 70.0 > left_small + 40.0);
        let right_small = icon_cross(DockEdge::Right, 200.0, 8.0, 40.0, 0.0);
        let right_big = icon_cross(DockEdge::Right, 200.0, 8.0, 70.0, 0.0);
        assert!(right_big < right_small);
        assert!((right_big + 70.0 - (200.0 - 8.0)).abs() < 0.01);
        let bottom_small = icon_cross(DockEdge::Bottom, 800.0, 8.0, 40.0, 0.0);
        let bottom_big = icon_cross(DockEdge::Bottom, 800.0, 8.0, 70.0, 0.0);
        assert!(bottom_big < bottom_small);
    }

    #[test]
    fn music_and_quick_actions_roundtrip_independently() {
        for music in [true, false] {
            for quick in [true, false] {
                let v = json!({"AppsInDock":true,"QuickActions":quick,"MusicControls":music});
                let c = Config::from_value(Some(v)).unwrap();
                let c = Config::from_value(Some(c.to_value())).unwrap();
                assert_eq!((c.music_controls,c.quick_actions),(music,quick));
            }
        }
    }

    #[test]
    fn tray_order_has_an_independent_bounded_roundtrip() {
        let mut old=json!({"AppsInDock":true,"DockOrder":[8,3],"Pinned":["demo.exe"]});
        let before=Config::from_value(Some(old.clone())).unwrap();
        assert!(before.to_value().get("TrayOrder").is_none());
        old["TrayOrder"]=json!([[0,0,4],null,1,[2,3,4],[2,3,4],[9,"no",1],[0,33,0],[u64::MAX,0,99]]);
        let c=Config::from_value(Some(old)).unwrap();
        let restored=Config::from_value(Some(c.to_value())).unwrap();
        assert_eq!(restored.tray_order,[[2,3,4],[0,33,0],[u64::MAX,0,99]]);
        assert_eq!(restored.dock_order,before.dock_order);
        assert_eq!(restored.pinned,before.pinned);
        let huge=json!({"AppsInDock":true,"TrayOrder":(1..=1000).map(|n|[n,0,1]).collect::<Vec<_>>()});
        assert_eq!(Config::from_value(Some(huge)).unwrap().tray_order.len(),ORDER_LIMIT);
    }

    #[test]
    fn manual_order_is_opt_in_bounded_and_independent_of_pin_membership() {
        let mut old = json!({"AppsInDock":true,"Pinned":["A.exe","B.exe"],"Custom":42});
        let first = Config::from_value(Some(old.clone())).unwrap();
        assert!(first.dock_order.is_empty() && first.to_value().get("DockOrder").is_none());
        old["DockOrder"] = json!([u64::MAX,1,1,null,"unknown",-2,2]);
        let restored = Config::from_value(Some(old)).unwrap();
        assert_eq!(restored.dock_order, [u64::MAX,1,2]);
        assert_eq!(restored.pinned, first.pinned);
        let output = restored.to_value();
        assert_eq!(output["Custom"],42);
        assert_eq!(Config::from_value(Some(output)).unwrap().dock_order, restored.dock_order);
        let huge = json!({"AppsInDock":true,"DockOrder":(0..4096).collect::<Vec<_>>()});
        assert_eq!(Config::from_value(Some(huge)).unwrap().dock_order.len(), ORDER_LIMIT);
    }

    #[test]
    fn live_glass_default_on_and_takes_the_guessed_name() {
        assert!(Config::default().live_glass);
        let off = Config::from_value(Some(json!({ "LiveGlass": false, "AppsInDock": true }))).unwrap();
        assert!(!off.live_glass);
        // #12 wrote "DockLiquidGlass": it now works, and is saved back under the real name
        let guessed = Config::from_value(Some(json!({ "DockLiquidGlass": false, "AppsInDock": true }))).unwrap();
        assert!(!guessed.live_glass);
        let saved = guessed.to_value();
        assert_eq!(saved["LiveGlass"], Value::Bool(false));
        assert!(saved.get("DockLiquidGlass").is_none());
        let both = Config::from_value(Some(json!({ "DockLiquidGlass": false, "LiveGlass": true, "AppsInDock": true }))).unwrap();
        assert!(both.live_glass);
    }
}

#[test]
fn appearance_roundtrip_and_isolated_migration() {
    let old = json!({"Pinned":["a.exe"], "AutoHide":true, "FullscreenReveal":true,
                     "AiUsage":true, "YunineUpdateCheck":true, "MenuLogo":"bad"});
    let mut c = Config::from_value(Some(initial_profile(Some(old)))).unwrap();
    assert_eq!(c.pinned, ["a.exe"]);
    assert!(!c.auto_hide && !c.fullscreen_reveal && !c.ai_usage && !c.update_check);
    c.icon_size = 51.;
    c.magnify = 2.25;
    c.dock_gap = 13.;
    c.quick_actions = false;
    c.menu_logo = "custom".into();
    c.widget_frost = 85.;
    let copy = Config::from_value(Some(c.to_value())).unwrap();
    assert_eq!((copy.icon_size, copy.magnify, copy.dock_gap), (51., 2.25, 13.));
    assert!(!copy.quick_actions && copy.wheel_volume);
    assert_eq!(copy.menu_logo, "custom");
    assert_eq!(copy.widget_frost, 85.);
}

#[test]
fn elevation_is_explicit_and_is_never_migrated() {
    assert!(!Config::default().switcher_elevated);
    for v in [json!({}), json!({"SwitcherElevated": "true"}), json!({"SwitcherElevated": 1}),
              initial_profile(Some(json!({"SwitcherElevated":true,"Pinned":["pin"]})))] {
        assert!(!Config::from_value(Some(v)).unwrap().switcher_elevated);
    }
    let mut cfg = Config::default();
    cfg.switcher_elevated = true;
    assert!(Config::from_value(Some(cfg.to_value())).unwrap().switcher_elevated);
}

#[test]
fn old_motion_and_material_are_unchanged_new_controls_roundtrip(){
    let c=Config::from_value(Some(json!({"GenieDuration":730,"AutoHide":true,"FullscreenReveal":true}))).unwrap();
    assert_eq!((c.genie_secs(false),c.genie_secs(true)),(0.73,0.73));
    assert!(c.auto_hide && c.fullscreen_reveal && c.show_trash && c.confirm_close);
    assert!(!c.menu_auto_hide && !c.reflections && !c.show_input);
    assert_eq!((&*c.dock_material,c.dock_opacity),("glass",1.));
    let c=Config::from_value(Some(json!({"RestoreDuration":300,"GenieDuration":890,"DockOpacity":0.75,"DockMaterial":"frost","DockReflections":true,
        "MenuBarAutoHide":true,"ShowInputMethod":true,"ClockFormat":"custom","ClockPattern":"HH时mm分","ShowRecycleBin":false,"ConfirmClose":false}))).unwrap();
    let saved=c.to_value();
    let c=Config::from_value(Some(saved.clone())).unwrap();
    assert_eq!(c.to_value(),saved);
    assert_eq!((c.genie_secs(false),c.genie_secs(true)),(0.89,0.30));
    assert_eq!((&*c.dock_material,c.dock_opacity),("frost",0.75));
    assert!(c.menu_auto_hide && c.show_input && !c.show_trash && !c.confirm_close && c.reflections);
    assert_eq!((&*c.clock_format,&*c.clock_pattern),("custom","HH时mm分"));
    assert_eq!(clock_pattern("bad\npattern"),None);
    assert_eq!(clock_pattern(&"时".repeat(37)),None);
}

#[test]
fn collaboration_options_are_independent_and_sparse() {
    let old=json!({"AutoHide":true,"FullscreenReveal":true,"AppsInDock":true,"Pinned":[APPS_ITEM,"x.exe"],"Keep":42});
    let mut c=Config::from_value(Some(old)).unwrap();
    let first=c.to_value();
    assert!(c.auto_hide && c.fullscreen_reveal && !c.overlap_hide);
    assert!(first.get("DragWindows").is_none()); c.drag_windows = false;
    assert!(first.get("FolderPins").is_none()); c.folder_pins = false;
    assert!(first.get("DragDownloads").is_none()); c.drag_downloads = false;
    assert!(first.get("StagePair").is_none()); c.stage_pair = false;
    assert!(first.get("TrayFavorites").is_none()); c.tray_favorites = false;
    assert!(first.get("PausePerScreen").is_none()); c.pause_per_screen = false;
    assert!(first.get("DropShelf").is_none()); c.drop_shelf = true;
    assert!(first.get("WindowSearch").is_none()); c.window_search = false;
    assert!(first.get("OverlapHide").is_none()); c.overlap_hide = true;
    assert!(first.get("DockOverflow").is_none()); c.dock_overflow = true;
    assert!(first.get("GuardPins").is_none()); c.guard_pins = true;
    assert!(first.get("TaskbarGuard").is_none()); c.taskbar_guard = true;
    assert!(first.get("SimpleZoom").is_none()); c.simple_zoom = true;
    assert!(first.get("FollowMotion").is_none()); c.follow_motion = true;
    let changed=c.to_value();
    let round=Config::from_value(Some(changed.clone())).unwrap();
    assert_eq!(round.to_value(),changed);
    assert_eq!(round.pinned,c.pinned);
    assert_eq!(changed["Keep"],42);
    assert_eq!(changed["DragWindows"],false);
    assert_eq!(changed["FolderPins"],false);
    assert_eq!(changed["DragDownloads"],false);
    assert_eq!(changed["StagePair"],false);
    assert_eq!(changed["TrayFavorites"],false);
    assert_eq!(changed["PausePerScreen"],false);
    assert_eq!(changed["DropShelf"],true);
    assert_eq!(changed["WindowSearch"],false);
    assert_eq!(changed["OverlapHide"],true);
    assert_eq!(changed["DockOverflow"],true);
    assert_eq!(changed["GuardPins"],true);
    assert_eq!(changed["TaskbarGuard"],true);
    assert_eq!(changed["SimpleZoom"],true);
    assert_eq!(changed["FollowMotion"],true);
}

#[test]
fn favorites_survive_hidden_bar_and_do_not_change_grid_order(){
    let mut cfg=Config::from_value(Some(json!({"AppsInDock":true,"TrayOrder":[[6,4,1]],"TrayPins":[null,[0,0,0],[1,2,3],[1,2,3],[3,0,4],[0,1,0],[4,1,2],[7,8,9]]}))).unwrap();
    cfg.tray_favorites=false;
    let mut next=Config::from_value(Some(cfg.to_value())).unwrap();
    assert_eq!(next.tray_pins,[[1,2,3],[3,0,4],[0,1,0],[4,1,2]]);
    assert_eq!(next.tray_order,[[6,4,1]]);
    next.tray_pins.clear();
    assert!(next.to_value().get("TrayPins").is_none());
}

#[test]
fn pin_changes_preserve_an_explicit_background_icon_preference() {
    let mut c = Config {inline_tray:false, ..Config::default()};
    c.set_tray_pins(vec![[1,2,3], [4,5,6]]);
    assert!(c.show_inline_tray());
    let mut c = Config::from_value(Some(c.to_value())).unwrap();
    c.tray_favorites = false;
    assert!(!c.show_inline_tray());
    c.tray_favorites = true;
    c.set_tray_pins(vec![]);
    assert!(!c.inline_tray);
    assert!(c.to_value().get("TrayPinsAutoShown").is_none());

    c.inline_tray = true;
    c.set_tray_pins(vec![[1,2,3]]);
    c.set_tray_pins(vec![]);
    assert!(c.inline_tray);
    c.set_tray_pins(vec![[1,2,3], [4,5,6]]);
    assert!(crate::fly_settings::apply(&mut c, crate::fly_settings::Key::InlineTray, 0.0));
    c.set_tray_pins(vec![[4,5,6], [1,2,3]]);
    assert!(!c.show_inline_tray());
    c.set_tray_pins(vec![]);
    c.set_tray_pins(vec![[1,2,3]]);
    assert!(crate::fly_settings::apply(&mut c, crate::fly_settings::Key::InlineTray, 0.0));
    assert!(crate::fly_settings::apply(&mut c, crate::fly_settings::Key::InlineTray, 1.0));
    c.set_tray_pins(vec![]);
    assert!(c.show_inline_tray());
}

#[test]
fn spacing_is_independent_of_inset_and_omitted_by_default() {
    let mut cfg = Config::default();
    assert!(cfg.to_value().get("IconSpacing").is_none());
    assert_eq!(cfg.icon_spacing, 100.);
    for (value, expected) in [(-1.,50.),(144.9,145.),(999.,200.),(100.,100.)] {
        assert!(crate::fly_settings::apply(&mut cfg, crate::fly_settings::Key::IconSpacing, value));
        let saved = cfg.to_value();
        let restored = Config::from_value(Some(saved.clone())).unwrap();
        assert_eq!((restored.icon_spacing,restored.dock_gap),(expected,5.));
        assert_eq!(saved.get("IconSpacing").is_none(),expected==100.);
    }
}

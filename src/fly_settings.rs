//! MacDock Settings: every setting in one floating window, applied as it changes.
//!
//! The window keeps its own copy of the config for drawing and sends each change to the app as
//! `Ev::Settings`; the app writes it into the dock's config (the one that gets saved) and redoes what
//! depends on it. Menu bar, desktop widgets and the Claude login option are set up at
//! start, so changing them lights up "Restart MacDock". Close / minimize / full screen are macOS traffic
//! lights; the title row drags the window.

use crate::config::{self, Config};
use crate::flyout::{white, Cmd, Content, Ui, ACCENT};
use crate::i18n::{t, LANGUAGES};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::{AppendMenuW, CreatePopupMenu, DestroyMenu, SetMenuInfo, TrackPopupMenu, MENUINFO, MIM_MAXHEIGHT, TPM_BOTTOMALIGN, MF_CHECKED, MF_STRING, TPM_NONOTIFY, TPM_RETURNCMD};
use crate::{push, Ev};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Key {
    Stage,
    StageSidebar,
    StageIconsOnly,
    IconSize,
    Magnify,
    AutoHide,
    QuickActions,
    MusicControls,
    WheelVolume,
    MenuLogo,
    MenuMaterial,
    ShowVolume,
    NetSpeed,
    InlineTray,
    WidgetFrost,
    Recents,
    WindowFan,
    Downloads,
    Batteries,
    Tiles,
    Badges,
    HideTaskbar,
    MenuBar,
    Widgets,
    Switcher,
    SwitcherElevated,
    ThisScreen,
    PerWindow,
    UpdateCheck,
    AutoInstall,
    WinSpotlight,
    /// Alt+Space opens Spotlight (main.rs registers the hotkey)
    SpotlightHotkey,
    BatteryPct,
    SecondaryDocks,
    AiUsage,
    ClaudeOAuth,
    TrayIcons,
    Genie,
    GenieMs,
    MagnifySpeed,
    HideDelay,
    HideSpeed,
    ReduceMotion,
    LiveGlass,
    LaunchBounce,
    BounceUntilOpened,
    /// index into config::TINTS
    DockTint,
    /// index into config::TINT_COLORS
    DockTintColor,
    DockTintStrength,
    /// the gap between the dock and the screen edge it sits on, in DIPs
    DockGap,
    IconSpacing,
    /// 0 left, 1 bottom, 2 right
    DockPosition,
    /// 0 auto, 1 English, 2 Indonesian, 3 Simplified Chinese
    Language,
    InterfaceFont,
    /// 0 the Apps window, 1 the classic full-screen Launchpad
    LaunchpadStyle,
    /// 0 auto (December), 1 on, 2 off
    Seasonal,
    Snow,
    /// the menu bar goes solid while a maximized window is under it
    MenuBarSolid,
    FullscreenReveal,
    /// 0 the fan of cards, 1 the picker (live previews)
    WindowPreview,
    WindowDots,
    ClickCycles,
    MenuBarFullscreen,
    /// Alt+` cycles through an app's windows while the switcher is on
    AltBacktick,
    RestoreMs,
    PlateOpacity,
    DockMaterial,
    Reflections,
    ShowTrash,
    ConfirmClose,
    BarAutoHide,
    InputState,
    ClockFormat,
    DragWindows,
    FolderPins,
    DragDownloads,
    StagePair,
    TrayFavorites,
    PausePerScreen,
    DropShelf,
    WindowSearch,
    OverlapHide,
    DockOverflow,
    GuardPins,
    TaskbarGuard,
    SimpleZoom,
    FollowMotion,
}

pub enum Change {
    /// a switch (value 0/1), a slider value or a choice; `done` is false while a slider is still being dragged
    Set(Key, f64, bool),
    Pins(Vec<String>),
    ClockPattern(String),
    ResetAnimations,
    /// every setting in this window back to its default (pinned apps, icons and widget layout stay)
    ResetAll,
    Restart,
    OpenConfig,
    Open,
    /// the Edit Widgets window, with this tile picked (usize::MAX: none)
    EditWidgets(usize),
}

const STYLES: [&str; 2] = ["apps", "classic"];
const STYLE_NAMES: [&str; 2] = ["Apps window", "Full screen"];
pub const EFFECTS: [&str; 4] = ["weather", "rain", "snow", "off"];
pub const EFFECT_NAMES: [&str; 4] = ["Weather sync", "Always rain", "Always snow", "Off"];
const SEASONS: [&str; 3] = ["auto", "on", "off"];
use crate::config::PREVIEW_STYLES as PREVIEWS;
const PREVIEW_NAMES: [&str; PREVIEWS.len()] = ["Tilted", "Framed", "Row view"];
const POS_NAMES: [&str; 3] = ["Left", "Bottom", "Right"];
/// the choice rows, in the order their option ids are numbered (ID_CHOICE + 10 * row + option)
const MATERIAL_NAMES:[&str;3]=["Glass","Frosted","Solid"];
const MENU_MATERIALS: [&str; config::MenuMaterial::OPTIONS.len()] = ["Original", "Frosted glass", "Sheer", "Solid"];
const CLOCK_NAMES:[&str;6]=["Automatic","24-hour","With seconds","12-hour","Date and time","Custom format"];
const CHOICES: [Key; 9] = [Key::Snow, Key::LaunchpadStyle, Key::Seasonal, Key::DockTint, Key::DockTintColor, Key::WindowPreview, Key::MenuLogo, Key::DockMaterial, Key::MenuMaterial];
const TINT_NAMES: [&str; 5] = ["None", "Auto", "Dark", "Light", "Colour"];
const TINT_COLOR_NAMES: [&str; 6] = ["Blue", "Purple", "Pink", "Orange", "Green", "Custom…"];
/// Tint colour option that opens the Windows colour picker (any colour)
const TINT_CUSTOM: usize = 5;
/// A picked colour travels as a value: CUSTOM_RGB + 0xRRGGBB
const CUSTOM_RGB: f64 = 1000.0;

/// Write a change into a config. Returns false if nothing changed.
pub fn apply(c: &mut Config, k: Key, v: f64) -> bool {
    if !v.is_finite(){return false;}
    let on = v >= 0.5;
    let before = (c.icon_size, c.magnify, c.genie_ms, c.magnify_speed, c.hide_delay_ms, c.hide_speed, c.dock_gap);
    let flag = match k {
        Key::IconSize => {
            c.icon_size = v.round().clamp(config::ICON_SIZE.0, config::ICON_SIZE.1);
            None
        }
        Key::Magnify => {
            c.magnify = ((v * 20.0).round() / 20.0).clamp(config::MAGNIFY.0, config::MAGNIFY.1);
            None
        }
        Key::BarAutoHide=>Some(&mut c.menu_auto_hide),
        Key::InputState=>Some(&mut c.show_input),
        Key::ShowTrash=>Some(&mut c.show_trash),
        Key::ConfirmClose=>Some(&mut c.confirm_close),
        Key::Reflections=>Some(&mut c.reflections),
        Key::MenuMaterial => {
            if v < 0. || v.fract() != 0. { return false; }
            let Some(&style) = config::MenuMaterial::OPTIONS.get(v as usize) else { return false; };
            return std::mem::replace(&mut c.menu_material, style) != style;
        }
        Key::ClockFormat | Key::DockMaterial=>{
            let (slot,opts)=if k==Key::ClockFormat{(&mut c.clock_format,config::CLOCKS.as_slice())}else{(&mut c.dock_material,config::MATERIALS.as_slice())};
            let Some(next)=opts.get(v.round() as usize) else{return false;};
            if slot==next{return false}
            *slot=(*next).into();return true;
        }
        Key::PlateOpacity=>{
            let next=(v.clamp(0.,1.)*100.).round()/100.;
            return std::mem::replace(&mut c.dock_opacity,next)!=next;
        }
        Key::RestoreMs=>{
            let next=((v / 10.0).round() * 10.0).clamp(config::GENIE_MS.0, config::GENIE_MS.1);
            return std::mem::replace(&mut c.restore_ms,next)!=next;
        }
        Key::GenieMs => {
            c.genie_ms = ((v / 10.0).round() * 10.0).clamp(config::GENIE_MS.0, config::GENIE_MS.1);
            None
        }
        Key::MagnifySpeed => {
            c.magnify_speed = ((v * 20.0).round() / 20.0).clamp(config::SPEED.0, config::SPEED.1);
            None
        }
        Key::HideDelay => {
            c.hide_delay_ms = ((v / 10.0).round() * 10.0).clamp(config::HIDE_DELAY_MS.0, config::HIDE_DELAY_MS.1);
            None
        }
        Key::HideSpeed => {
            c.hide_speed = ((v * 20.0).round() / 20.0).clamp(config::SPEED.0, config::SPEED.1);
            None
        }
        Key::InterfaceFont => {
            let fonts = crate::gfx::interface_fonts();
            let face = &fonts[(v.round() as usize).min(fonts.len() - 1)];
            let changed = &c.interface_font != face;
            c.interface_font.clone_from(face);
            return changed;
        }
        Key::Language => {
            let l = LANGUAGES[(v.round() as usize).min(LANGUAGES.len() - 1)].0;
            let changed = c.language != l;
            c.language = l.into();
            return changed;
        }
        Key::LaunchpadStyle => {
            let l = STYLES[(v.round() as usize).min(STYLES.len() - 1)];
            let changed = c.launchpad_style != l;
            c.launchpad_style = l.into();
            return changed;
        }
        Key::Seasonal => {
            let s = SEASONS[(v.round() as usize).min(SEASONS.len() - 1)];
            let changed = c.seasonal != s;
            c.seasonal = s.into();
            return changed;
        }
        Key::WindowPreview => {
            let p = PREVIEWS[(v.round() as usize).min(PREVIEWS.len() - 1)];
            let changed = c.window_preview != p;
            c.window_preview = p.into();
            return changed;
        }
        Key::DockPosition => {
            let p = config::POSITIONS[(v.round() as usize).min(config::POSITIONS.len() - 1)];
            let changed = c.dock_position != p;
            c.dock_position = p.into();
            return changed;
        }
        Key::FullscreenReveal => Some(&mut c.fullscreen_reveal),
        Key::WindowDots => Some(&mut c.window_dots),
        Key::ClickCycles => Some(&mut c.click_cycles),
        Key::MenuBarFullscreen => Some(&mut c.menu_bar_fullscreen),
        Key::DockTint => {
            let s = config::TINTS[(v.round() as usize).min(config::TINTS.len() - 1)];
            let changed = c.dock_tint != s;
            c.dock_tint = s.into();
            return changed;
        }
        Key::DockTintColor => {
            let s = if v >= CUSTOM_RGB {
                format!("#{:06X}", (v - CUSTOM_RGB).round() as u32 & 0xFF_FFFF)
            } else if (v.round() as usize) < config::TINT_COLORS.len() {
                config::TINT_COLORS[v.round() as usize].0.to_string()
            } else {
                return false; // "Custom…" itself: the picker sends the colour
            };
            let changed = c.dock_tint_color != s || c.dock_tint != "color";
            c.dock_tint_color = s;
            c.dock_tint = "color".into(); // picking a colour is asking for it
            return changed;
        }
        Key::IconSpacing => {
            let next = v.round().clamp(config::ICON_SPACING.0, config::ICON_SPACING.1);
            return std::mem::replace(&mut c.icon_spacing,next)!=next;
        }
        Key::DockGap => {
            c.dock_gap = v.round().clamp(config::DOCK_GAP.0, config::DOCK_GAP.1);
            None
        }
        Key::DockTintStrength => {
            let s = ((v * 20.0).round() / 20.0).clamp(0.0, 1.0);
            let changed = c.dock_tint_strength != s;
            c.dock_tint_strength = s;
            return changed;
        }
        Key::Snow => {
            let mode = EFFECTS[(v.round() as usize).min(3)];
            let changed = c.precipitation != mode;
            c.snow = mode != "off";
            c.precipitation = mode.into();
            return changed;
        }
        Key::StageSidebar => Some(&mut c.stage_sidebar),
        Key::StageIconsOnly => Some(&mut c.stage_icons_only),
        Key::Stage => Some(&mut c.stage_manager),
        Key::AutoHide => Some(&mut c.auto_hide),
        Key::QuickActions => Some(&mut c.quick_actions),
        Key::MusicControls => Some(&mut c.music_controls),
        Key::WheelVolume => Some(&mut c.wheel_volume),
        Key::ShowVolume => Some(&mut c.show_volume),
        Key::NetSpeed => Some(&mut c.net_speed),
        Key::InlineTray => {
            if c.inline_tray != on { c.tray_auto_shown = false; }
            Some(&mut c.inline_tray)
        }
        Key::MenuLogo => {
            let name = config::LOGOS[(v.round() as usize).min(config::LOGOS.len() - 1)];
            let changed = c.menu_logo != name;
            c.menu_logo = name.into();
            return changed;
        }
        Key::WidgetFrost => {
            let n = v.round().clamp(0., 100.);
            let changed = c.widget_frost != n;
            c.widget_frost = n;
            return changed;
        }
        Key::Recents => Some(&mut c.show_recents),
        Key::WindowFan => Some(&mut c.window_fan),
        Key::Downloads => Some(&mut c.downloads_stack),
        Key::Batteries => Some(&mut c.dock_batteries),
        Key::Tiles => Some(&mut c.icon_tiles),
        Key::Badges => Some(&mut c.badges),
        Key::HideTaskbar => Some(&mut c.hide_taskbar),
        Key::MenuBar => Some(&mut c.menu_bar),
        Key::Widgets => Some(&mut c.desktop_widgets),
        Key::Switcher => Some(&mut c.app_switcher),
        Key::SwitcherElevated => Some(&mut c.switcher_elevated),
        Key::ThisScreen => Some(&mut c.switcher_this_screen),
        Key::PerWindow => Some(&mut c.switcher_per_window),
        Key::AltBacktick => Some(&mut c.alt_backtick),
        Key::UpdateCheck => {
            if !on {c.auto_install=false;}
            Some(&mut c.update_check)
        }
        Key::AutoInstall => {
            if on {c.update_check=true;}
            Some(&mut c.auto_install)
        }
        Key::WinSpotlight => Some(&mut c.win_spotlight),
        Key::SpotlightHotkey => Some(&mut c.spotlight_hotkey),
        Key::BatteryPct => Some(&mut c.battery_percent),
        Key::SecondaryDocks => Some(&mut c.secondary_docks),
        Key::AiUsage => Some(&mut c.ai_usage),
        Key::ClaudeOAuth => Some(&mut c.claude_usage_oauth),
        Key::TrayIcons => Some(&mut c.tray_icons),
        Key::MenuBarSolid => Some(&mut c.menu_bar_solid),
        Key::Genie => Some(&mut c.genie),
        Key::ReduceMotion => Some(&mut c.reduce_motion),
        Key::DragWindows => Some(&mut c.drag_windows),
        Key::FolderPins => Some(&mut c.folder_pins),
        Key::DragDownloads => Some(&mut c.drag_downloads),
        Key::StagePair => Some(&mut c.stage_pair),
        Key::TrayFavorites => Some(&mut c.tray_favorites),
        Key::PausePerScreen => Some(&mut c.pause_per_screen),
        Key::DropShelf => Some(&mut c.drop_shelf),
        Key::WindowSearch => Some(&mut c.window_search),
        Key::OverlapHide => Some(&mut c.overlap_hide),
        Key::DockOverflow => Some(&mut c.dock_overflow),
        Key::GuardPins => Some(&mut c.guard_pins),
        Key::TaskbarGuard => Some(&mut c.taskbar_guard),
        Key::SimpleZoom => Some(&mut c.simple_zoom),
        Key::FollowMotion => Some(&mut c.follow_motion),
        Key::LiveGlass => Some(&mut c.live_glass),
        Key::LaunchBounce => Some(&mut c.launch_bounce),
        Key::BounceUntilOpened => Some(&mut c.attention_repeat),
    };
    match flag {
        Some(f) => {
            let changed = *f != on;
            *f = on;
            changed
        }
        None => before != (c.icon_size, c.magnify, c.genie_ms, c.magnify_speed, c.hide_delay_ms, c.hide_speed, c.dock_gap),
    }
}

pub fn reset_animations(c: &mut Config) {
    let d = Config::default();
    c.genie_ms = d.genie_ms;
    c.restore_ms = d.restore_ms;
    c.attention_repeat=d.attention_repeat;
    c.magnify_speed = d.magnify_speed;
    c.hide_delay_ms = d.hide_delay_ms;
    c.hide_speed = d.hide_speed;
    c.reduce_motion = d.reduce_motion;
    c.simple_zoom=d.simple_zoom;
    c.follow_motion=d.follow_motion;
    c.launch_bounce = d.launch_bounce;
    c.attention_repeat = d.attention_repeat;
}

/// The settings in this window whose value differs from the default, with the default value.
pub fn defaults_differing(c: &Config) -> Vec<(Key, f64)> {
    let d = Config::default();
    let mut all=d.clone();
    all.stage_manager=true;
    all.menu_bar=true;
    all.ai_usage=true;
    all.dock_tint="color".into();
    all.app_switcher=true;
    let mut keys=Vec::new();
    for pane in 0..PANES.len(){
        for (_,rows) in pane_groups(pane,&all){
            for row in rows{
                match row{
                    Row::Switch(k,_)|Row::Choice(k,..)|Row::Dropdown(k)|Row::Slider(k,..)|Row::Menu(k,..)=>keys.push(k),
                    _=>{}
                }
            }
        }
    }
    // Reset the permission first. Otherwise restoring AppSwitcher could
    // briefly launch a previously enabled component during Reset All.
    keys.sort_by_key(|k| *k != Key::SwitcherElevated);
    keys.into_iter().filter_map(|k| {
        let v = value_of(&d, k);
        (value_of(c, k) != v).then_some((k, v))
    }).collect()
}

/// Set up once at start: a change only takes effect after a restart.
fn needs_restart(k: Key) -> bool {
    matches!(k, Key::MenuBar | Key::Widgets | Key::ClaudeOAuth)
}

/// The restart-only settings, in the order `Settings::started` keeps them.
fn restart_state(c: &Config) -> [bool; 3] {
    [c.menu_bar, c.desktop_widgets, c.claude_usage_oauth]
}

enum Row {
    Dropdown(Key),
    /// label on the left, a popup menu of these options on the right
    Menu(Key, &'static str, &'static [&'static str]),
    Switch(Key, &'static str),
    Slider(Key, &'static str, f64, f64),
    /// a segmented control: one of these options
    Choice(Key, &'static str, &'static [&'static str]),
    /// grey explanation under the rows above
    Note(&'static str),
    Pattern,
    /// colour dots for a choice, the last one opening the colour picker
    Swatches(Key, &'static str),
}

const ID_IMPORT: u32 = 300;
const ID_CANCEL_PINS: u32 = 301;
const ID_ADD_PINS: u32 = 302;
const ID_REPLACE_PINS: u32 = 303;
const ID_PREV_PINS: u32 = 304;
const ID_NEXT_PINS: u32 = 305;
const ID_UNDO_PINS: u32 = 306;
const ID_ADD_EXE: u32 = 307;
const ID_ALL_PINS: u32 = 308;
const ID_PIN: u32 = 320;
const PIN_PAGE: usize = 7;

const ID_CHECK: u32 = 116;
const ID_UPDATE_BACK:u32=440;
const ID_UPDATE_DOWNLOAD:u32=441;
const ID_UPDATE_INSTALL:u32=442;
const ID_UPDATE_CANCEL:u32=443;
const ID_UPDATE_RETRY:u32=444;
const AUTO_NOTE:&str="Only stable releases from st-cx/MacDock. After 90 seconds of inactivity MacDock can restart to update. Full-screen apps and editors postpone it.";
const MANUAL_NOTE:&str="Only st-cx/MacDock releases. Use Check for updates to download and install a version yourself.";
const ID_RESTART: u32 = 100;
const ID_RESET_ALL: u32 = 103;
const ID_OVERVIEW:u32=105;
const ID_NOTICES:u32=106;
const ID_WIDGETS: u32 = 104;
const ID_CLOSE: u32 = 110;
const ID_MIN: u32 = 111;
const ID_ZOOM: u32 = 112;
const ID_CHOICE: u32 = 200; // 200 + option index
const ID_LANGUAGE: u32 = 113;
const ID_FONT: u32 = 114;
const ID_DOCK_POS: u32 = 115;
const ID_CLOCK_FORMAT:u32=117;
const ID_PATTERN:u32=118;
const ID_PATTERN_SAVE:u32=119;

const W: f32 = 768.0;
const COL_GAP: f32 = 30.0;
const SWITCH_H: f32 = 36.0;
const SLIDER_H: f32 = 56.0;
const CHOICE_H: f32 = 44.0;
const GROUP_R: f32 = 16.0;
const INSET: f32 = 16.0;
/// the title row, which drags the window
const TITLE_H: f32 = 22.0;

/// Navigation order and localized titles.
const PANES: [&str; 11] = ["Dock", "Menu Bar", "Desktop", "General", "Appearance", "Apps & pins", "Motion", "Material", "Clock & input", "Drag and drop", "Window switching"];
const NAV: [usize; PANES.len()] = [0, 4, 7, 6, 9, 5, 1, 8, 2, 10, 3];
const ID_PANE: u32 = 120; // 120 + page
const SIDE_W: f32 = 170.0;
/// Keep a fixed canvas when switching pages, including on compact desktops.
const PANE_H: f32 = 606.0;

fn claude_login_present()->bool{
    std::env::var_os("USERPROFILE").is_some_and(|h|
        std::path::PathBuf::from(h).join(".claude").join(".credentials.json").is_file())
}

/// A page's groups: (title, rows); rows that do nothing in the current setup are left out.
fn pane_groups(p: usize, c: &Config) -> Vec<(&'static str, Vec<Row>)> {
    let mut v: Vec<(&'static str, Vec<Row>)> = Vec::new();
    use Key::*;
    use Row::Switch as S;
    match p {
        0 => {
            v.push(("Dock behavior",vec![
                S(AutoHide,"Hide even outside full screen"),
                S(OverlapHide,"Hide only when a window overlaps the Dock"),
                Row::Note("Takes priority over hiding outside full screen. The full-screen options stay separate."),
                S(FullscreenReveal,"Reveal Dock at the edge in full screen"),
                S(SecondaryDocks,"Bottom dock on every monitor"),
                S(PausePerScreen,"Pause visual effects on the full-screen display"),
                S(WheelVolume,"Scroll over the Dock to change volume"),
            ]));
            v.push(("Shortcuts", vec![
                S(MusicControls, "Show left-side music controls"),
                S(QuickActions, "Show right-side quick actions"),
                S(WindowDots, "One indicator per window"),
            ]));
        }
        1 => {
            let mut bar=vec![S(MenuBar,"Menu bar")];
            if c.menu_bar {
                if !c.menu_auto_hide {bar.push(S(MenuBarFullscreen,"Keep menu bar over non-exclusive full screen"));}
                bar.push(S(BarAutoHide,"Auto-hide the menu bar"));
                bar.push(S(TrayIcons,"Background apps button"));
                bar.push(S(InlineTray,"Show background app icons"));
                bar.push(S(TrayFavorites,"Allow pinning up to four icons to the menu bar"));
                if c.tray_favorites {bar.push(Row::Note("Use the pin control in Background Apps. Enable background app icons to show pins."));}
                if c.menu_auto_hide {
                    bar.push(Row::Note("Move to the top edge to reveal the menu bar without moving windows."));
                }
            }
            v.push(("Status area",bar));
            if c.menu_bar {
                let mut look=vec![Row::Choice(MenuLogo, "Menu icon", &["Windows", "Apple", "Choose image…"]),
                    Row::Choice(MenuMaterial, "Menu background", &MENU_MATERIALS)];
                if !c.menu_auto_hide && c.menu_material != config::MenuMaterial::Solid {
                    look.push(S(MenuBarSolid, "Solid bar over maximized windows"));
                }
                v.push(("Menu appearance",look));
            }
            v.push(("Windows taskbar",vec![S(HideTaskbar,"Hide the Windows taskbar"),
                S(TaskbarGuard,"Recover the taskbar if MacDock exits unexpectedly"),
                Row::Note("Uses a separate, non-elevated process only while hiding the Windows taskbar.")]));
        }
        2 => {
            let mut group=vec![S(Stage,"Stage Manager")];
            if c.stage_manager {
                group.push(S(StageSidebar,"Show recent apps on the left"));
                group.push(S(StageIconsOnly,"Use icons and titles instead of live previews"));
                group.push(S(StagePair,"Temporarily place two windows side by side"));
                if c.stage_pair {group.push(Row::Note("Ctrl-click a card to tile. Repeat to undo. Shift-click to group."));}
                group.push(Row::Note(if c.stage_sidebar{"The sidebar steps aside for overlapping windows. Scroll to browse groups."}else{"Move to the middle of the left edge to reveal window groups."}));
            }
            v.push(("Window groups",group));
            v.push(("Widgets",vec![S(Widgets,"Desktop widgets"),
                Row::Slider(WidgetFrost, "Frosted glass strength", 0., 100.)]));
            v.push(("Weather effects",vec![Row::Choice(Snow,"Mode",&EFFECT_NAMES)]));
        }
        4 => {
            v.push(("Size and position", vec![
                Row::Slider(IconSize, "Icon size", config::ICON_SIZE.0, config::ICON_SIZE.1),
                Row::Slider(Magnify, "Magnification", config::MAGNIFY.0, config::MAGNIFY.1),
                Row::Slider(IconSpacing, "Icon spacing", config::ICON_SPACING.0, config::ICON_SPACING.1),
                Row::Slider(DockGap, "Distance from screen edge", 0., config::DOCK_GAP.1),
                Row::Menu(DockPosition, "Position on screen", &POS_NAMES),
            ]));
            v.push(("Icons",vec![S(Tiles,"Use rounded icon tiles"),S(Reflections,"Reflect icons on the Dock")]));
            v.push(("Auto-hide",vec![
                Row::Slider(HideDelay, "Delay before hiding", 0., config::HIDE_DELAY_MS.1),
                Row::Slider(HideSpeed, "Slide speed", config::SPEED.0, config::SPEED.1),
            ]));
        }
        7 => {
            let mut rows=vec![Row::Choice(DockMaterial,"Background",&MATERIAL_NAMES),
                Row::Slider(PlateOpacity,"Background opacity",0.,1.),
                Row::Choice(DockTint,"Glass tint",&TINT_NAMES)];

            if c.dock_tint == "color" { rows.push(Row::Swatches(DockTintColor, "Colour")); }
            if c.dock_tint != "none" { rows.push(Row::Slider(DockTintStrength, "Tint strength", 0., 1.)); }
            if c.dock_material!="solid" {rows.push(S(LiveGlass, "Show live windows through glass"));}
            rows.push(Row::Note("Opacity changes the background only. Icons and labels stay visible."));
            v.push(("Material", rows));
        }
        8 => {
            if c.menu_bar{
                let mut clock=vec![Row::Menu(ClockFormat,"Clock format",&CLOCK_NAMES)];
                if c.clock_format=="custom"{
                    clock.push(Row::Pattern);
                    clock.push(Row::Note("Use yyyy MM dd ddd HH hh mm ss tt. Enter saves, Esc cancels."));
                }
                v.push(("Menu bar clock",clock));
                v.push(("Status area",vec![S(InputState,"Show input method and mode"),S(ShowVolume,"Volume control"),
                    S(NetSpeed,"Show network speed"),S(BatteryPct,"Battery percentage")]));
            }else{
                v.push(("Status area",vec![Row::Note("Enable the menu bar to configure the clock and input method.")]));
            }
        }
        5 => {
            v.push(("Dock items",vec![S(ShowTrash,"Show Recycle Bin"),S(ConfirmClose,"Confirm before closing or quitting apps")]));
            v.push(("Apps", vec![Row::Choice(LaunchpadStyle, "Launchpad", &STYLE_NAMES),
                Row::Choice(WindowPreview, "Window previews", &PREVIEW_NAMES)]));
            if c.menu_bar {
                let mut ai=vec![S(AiUsage,"AI usage in the menu bar")];
                if c.ai_usage {
                    ai.push(S(ClaudeOAuth,"Read limits from Claude Code login"));
                }
                ai.push(Row::Note("Usage comes from local logs. Only Claude quota lookup sends a request to Anthropic."));
                v.push(("Usage tracking",ai));
            }
        }
        6 => {
            v.push(("Animation",vec![
                S(Genie,"Animate minimize and restore"),
                S(SimpleZoom,"Use a simple zoom instead of the Genie effect"),
                S(FollowMotion,"Follow Windows animation settings"),
                Row::Slider(GenieMs,"Minimize duration", config::GENIE_MS.0, config::GENIE_MS.1),
                Row::Slider(RestoreMs,"Restore duration",config::GENIE_MS.0,config::GENIE_MS.1),
                S(BounceUntilOpened,"Bounce until opened"),
                Row::Slider(MagnifySpeed,"Magnification speed", config::SPEED.0, config::SPEED.1),
                S(LaunchBounce,"Bounce icons while apps open"), S(ReduceMotion,"Reduce motion"),
            ]));
        }
        3 => {
            v.push(("",vec![Row::Dropdown(Language)]));
            v.push(("Software update",vec![
                S(UpdateCheck,"Automatically check GitHub for updates"),
                S(AutoInstall,"Install updates automatically"),
                Row::Note(if c.auto_install {AUTO_NOTE} else {MANUAL_NOTE}),
            ]));
            v.push(("Search",vec![S(WinSpotlight,"Windows key opens Spotlight"),S(SpotlightHotkey,"Alt+Space opens Spotlight")]));
            v.push(("Window search",vec![S(WindowSearch,"Search open windows by title or pinyin"),Row::Note("Use Search on the switcher or open Spotlight and type / followed by a title.")]));
        }
        9 => {
            v.push(("Drag and drop",vec![
                S(GuardPins,"Require Shift to drag a pinned icon off the Dock"),S(DragWindows,"Choose a window while dragging files"),Row::Note("Drag to an app and wait. Choose a preview, then drop inside the real window."),S(DropShelf,"Show a temporary file shelf while dragging"),Row::Note("Only local file paths are kept until exit. Clear removes references only.")]));
            v.push(("Dock items",vec![
                S(DockOverflow,"Page through icons when the Dock gets crowded"),
                S(DragDownloads,"Drag files out of Downloads and folder menus"),
                S(FolderPins,"Allow pinning My Apps folders to the Dock"),
                S(Recents,"Show recent apps"), S(Downloads,"Show Downloads stack"),
                S(Batteries,"Show battery when a supported device connects"), S(Badges,"Notification badges"),
            ]));
        }
        10 => {
            v.push(("Window previews",vec![
                S(WindowFan,"Preview windows on hover"),
                S(ClickCycles,"Click cycles through an app's windows"),
            ]));
            let mut tab=vec![S(Switcher,"Mac-style Alt+Tab")];
            if c.app_switcher {
                tab.push(S(ThisScreen,"Alt+Tab: windows on this screen only"));
                tab.push(S(PerWindow,"Alt+Tab: one entry per window"));
                tab.push(Row::Note("Delete, W or the red × closes the selected window."));
                tab.push(S(AltBacktick,"Alt+` switches between an app's windows"));
                tab.push(S(SwitcherElevated,"Support administrator windows"));
                tab.push(Row::Note(crate::switcher::companion_note(c.switcher_elevated)));
            }
            v.push(("Window switching",tab));
        }
        _ => {}
    }
    v
}

// Dimensions and coordinates are in screen pixels, including on monitors above the primary.
fn font_menu_layout(anchor_y: i32, top: i32, bottom: i32, dpi: u32) -> (i32, u32, bool) {
    let px = |dip: i32| (dip * dpi as i32 + 48) / 96;
    let field_top = anchor_y - px(26);
    let above = (field_top - top - px(8)).max(0);
    let below = (bottom - anchor_y - px(8)).max(0);
    let limit = px(280);
    if below < limit && above > below {
        (field_top, above.min(limit).max(1) as u32, true)
    } else {
        (anchor_y, below.min(limit).max(1) as u32, false)
    }
}

fn font_name(index: usize) -> &'static str {
    if index == 0 { t("Auto") } else { &crate::gfx::interface_fonts()[index] }
}

#[derive(Default)]
struct PinBrowser {
    pending: Option<std::sync::mpsc::Receiver<Vec<crate::pins::Pin>>>,
    rows: Vec<crate::pins::Pin>,
    page: usize,
    confirm: bool,
    undo: Option<Vec<String>>,
    opened: bool,
    status: &'static str,
}

pub struct Settings {
    pins: PinBrowser,
    updates: bool,
    claude_login:bool,
    cfg: Config,
    /// the restart-only settings as this process started with them
    started: [bool; 3],
    /// "Reset to Defaults" was clicked once: the next click on it resets
    confirm_reset: bool,
    editing_clock: Option<String>,
    clock_selected: bool,
    /// the sidebar page shown
    pane: usize,
}

impl Settings {
    fn save_clock(&mut self) {
        let Some(text)=self.editing_clock.as_ref() else{return};
        let Some(value)=config::clock_pattern(text) else{return};
        self.editing_clock=None;
        self.clock_selected=false;
        self.cfg.clock_pattern=value.clone();
        push(Ev::Settings(Change::ClockPattern(value)));
    }

    pub fn new(cfg: &Config) -> Settings {
        Settings { editing_clock:None, clock_selected:false, updates:false, pins:PinBrowser::default(), claude_login:claude_login_present(), cfg: cfg.clone(), started: restart_state(cfg), confirm_reset: false, pane: 0 }
    }

    /// The restart-only settings this process is actually running with.
    pub fn set_started(&mut self, started: [bool; 3]) {
        self.started = started;
    }

    fn draw_update(&mut self,ui:&mut Ui,x:f32,w:f32) {
        use crate::update::{self,Phase};
        let (phase,offer)=update::view();
        let (label,accent)=match phase{
            Phase::Idle=>("Check for updates",white(249)),
            Phase::Checking=>("Checking GitHub…",(146,199,255,255)),
            Phase::Current=>("MacDock is up to date",(110,232,180,255)),
            Phase::Downloading(_)=>("Downloading…",(146,199,255,255)),
            Phase::Ready=>("SHA-256 verified",(110,232,180,255)),
            Phase::Installing=>("Testing the new version…",(146,199,255,255)),
            Phase::Error(e)=>(e,(255,159,141,255)),
            Phase::Offer=>("Update available",(146,199,255,255))
        };
        ui.text_mid(x+4.,91.,t("Software update"),15.,600,white(245),w-115.);
        button(ui,ID_UPDATE_BACK,x+w-104.,76.,104.,t("Back"),false);
        ui.fill(x,124.,w,151.,16.,white(13));
        ui.outline(x,124.,w,151.,16.,0.8,white(22));
        let status=if let Some(a)=&offer {
            format!("MacDock  {}   →   {}     ·     {:.1} MB",update::VERSION,a.tag,a.size as f32/1048576.)
        }else{format!("MacDock  {}",update::VERSION)};
        ui.text_mid(x+20.,155.,&status,16.,620,white(250),w-40.);
        ui.text_mid(x+20.,185.,"github.com/st-cx/MacDock   ·   Windows x64",12.,450,(184,201,229,223),w-40.);
        ui.text_wrap(x+20.,206.,t(label),14.,550,accent,w-40.);
        if let Phase::Downloading(pct)=phase{
            ui.fill(x+20.,248.,w-87.,5.,2.5,white(32));
            if pct>0{ui.fill(x+20.,248.,(w-87.)*pct as f32/100.,5.,2.5,(68,150,255,255));}
            ui.text_mid(x+w-56.,250.,&format!("{pct}%"),12.,550,white(245),49.);
        }
        self.group(ui,x,288.,w,"",&[Row::Switch(Key::AutoInstall,"Install updates automatically")]);
        if let Some(a)=&offer {
            ui.text_mid(x+4.,368.,t("Release notes"),14.,600,white(238),w-10.);
            for (i,line) in ui.wrapped_lines(&a.notes,13.,450,w-10.).iter().take(4).enumerate(){
                ui.text(x+4.,390.+21.*i as f32,line,13.,450,white(209),w-10.);
            }
        }
        ui.text_wrap(x+4.,492.,t(if self.cfg.auto_install {AUTO_NOTE} else {"Updates are optional. Downloads are checked against the GitHub release. Installation restarts MacDock and keeps your settings."}),12.5,450,white(177),w-12.);
        let right=x+w-181.;
        match phase{
            Phase::Checking|Phase::Downloading(_)=>button(ui,ID_UPDATE_CANCEL,right,565.,181.,t("Cancel"),false),
            Phase::Ready=>{
                button(ui,ID_UPDATE_CANCEL,right-148.,565.,138.,t("Cancel"),false);
                button(ui,ID_UPDATE_INSTALL,right,565.,181.,t("Install and restart"),true);
            }
            Phase::Offer=>{
                button(ui,ID_UPDATE_RETRY,right-191.,565.,181.,t("Check for updates"),false);
                button(ui,ID_UPDATE_DOWNLOAD,right,565.,181.,t("Download update"),true);
            }
            Phase::Installing=>{}
            _=>button(ui,ID_UPDATE_RETRY,right,565.,181.,t("Check for updates"),true),
        }
    }

    fn draw_pins(&self, ui: &mut Ui, x:f32, w:f32) {
        let state = &self.pins;
        let label = if state.pending.is_some() { "Reading Windows pins…" }
            else if state.rows.is_empty() { "No Windows taskbar apps found" }
            else { "Choose apps in Windows taskbar order" };
        ui.text_mid(x+4.,91.,t(label),15.,600,white(250),w-145.);
        button(ui,ID_CANCEL_PINS,x+w-104.,76.,104.,t("Back"),false);
        for (i,p) in state.rows.iter().skip(state.page*PIN_PAGE).take(PIN_PAGE).enumerate() {
            let y = 123.+i as f32*51.;
            let hover = ui.hit(ID_PIN+i as u32,x,y,w,47.);
            ui.fill(x,y,w,47.,12.,white(if hover {32} else {14}));
            let cy=y+23.5;
            if let Some(img) = &p.icon {ui.image(img,x+14.,cy-15.,30.,30.);}
            ui.text_mid(x+55.,cy,&p.name,13.5,500,white(245),w-195.);
            if p.existing {ui.text_mid(x+w-129.,cy,t("In Dock"),12.,450,white(162),84.);}
            ui.fill(x+w-35.,cy-9.,18.,18.,5.,if p.selected{(38,133,254,255)}else{white(32)});
            if p.selected {ui.glyph(x+w-26.,cy,'\u{E73E}',12.,white(255));}
        }
        let count=state.rows.iter().filter(|p|p.selected).count();
        let n=state.rows.len();
        if n==0 {return;}
        let pages=n.div_ceil(PIN_PAGE);
        let label=format!("{} / {}    ·    {} {}/{}",state.page+1,pages,t("Selected"),count,n);
        ui.text_mid(x+4.,499.,&label,13.,500,white(204),w-312.);
        button(ui,ID_ALL_PINS,x+w-304.,484.,96.,t(if count==n {"Clear all"} else {"Select all"}),false);
        if state.page>0 {button(ui,ID_PREV_PINS,x+w-200.,484.,94.,t("Previous"),false);}
        if state.page+1<pages {button(ui,ID_NEXT_PINS,x+w-98.,484.,98.,t("Next"),false);}
        ui.text_mid(x+4.,542.,t("Only the Dock will change. Windows pins stay untouched."),12.5,400,white(179),w-8.);
        let half=(w-12.)*0.5;
        if count>0 {
            button(ui,ID_REPLACE_PINS,x,569.,half,t(if state.confirm{"Confirm replacement"}else{"Replace Dock pins"}),false);
            button(ui,ID_ADD_PINS,x+half+12.,569.,half,t("Add selected"),true);
        }
    }

    fn import(&mut self, replace:bool) {
        if replace && !self.pins.confirm { self.pins.confirm = true; return; }
        if let Some(list) = crate::pins::selected(&self.cfg.pinned,&self.pins.rows,replace) {
            self.pins.undo = Some(std::mem::replace(&mut self.cfg.pinned,list.clone()));
            push(Ev::Settings(Change::Pins(list)));
            self.pins.status = "Dock pins updated";
        } else { self.pins.status = "No new apps to add"; }
        self.pins.opened=false;
        self.pins.rows.clear();
    }

    fn restart_due(&self) -> bool {
        restart_state(&self.cfg) != self.started
    }

    fn value(&self, k: Key) -> f64 {
        value_of(&self.cfg, k)
    }

    fn label(&self, k: Key) -> String {
        let v = self.value(k);
        match k {
            Key::IconSize | Key::DockGap => crate::i18n::fmt!("{v:.0} px", "{v:.0} 像素"),
            Key::Magnify => {
                if v <= 1.001 {
                    t("Off").into()
                } else {
                    format!("{v:.2}×")
                }
            }
            Key::GenieMs | Key::RestoreMs | Key::HideDelay => crate::i18n::fmt!("{:.2} s", "{:.2} 秒", v / 1000.0),
            Key::MagnifySpeed | Key::HideSpeed => format!("{v:.2}×"),
            Key::DockTintStrength | Key::PlateOpacity => format!("{:.0}%", v * 100.0),
            Key::WidgetFrost | Key::IconSpacing => format!("{v:.0}%"),
            _ => String::new(),
        }
    }

    /// A slider's min and max as drawn; None for switches and choices.
    fn range(k: Key) -> Option<(f64, f64)> {
        // This is on the pointer-move path. Do not allocate the settings pages on each tick.
        Some(match k {
            Key::IconSize => config::ICON_SIZE,
            Key::Magnify => config::MAGNIFY,
            Key::IconSpacing => config::ICON_SPACING,
            Key::DockGap => config::DOCK_GAP,
            Key::WidgetFrost => (0., 100.),
            Key::DockTintStrength | Key::PlateOpacity => (0., 1.),
            Key::GenieMs | Key::RestoreMs => config::GENIE_MS,
            Key::MagnifySpeed | Key::HideSpeed => config::SPEED,
            Key::HideDelay => config::HIDE_DELAY_MS,
            _ => return None,
        })
    }

    fn key_of(id: u32) -> Option<Key> {
        ALL.get(id.checked_sub(1)? as usize).copied()
    }

    fn slider_of(id: u32) -> Option<(Key, f64, f64)> {
        let k = Self::key_of(id)?;
        Self::range(k).map(|(lo, hi)| (k, lo, hi))
    }

    fn set(&mut self, k: Key, v: f64, done: bool) {
        if apply(&mut self.cfg, k, v) || done {
            if k == Key::Language {
                crate::i18n::set(&self.cfg.language); // this window redraws before the app sees the change
            }
            if k == Key::InterfaceFont { crate::gfx::set_interface_font(&self.cfg.interface_font); }
            push(Ev::Settings(Change::Set(k, v, done)));
        }
    }

    fn slide(&mut self, id: u32, fx: f32, done: bool) {
        let Some((k, lo, hi)) = Self::slider_of(id) else { return };
        self.set(k, lo + (hi - lo) * fx.clamp(0.0, 1.0) as f64, done);
    }

    fn group(&mut self, ui: &mut Ui, x: f32, y: f32, w: f32, title: &str, rows: &[Row]) -> f32 {
        // The menu page has two segmented controls plus up to three notes.
        // Keep a full-width target and 6 DIP above and below the 20 DIP switch.
        let switch_h = if self.pane == 1 { 32. } else { SWITCH_H };
        let top = if title.is_empty() { y } else {
            ui.text(x + 6.0, y, t(title), 12.5, 600, (207,220,242,211), w-12.);
            y + 22.0
        };
        let h: f32 = rows
            .iter()
            .map(|r| match r {
                Row::Switch(..) => switch_h,
                Row::Slider(..) => SLIDER_H,
                Row::Pattern | Row::Dropdown(_) | Row::Menu(..) | Row::Choice(..) | Row::Swatches(..) => CHOICE_H,
                Row::Note(s) => note_h(ui, t(s), w),
            })
            .sum();
        if let Some(path)=crate::gfx::rrect(x,top,w,h,GROUP_R) {
            ui.gradient(&path,(x,top),(x+w*0.08,top+h),&[(0.,(210,222,255,25)),(1.,(192,207,238,15))]);
        }
        ui.outline(x,top,w,h,GROUP_R,0.8,white(23));
        let mut ry = top;
        let n = rows.len();
        for (i, r) in rows.iter().enumerate() {
            match *r {
                Row::Switch(k, label) => {
                    let on=self.value(k)>=0.5;
                    let id=id_of(k);
                    let cy=ry+switch_h/2.;
                    let hover=ui.hit(id,x+3.,ry,w-6.,switch_h);
                    if hover {ui.fill(x+4.,ry+2.,w-8.,switch_h-4.,12.,white(if ui.pressed==Some(id){26}else{13}));}
                    let label=t(label);
                    let note=t("restart");
                    let nw=if needs_restart(k){ui.text_w(note,10.5,500)+14.}else{0.};
                    let right=x+w-INSET-34.;
                    ui.text_mid(x+INSET,cy,label,13.5,400,white(242),right-x-INSET-20.-nw);
                    if nw>0. {
                        let nx=right-nw-12.;
                        ui.fill(nx,cy-8.,nw,16.,8.,white(16));
                        ui.text_mid(nx+7.,cy,note,10.5,500,(203,215,236,205),nw-10.);
                    }
                    ui.fill(right,cy-10.,34.,20.,10.,if on{(32,136,255,255)}else{white(59)});
                    ui.outline(right,cy-10.,34.,20.,10.,0.7,white(39));
                    let cx=right+if on{24.}else{10.};
                    ui.circle(cx,cy+0.7,8.6,(0,0,0,48));
                    ui.circle(cx,cy,if ui.pressed==Some(id){7.}else{8.},white(255));
                    ry += switch_h;
                }
                Row::Slider(k, label, lo, hi) => {
                    ui.text_mid(x + INSET, ry + 17.0, t(label), 13.0, 400, white(0xEB), w - 110.0);
                    let val = self.label(k);
                    let vw = ui.text_w(&val, 12.0, 400);
                    ui.text_mid(x + w - INSET - vw, ry + 17.0, &val, 12.0, 400, white(0x8C), 0.0);
                    let f = ((self.value(k) - lo) / (hi - lo)).clamp(0.0, 1.0) as f32;
                    slider(ui, id_of(k), x + INSET, ry + 30.0, w - 2.0 * INSET, f);
                    ry += SLIDER_H;
                }
                Row::Pattern=>{
                    let cy=ry+CHOICE_H/2.;
                    let left=x+INSET;
                    let field=w-2.*INSET-86.;
                    let active=self.editing_clock.is_some();
                    let hover=ui.hit(ID_PATTERN,left,cy-15.,field,30.);
                    ui.fill(left,cy-15.,field,30.,8.,white(if active||hover{40}else{19}));
                    if active {ui.outline(left,cy-15.,field,30.,8.,1.25,(82,157,255,232));}
                    let value=self.editing_clock.as_ref().unwrap_or(&self.cfg.clock_pattern);
                    let mut shown=value.as_str();
                    if active && !self.clock_selected{
                        while ui.text_w(shown,13.,500)>field-22. {
                            let Some(ch)=shown.chars().next() else{break};
                            shown=&shown[ch.len_utf8()..];
                        }
                    }
                    if active && self.clock_selected {
                        ui.fill(left+7.,cy-10.,(ui.text_w(shown,13.,500)+5.).min(field-14.),20.,3.,(30,118,242,197));
                    }
                    let width=ui.text_mid(left+9.,cy,shown,13.,500,white(245),field-22.);
                    if active {
                        let dx=left+11.+width.min(field-22.);
                        ui.fill(dx,cy-8.,1.5,16.,0.,(111,181,255,255));
                        ui.search_caret(dx,cy-8.,16.);
                    }
                    button(ui,ID_PATTERN_SAVE,left+field+8.,cy-15.,78.,t(if active{"Apply"}else{"Edit"}),active);
                    ry+=CHOICE_H;
                }
                Row::Menu(key, caption, opts) => {
                    let selected = (self.value(key) as usize).min(opts.len() - 1);
                    let cy = ry + CHOICE_H / 2.0;
                    ui.text_mid(x + INSET, cy, t(caption), 13.0, 400, white(0xEB), 0.0);
                    let name = t(opts[selected]);
                    let width = 132.0;
                    let left = x + w - INSET - width;
                    let hover = ui.hit(if key==Key::ClockFormat {ID_CLOCK_FORMAT}else{ID_DOCK_POS}, left, cy - 13.0, width, 26.0);
                    ui.fill(left, cy - 13.0, width, 26.0, 7.0, white(if hover { 0x42 } else { 0x28 }));
                    ui.text_mid(left + 10.0, cy, name, 12.0, 500, white(0xEB), width - 36.0);
                    ui.glyph(left + width - 14.0, cy, '\u{E70D}', 10.0, white(0xC0));
                    ry += CHOICE_H;
                }
                Row::Dropdown(key) => {
                    let selected = self.value(key) as usize;
                    let (id, caption, name) = if key == Key::InterfaceFont {
                        (ID_FONT, "Interface font", font_name(selected))
                    } else {
                        (ID_LANGUAGE, "Language", t(LANGUAGES[selected].1))
                    };
                    let cy = ry + CHOICE_H / 2.0;
                    ui.text_mid(x + INSET, cy, t(caption), 13.0, 400, white(0xEB), 0.0);
                    let width = if key == Key::InterfaceFont {
                        w - 2.0 * INSET - ui.text_w(t(caption), 13.0, 400) - 12.0
                    } else { 132.0 };
                    let left = x + w - INSET - width;
                    let hover = ui.hit(id, left, cy - 13.0, width, 26.0);
                    ui.fill(left, cy - 13.0, width, 26.0, 7.0, white(if hover { 0x42 } else { 0x28 }));
                    ui.text_mid(left + 10.0, cy, name, 12.0, 500, white(0xEB), width - 36.0);
                    ui.glyph(left + width - 14.0, cy, '\u{E70D}', 10.0, white(0xC0));
                    ry += CHOICE_H;
                }
                Row::Choice(k, label, opts) => {
                    ui.text_mid(x + INSET, ry + CHOICE_H / 2.0, t(label), 13.0, 400, white(0xEB), 0.0);
                    let cur = self.value(k).round() as usize;
                    // segments shrink their padding to leave room for the label (five options: Glass tint)
                    let text_w: Vec<f32> = opts.iter().map(|o| ui.text_w(t(o), 12.0, 500)).collect();
                    let room = w - 2.0 * INSET - ui.text_w(t(label), 13.0, 400) - 16.0;
                    let pad = ((room - text_w.iter().sum::<f32>()) / opts.len() as f32).clamp(10.0, 22.0);
                    let seg_w: Vec<f32> = text_w.iter().map(|tw| tw + pad).collect();
                    let total: f32 = seg_w.iter().sum();
                    let (sx, sy, sh) = (x + w - INSET - total, ry + (CHOICE_H - 26.0) / 2.0, 26.0);
                    ui.fill(sx, sy, total, sh, 13.0, (8,14,29,110));
                    let mut cx = sx;
                    for (j, o) in opts.iter().enumerate() {
                        let sw = seg_w[j];
                        let row = CHOICES.iter().position(|&key| key == k).unwrap() as u32;
                        let hov = ui.hit(ID_CHOICE + 10 * row + j as u32, cx, sy, sw, sh);
                        if j == cur {
                            ui.fill(cx + 2.0, sy + 2.0, sw - 4.0, sh - 4.0, 11., (40,133,245,245));
                        } else if hov {
                            ui.fill(cx + 2.0, sy + 2.0, sw - 4.0, sh - 4.0, 11., white(0x24));
                        }
                        ui.text_mid(cx + pad / 2.0, sy + sh / 2.0, t(o), 12.0, 500, white(if j == cur { 0xFF } else { 0xB3 }), 0.0);
                        cx += sw;
                    }
                    ry += CHOICE_H;
                }
                Row::Swatches(k, label) => {
                    let cy = ry + CHOICE_H / 2.0;
                    ui.text_mid(x + INSET, cy, t(label), 13.0, 400, white(0xEB), 0.0);
                    let row = CHOICES.iter().position(|&key| key == k).unwrap() as u32;
                    let cur = self.value(k).round() as usize;
                    let custom = config::tint_rgb(&self.cfg.dock_tint_color).filter(|_| cur == TINT_CUSTOM);
                    const R: f32 = 9.0;
                    const STEP: f32 = 28.0;
                    let n = TINT_COLOR_NAMES.len();
                    let x0 = x + w - INSET - R - (n - 1) as f32 * STEP;
                    for j in 0..n {
                        let cx = x0 + j as f32 * STEP;
                        let hov = ui.hit(ID_CHOICE + 10 * row + j as u32, cx - R - 3.0, cy - R - 3.0, 2.0 * R + 6.0, 2.0 * R + 6.0);
                        if hov || j == cur { ui.circle(cx, cy, R + 3.0, white(if j == cur { 0xD0 } else { 0x40 })); }
                        if j < config::TINT_COLORS.len() {
                            let (r, g, b) = config::TINT_COLORS[j].1;
                            ui.circle(cx, cy, R, (r, g, b, 255));
                        } else if let Some((r, g, b)) = custom {
                            ui.circle(cx, cy, R, (r, g, b, 255));
                        } else {
                            // the picker: a ring of the named colours around a plus
                            for (q, (_, (r, g, b))) in config::TINT_COLORS.iter().enumerate() {
                                let a = q as f32 / config::TINT_COLORS.len() as f32 * std::f32::consts::TAU;
                                ui.circle(cx + 4.5 * a.cos(), cy + 4.5 * a.sin(), 4.6, (*r, *g, *b, 255));
                            }
                            ui.glyph(cx, cy, '\u{E710}', 8.0, white(0xFF));
                        }
                        if j == cur { ui.circle(cx, cy, 3.0, white(0xFF)); }
                    }
                    ry += CHOICE_H;
                }
                Row::Note(s) => {
                    let s = t(s);
                    let nh = note_h(ui, s, w);
                    ui.text_wrap(x + INSET, ry + 8.0, s, 11.5, 400, (203,215,237,190), w - 2.0 * INSET);
                    ry += nh;
                }
            }
            if i + 1 < n && !matches!(rows[i + 1], Row::Note(_)) {
                ui.fill(x + INSET, ry - 0.35, w - 2.0 * INSET, 0.7, 0.0, white(22));
            }
        }
        ry
    }
}

/// A setting's value as the window shows it: a switch as 0/1, a choice as its index.
fn value_of(c: &Config, k: Key) -> f64 {
    let b = |x: bool| if x { 1.0 } else { 0.0 };
    match k {
        Key::IconSize => c.icon_size,
        Key::Magnify => c.magnify,
        Key::BarAutoHide=>b(c.menu_auto_hide),
        Key::InputState=>b(c.show_input),
        Key::ShowTrash=>b(c.show_trash),
        Key::ConfirmClose=>b(c.confirm_close),
        Key::Reflections=>b(c.reflections),
        Key::PlateOpacity=>c.dock_opacity,
        Key::DockMaterial=>config::MATERIALS.iter().position(|v|*v==c.dock_material).unwrap_or(0) as f64,
        Key::ClockFormat=>config::CLOCKS.iter().position(|v|*v==c.clock_format).unwrap_or(0) as f64,
        Key::RestoreMs=>c.restore_ms,
        Key::GenieMs => c.genie_ms,
        Key::MagnifySpeed => c.magnify_speed,
        Key::HideDelay => c.hide_delay_ms,
        Key::HideSpeed => c.hide_speed,
        Key::InterfaceFont => crate::gfx::interface_font_index(&c.interface_font) as f64,
        Key::Language => LANGUAGES.iter().position(|&(code, _)| code == c.language).unwrap_or(0) as f64,
        Key::LaunchpadStyle => STYLES.iter().position(|l| *l == c.launchpad_style).unwrap_or(0) as f64,
        Key::Seasonal => SEASONS.iter().position(|l| *l == c.seasonal).unwrap_or(0) as f64,
        Key::WindowPreview => PREVIEWS.iter().position(|l| *l == c.window_preview).unwrap_or(0) as f64,
        Key::DockPosition => config::POSITIONS.iter().position(|l| *l == c.dock_position).unwrap_or(1) as f64,
        Key::FullscreenReveal => b(c.fullscreen_reveal),
        Key::WindowDots => b(c.window_dots),
        Key::ClickCycles => b(c.click_cycles),
        Key::MenuBarFullscreen => b(c.menu_bar_fullscreen),
        Key::DockTint => config::TINTS.iter().position(|l| *l == c.dock_tint).unwrap_or(0) as f64,
        // a #RRGGBB from config.json highlights none of the named ones
        Key::DockTintColor => config::TINT_COLORS.iter().position(|(n, _)| n.eq_ignore_ascii_case(&c.dock_tint_color)).map_or(TINT_CUSTOM as f64, |i| i as f64),
        Key::DockTintStrength => c.dock_tint_strength,
        Key::IconSpacing => c.icon_spacing,
        Key::DockGap => c.dock_gap,
        Key::Snow => EFFECTS.iter().position(|x| *x == c.precipitation).unwrap_or(0) as f64,
        Key::StageSidebar => b(c.stage_sidebar),
        Key::StageIconsOnly => b(c.stage_icons_only),
        Key::Stage => b(c.stage_manager),
        Key::AutoHide => b(c.auto_hide),
        Key::QuickActions => b(c.quick_actions),
        Key::MusicControls => b(c.music_controls),
        Key::WheelVolume => b(c.wheel_volume),
        Key::ShowVolume => b(c.show_volume),
        Key::NetSpeed => b(c.net_speed),
        Key::InlineTray => b(c.inline_tray),
        Key::WidgetFrost => c.widget_frost,
        Key::MenuLogo => config::LOGOS.iter().position(|&n| n == c.menu_logo).unwrap_or(0) as f64,
        Key::MenuMaterial => c.menu_material as u8 as f64,
        Key::Recents => b(c.show_recents),
        Key::WindowFan => b(c.window_fan),
        Key::Downloads => b(c.downloads_stack),
        Key::Batteries => b(c.dock_batteries),
        Key::Tiles => b(c.icon_tiles),
        Key::Badges => b(c.badges),
        Key::HideTaskbar => b(c.hide_taskbar),
        Key::MenuBar => b(c.menu_bar),
        Key::Widgets => b(c.desktop_widgets),
        Key::Switcher => b(c.app_switcher),
        Key::SwitcherElevated => b(c.switcher_elevated),
        Key::ThisScreen => b(c.switcher_this_screen),
        Key::PerWindow => b(c.switcher_per_window),
        Key::AltBacktick => b(c.alt_backtick),
        Key::UpdateCheck => b(c.update_check),
        Key::AutoInstall => b(c.auto_install),
        Key::WinSpotlight => b(c.win_spotlight),
        Key::SpotlightHotkey => b(c.spotlight_hotkey),
        Key::BatteryPct => b(c.battery_percent),
        Key::SecondaryDocks => b(c.secondary_docks),
        Key::AiUsage => b(c.ai_usage),
        Key::ClaudeOAuth => b(c.claude_usage_oauth),
        Key::TrayIcons => b(c.tray_icons),
        Key::MenuBarSolid => b(c.menu_bar_solid),
        Key::Genie => b(c.genie),
        Key::ReduceMotion => b(c.reduce_motion),
        Key::DragWindows => b(c.drag_windows),
        Key::FolderPins => b(c.folder_pins),
        Key::DragDownloads => b(c.drag_downloads),
        Key::StagePair => b(c.stage_pair),
        Key::TrayFavorites => b(c.tray_favorites),
        Key::PausePerScreen => b(c.pause_per_screen),
        Key::DropShelf => b(c.drop_shelf),
        Key::WindowSearch => b(c.window_search),
        Key::OverlapHide => b(c.overlap_hide),
        Key::DockOverflow => b(c.dock_overflow),
        Key::GuardPins => b(c.guard_pins),
        Key::TaskbarGuard => b(c.taskbar_guard),
        Key::SimpleZoom => b(c.simple_zoom),
        Key::FollowMotion => b(c.follow_motion),
        Key::LiveGlass => b(c.live_glass),
        Key::LaunchBounce => b(c.launch_bounce),
        Key::BounceUntilOpened => b(c.attention_repeat),
    }
}

fn note_h(ui: &Ui, s: &str, w: f32) -> f32 {
    let lines = ui.wrapped_lines(s, 11.5, 400, w - 2.0 * INSET);
    lines.len() as f32 * ui.line_h(11.5, 400) + 16.0
}

const ALL: [Key; 87] = [
    Key::DragWindows, Key::StagePair, Key::GuardPins, Key::DockOverflow, Key::TaskbarGuard, Key::FolderPins, Key::DragDownloads, Key::TrayFavorites, Key::PausePerScreen, Key::DropShelf, Key::WindowSearch, Key::OverlapHide, Key::SimpleZoom, Key::FollowMotion,
    Key::BarAutoHide, Key::InputState, Key::ShowTrash, Key::ConfirmClose, Key::Reflections,
    Key::PlateOpacity, Key::DockMaterial, Key::ClockFormat, Key::RestoreMs,
    Key::QuickActions, Key::WheelVolume, Key::MenuLogo, Key::ShowVolume, Key::NetSpeed, Key::InlineTray, Key::WidgetFrost,
    Key::StageSidebar,
    Key::StageIconsOnly,
    Key::Stage,
    Key::IconSize, Key::Magnify, Key::AutoHide, Key::Recents, Key::WindowFan, Key::Downloads, Key::Batteries, Key::Tiles, Key::Badges,
    Key::HideTaskbar, Key::MenuBar, Key::Widgets, Key::Switcher, Key::SwitcherElevated, Key::ThisScreen, Key::PerWindow, Key::AltBacktick, Key::WinSpotlight, Key::SpotlightHotkey, Key::BatteryPct, Key::AiUsage, Key::ClaudeOAuth,
    Key::TrayIcons, Key::SecondaryDocks, Key::Genie, Key::GenieMs, Key::MagnifySpeed, Key::HideDelay, Key::HideSpeed, Key::ReduceMotion,
    Key::Language, Key::InterfaceFont, Key::LaunchpadStyle, Key::Seasonal, Key::Snow, Key::LiveGlass, Key::LaunchBounce, Key::BounceUntilOpened,
    Key::DockTint, Key::DockTintColor, Key::DockTintStrength, Key::DockGap, Key::IconSpacing, Key::DockPosition, Key::MenuBarSolid,
    Key::FullscreenReveal, Key::WindowPreview, Key::WindowDots, Key::ClickCycles, Key::MenuBarFullscreen, Key::UpdateCheck, Key::AutoInstall, Key::MusicControls,
    Key::MenuMaterial,
];

fn id_of(k: Key) -> u32 {
    ALL.iter().position(|&x| x == k).unwrap_or(0) as u32 + 1
}

const KNOB: f32 = 9.0;

/// macOS settings slider: thin track, accent fill up to a white knob.
pub(crate) fn slider(ui: &mut Ui, id: u32, x: f32, y: f32, w: f32, f: f32) {
    if !w.is_finite() || w<=0. || !f.is_finite(){return;}
    let f=f.clamp(0.,1.);
    // the spot spans the track exactly, so the press fraction is the value
    ui.hit(id, x, y - 6.0, w, 2.0 * KNOB + 12.0);
    let cy = y + KNOB;
    ui.fill(x, cy - 2.0, w, 4.0, 2.0, white(0x33));
    let kx = x + w * f;
    ui.fill(x, cy - 2.0, (kx - x).max(4.0), 4.0, 2.0, (ACCENT.0, ACCENT.1, ACCENT.2, 255));
    let kx = if w<2.*KNOB{x+0.5*w}else{kx.clamp(x + KNOB, x + w - KNOB)};
    ui.circle(kx, cy + 1.0, KNOB, (0, 0, 0, 0x40));
    ui.circle(kx, cy, KNOB, white(255));
}

pub(crate) fn button(ui: &mut Ui, id: u32, x: f32, y: f32, w: f32, text: &str, primary: bool) {
    let hov = ui.hit(id, x, y, w, 30.0);
    let fill = match (primary, hov) {
        (true, false) => (ACCENT.0, ACCENT.1, ACCENT.2, 255),
        (true, true) => (0x30, 0x98, 0xFF, 255),
        (false, false) => white(0x1C),
        (false, true) => white(0x2A),
    };
    ui.fill(x, y, w, 30.0, 8.0, fill);
    let tw = ui.text_w(text, 13.0, 500);
    ui.text_mid(x + (w - tw) / 2.0, y + 15.0, text, 13.0, 500, white(0xF2), 0.0);
}

/// A button for a step that cannot be undone, asking to be clicked again.
pub(crate) fn button_red(ui: &mut Ui, id: u32, x: f32, y: f32, w: f32, text: &str) {
    let hov = ui.hit(id, x, y, w, 30.0);
    ui.fill(x, y, w, 30.0, 8.0, if hov { (0xFF, 0x4D, 0x45, 255) } else { (0xE5, 0x3E, 0x36, 255) });
    let tw = ui.text_w(text, 13.0, 500);
    ui.text_mid(x + (w - tw) / 2.0, y + 15.0, text, 13.0, 500, white(0xFF), 0.0);
}

/// Keep the three window actions legible before the first hover.
pub(crate) fn traffic_lights(ui: &mut Ui, cy: f32) {
    const R: f32 = 6.0;
    const STEP: f32 = 20.0;
    let x0 = 2.0 + R;
    // Increase contrast on hover.
    let over: Vec<bool> = (0..3).map(|i| ui.hit(ID_CLOSE + i, x0 + i as f32 * STEP - R - 2.0, cy - R - 3.0, 2.0 * R + 4.0, 2.0 * R + 6.0)).collect();
    let hov = over.iter().any(|&h| h);
    let colors = [(0xFF, 0x5F, 0x57, 255), (0xFE, 0xBC, 0x2E, 255), (0x28, 0xC8, 0x40, 255)];
    let mark = (0x25, 0x12, 0x09, if hov {0xFF}else{0xC8});
    for (i, c) in colors.iter().enumerate() {
        let cx = x0 + i as f32 * STEP;
        ui.circle(cx, cy, R, *c);
        let d = 2.6;
        match i {
            0 => {
                ui.line(cx - d, cy - d, cx + d, cy + d, 1.2, mark);
                ui.line(cx - d, cy + d, cx + d, cy - d, 1.2, mark);
            }
            1 => ui.line(cx - 3.2, cy, cx + 3.2, cy, 1.2, mark),
            _ => {
                ui.line(cx - 3.2, cy, cx + 3.2, cy, 1.2, mark);
                ui.line(cx, cy - 3.2, cx, cy + 3.2, 1.2, mark);
            }
        }
    }
}

// A small vector desktop, rendered only when the settings window redraws.
// The elements follow the current configuration without a screenshot cache.
fn miniature(ui:&mut Ui,x:f32,y:f32,c:&Config,pane:usize){
    let (w,h)=(139.,78.);
    ui.fill(x-4.,y-2.,w+8.,h+8.,13.,(4,8,22,85));
    ui.fill(x-3.,y-3.,w+6.,h+6.,12.,white(62));
    if let Some(path)=crate::gfx::rrect(x,y,w,h,10.){
        ui.gradient(&path,(x,y),(x+w,y+h),&[(0.,(41,77,172,255)),(0.48,(110,203,255,255)),(1.,(243,179,229,255))]);
    }
    for (i,colors) in [
        [(0.,(62,136,249,255)),(0.62,(74,82,219,255)),(1.,(157,101,250,255))],
        [(0.,(22,52,137,255)),(0.6,(65,103,232,255)),(1.,(212,123,219,255))],
        [(0.,(15,31,99,255)),(0.65,(29,70,171,255)),(1.,(129,72,192,255))],
    ].iter().enumerate(){
        let d=i as f32;
        let mut b=tiny_skia::PathBuilder::new();
        b.move_to(x,y+21.+d*15.);
        b.cubic_to(x+43.,y+64.+d*4.,x+74.,y+8.+d*32.,x+w,y+18.+d*17.);
        b.line_to(x+w,y+h-10.);
        b.quad_to(x+w,y+h,x+w-10.,y+h);
        b.line_to(x+10.,y+h);
        b.quad_to(x,y+h,x,y+h-10.);
        b.close();
        if let Some(path)=b.finish(){ui.gradient(&path,(x,y),(x+w,y+h),colors);}
    }
    if c.menu_bar{
        use config::MenuMaterial as Material;
        let (bg, ink) = match c.menu_material {
            Material::Original if pane == 1 => (white(0), white(230)),
            Material::Original => (white(118), (16,35,83,175)),
            Material::Frosted => ((216,233,255,208), (16,35,83,207)),
            Material::Sheer => (white(126), (16,35,83,196)),
            Material::Solid => ((28,34,50,255), white(235)),
        };
        ui.fill(x+4.,y+4.,131.,8.,4.,bg);
        for (dx,len) in [(8.,4.),(16.,16.),(36.,9.),(49.,10.),(115.,3.),(121.,9.)]{
            ui.fill(x+dx,y+7.,len,2.,1.,ink);
        }
        if c.tray_icons{ui.circle(x+104.,y+8.,1.4,ink);}
        if c.ai_usage{ui.circle(x+110.,y+8.,1.4,ink);}
    }
    if c.desktop_widgets{
        for i in 0..2{
            let dx=x+94.+i as f32*20.;
            ui.fill(dx,y+17.,18.,18.,5.,(26,38,99,117));
            ui.outline(dx,y+17.,18.,18.,5.,0.65,white(112));
            if i==0{
                ui.circle(dx+9.,y+26.,6.,white(230));
                ui.line(dx+9.,y+22.,dx+9.,y+26.,1.,(24,38,70,240));
                ui.line(dx+9.,y+26.,dx+12.,y+28.,1.,(24,38,70,240));
            }else{
                ui.circle(dx+9.,y+26.,4.,(255,210,91,255));
                ui.fill(dx+3.,y+26.,10.,4.,2.,white(224));
            }
        }
    }
    if c.stage_manager && c.stage_sidebar{
        for i in 0..2{
            ui.fill(x+5.,y+23.+i as f32*15.,17.,12.,2.5,(14,26,58,201));
            ui.outline(x+5.,y+23.+i as f32*15.,17.,12.,2.5,0.5,white(154));
        }
    }
    if c.auto_hide {ui.fill(x+53.,y+73.,33.,2.,1.,white(182));}
    else{
        let scale=(c.icon_size as f32/38.).sqrt().clamp(0.62,1.34);
        let offset=y+h-2.-(c.dock_gap as f32*0.42)-16.*scale;
        let pitch=10.+2.2*(c.icon_spacing as f32*0.01);
        let width=19.8+6.*pitch;
        let left=x+(w-width*scale)*0.5;
        ui.fill(left,offset,width*scale,16.*scale,7.*scale,white(103));
        ui.outline(left,offset,width*scale,16.*scale,7.*scale,0.8,white(162));
        for (i,(r,g,b)) in [(38,150,255),(255,252,250),(102,87,229),(255,114,104),(76,209,136),(254,182,63),(73,124,240)].into_iter().enumerate(){
            let a=left+(5.+pitch*i as f32)*scale;
            let z=if pane==4 && i==3 {(c.magnify as f32).min(1.8)}else{1.};
            let d=10.*scale*z;
            let (ix,iy)=(a+5.*scale-d*0.5,offset+13.*scale-d);
            ui.fill(ix,iy,d,d,0.3*d,(r,g,b,255));
            ui.outline(ix,iy,d,d,0.3*d,0.6,white(125));
            if i%2==0 {ui.circle(ix+d/2.,iy+d/2.,0.23*d,white(220));}
            else{ui.fill(ix+d*0.2,iy+d*0.3,d*0.6,d*0.2,1.,(23,50,126,154));}
        }
    }
    ui.outline(x,y,w,h,10.,0.8,white(88));
}

fn action(ui:&mut Ui,id:u32,x:f32,y:f32,w:f32,icon:char,title:&str,danger:bool){
    let hot=ui.hit(id,x,y,w,40.);
    ui.fill(x,y,w,40.,14.,white(if hot{36}else{19}));
    ui.outline(x,y,w,40.,14.,0.8,white(25));
    let tint=if danger{(255,146,139,255)}else{(146,197,255,255)};
    ui.glyph(x+21.,y+20.,icon,15.,tint);
    ui.text_mid(x+39.,y+20.,t(title),13.,500,if danger{tint}else{white(241)},w-65.);
    ui.glyph(x+w-17.,y+20.,'\u{E76C}',10.,white(137));
}

impl Content for Settings {
    fn opened(&mut self,hwnd:isize){crate::update::listen(hwnd);}
    fn closing(&mut self){crate::update::listen(0);}
    fn data(&mut self) {
        if let Some(pending)=self.pins.pending.take() {
            match pending.try_recv() {
                Ok(rows)=>self.pins.rows=rows,
                Err(std::sync::mpsc::TryRecvError::Empty)=>self.pins.pending=Some(pending),
                Err(_)=>self.pins.rows.clear(),
            }
        }
    }

    fn fixed_height(&self)->Option<f32>{Some(TITLE_H+14.+PANE_H)}
    // This window has no backdrop blur. Keep desktop text out of the reading surface.
    fn panel_fill(&self)->(u8,u8,u8,u8){(26,28,34,255)}
    fn sync_settings(&mut self,c:&Config){
        if self.cfg.pinned != c.pinned {
            self.pins.undo = None;
            self.pins.opened = false;
            self.pins.pending = None;
            self.pins.rows.clear();
        }
        if !c.menu_bar || c.clock_format!="custom"{self.editing_clock=None;}
        self.cfg=c.clone();
    }
    fn width(&self) -> f32 {
        W
    }

    fn padding(&self) -> (f32, f32) {
        (20.0, 14.0)
    }

    fn drag_area(&self, _x: f32, y: f32) -> bool {
        y < TITLE_H + 11.0
    }

    fn redraw_on_move(&self) -> bool {
        false // rows light up per spot; a slider being dragged redraws through the press
    }

    fn draw(&mut self, ui: &mut Ui) -> f32 {
        let cw = ui.w;
        let top=TITLE_H+14.;
        let bottom=top+PANE_H;
        let due=self.restart_due();
        // A single tinted material for the navigation column.
        if let Some(path)=crate::gfx::rrect(-11.,-5.,SIDE_W+22.,bottom+10.,17.){
            ui.gradient(&path,(-11.,0.),(SIDE_W,bottom),&[
                (0.,(66,97,153,124)),(0.47,(74,86,127,89)),(1.,(74,63,111,62))]);
        }
        ui.outline(-11.,-5.,SIDE_W+22.,bottom+10.,17.,0.85,white(26));
        traffic_lights(ui,TITLE_H/2.+4.);
        miniature(ui,(SIDE_W-139.)/2.,53.,&self.cfg,self.pane);
        let brand="MacDock";
        ui.text_mid((SIDE_W-ui.text_w(brand,18.,650))*0.5,160.,brand,18.,650,white(252),SIDE_W);
        let mut sy=176.;
        let nav_h = 33.;
        for i in NAV {
            let name = PANES[i];
            let current=i==self.pane;
            let hot=ui.hit(ID_PANE+i as u32,0.,sy,SIDE_W,nav_h);
            if current{
                if let Some(path)=crate::gfx::rrect(0.,sy,SIDE_W,nav_h,12.){
                    ui.gradient(&path,(0.,sy),(SIDE_W,sy+nav_h),&[(0.,(36,142,255,244)),(1.,(40,103,234,240))]);
                }
                ui.outline(0.,sy,SIDE_W,nav_h,12.,0.8,white(59));
            }else if hot{ui.fill(0.,sy,SIDE_W,nav_h,12.,white(22));}
            let col=if current{white(255)}else{(185,206,244,255)};
            let cy=sy+nav_h*0.5;
            match i{
                0=>{
                    ui.outline(11.,cy-6.,20.,12.,4.,1.4,col);
                    for j in 0..3{ui.fill(14.+j as f32*5.2,cy-2.,3.6,4.,1.,col);}
                }
                1=>{
                    ui.outline(11.,cy-7.,20.,14.,3.,1.4,col);
                    ui.line(12.,cy-2.,30.,cy-2.,1.2,col);
                    ui.circle(26.,cy-4.5,0.8,col);
                }
                2=>{
                    ui.outline(11.,cy-8.,20.,14.,3.,1.4,col);
                    ui.line(21.,cy+6.,21.,cy+9.,1.4,col);
                    ui.line(16.,cy+9.,26.,cy+9.,1.4,col);
                }
                4=>ui.glyph(21.,cy,'\u{E790}',18.,col),
                5=>ui.glyph(21.,cy,'\u{E71D}',17.,col),
                7=>ui.glyph(21.,cy,'\u{E81E}',17.,col),
                8=>ui.glyph(21.,cy,'\u{E917}',17.,col),
                9=>ui.glyph(21.,cy,'\u{E8DE}',17.,col),
                10=>ui.glyph(21.,cy,'\u{E7C4}',17.,col),
                6=>ui.glyph(21.,cy,'\u{E916}',17.,col),
                _=>ui.glyph(21.,cy,'\u{E713}',18.,col),
            }
            ui.text_mid(42.,cy,t(name),14.,if current{600}else{450},white(if current{255}else{225}),SIDE_W-48.);
            if i==3 && crate::update::available(){ui.circle(SIDE_W-15.,cy,4.,(255,168,86,255));}
            sy+=nav_h+1.;
        }
        if due {
            let msg = t("Restart Dock to apply the marked settings.");
            let mh = ui.wrapped_lines(msg, 11.5, 400, SIDE_W - 8.0).len() as f32 * ui.line_h(11.5, 400);
            ui.text_wrap(4.0, bottom - 40.0 - mh - 8.0, msg, 11.5, 400, white(0xD9), SIDE_W - 8.0);
            button(ui, ID_RESTART, 0.0, bottom - 30.0, SIDE_W, t("Restart Dock"), true);
        }

        // the page
        let x=SIDE_W+COL_GAP;
        let pw=cw-x;
        let captions=["Dock behavior, apps and motion","Status items and system controls","Window groups, widgets and weather","Language, search and shortcuts",
            "Hold Ctrl and scroll over the Dock to resize the icons.", "Choose apps and window previews", "Tune animation and auto-hide timing", "Glass, colour and transparency", "Time, language and status items",
            "Drag files, protect pins and choose Dock items", "Previews, shortcuts and administrator windows"];
        if self.pane==3 && !self.updates {
            let label=if crate::update::available(){"Update available"}else{"Check for updates"};
            let width=(ui.text_w(t(label),13.,500)+72.).clamp(166.,pw*0.49);
            action(ui,ID_CHECK,x+pw-width,10.,width,'\u{E895}',label,false);
            let vx=x+5.+ui.text_w(t(PANES[self.pane]),23.,700)+13.;
            ui.text_mid(vx,21.,crate::update::VERSION,12.5,600,(179,197,227,220),x+pw-width-vx-8.);
        }
        ui.text_mid(x+5.,19.,t(PANES[self.pane]),23.,700,white(250),pw);
        ui.text_mid(x+6.,47.,t(captions[self.pane]),12.5,400,(203,215,237,195),pw);
        if self.pane==3 && self.updates {
            self.draw_update(ui,x,pw);return bottom;
        }
        if self.pane == 5 && self.pins.opened {
            self.draw_pins(ui,x,pw);
            return bottom;
        }
        let mut y=76.;
        for (title, mut rows) in pane_groups(self.pane, &self.cfg) {
            if rows.iter().any(|row|matches!(row,Row::Switch(Key::ClaudeOAuth,_))) && self.cfg.claude_usage_oauth && !self.claude_login{
                rows.push(Row::Note("no Claude Code login"));
            }
            y = self.group(ui, x, y, pw, title, &rows) + 12.;
            if matches!(rows.first(),Some(Row::Switch(Key::Widgets,_))) && self.cfg.desktop_widgets && self.started[1] {
                action(ui,ID_WIDGETS,x,y-10.,pw,'\u{E70F}',"Edit Widgets…",false);
                y+=48.;
            }
        }
        let bw=(pw-12.)/2.;
        match self.pane{
            8 if self.cfg.menu_bar=>{
                let raw=self.editing_clock.as_deref().unwrap_or(&self.cfg.clock_pattern);
                let pattern=config::clock_pattern(raw);
                let is_valid=pattern.is_some()||self.cfg.clock_format!="custom";
                let text=if is_valid{
                    crate::menubar::clock::now(&self.cfg.clock_format,pattern.as_deref().unwrap_or(""))
                }else{t("Enter a time format").to_owned()};
                ui.text(x+6.,y,t("Preview"),12.5,600,(207,220,242,211),pw);
                y+=22.;
                if let Some(path)=crate::gfx::rrect(x,y,pw,56.,14.) {
                    ui.gradient(&path,(x,y),(x+pw,y+45.),&[(0.,(68,107,183,108)),(1.,(75,63,120,103))]);
                }
                ui.outline(x,y,pw,56.,14.,0.8,white(31));
                ui.glyph(x+26.,y+28.,'\u{E917}',20.,(160,201,255,255));
                let mut size=19.;
                while size>12. && ui.text_w(&text,size,540)>pw-69. { size-=1.; }
                ui.text_mid(x+50.,y+28.,&text,size,540,if is_valid{white(252)}else{(252,173,150,255)},pw-66.);
                y+=62.;
            }
            5 => {
                action(ui,ID_IMPORT,x,y,bw,'\u{E8B7}',"Import taskbar pins…",false);
                action(ui,ID_ADD_EXE,x+bw+12.,y,bw,'\u{E710}',"Add portable app…",false);
                y+=50.;
                if self.pins.undo.is_some() {
                    button(ui,ID_UNDO_PINS,x+pw-130.,y,130.,t("Undo import"),false);
                }
                ui.text_mid(x+5.,y+15.,t(self.pins.status),12.5,500,white(198),pw-150.);
                y+=36.;
                ui.text_wrap(x+5.,y,t("Drag one app onto another in My Apps to create a folder. Right-click a folder to rename it."),12.5,400,white(171),pw-10.);
                y+=44.;
            }
            2=>{
                ui.text(x+6.,y,t("Quick actions"),12.5,600,(207,220,242,211),pw);
                y+=22.;
                action(ui,ID_OVERVIEW,x,y,bw,'\u{E7C4}',"Mission Control",false);
                action(ui,ID_NOTICES,x+bw+12.,y,bw,'\u{EA8F}',"Notification Center",false);
                y+=48.;
            }
            3=>{
                if !due{action(ui,ID_RESTART,x,y,bw,'\u{E72C}',"Restart Dock",false);}
                let bx=if due{x}else{x+bw+12.};
                if self.confirm_reset{
                    button_red(ui,ID_RESET_ALL,bx,y+5.,bw,t("Click again to reset"));
                }else{
                    action(ui,ID_RESET_ALL,bx,y,bw,'\u{E777}',"Reset to Defaults",true);
                }
                y+=48.;
            }
            _=>{}
        }
        debug_assert!(y<=bottom,"Settings page {} exceeds its layout: {y}",self.pane);
        bottom
    }

    fn press(&mut self, id: u32, fx: f32) {
        self.slide(id, fx, false);
    }

    fn drag(&mut self, id: u32, fx: f32) {
        self.slide(id, fx, false);
    }

    fn release(&mut self, id: u32, fx: f32) {
        self.slide(id, fx, true);
    }

    fn click_at(&mut self, id: u32, fx: f32, owner: HWND, anchor: (i32, i32)) -> Cmd {
        let (key, options): (Key, Vec<&str>) = match id {
            ID_ADD_EXE => {
                if let Some(saved)=crate::launchpad::add_portable(owner) {
                    self.pins.status=if saved {"Added to My Apps"} else {"Could not save shortcut"};
                }
                return Cmd::None;
            }
            ID_IMPORT => {
                self.pins.opened = true;
                self.pins.confirm = false;
                self.pins.page = 0;
                self.pins.rows.clear();
                self.pins.pending=Some(crate::pins::start(owner,self.cfg.pinned.clone()));
                return Cmd::None;
            }
            _ if id == ID_CHOICE + 10 * CHOICES.iter().position(|&k| k == Key::MenuLogo).unwrap() as u32 + 2 => {
                if crate::menubar::choose_logo(owner) { self.set(Key::MenuLogo, 2., true); }
                return Cmd::None;
            }
            ID_LANGUAGE => (Key::Language, LANGUAGES.iter().map(|&(_, name)| t(name)).collect()),
            ID_CLOCK_FORMAT => { self.editing_clock=None; (Key::ClockFormat,CLOCK_NAMES.iter().copied().map(t).collect()) },
            ID_DOCK_POS => (Key::DockPosition, POS_NAMES.iter().copied().map(t).collect()),
            ID_FONT => (Key::InterfaceFont, (0..crate::gfx::interface_fonts().len()).map(font_name).collect()),
            _ if id == ID_CHOICE + 10 * CHOICES.iter().position(|&k| k == Key::DockTintColor).unwrap() as u32 + TINT_CUSTOM as u32 => {
                if let Some(rgb) = pick_colour(owner, config::tint_rgb(&self.cfg.dock_tint_color).unwrap_or((10, 132, 255))) {
                    self.set(Key::DockTintColor, CUSTOM_RGB + ((rgb.0 as u32) << 16 | (rgb.1 as u32) << 8 | rgb.2 as u32) as f64, true);
                }
                return Cmd::None;
            }
            _ => return self.click(id, fx),
        };
        let selected = self.value(key) as usize;
        unsafe {
            let Ok(menu) = CreatePopupMenu() else { return Cmd::None };
            for (index, name) in options.iter().enumerate() {
                let label = crate::shell::wide(name);
                let flags = if index == selected { MF_STRING | MF_CHECKED } else { MF_STRING };
                if AppendMenuW(menu, flags, index + 1, PCWSTR(label.as_ptr())).is_err() {
                    let _ = DestroyMenu(menu);
                    return Cmd::None;
                }
            }
            let mut flags = TPM_RETURNCMD | TPM_NONOTIFY;
            let mut y = anchor.1;
            if id == ID_FONT {
                let dpi = GetDpiForWindow(owner).max(96);
                let monitor = MonitorFromPoint(POINT { x: anchor.0, y }, MONITOR_DEFAULTTONEAREST);
                let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
                let height = if GetMonitorInfoW(monitor, &mut mi).as_bool() {
                    let (edge, height, upwards) = font_menu_layout(y, mi.rcWork.top, mi.rcWork.bottom, dpi);
                    y = edge;
                    if upwards { flags |= TPM_BOTTOMALIGN; }
                    height
                } else {
                    280 * dpi / 96
                };
                let info = MENUINFO { cbSize: std::mem::size_of::<MENUINFO>() as u32, fMask: MIM_MAXHEIGHT, cyMax: height, ..Default::default() };
                if SetMenuInfo(menu, &info).is_err() {
                    let _ = DestroyMenu(menu);
                    return Cmd::None;
                }
            }
            let choice = TrackPopupMenu(menu, flags, anchor.0, y, 0, owner, None).0;
            let _ = DestroyMenu(menu);
            if choice > 0 {
                self.set(key, (choice - 1) as f64, true);
            }
        }
        Cmd::None
    }

    fn key(&mut self,vk:u32)->Cmd{
        if vk==0x2e && self.clock_selected {
            if let Some(pattern)=self.editing_clock.as_mut(){pattern.clear();self.clock_selected=false;}
        }
        Cmd::None
    }
    fn char(&mut self,c:char)->Cmd{
        if let Some(pattern)=self.editing_clock.as_mut(){
            match c {
                '\r'=>self.save_clock(),
                '\u{1}'=>self.clock_selected=true,
                '\u{8}'=>{
                    if self.clock_selected{pattern.clear();self.clock_selected=false;}else{pattern.pop();}
                }
                c if !c.is_control() && !matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')=>{
                    if self.clock_selected{pattern.clear();self.clock_selected=false;}
                    if pattern.chars().count()<36{pattern.push(c);}
                }
                _=>{}
            }
        }
        Cmd::None
    }
    fn escape(&mut self)->Cmd{
        if self.editing_clock.take().is_some(){Cmd::None}else{Cmd::Close}
    }
    fn click(&mut self, id: u32, _fx: f32) -> Cmd {
        if id==ID_PATTERN||id==ID_PATTERN_SAVE {
            if self.pane==8 && self.cfg.menu_bar && self.cfg.clock_format=="custom" {
                if id==ID_PATTERN_SAVE && self.editing_clock.is_some(){self.save_clock();}
                else if self.editing_clock.is_none(){
                    self.editing_clock=Some(self.cfg.clock_pattern.clone());
                    self.clock_selected=true;
                }else{self.clock_selected=false;}
            }
            return Cmd::None;
        }
        if (ID_PANE..ID_PANE+PANES.len() as u32).contains(&id) {self.editing_clock=None;}

        // a second click on Reset to Defaults confirms it; anything else in between cancels
        let confirming = std::mem::take(&mut self.confirm_reset);
        match id {
            ID_CANCEL_PINS => {self.pins.opened=false; self.pins.pending=None; self.pins.rows.clear();}
            ID_ALL_PINS => {
                let select=self.pins.rows.iter().any(|p|!p.selected);
                for p in &mut self.pins.rows { p.selected=select; }
                self.pins.confirm=false;
            }
            ID_ADD_PINS => self.import(false),
            ID_REPLACE_PINS => self.import(true),
            ID_PREV_PINS => self.pins.page=self.pins.page.saturating_sub(1),
            ID_NEXT_PINS => self.pins.page=(self.pins.page+1).min(self.pins.rows.len().saturating_sub(1)/PIN_PAGE),
            ID_UNDO_PINS => if let Some(original)=self.pins.undo.take() {
                self.cfg.pinned.clone_from(&original);
                push(Ev::Settings(Change::Pins(original)));
                self.pins.status="Import undone";
            },
            _ if (ID_PIN..ID_PIN+PIN_PAGE as u32).contains(&id) => {
                let i=self.pins.page*PIN_PAGE+(id-ID_PIN) as usize;
                if let Some(p)=self.pins.rows.get_mut(i){ p.selected = !p.selected; }
                self.pins.confirm=false;
            }
            ID_RESET_ALL if !confirming => self.confirm_reset = true,
            ID_RESET_ALL => {
                self.editing_clock=None;
                self.cfg.clock_pattern=config::CLOCK_DEFAULT.into();
                for (k, v) in defaults_differing(&self.cfg) {
                    apply(&mut self.cfg, k, v);
                }
                crate::i18n::set(&self.cfg.language);
                push(Ev::Settings(Change::ResetAll));
            }
            ID_CLOSE => return Cmd::Close,
            ID_MIN => return Cmd::Minimize,
            ID_ZOOM => return Cmd::Zoom,
            ID_CHECK => {
                self.updates=true;
                if !crate::update::available(){crate::update::check(true);}
            }
            ID_UPDATE_RETRY=>crate::update::check(true),
            ID_UPDATE_BACK=>self.updates=false,
            ID_UPDATE_DOWNLOAD=>crate::update::download(),
            ID_UPDATE_CANCEL=>crate::update::cancel(),
            ID_UPDATE_INSTALL=>crate::update::install(),
            ID_RESTART => push(Ev::Settings(Change::Restart)),
            _ if (ID_PANE..ID_PANE + PANES.len() as u32).contains(&id) => self.pane = (id - ID_PANE) as usize,
            ID_OVERVIEW => crate::overview::open(),
            ID_NOTICES => push(Ev::Notices),
            ID_WIDGETS if self.cfg.desktop_widgets && self.started[1] => push(Ev::Settings(Change::EditWidgets(usize::MAX))),
            _ if (ID_CHOICE..ID_CHOICE + 10 * CHOICES.len() as u32).contains(&id) => {
                let offset = id - ID_CHOICE;
                self.set(CHOICES[(offset / 10) as usize], (offset % 10) as f64, true)
            }
            _ => {
                if let Some(k) = Self::key_of(id).filter(|&k| Self::range(k).is_none()) {
                    let v = if self.value(k) >= 0.5 { 0.0 } else { 1.0 };
                    self.set(k, v, true);
                }
            }
        }
        Cmd::None
    }
}

/// The Windows colour picker, opened on `start`; the picked colour, or None when cancelled.
fn pick_colour(owner: HWND, start: (u8, u8, u8)) -> Option<(u8, u8, u8)> {
    use windows::Win32::Foundation::COLORREF;
    use windows::Win32::UI::Controls::Dialogs::{ChooseColorW, CHOOSECOLORW, CC_ANYCOLOR, CC_FULLOPEN, CC_RGBINIT};
    thread_local! {
        // the picker's 16 custom colour slots, kept while MacDock runs
        static SLOTS: std::cell::RefCell<[COLORREF; 16]> = const { std::cell::RefCell::new([COLORREF(0xFFFFFF); 16]) };
    }
    let bgr = |(r, g, b): (u8, u8, u8)| COLORREF(r as u32 | (g as u32) << 8 | (b as u32) << 16);
    SLOTS.with(|slots| {
        let mut slots = slots.borrow_mut();
        let mut cc = CHOOSECOLORW {
            lStructSize: std::mem::size_of::<CHOOSECOLORW>() as u32,
            hwndOwner: owner,
            rgbResult: bgr(start),
            lpCustColors: slots.as_mut_ptr(),
            Flags: CC_RGBINIT | CC_FULLOPEN | CC_ANYCOLOR,
            ..Default::default()
        };
        unsafe { ChooseColorW(&mut cc) }.as_bool().then(|| {
            let c = cc.rgbResult.0;
            ((c & 0xFF) as u8, (c >> 8 & 0xFF) as u8, (c >> 16 & 0xFF) as u8)
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tint_colour_from_the_picker() {
        let mut c = Config::default();
        assert!(apply(&mut c, Key::DockTintColor, CUSTOM_RGB + 0x12AB34 as f64));
        assert_eq!((c.dock_tint.as_str(), c.dock_tint_color.as_str()), ("color", "#12AB34"));
        assert_eq!(value_of(&c, Key::DockTintColor), TINT_CUSTOM as f64);
        assert!(!apply(&mut c, Key::DockTintColor, TINT_CUSTOM as f64), "Custom… alone changes nothing");
        assert!(apply(&mut c, Key::DockTintColor, 1.0));
        assert_eq!(c.dock_tint_color, "purple");
    }

    #[test]
    fn automatic_install_is_explicit_and_manual_checks_remain_available() {
        let mut c=Config::default();
        assert!(apply(&mut c, Key::UpdateCheck,1.));
        assert!(c.update_check && !c.auto_install);
        assert!(apply(&mut c,Key::AutoInstall,1.));
        assert!(c.update_check && c.auto_install);
        assert!(apply(&mut c,Key::UpdateCheck,0.));
        assert!(!c.update_check && !c.auto_install);
        assert!(apply(&mut c,Key::AutoInstall,1.));
        assert!(c.update_check && c.auto_install);
        assert!(apply(&mut c,Key::AutoInstall,0.));
        assert!(c.update_check && !c.auto_install);
        assert_ne!(id_of(Key::UpdateCheck),id_of(Key::AutoInstall));
    }

    #[test]
    fn switches_toggle_and_sliders_clamp() {
        let mut c = Config::default();
        assert!(apply(&mut c, Key::SecondaryDocks, 0.0));
        assert!(!c.secondary_docks);
        assert!(apply(&mut c, Key::SecondaryDocks, 1.0));
        assert!(c.secondary_docks);
        assert!(apply(&mut c, Key::AutoHide, 1.0));
        assert!(c.auto_hide);
        assert!(!apply(&mut c, Key::AutoHide, 1.0));
        apply(&mut c, Key::GenieMs, 99999.0);
        assert_eq!(c.genie_ms, config::GENIE_MS.1);
        apply(&mut c, Key::IconSize, 47.6);
        assert_eq!(c.icon_size, 48.0);
        assert!(apply(&mut c, Key::Language, 2.0));
        assert_eq!(c.language, "id");
        assert!(apply(&mut c, Key::Language, 3.0));
        assert_eq!(c.language, "zh-CN");
        c.reduce_motion = true;
        reset_animations(&mut c);
        assert!(!c.reduce_motion);
        assert_eq!(c.genie_ms, 500.0);
    }

    #[test]
    fn font_menu_fits_the_work_area() {
        assert_eq!(font_menu_layout(100, 0, 900, 96), (100, 280, false));
        assert_eq!(font_menu_layout(830, 0, 900, 96), (804, 280, true));
        assert_eq!(font_menu_layout(-90, -400, 0, 144), (-129, 259, true));
        assert_eq!(font_menu_layout(140, 0, 300, 96), (140, 152, false));
    }

    #[test]
    fn reset_all_brings_every_setting_back() {
        let mut c = Config::default();
        assert!(defaults_differing(&c).is_empty());
        c.pinned = vec!["x.exe".into()];
        apply(&mut c, Key::IconSize, 80.0);
        apply(&mut c, Key::WindowFan, 0.0);
        apply(&mut c, Key::Language, 2.0);
        apply(&mut c, Key::ReduceMotion, 1.0);
        let diff = defaults_differing(&c);
        assert_eq!(diff.len(), 4);
        assert!(diff.iter().any(|(k,_)|*k==Key::IconSize));
        for (k, v) in diff {
            apply(&mut c, k, v);
        }
        assert!(defaults_differing(&c).is_empty());
        assert_eq!(c.pinned, vec!["x.exe".to_string()]); // not a setting of this window
    }

    #[test]
    fn custom_clock_edits_apply_only_when_confirmed(){
        let mut c=Config::default();
        c.menu_bar=true;
        c.clock_format="custom".into();
        let mut s=Settings::new(&c);
        s.click(ID_PANE+8,0.);
        s.click(ID_PATTERN,0.);
        s.char('a');
        assert_eq!(s.editing_clock.as_deref(),Some("a"));
        assert!(matches!(s.escape(),Cmd::None));
        assert_eq!(s.cfg.clock_pattern,config::CLOCK_DEFAULT);
        s.click(ID_PATTERN_SAVE,0.);
        s.char('\u{8}');
        s.char('\r');
        assert!(s.editing_clock.is_some());
        for ch in "HH时mm分".chars(){s.char(ch);}
        s.char('\r');
        assert!(s.editing_clock.is_none());
        assert_eq!(s.cfg.clock_pattern,"HH时mm分");
        let last=crate::EVENTS.with(|q|q.borrow_mut().pop());
        assert!(matches!(last,Some(Ev::Settings(Change::ClockPattern(p))) if p=="HH时mm分"));
        assert!(matches!(s.escape(),Cmd::Close));
    }
    #[test]
    fn dock_gap_rounds_and_clamps() {
        let mut c = Config::default();
        assert_eq!(c.dock_gap, 5.0, "use the calibrated bottom inset");
        assert!(apply(&mut c, Key::DockGap, 0.4));
        assert_eq!(c.dock_gap, 0.0);
        assert!(apply(&mut c, Key::DockGap, 99.0));
        assert_eq!(c.dock_gap, config::DOCK_GAP.1);
    }

    #[test]
    fn reset_clears_elevation_before_enabling_switching() {
        let mut c = Config::default();
        apply(&mut c, Key::Switcher, 0.);
        apply(&mut c, Key::SwitcherElevated, 1.);
        let changes = defaults_differing(&c);
        assert_eq!(changes.first(), Some(&(Key::SwitcherElevated, 0.0)));
        for (key, value) in changes {
            apply(&mut c, key, value);
            assert!(!c.switcher_elevated);
        }
        assert!(c.app_switcher);
    }

    #[test]
    fn all_pages_route_every_switch(){
        let mut c=Config::default();
        c.stage_manager=true; c.menu_bar=true; c.ai_usage=true; c.app_switcher=true;
        let mut seen=Vec::new();
        for (page,count) in [9,9,5,5,2,4,6,1,4,10,7].into_iter().enumerate(){
            let before=seen.len();
            for (_,rows) in pane_groups(page,&c){
                for row in rows{
                    if let Row::Switch(k,_)=row{
                        assert!(!seen.contains(&k),"{k:?}");
                        assert_eq!(Settings::key_of(id_of(k)),Some(k));
                        let mut copy=c.clone();
                        let next=1.-value_of(&copy,k);
                        assert!(apply(&mut copy,k,next),"{k:?}");
                        assert_eq!(value_of(&copy,k),next);
                        assert_eq!(restart_state(&copy)!=restart_state(&c),needs_restart(k));
                        seen.push(k);
                    }
                }
            }
            assert_eq!(seen.len()-before,count);
        }
        assert_eq!(seen.len(),62);
        assert!(seen.contains(&Key::UpdateCheck) && seen.contains(&Key::AutoInstall));
        assert!(seen.contains(&Key::DragDownloads) && seen.contains(&Key::FolderPins));
        assert!(seen.contains(&Key::MusicControls) && seen.contains(&Key::QuickActions));
        for key in [Key::Stage,Key::MenuBar,Key::AiUsage,Key::Switcher]{
            apply(&mut c,key,0.);
        }
        for page in 0..PANES.len(){
            for (_,rows) in pane_groups(page,&c){
                assert!(!rows.iter().any(|r|matches!(r,Row::Switch(Key::StageSidebar|Key::StageIconsOnly|Key::BatteryPct|Key::AiUsage|Key::ClaudeOAuth|Key::TrayIcons|Key::MenuBarFullscreen|Key::AltBacktick|Key::PerWindow|Key::ThisScreen|Key::SwitcherElevated,_))));
            }
        }
    }
    #[test]
    fn pin_bulk_selection_crosses_pages_and_invalidates_confirmation() {
        let mut page=Settings::new(&Config::default());
        page.pins.rows=(0..12).map(|i|crate::pins::Pin{
            name:format!("App {i}"),spec:format!("app{i}.exe"),selected:true,icon:None,existing:false
        }).collect();
        page.click(ID_REPLACE_PINS,0.);
        assert!(page.pins.confirm);
        page.click(ID_ALL_PINS,0.);
        assert!(!page.pins.confirm && page.pins.rows.iter().all(|p| !p.selected));
        page.click(ID_NEXT_PINS,0.);
        page.click(ID_PIN+2,0.);
        assert!(page.pins.rows[PIN_PAGE+2].selected);
        assert_eq!(page.pins.rows.iter().filter(|p|p.selected).count(),1);
        page.click(ID_ALL_PINS,0.);
        assert!(page.pins.rows.iter().all(|p|p.selected));
    }
    #[test]
    fn menu_material_choices_apply_live_and_reset_independently() {
        let mut page = Settings::new(&Config::default());
        let group = CHOICES.iter().position(|k| *k == Key::MenuMaterial).unwrap() as u32;
        let present = |c: &Config| pane_groups(1, c).iter().any(|(_, rows)| {
            rows.iter().any(|r| matches!(r, Row::Choice(Key::MenuMaterial, _, _)))
        });
        assert!(!needs_restart(Key::MenuMaterial));
        page.cfg.menu_bar_solid = true;
        for auto in [false, true] {
            page.cfg.menu_auto_hide = auto;
            for i in [1, 2, 3, 0] {
                assert!(present(&page.cfg));
                page.click(ID_CHOICE + 10 * group + i, 0.);
                assert_eq!(page.cfg.menu_material, config::MenuMaterial::OPTIONS[i as usize]);
                assert_eq!(page.value(Key::MenuMaterial), i as f64);
                assert!(page.cfg.menu_bar_solid);
                assert_eq!(page.cfg.dock_material, "glass");
                let event = crate::EVENTS.with(|q| q.borrow_mut().pop());
                assert!(matches!(event, Some(Ev::Settings(Change::Set(Key::MenuMaterial, v, true))) if v == i as f64));
            }
        }
        page.cfg.menu_bar = false;
        assert!(!present(&page.cfg));
        assert!(apply(&mut page.cfg, Key::MenuMaterial, 2.));
        assert!(defaults_differing(&page.cfg).contains(&(Key::MenuMaterial, 0.)));
        for v in [-1., 0.5, 4., f64::NAN] {
            assert!(!apply(&mut page.cfg, Key::MenuMaterial, v));
            assert_eq!(page.cfg.menu_material, config::MenuMaterial::Sheer);
        }
    }

    #[test]
    #[ignore = "synthetic menu settings and hit targets"]
    fn menu_material_settings_preview() {
        let _apt = crate::fly_wifi::mta();
        for lang in ["zh-CN", "en", "id"] {
            crate::i18n::set(lang);
            let mut s = Settings::new(&Config::default());
            s.cfg.menu_bar = true;
            s.cfg.menu_material = config::MenuMaterial::Frosted;
            s.cfg.tray_favorites = true;
            s.pane = 1;
            let first = ID_CHOICE + 10 * CHOICES.iter().position(|k| *k == Key::MenuMaterial).unwrap() as u32;
            for auto in [false, true] {
                s.cfg.menu_auto_hide = auto;
                for scale in [1., 1.25, 2.] {
                    let (pm, spots) = crate::flyout::control_preview(&mut s, scale);
                    for j in 0..4 {
                        assert_eq!(spots.iter().filter(|p| p.id == first + j && p.w >= 24.).count(), 1);
                    }
                    for (i, a) in spots.iter().enumerate() {
                        assert!(a.y+a.h <= TITLE_H+14.+PANE_H && a.x+a.w<=W, "offscreen id {}",a.id);
                        for b in &spots[i + 1..] {
                            assert!(a.x+a.w<=b.x+0.01 || b.x+b.w<=a.x+0.01 || a.y+a.h<=b.y+0.01 || b.y+b.h<=a.y+0.01,
                                "overlapping controls {} and {}",a.id,b.id);
                        }
                    }
                    if scale == 1.25 {
                        let path = format!("{}/target/menu-settings-{lang}-{auto}.png",env!("CARGO_MANIFEST_DIR"));
                        assert!(crate::gfx::save_png(&path, pm.width(), pm.height(), pm.data()));
                    }
                }
            }
        }
        crate::i18n::set("en");
    }

    #[test]
    fn hover_choices_keep_their_existing_storage_keys() {
        let c = Config::default();
        let mut page = Settings::new(&c);
        let group = CHOICES.iter().position(|k| *k == Key::WindowPreview).unwrap() as u32;
        for (idx, want) in [(1,"framed"), (2,"picker"), (0,"fan")] {
            page.click(ID_CHOICE + 10 * group + idx, 0.);
            assert_eq!(page.cfg.window_preview, want);
            assert_eq!(page.value(Key::WindowPreview), idx as f64);
        }
    }
    #[test]
    fn pin_import_needs_confirmation_and_can_be_undone() {
        let c=Config::default();
        let mut page=Settings::new(&c);
        page.pins.rows=vec![crate::pins::Pin{name:"Test".into(),spec:"test.exe".into(),selected:true,icon:None,existing:false}];
        page.click(ID_REPLACE_PINS,0.);
        assert_eq!(page.cfg.pinned,c.pinned);
        page.click(ID_REPLACE_PINS,0.);
        assert_eq!(page.cfg.pinned,["test.exe",config::APPS_ITEM]);
        page.click(ID_UNDO_PINS,0.);
        assert_eq!(page.cfg.pinned,c.pinned);
    }
    #[test]
    fn precipitation_menu_matches_settings() {
        let mut c = Config::default();
        for n in [1,2,3,0] {
            assert!(apply(&mut c,Key::Snow,n as f64));
            assert_eq!(c.precipitation,EFFECTS[n]);
            assert_eq!(c.snow,n!=3);
        }
        for p in 0..PANES.len() {
            for (_,rows) in pane_groups(p,&c) {
                for row in rows {
                    if let Row::Slider(key, _, lo, hi) = row {
                        assert_eq!(Settings::range(key), Some((lo, hi)), "{key:?}");
                    }
                    if let Row::Choice(Key::Snow, _, opts) = row {
                        assert_eq!(opts, EFFECT_NAMES);
                    }
                }
            }
        }
    }

    #[test]
    fn every_key_has_an_id() {
        for (i, k) in ALL.iter().enumerate() {
            assert_eq!(id_of(*k), i as u32 + 1);
            assert_eq!(Settings::key_of(i as u32 + 1), Some(*k));
        }
        assert!(ALL.len() < ID_RESTART as usize);
    }

    /// Render the window to target/settings.png and settings_id.png (cargo test snapshot -- --ignored).
    #[test]
    #[ignore]
    fn rendered_controls_dispatch() {
        let mut c=Config::default();
        c.stage_manager=true; c.menu_bar=true; c.ai_usage=true; c.app_switcher=true; c.desktop_widgets=true;
        let mut s=Settings::new(&c);
        for page in 0..PANES.len(){
            s.click(ID_PANE+page as u32,0.);
            assert_eq!(s.pane,page);
            let (_,spots)=crate::flyout::pointer_preview(&mut s,1.25,None,None);
            for (i,a) in spots.iter().enumerate(){
                for b in &spots[i+1..]{
                    assert!(a.x+a.w<=b.x+0.01 || b.x+b.w<=a.x+0.01 || a.y+a.h<=b.y+0.01 || b.y+b.h<=a.y+0.01,
                        "overlapping controls {} and {}",a.id,b.id);
                }
            }
            let hit=|id|assert_eq!(spots.iter().filter(|p|p.id==id && p.w>0. && p.h>0. && p.y+p.h<TITLE_H+14.+PANE_H).count(),1,"page {page} id {id}");
            for (_,rows) in pane_groups(s.pane,&c){
                for row in rows{
                    if let Row::Switch(k,_)=row{
                        hit(id_of(k));
                        for want in [1.-value_of(&c,k),value_of(&c,k)]{
                            s.click(id_of(k),0.);
                            assert_eq!(s.value(k),want);
                            let event=crate::EVENTS.with(|q|q.borrow_mut().pop());
                            assert!(matches!(event,Some(Ev::Settings(Change::Set(key,n,true))) if key==k && n==want));
                        }
                    }
                }
            }
            if page==2{
                for id in [ID_WIDGETS,ID_OVERVIEW,ID_NOTICES,ID_CHOICE,ID_CHOICE+1,ID_CHOICE+2,ID_CHOICE+3]{hit(id);}
            }
            if page==3{
                for id in [ID_CHECK,ID_RESTART,ID_RESET_ALL,ID_LANGUAGE]{hit(id);}
            }
        }
    }
    #[test]
    #[ignore = "offscreen layout and hit targets for expanded settings"]
    fn expanded_settings(){
        for lang in ["zh-CN","en","id"]{
            crate::i18n::set(lang);
            let mut c=Config::default();
            c.stage_manager=true;c.desktop_widgets=true;
            c.menu_bar=true;c.menu_auto_hide=true;c.dock_tint="color".into();
            c.clock_format="custom".into();c.clock_pattern="yyyy年MM月dd日 ddd HH:mm:ss".into();
            c.ai_usage=true;c.claude_usage_oauth=true;c.app_switcher=true;
            let mut s=Settings::new(&c);
            s.claude_login=false;
            for page in 0..PANES.len() as u32{
                s.click(ID_PANE+page,0.);
                if page==8{s.click(ID_PATTERN,0.);}
                for scale in [1.,1.25,1.5,1.75,2.]{
                    let (_,spots)=crate::flyout::pointer_preview(&mut s,scale,None,None);
                    for (i,a) in spots.iter().enumerate(){
                        assert!(a.y+a.h<=TITLE_H+14.+PANE_H && a.x+a.w<=W+0.1,"{} on {page} offscreen",a.id);
                        for b in &spots[i+1..]{
                            assert!(a.x+a.w<=b.x+0.01 || b.x+b.w<=a.x+0.01 || a.y+a.h<=b.y+0.01 || b.y+b.h<=a.y+0.01,
                                "overlapping controls {} and {}",a.id,b.id);
                        }
                    }
                    if page==0{
                        for key in [Key::MusicControls,Key::QuickActions,Key::WindowDots] {
                            let a=spots.iter().find(|a| a.id==id_of(key)).unwrap();
                            assert!(a.h>0. && a.y+a.h <= TITLE_H+14.+PANE_H-4.);
                        }
                    }
                    if page==8{
                        for id in [ID_CLOCK_FORMAT,ID_PATTERN,ID_PATTERN_SAVE]{assert!(spots.iter().any(|a|a.id==id));}
                    }
                }
            }
        }
        crate::i18n::set("en");
    }

    #[test]
    #[ignore]
    fn snapshot() {
        use windows::Win32::System::Com::*;
        let com=unsafe{CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok()};
        for (lang, file) in [("en", "settings"), ("id", "settings_id"), ("zh-CN", "settings_zh_cn")] {
            crate::i18n::set(lang);
            let mut s = Settings::new(&Config::default());
            s.cfg.menu_bar=true; s.cfg.ai_usage=true; s.cfg.stage_manager=true; s.cfg.stage_sidebar=true;
            s.cfg.language = lang.into();
            let (w, h, px) = crate::flyout::snapshot(&mut s, 1.25);
            let path = format!(r"{}\target\{file}.png", env!("CARGO_MANIFEST_DIR"));
            assert!(crate::gfx::save_png(&path, w, h, &px));
            for pane in 1..PANES.len() {
                s.pane = pane;
                let (w,h,px) = crate::flyout::snapshot(&mut s,1.25);
                assert!(crate::gfx::save_png(&format!("{path}.{pane}.png"),w,h,&px));
            }
            if lang=="zh-CN" || lang=="en" {
                s.pane=8;
                s.cfg.clock_format="custom".into();
                let (w,h,px)=crate::flyout::snapshot(&mut s,1.25);
                assert!(crate::gfx::save_png(&format!("{path}.clock.png"),w,h,&px));
                s.pane=5;
                s.pins.opened=true;
                s.pins.rows=crate::apps::tests::demo_items(lang=="zh-CN").into_iter().enumerate().map(|(i,(name,spec))|{
                    let icon=crate::shell::icon(&spec,64).map(|p|crate::tile::native(p,64)).or_else(||crate::gfx::monogram(&name,64));
                    crate::pins::Pin {name,spec,icon,selected:i!=2 && i!=5,existing:i==0}
                }).collect();
                let (w,h,px)=crate::flyout::snapshot(&mut s,1.25);
                assert!(crate::gfx::save_png(&format!("{path}.pins.png"),w,h,&px));
                s.pins.opened=false;
            }
            s.pane=3;
            s.updates=true;
            let (w,h,px)=crate::flyout::snapshot(&mut s,1.25);
            assert!(crate::gfx::save_png(&format!("{path}.update.png"),w,h,&px));
            s.click(ID_UPDATE_BACK,0.);
            assert!(!s.updates);
            s.pane = 0;
            if crate::gfx::interface_fonts().len() > 1 {
                assert!(apply(&mut s.cfg, Key::InterfaceFont, 1.0));
                crate::gfx::set_interface_font(&s.cfg.interface_font);
                assert_eq!(crate::gfx::ui_face(), s.cfg.interface_font);
                let (_, _, alternate) = crate::flyout::snapshot(&mut s, 1.25);
                assert_ne!(alternate.as_slice(), px.as_slice(), "font selection should repaint Settings");
                crate::gfx::set_interface_font("auto");
            }
        }
        crate::i18n::set("en");
        if com{unsafe{CoUninitialize()}}
    }
}

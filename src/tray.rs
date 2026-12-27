//! The notification area host (port of Tray.cs, which used ManagedShell). With the taskbar hidden the tray icons
//! (Discord, Steam, OneDrive…) would be unreachable, so while the ^ flyout is open we register our own
//! Shell_TrayWnd on top of Explorer's and broadcast TaskbarCreated: every app re-adds its icon to us through
//! Shell_NotifyIcon (WM_COPYDATA). AppBar messages that land on our window are passed on to Explorer.
//!
//! Only while the flyout is open or briefly collecting opt-in favorites: a foreign Shell_TrayWnd makes Windows App SDK report the shell as unsupported
//! (AppWindow.IsShownInSwitchers throws E_NOTIMPL) and WinUI apps that set it at startup crash. Stopping destroys
//! the window and broadcasts TaskbarCreated again, so every icon goes back to Explorer.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use tiny_skia::Pixmap;
use windows::core::{w, GUID};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;

pub(crate) mod grid;
pub(crate) mod pins;
pub(crate) mod order;
#[cfg(test)]
mod desktop;

#[derive(Clone)]
pub struct Icon {
    pub hwnd: u32,
    pub uid: u32,
    pub guid: Option<GUID>,
    pub callback: u32,
    pub version: u32,
    pub tip: String,
    /// the owning app's friendly name, for icons without a tooltip
    pub name: String,
    /// Only known single-menu hosts share slots. Other applications can
    /// legitimately show several accounts or services at the same time.
    menu_pid: u32,
    owner_pid: u32,
    generation: u64,
    pub(crate) pin_allowed: bool,
    pub(crate) preference: order::Token,
    hidden: bool,
    deleted: bool,
    withdrawn_at: Option<Instant>,
    pub image: Option<Rc<Pixmap>>,
    /// screen rect of its cell, for apps that anchor popups to the icon
    pub place: RECT,
}

// Keep the old cell during short hide/show and delete/add bursts.
const WITHDRAW_GRACE: Duration = Duration::from_secs(1);

impl Icon {
    pub fn visible(&self, now: Instant) -> bool {
        self.image.is_some() && (self.active() || self.withdrawn_at.is_some_and(|at| now.duration_since(at) < WITHDRAW_GRACE))
    }

    pub fn active(&self) -> bool {
        !self.hidden && !self.deleted
    }

    pub(crate) fn owner_matches(&self) -> bool {
        self.owner_pid != 0
            && (self.menu_pid == 0 || self.menu_pid == self.owner_pid)
            && crate::shell::window_pid(hwnd(self.hwnd)) == self.owner_pid
    }

    pub(crate) fn actionable(&self) -> bool {
        self.active() && callback_allowed(self.callback) && self.owner_matches()
    }

    fn shortcut(&self) -> Option<Shortcut> {
        if !self.actionable() {
            return None;
        }
        Some(Shortcut {
            window: hwnd(self.hwnd),
            pid: self.owner_pid,
            image: self.image.clone()?,
            icon: Some(Receiver::of(self)),
        })
    }

    fn update_withdrawal(&mut self, was_visible: bool, now: Instant) {
        if self.active() {
            self.withdrawn_at = None;
        } else if was_visible && self.withdrawn_at.is_none() {
            self.withdrawn_at = Some(now);
        }
    }
}

struct Host {
    hwnd: HWND,
    icons: Vec<Icon>,
    notify: isize, // the flyout to wake on changes
    pending: bool,
    delivered: bool,
}

thread_local! {
    static NEXT: std::cell::Cell<u64> = const {std::cell::Cell::new(1)};
    static HOST: RefCell<Option<Host>> = const { RefCell::new(None) };
    // Preserve delayed Steam/Wallpaper placeholders if the user opens
    // the panel during the short startup collection.
    static WARM_SLOTS: RefCell<Vec<(u32,order::Token)>> = const { RefCell::new(Vec::new()) };
    static INLINE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static RECENT: RefCell<Vec<Shortcut>> = const { RefCell::new(Vec::new()) };
}

// Keep the callback identity separate from pictures and transient tooltips.
// Every NIM_ADD gets a new generation, even if Windows recycled all the IDs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Receiver {
    pub(crate) hwnd: u32,
    pub(crate) pid: u32,
    pub(crate) uid: u32,
    pub(crate) guid: Option<GUID>,
    pub(crate) callback: u32,
    pub(crate) version: u32,
    pub(crate) generation: u64,
    pub(crate) preference: order::Token,
}

impl Receiver {
    pub(crate) fn of(ic: &Icon) -> Self {
        Self {
            hwnd: ic.hwnd,
            pid: ic.owner_pid,
            uid: ic.uid,
            guid: ic.guid,
            callback: ic.callback,
            version: ic.version,
            generation: ic.generation,
            preference: ic.preference,
        }
    }
}

fn hwnd(raw: u32) -> HWND {
    HWND(raw as usize as *mut _)
}

// Application-defined, including RegisterWindowMessage callbacks. Never route a
// system message such as WM_CLOSE or WM_COMMAND from a notification record.
fn callback_allowed(cb: u32) -> bool {
    (WM_USER..=0xFFFF).contains(&cb)
}

fn next_generation() -> u64 {
    let id = NEXT.get();
    NEXT.set(id.wrapping_add(1).max(1));
    id
}

/// Shortcuts only. A permanent replacement Shell_TrayWnd breaks some WinUI
/// applications. Remember the last visible icons while Explorer owns the tray.
#[derive(Clone)]
pub struct Shortcut {
    pub window: HWND,
    pub pid: u32,
    pub image: Rc<Pixmap>,
    pub(crate) icon: Option<Receiver>,
}
impl Shortcut {
    pub fn valid(&self) -> bool {
        self.pid != 0 && crate::shell::window_pid(self.window) == self.pid
    }
    pub(crate) fn same_target(&self, other: &Self) -> bool {
        (self.pid, self.window, self.icon) == (other.pid, other.window, other.icon)
    }

    pub fn invoke(&self, right: bool) {
        if !self.valid() {
            return;
        }
        // A new host may have replaced this exact slot between paint and
        // release. Never let a cached receiver override its live registration.
        if let Some(receiver) = self.icon {
            if !shortcuts().iter().any(|s| s.same_target(self)) {
                return;
            }
            if running()
                && !with_icons(|icons| {
                    icons.is_some_and(|v| {
                        presented(v, Instant::now())
                            .into_iter()
                            .any(|i| Receiver::of(&v[i]) == receiver && v[i].actionable())
                    })
                })
            {
                return;
            }
        }
        if let Some(ic) = &self.icon {
            crate::fly_tray::invoke_icon(ic, right);
        } else if !right {
            crate::shell::activate(self.window);
        }
    }
}

pub fn inline(on: bool) {
    INLINE.set(on);
    if !on {
        RECENT.with(|r| r.borrow_mut().clear());
    }
}

pub fn shortcuts() -> Vec<Shortcut> {
    if !INLINE.get() {
        return Vec::new();
    }
    if running() && pins::configured() {
        return with_icons(|icons| {
            icons.map_or_else(Vec::new, |v| {
                let cells = presented(v, Instant::now());
                pins::choose(&pins::selected(), &cells, v).into_iter().filter_map(|i| v[i].shortcut()).collect()
            })
        });
    }
    RECENT.with(|r| {
        let mut icons = r.borrow_mut();
        icons.retain(Shortcut::valid);
        icons.clone()
    })
}

const TIMER_TOP: usize = 1;
const TIMER_BATCH: usize = 2;
const TIMER_FAVORITES: usize = 3;

// A short, one-time collection for opt-in pins. A real flyout takes over
// immediately if opened while waiting. No permanent Explorer replacement.
pub(crate) fn refresh_favorites() {
    if running() || !pins::configured() || crate::game::active() {
        return;
    }
    let mut grid = grid::Grid::new(&[]);
    if start(0, &mut grid) {
        let armed = HOST.with(|host| {
            host.borrow().as_ref().is_some_and(|h| unsafe { SetTimer(h.hwnd, TIMER_FAVORITES, 1550, None) != 0 })
        });
        if !armed {
            stop(&[]);
        }
    }
}
pub(crate) fn finish_refresh() {
    let warm = HOST.with(|host| host.try_borrow().ok().is_some_and(|h| h.as_ref().is_some_and(|h| h.notify == 0)));
    if warm {
        stop(&[]);
    }
}

fn taskbar_created() -> u32 {
    unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) }
}

/// Apps that read TaskbarCreated as "Explorer restarted" and act on it. Lively Wallpaper counts them and quits
/// with "Windows Explorer restarted twice in the last 30 seconds" once the flyout has opened and closed
/// (issue #11). They never hear our TaskbarCreated, so their icons stay with Explorer.
const DONT_TELL: &[&str] = &["lively.exe", "livelywpf.exe"];

fn told(exe: Option<&str>) -> bool {
    let Some(exe) = exe else { return true };
    let name = exe.rsplit(['\\', '/']).next().unwrap_or(exe).to_ascii_lowercase();
    !DONT_TELL.contains(&name.as_str())
}

/// Ask every app to (re-)add its icons to whichever Shell_TrayWnd is on top now. The same top-level windows
/// HWND_BROADCAST reaches, minus DONT_TELL's.
fn broadcast(opening: bool) -> Vec<(u32, order::Token)> {
    struct S {
        shell: crate::shell::Shell,
        msg: u32,
        opening: bool,
        expected: Vec<(u32, order::Token)>,
    }
    unsafe extern "system" fn each(h: HWND, lp: LPARAM) -> windows::Win32::Foundation::BOOL {
        let s = &mut *(lp.0 as *mut S);
        let pid = crate::shell::window_pid(h);
        if pid == 0 { return true.into(); }
        let (exe, _) = s.shell.process_info(pid);
        if s.opening && exe.as_deref().is_some_and(single_menu)
            && s.expected.len() < 8 && !s.expected.iter().any(|v| v.0 == pid)
        {
            // Only reserve a position. The owning application must supply its
            // own icon and callback before any mouse action is allowed.
            let app = order::app_id(exe.as_deref(), None, "");
            s.expected.push((pid, order::token(app, None, 0, "", true)));
        }
        if told(exe.as_deref()) {
            let _ = SendNotifyMessageW(h, s.msg, WPARAM(0), LPARAM(0));
        }
        true.into()
    }
    let mut s = S { shell: crate::shell::Shell::default(), msg: taskbar_created(), opening, expected: Vec::new() };
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut s as *mut S as isize));
    }
    s.expected
}

pub fn running() -> bool {
    HOST.with(|h| h.try_borrow().map(|h| h.is_some()).unwrap_or(true))
}

pub fn owns_window(hwnd: HWND) -> bool {
    HOST.with(|cell| cell.try_borrow().ok().is_some_and(|h| h.as_ref().is_some_and(|h| h.hwnd == hwnd)))
}

/// Wake the flyout after each batch of notification messages.
pub fn start(notify: isize, grid: &mut grid::Grid) -> bool {
    if running() {
        let takeover = HOST.with(|h| {
            let Ok(mut host) = h.try_borrow_mut() else {
                return false;
            };
            let Some(host) = host.as_mut() else {
                return false;
            };
            if host.notify == 0 && notify != 0 {
                unsafe {
                    let _ = KillTimer(host.hwnd, TIMER_FAVORITES);
                }
            }
            host.notify = notify;
            if notify != 0 && !host.icons.is_empty() {
                unsafe {
                    let _ = PostMessageW(HWND(notify as *mut _), crate::flyout::WM_FLY_DATA, WPARAM(0), LPARAM(0));
                }
            }
            true
        });
        if takeover {
            grid.prime(WARM_SLOTS.take());
        }
        return takeover;
    }
    unsafe {
        if crate::taskbar::explorer_taskbar().is_none() {
            return false;
        }
        let hinst = GetModuleHandleW(None).unwrap();
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: hinst.into(),
            lpszClassName: w!("Shell_TrayWnd"),
            ..Default::default()
        };
        RegisterClassW(&wc);
        let Ok(hwnd) = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            w!("Shell_TrayWnd"),
            w!(""),
            WS_POPUP,
            0,
            0,
            0,
            0,
            HWND::default(),
            HMENU::default(),
            hinst,
            None,
        ) else {
            return false;
        };
        LAST_RESTORE.with(|slot| slot.set(None));
        HOST.with(|h| *h.borrow_mut() = Some(Host { hwnd, icons: Vec::new(), notify, pending: false, delivered: false }));
        let _ = SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        SetTimer(hwnd, TIMER_TOP, 500, None);
        let expected = broadcast(true);
        if notify == 0 {
            WARM_SLOTS.replace(expected);
        } else {
            grid.prime(expected);
        }
    }
    true
}

pub fn stop(shown: &[(u32, u32, Option<GUID>)]) {
    let host = HOST.with(|h| h.try_borrow_mut().ok().and_then(|mut s| s.take()));
    if host.is_some() {
        WARM_SLOTS.take();
    }
    if let Some(h) = host {
        if INLINE.get() {
            let mut cells = presented(&h.icons, Instant::now());
            let favorite = pins::selected();
            if favorite.is_empty() {
                // Legacy automatic mode follows the first four live cells.
                cells.sort_by_key(|&idx| {
                    let ic = &h.icons[idx];
                    shown.iter().position(|s| *s == (ic.hwnd, ic.uid, ic.guid)).unwrap_or(usize::MAX)
                });
            } else {
                cells = pins::choose(&favorite, &cells, &h.icons);
            }
            let cached = cells.into_iter().filter_map(|i| h.icons[i].shortcut()).take(pins::MAX).collect();
            RECENT.with(|r| *r.borrow_mut() = cached);
        }
        unsafe {
            let _ = DestroyWindow(h.hwnd);
        }
        let _ = broadcast(false); // everything goes back to Explorer
    }
}

/// Run `f` over the visible icons (with images).
pub fn with_icons<R>(f: impl FnOnce(Option<&mut Vec<Icon>>) -> R) -> R {
    HOST.with(|h| match h.try_borrow_mut() {
        Ok(mut h) => f(h.as_mut().map(|h| &mut h.icons)),
        Err(_) => f(None),
    })
}

fn wstr(b: &[u8], off: usize, chars: usize) -> String {
    let end = (off + chars * 2).min(b.len());
    let v: Vec<u16> = b[off.min(end)..end].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&c| c != 0).collect();
    String::from_utf16_lossy(&v)
}

fn u32_at(b: &[u8], o: usize) -> u32 {
    b.get(o..o + 4).map(|s| u32::from_le_bytes(s.try_into().unwrap())).unwrap_or(0)
}

fn guid_at(b: &[u8], o: usize) -> Option<GUID> {
    let s = b.get(o..o + 16)?;
    let g = GUID::from_values(
        u32::from_le_bytes(s[0..4].try_into().unwrap()),
        u16::from_le_bytes(s[4..6].try_into().unwrap()),
        u16::from_le_bytes(s[6..8].try_into().unwrap()),
        s[8..16].try_into().unwrap(),
    );
    (g != GUID::zeroed()).then_some(g)
}

fn single_menu(exe: &str) -> bool {
    let name = exe.rsplit(['\\', '/']).next().unwrap_or(exe);
    name.eq_ignore_ascii_case("wallpaper32.exe")
        || name.eq_ignore_ascii_case("wallpaper64.exe")
        || name.eq_ignore_ascii_case("steam.exe")
}

fn app_owner(hwnd: u32, uid: u32, guid: Option<GUID>) -> (String, u32, u32, order::Token, bool) {
    let window = HWND(hwnd as usize as *mut _);
    let pid = crate::shell::window_pid(window);
    let (exe, package) = crate::shell::Shell::default().process_info(pid);
    let grouped = exe.as_deref().is_some_and(single_menu);
    let mut buf = [0u16; 256];
    let n = unsafe { GetClassNameW(window, &mut buf) }.max(0) as usize;
    let class = String::from_utf16_lossy(&buf[..n]);
    let app = order::app_id(exe.as_deref(), package.as_deref(), &class);
    let key = order::token(app, guid, uid, &class, grouped);
    // A generic class such as "Qt" cannot identify an inaccessible
    // application's shortcut after restart. Grid layout remains independent.
    let pin_allowed =
        guid.is_some() || exe.as_ref().is_some_and(|s| !s.is_empty()) || package.as_ref().is_some_and(|s| !s.is_empty());
    let name = exe.map(|e| crate::shell::friendly_name(Some(&e), None, "")).unwrap_or_default();
    (name, pid, if grouped { pid } else { 0 }, key, pin_allowed)
}

/// Keep original (HWND, uID, GUID) registrations for modify, delete, hit
/// testing and callbacks. Collapse only the presented cells. A still-active
/// receiver must win over a later hidden or withdrawn duplicate.
pub(crate) fn presented(icons: &[Icon], now: Instant) -> Vec<usize> {
    let mut slots: Vec<usize> = Vec::new();
    for (index, item) in icons.iter().enumerate().filter(|(_, icon)| icon.visible(now)) {
        if !item.owner_matches() {
            continue;
        }
        if item.menu_pid != 0 {
            if let Some(slot) = slots.iter_mut().find(|s| icons[**s].menu_pid == item.menu_pid) {
                let rank = |i: &Icon| (i.active(), callback_allowed(i.callback), i.generation);
                if rank(item) >= rank(&icons[*slot]) {
                    *slot = index;
                }
                continue;
            }
        }
        slots.push(index);
    }
    slots
}

// A GUID is the authoritative key when supplied. Without one, accept
// legacy updates to a GUID icon only if the endpoint is unambiguous.
fn registration(icons: &[Icon], hwnd: u32, uid: u32, guid: Option<GUID>) -> Result<Option<usize>, ()> {
    if let Some(guid) = guid {
        return Ok(icons.iter().position(|i| i.guid == Some(guid)));
    }
    let mut found = None;
    for (index, ic) in icons.iter().enumerate().filter(|(_, i)| i.hwnd == hwnd && i.uid == uid) {
        if ic.guid.is_none() {
            return Ok(Some(index));
        }
        if found.is_some() {
            return Err(());
        }
        found = Some(index);
    }
    Ok(found)
}

/// Shell_NotifyIcon arriving as WM_COPYDATA (dwData 1): SHELLTRAYDATA { signature, message, NOTIFYICONDATA32 }.
/// None rejects the message, Some(false) acknowledges a no-op without
/// forcing the flyout to reblur and paint the whole grid.
fn apply_notify(host: &mut Host, b: &[u8]) -> Option<bool> {
    if b.len() < 8 + 24 {
        return None;
    }
    let msg = u32_at(b, 4);
    let n = &b[8..];
    let (hwnd, uid, flags) = (u32_at(n, 4), u32_at(n, 8), u32_at(n, 12));
    let guid = if flags & 0x20 != 0 { guid_at(n, 936) } else { None };
    if flags & 0x20 != 0 && guid.is_none() {
        return None;
    }
    let Ok(pos) = registration(&host.icons, hwnd, uid, guid) else {
        return None;
    };
    // Ignore a delayed delete/modify from the old receiver of a reused
    // GUID. A GUID-only operation can legitimately omit HWND.
    if msg != 0 && hwnd != 0 && pos.is_some_and(|i| host.icons[i].hwnd != hwnd) {
        return None;
    }
    let now = Instant::now();
    match msg {
        0 | 1 => {
            // NIM_ADD / NIM_MODIFY
            let i = match pos {
                Some(p) => p,
                None => {
                    // A broken app can otherwise retain unbounded registrations
                    // for as long as the panel is open.
                    if host.icons.len() >= 512 {
                        return None;
                    }
                    let (name, owner_pid, menu_pid, preference, pin_allowed) = app_owner(hwnd, uid, guid);
                    host.icons.push(Icon {
                        hwnd,
                        uid,
                        guid,
                        callback: 0,
                        version: 0,
                        tip: String::new(),
                        name,
                        menu_pid,
                        owner_pid,
                        generation: next_generation(),
                        preference,
                        pin_allowed,
                        hidden: false,
                        deleted: false,
                        withdrawn_at: None,
                        image: None,
                        place: RECT::default(),
                    });
                    host.icons.len() - 1
                }
            };
            let ic = &mut host.icons[i];
            let was_visible = ic.visible(now);
            let old_state = (ic.callback, ic.hidden);
            let mut changed = msg == 0 || pos.is_none();
            if ic.deleted && msg != 0 {
                return None;
            }
            if msg == 0 && pos.is_some() {
                // A short delete/re-add of the same live endpoint can keep
                // its pixels until the application's next refresh, never a
                // stale callback, tooltip, hidden state or version.
                if ic.hwnd != hwnd || ic.uid != uid || ic.guid != guid || (ic.owner_pid != 0 && !ic.owner_matches()) {
                    ic.image = None;
                    ic.place = RECT::default();
                }
                ic.deleted = false;
                ic.hidden = false;
                ic.withdrawn_at = None;
                ic.callback = 0;
                ic.version = 0;
                ic.tip.clear();
                (ic.name, ic.owner_pid, ic.menu_pid, ic.preference, ic.pin_allowed) = app_owner(hwnd, uid, guid);
                ic.generation = next_generation();
                ic.hwnd = hwnd;
                ic.uid = uid;
                ic.guid = guid;
            }
            if flags & 1 != 0 {
                ic.callback = u32_at(n, 16);
            }
            if flags & 2 != 0 {
                let hicon = u32_at(n, 20);
                // NIF_ICON is a refresh, including when a recycled handle has
                // a different badge. Retain the last image if a source exits.
                if let Some(image) = crate::gfx::tray_icon(HICON(hicon as usize as *mut _)) {
                    if ic.image.as_ref().is_none_or(|old| {
                        old.width() != image.width() || old.height() != image.height() || old.data() != image.data()
                    }) {
                        ic.image = Some(Rc::new(image));
                        changed = true;
                    }
                }
            }
            if flags & 4 != 0 {
                let tip = wstr(n, 24, 128);
                if tip != ic.tip {
                    ic.tip = tip;
                    changed = true;
                }
            }
            if flags & 8 != 0 {
                let (state, mask) = (u32_at(n, 280), u32_at(n, 284));
                if mask & 1 != 0 {
                    ic.hidden = state & 1 != 0;
                }
            }
            // Portable apps sometimes supply only a tooltip and callback
            // until their next icon refresh. Keep a clickable fallback cell.
            if ic.image.is_none() && ic.actionable() {
                let label = if ic.name.is_empty() { &ic.tip } else { &ic.name };
                ic.image = crate::gfx::monogram(label, 32).map(Rc::new);
                changed |= ic.image.is_some();
            }
            ic.update_withdrawal(was_visible, now);
            Some(changed || old_state != (ic.callback, ic.hidden))
        }
        2 => {
            // NIM_DELETE
            let ic = &mut host.icons[pos?];
            let was_visible = ic.visible(now);
            let changed = !ic.deleted;
            ic.deleted = true;
            ic.update_withdrawal(was_visible, now);
            Some(changed)
        }
        4 => {
            // NIM_SETVERSION
            let ic = &mut host.icons[pos?];
            let version = u32_at(n, 800);
            let changed = ic.version != version;
            ic.version = version;
            Some(changed)
        }
        _ => pos.map(|_| false),
    }
}

#[cfg(test)]
fn on_notify(host: &mut Host, b: &[u8]) -> bool {
    apply_notify(host, b).is_some()
}

/// Shell_NotifyIconGetRect (dwData 3): WINNOTIFYICONIDENTIFIER { magic, message, cbSize, pad, hWnd, uID, guid }.
fn on_identify(host: &Host, b: &[u8]) -> isize {
    let (msg, hwnd, uid, guid) = (u32_at(b, 4), u32_at(b, 16), u32_at(b, 20), guid_at(b, 24));
    let Ok(Some(i)) = registration(&host.icons, hwnd, uid, guid) else {
        return 0;
    };
    let ic = &host.icons[i];
    if !ic.active() || !ic.owner_matches() {
        return 0;
    }
    let r = ic.place;
    let mk = |x: i32, y: i32| ((x & 0xFFFF) | ((y & 0xFFFF) << 16)) as isize;
    match msg {
        1 => mk(r.left, r.top),
        2 => mk(r.right, r.bottom),
        _ => 0,
    }
}

unsafe extern "system" fn wndproc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_COPYDATA => {
            if lp.0 == 0 {
                return LRESULT(0);
            }
            let cds = &*(lp.0 as *const COPYDATASTRUCT);
            if cds.cbData > 1024 * 1024 {
                return LRESULT(0);
            }
            let bytes = if cds.lpData.is_null() {
                &[][..]
            } else {
                std::slice::from_raw_parts(cds.lpData as *const u8, cds.cbData as usize)
            };
            let r = HOST.with(|host| {
                let Ok(mut g) = host.try_borrow_mut() else { return None };
                let host = g.as_mut()?;
                match cds.dwData {
                    1 => {
                        let result = apply_notify(host, bytes);
                        if result == Some(true) && host.notify != 0 && !host.pending {
                            // Do not redraw and reblur the entire grid once per
                            // TaskbarCreated reply. Keep the deadline of the
                            // first reply even if other apps keep sending data.
                            let ms = if host.delivered { 24 } else { 90 };
                            host.pending = SetTimer(h, TIMER_BATCH, ms, None) != 0;
                            if !host.pending {
                                host.delivered = true;
                                if host.notify != 0 {
                                    let _ = PostMessageW(
                                        HWND(host.notify as *mut _),
                                        crate::flyout::WM_FLY_DATA,
                                        WPARAM(0),
                                        LPARAM(0),
                                    );
                                }
                            }
                        }
                        Some(LRESULT(result.is_some() as isize))
                    }
                    3 => Some(LRESULT(on_identify(host, bytes))),
                    _ => {
                        // AppBar and anything else: Explorer's business
                        drop(g);
                        let Some((ex, _)) = crate::taskbar::explorer_taskbar() else {
                            return Some(LRESULT(0));
                        };
                        let mut result = 0usize;
                        if SendMessageTimeoutW(ex, WM_COPYDATA, wp, lp, SMTO_ABORTIFHUNG, 200, Some(&mut result)).0 == 0 {
                            Some(LRESULT(0))
                        } else {
                            Some(LRESULT(result as isize))
                        }
                    }
                }
            });
            return r.unwrap_or(LRESULT(0));
        }
        WM_TIMER if wp.0 == TIMER_FAVORITES => {
            // If a synchronous WM_COPYDATA nested a message loop while
            // mutably borrowing HOST, keep the deadline armed for retry.
            let state = HOST.with(|s| {
                s.try_borrow().ok().map(|slot| slot.as_ref().is_some_and(|host| host.hwnd == h && host.notify == 0))
            });
            if let Some(warm) = state {
                let _ = KillTimer(h, TIMER_FAVORITES);
                if warm {
                    stop(&[]);
                }
            }
            return LRESULT(0);
        }
        WM_TIMER if wp.0 == TIMER_BATCH => {
            HOST.with(|cell| {
                if let Ok(mut slot) = cell.try_borrow_mut() {
                    // A nested message loop can encounter a busy HOST.
                    // Leave its timer armed until pending can be cleared.
                    let _ = KillTimer(h, TIMER_BATCH);
                    if let Some(host) = slot.as_mut().filter(|s| s.hwnd == h && s.pending) {
                        host.pending = false;
                        host.delivered = true;
                        if host.notify != 0 {
                            let _ =
                                PostMessageW(HWND(host.notify as *mut _), crate::flyout::WM_FLY_DATA, WPARAM(0), LPARAM(0));
                        }
                    }
                }
            });
        }
        WM_TIMER if wp.0 == TIMER_TOP => {
            let now = Instant::now();
            HOST.with(|cell| {
                if let Ok(mut host) = cell.try_borrow_mut() {
                    if let Some(host) = host.as_mut().filter(|s| s.hwnd == h) {
                        host.icons.retain(|ic| ic.owner_matches() && (!ic.deleted || ic.visible(now)));
                    }
                }
            });
            // stay above Explorer's Shell_TrayWnd so Shell_NotifyIcon keeps finding us first
            let _ = SetWindowPos(h, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        }
        _ => {}
    }
    DefWindowProcW(h, msg, wp, lp)
}

#[derive(Clone, Copy)]
struct Registration {
    pid: u32,
    hwnd: u32,
    uid: u32,
    callback: u32,
    version: u32,
}

thread_local! {
    // A previous explicit restore can be reused without opening the panel again.
    // No tooltip, image or message content is cached.
    static LAST_RESTORE: std::cell::Cell<Option<Registration>> = const { std::cell::Cell::new(None) };
}

/// Invoke only the WeChat tray receiver revalidated by the caller. Use the application's
/// own notification message, ID and version rather than guessing any Qt constants.
pub fn invoke_registered(receiver: HWND, pid: u32) -> bool {
    let hwnd = receiver.0 as usize as u32;
    if pid == 0 || crate::shell::window_pid(receiver) != pid {
        return false;
    }
    let registration = with_icons(|icons| {
        if let Some(icons) = icons {
            let mut candidates = icons.iter().filter(|ic| ic.hwnd == hwnd && ic.owner_pid == pid && ic.actionable());
            let icon = candidates.next()?;
            if candidates.next().is_some() {
                return None;
            }
            Some(Registration { pid, hwnd, uid: icon.uid, callback: icon.callback, version: icon.version })
        } else {
            LAST_RESTORE.with(|slot| slot.take()).filter(|r| r.pid == pid && r.hwnd == hwnd)
        }
    });
    let Some(r) = registration else { return false };
    let ok = notify_mouse(r.hwnd, r.pid, r.uid, r.callback, r.version, WM_LBUTTONDBLCLK);
    if ok {
        let _ = notify_mouse(r.hwnd, r.pid, r.uid, r.callback, r.version, WM_LBUTTONUP);
        LAST_RESTORE.with(|slot| slot.set(Some(r)));
    }
    ok
}

/// Mouse input for an icon, the way Explorer delivers it (NOTIFYICON_VERSION_4 packs the cursor into wParam).
pub(crate) fn send_mouse(ic: &Receiver, mouse_msg: u32) {
    let _ = notify_mouse(ic.hwnd, ic.pid, ic.uid, ic.callback, ic.version, mouse_msg);
}

fn notify_mouse(hwnd: u32, owner: u32, uid: u32, callback: u32, version: u32, mouse_msg: u32) -> bool {
    if !callback_allowed(callback) || owner == 0 {
        return false;
    }
    let mut p = windows::Win32::Foundation::POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut p);
        let target = HWND(hwnd as usize as *mut _);
        let mut pid = 0u32;
        GetWindowThreadProcessId(target, Some(&mut pid));
        if pid != owner {
            return false;
        }
        let _ = AllowSetForegroundWindow(pid);
        let (wp, lp) = if version >= 4 {
            (((p.x & 0xFFFF) | ((p.y & 0xFFFF) << 16)) as usize, ((mouse_msg & 0xFFFF) | ((uid & 0xFFFF) << 16)) as isize)
        } else {
            (uid as usize, mouse_msg as isize)
        };
        SendNotifyMessageW(target, callback, WPARAM(wp), LPARAM(lp)).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recall_only_dispatches_to_the_matched_tray_receiver() {
        // An in-process message-only window. No real tray host or external application is started.
        const CALLBACK: u32 = WM_APP + 150;
        thread_local! { static EVENTS: RefCell<Vec<(usize, u32)>> = const { RefCell::new(Vec::new()) }; }
        unsafe extern "system" fn receive(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
            if msg == CALLBACK {
                EVENTS.with(|events| events.borrow_mut().push((wp.0, lp.0 as u32)));
                return LRESULT(1);
            }
            DefWindowProcW(h, msg, wp, lp)
        }
        let hwnd = unsafe {
            let instance = GetModuleHandleW(None).unwrap();
            let name = w!("MacDockTestTrayReceiver");
            let class = WNDCLASSW { lpfnWndProc: Some(receive), hInstance: instance.into(), lpszClassName: name, ..Default::default() };
            RegisterClassW(&class);
            CreateWindowExW(WINDOW_EX_STYLE(0), name, w!(""), WINDOW_STYLE(0),
                0, 0, 0, 0, HWND_MESSAGE, HMENU::default(), instance, None).unwrap()
        };
        let pid = std::process::id();
        let mut host = Host { hwnd: HWND::default(), icons: Vec::new(), notify: 0, pending: false, delivered: false };
        let mut packet = [0u8; 816];
        packet[12..16].copy_from_slice(&(hwnd.0 as usize as u32).to_le_bytes());
        packet[16] = 7;
        packet[20] = 1;
        packet[24..28].copy_from_slice(&CALLBACK.to_le_bytes());
        assert!(on_notify(&mut host, &packet));
        HOST.with(|s| *s.borrow_mut() = Some(host));
        assert!(!invoke_registered(hwnd, pid + 1));
        assert!(invoke_registered(hwnd, pid));
        assert_eq!(EVENTS.with(|v| v.take()), [(7, WM_LBUTTONDBLCLK), (7, WM_LBUTTONUP)]);
        with_icons(|v| v.unwrap()[0].version = 4);
        assert!(invoke_registered(hwnd, pid));
        let packed = EVENTS.with(|v| v.take());
        assert_eq!(packed[0].1, (7 << 16) | WM_LBUTTONDBLCLK);
        assert_eq!(packed[1].1, (7 << 16) | WM_LBUTTONUP);
        HOST.with(|s| s.take());
        assert!(invoke_registered(hwnd, pid));
        unsafe { DestroyWindow(hwnd).unwrap(); }
        assert!(!invoke_registered(hwnd, pid));
        LAST_RESTORE.with(|slot| slot.set(None));
    }

    #[test]
    #[ignore = "measure process-wide GDI counts in isolation"]
    fn native_icons_on_private_desktop() {
        crate::desktop_tests::resource_test("tray::tests::native_icons_on_private_desktop", measure_native_icons_on_private_desktop);
    }

    fn measure_native_icons_on_private_desktop() {
        let _desktop = crate::desktop_tests::Desktop::isolated();
        #[link(name = "user32")]
        extern "system" { fn GetGuiResources(process: isize, kind: u32) -> u32; }
        let mut host = Host { hwnd: HWND::default(), icons: Vec::new(), notify: 0, pending: false, delivered: false };
        let mut packet = [0u8; 296];
        packet[20] = 2; // NIF_ICON
        let mut count = 0;
        for size in [16, 24, 32, 48, 64] {
            let mask = vec![0u8; ((size + 15) / 16 * 2 * size) as usize];
            let color = [0x11u8,0xb7,0x48,0xff].repeat((size*size) as usize);
            let pattern = vec![0x5Au8; mask.len()];
            let application = unsafe { CreateIcon(None, size, size, 1, 32, mask.as_ptr(), color.as_ptr()).unwrap() };
            let mono = unsafe { CreateIcon(None, size, size, 1, 1, mask.as_ptr(), pattern.as_ptr()).unwrap() };
            for handle in [application, mono] {
                let expected = crate::gfx::icon_pixmap(handle, size as u32).unwrap();
                assert!(expected.data().iter().any(|v| *v != 0));
                packet[28..32].copy_from_slice(&(handle.0 as usize as u32).to_le_bytes());
                assert!(on_notify(&mut host, &packet));
                packet[4] = 1; // NIM_MODIFY
                let start = unsafe { GetGuiResources(-1, 0) };
                for _ in 0..32 {
                    host.icons[0].image = Pixmap::new(1, 1).map(Rc::new); // simulate recycled handle
                    assert!(on_notify(&mut host, &packet));
                    let image = host.icons[0].image.as_ref().unwrap();
                    assert_eq!((image.width(), image.height()), (size as u32, size as u32));
                    assert!(image.data() == expected.data());
                    count += 1;
                }
                assert_eq!(unsafe { GetGuiResources(-1, 0) }, start);
            }
            unsafe { DestroyIcon(mono).unwrap(); DestroyIcon(application).unwrap(); }
        }
        println!("{count} native tray captures, colour and monochrome, 16–64px, GDI stable");
    }

    #[test]
    fn transient_updates_keep_the_icon_cell() {
        let mut host = Host { hwnd: HWND::default(), icons: Vec::new(), notify: 0, pending: false, delivered: false };
        let mut packet = [0u8; 296];
        assert!(on_notify(&mut host, &packet)); // add
        host.icons[0].image = Pixmap::new(1, 1).map(Rc::new);
        packet[4] = 1; // modify with an unusable HICON
        packet[20] = 2;
        assert!(on_notify(&mut host, &packet));
        assert!(host.icons[0].visible(Instant::now()));

        packet[20] = 8; // NIF_STATE
        packet[288] = 1; // NIS_HIDDEN
        packet[292] = 1; // state mask
        assert!(on_notify(&mut host, &packet));
        let hidden = host.icons[0].withdrawn_at.unwrap();
        assert!(host.icons[0].visible(hidden));
        assert!(!host.icons[0].active());
        assert!(!host.icons[0].visible(hidden + WITHDRAW_GRACE));
        packet[288] = 0;
        assert!(on_notify(&mut host, &packet));
        assert!(host.icons[0].active());

        packet[4] = 2; // delete then re-add the same cell
        assert!(on_notify(&mut host, &packet));
        assert!(host.icons[0].visible(Instant::now()));
        packet[4] = 0;
        assert!(on_notify(&mut host, &packet));
        assert_eq!(host.icons.len(), 1);
        assert!(host.icons[0].visible(Instant::now() + WITHDRAW_GRACE));
    }

    #[test]
    fn fallback_requires_a_live_receiver_and_yields_to_a_real_icon() {
        let hwnd = unsafe {
            CreateWindowExW(WINDOW_EX_STYLE(0), w!("STATIC"), None, WINDOW_STYLE(0),
                0, 0, 0, 0, HWND_MESSAGE, None, None, None).unwrap()
        };
        let mut host = Host { hwnd: HWND::default(), icons: Vec::new(), notify: 0, pending: false, delivered: false };
        let mut packet = [0u8; 296];
        packet[12..16].copy_from_slice(&(hwnd.0 as usize as u32).to_le_bytes());
        packet[20] = 3; // message + NULL icon
        assert!(on_notify(&mut host, &packet));
        assert!(!host.icons[0].visible(Instant::now()));

        packet[4] = 1;
        packet[24..28].copy_from_slice(&(WM_APP + 42).to_le_bytes());
        assert!(on_notify(&mut host, &packet));
        assert!(host.icons[0].visible(Instant::now()));
        packet[20] = 8;
        packet[288] = 1;
        packet[292] = 1;
        assert!(on_notify(&mut host, &packet));
        assert!(!host.icons[0].active());
        assert!(!host.icons[0].visible(Instant::now() + WITHDRAW_GRACE));
        packet[288] = 0;
        assert!(on_notify(&mut host, &packet));
        assert!(host.icons[0].visible(Instant::now()));

        let icon = unsafe { LoadIconW(None, IDI_APPLICATION).unwrap() };
        packet[20] = 2;
        packet[28..32].copy_from_slice(&(icon.0 as usize as u32).to_le_bytes());
        assert!(on_notify(&mut host, &packet));
        assert_eq!(host.icons.len(), 1);
        assert!(host.icons[0].image.as_ref().unwrap().data() == crate::gfx::tray_icon(icon).unwrap().data());
        unsafe { DestroyWindow(hwnd).unwrap(); }
        host.icons[0].image = None;
        packet[20] = 1;
        assert!(on_notify(&mut host, &packet));
        assert!(!host.icons[0].visible(Instant::now()));
    }

    #[test]
    fn reusing_a_guid_does_not_reuse_a_stale_action_or_picture() {
        let mut host = Host { hwnd: HWND::default(), icons: Vec::new(), notify: 0, pending: false, delivered: false };
        let mut packet = [0u8; 960];
        packet[20] = 0x21; // NIF_GUID | NIF_MESSAGE
        packet[944] = 7;
        packet[24..28].copy_from_slice(&(WM_APP + 12).to_le_bytes());
        assert!(on_notify(&mut host, &packet));
        host.icons[0].image = Pixmap::new(1, 1).map(Rc::new);
        packet[16] = 2; // same GUID, new uID, no callback yet
        packet[20] = 0x20;
        assert!(on_notify(&mut host, &packet));
        assert_eq!(host.icons.len(), 1);
        assert_eq!(host.icons[0].callback, 0);
        assert!(!host.icons[0].visible(Instant::now()));
    }

    #[test]
    fn repeated_wallpaper_registrations_keep_one_live_action() {
        assert!(single_menu(r"C:\Apps\Wallpaper_Engine\WallPaper64.EXE"));
        assert!(single_menu("wallpaper32.exe"));
        assert!(single_menu(r"C:\Games\Steam\STEAM.EXE"));
        assert!(!single_menu("steamwebhelper.exe"));
        assert!(!single_menu("steamservice.exe"));
        assert!(!single_menu("mywallpaper32.exe"));
        assert!(!single_menu("wallpaper64.exe/another.exe"));
        let make = || unsafe {
            CreateWindowExW(WINDOW_EX_STYLE(0), w!("STATIC"), None, WINDOW_STYLE(0),
                0, 0, 0, 0, HWND_MESSAGE, None, None, None).unwrap()
        };
        let (first, second) = (make(), make());
        let mut host = Host { hwnd: HWND::default(), icons: Vec::new(), notify: 0, pending: false, delivered: false };
        let mut packet = [0u8; 296];
        packet[20] = 3;
        packet[24..28].copy_from_slice(&(WM_APP + 23).to_le_bytes());
        let icon = unsafe { LoadIconW(None, IDI_APPLICATION).unwrap() };
        packet[28..32].copy_from_slice(&(icon.0 as usize as u32).to_le_bytes());
        for id in 1..=6 {
            let hwnd = if id <= 2 { first } else { second };
            packet[12..16].copy_from_slice(&(hwnd.0 as usize as u32).to_le_bytes());
            packet[16] = id;
            assert!(on_notify(&mut host, &packet));
        }
        let now = Instant::now();
        assert_eq!(presented(&host.icons, now), [0, 1, 2, 3, 4, 5]);
        // Mark only the test registrations of the synthetic wallpaper owner.
        let pid = std::process::id();
        for i in [0, 2, 3, 5] { host.icons[i].menu_pid = pid; }
        assert_eq!(presented(&host.icons, now), [5, 1, 4]);
        packet[4] = 2;
        assert!(on_notify(&mut host, &packet)); // delete the newest registration
        assert_eq!(presented(&host.icons, Instant::now()), [3, 1, 4]);
        packet[4] = 1;
        packet[16] = 4;
        packet[20] = 8;
        packet[288] = 1;
        packet[292] = 1;
        assert!(on_notify(&mut host, &packet)); // hide the next one
        assert_eq!(presented(&host.icons, Instant::now()), [2, 1, 4]);
        host.icons[2].callback = 0;
        assert_eq!(presented(&host.icons, Instant::now()), [0, 1, 4]);
        host.icons[2].callback = WM_APP + 23;
        unsafe { DestroyWindow(second).unwrap(); }
        assert_eq!(presented(&host.icons, Instant::now()), [0, 1]);
        assert_eq!(host.icons.len(), 6);
        unsafe { DestroyWindow(first).unwrap(); }
        assert!(presented(&host.icons, Instant::now()).is_empty());
    }

    #[test]
    fn only_application_callbacks_are_routable() {
        for callback in [0, WM_CLOSE, WM_COMMAND, WM_USER - 1, 0x10000, u32::MAX] {
            assert!(!callback_allowed(callback));
        }
        for callback in [WM_USER, WM_USER + 22, WM_APP, WM_APP + 1200, 0xc000, 0xffff] {
            assert!(callback_allowed(callback));
        }
    }

    #[test]
    fn ambiguous_or_late_updates_cannot_change_the_wrong_callback() {
        let mut host = Host { hwnd: HWND::default(), icons: Vec::new(), notify: 0, pending: false, delivered: false };
        let mut packet = [0u8; 960];
        packet[16] = 42;
        packet[20] = 0x21;
        packet[24..28].copy_from_slice(&(WM_APP + 33).to_le_bytes());
        for g in [10, 11] {
            packet[944] = g;
            assert!(on_notify(&mut host, &packet));
        }
        assert_eq!(host.icons.len(), 2);
        packet[4] = 2;
        packet[20] = 0;
        assert!(!on_notify(&mut host, &packet));
        packet[20] = 0x20;
        assert!(!on_notify(&mut host, &packet[..40]));
        packet[12] = 1;
        assert!(!on_notify(&mut host, &packet));
        assert!(host.icons.iter().all(Icon::active));
        packet[12] = 0;
        packet[4] = 0;
        let before = host.icons[1].generation;
        assert!(on_notify(&mut host, &packet));
        assert_eq!(host.icons[1].callback, 0);
        assert_ne!(host.icons[1].generation, before);
        assert_eq!(host.icons[0].callback, WM_APP + 33);
    }

    #[test]
    fn renewed_registration_drops_hidden_state_and_stale_tooltip() {
        let mut host = Host { hwnd: HWND::default(), icons: vec![], notify: 0, pending: false, delivered: false };
        let mut msg = [0u8; 296];
        msg[20] = 4 | 8;
        msg[32] = b'A';
        msg[288] = 1;
        msg[292] = 1;
        assert_eq!(apply_notify(&mut host, &msg), Some(true));
        assert!(!host.icons[0].active());
        assert_eq!(host.icons[0].tip, "A");
        msg[4] = 1;
        assert_eq!(apply_notify(&mut host, &msg), Some(false));
        msg[4] = 0;
        msg[20] = 0;
        assert_eq!(apply_notify(&mut host, &msg), Some(true));
        assert!(host.icons[0].active());
        assert!(host.icons[0].tip.is_empty());
        assert_eq!(host.icons.len(), 1);
    }

    #[test]
    fn lively_is_not_told() {
        assert!(!super::told(Some(r"C:\Program Files\Lively Wallpaper\Lively.exe")));
        assert!(!super::told(Some("livelywpf.exe")));
        assert!(super::told(Some(r"C:\Program Files\Steam\steam.exe")));
        assert!(super::told(None));
    }
}

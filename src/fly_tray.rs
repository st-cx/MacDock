//! The ^ extra (port of TrayFlyout.cs): the notification area icons in a grid. Hosting starts when the flyout
//! opens (apps answer TaskbarCreated within a moment and the grid fills live) and stops when it closes.

use std::time::Instant;

use crate::flyout::{white, Cmd, Content, ItemPointer, Spot, Ui};
use crate::tray;

mod drag;
mod search;
mod passive;
pub(crate) use passive::Passive;
use drag::{Drag, CELL, COLS, ROW, TOP};
const ID_ICON: u32 = 100;
const ID_PIN: u32 = 80;
const ID_UNPIN: u32 = ID_PIN + tray::pins::MAX as u32;

fn pin_slot(id: u32) -> Option<usize> {
    (ID_PIN..ID_UNPIN + tray::pins::MAX as u32).contains(&id).then(|| (id - ID_PIN) as usize % tray::pins::MAX)
}

struct PinPress {
    id: u32,
    start: (f32, f32),
    at: (f32, f32),
    dragging: bool,
}
impl PinPress {
    fn update(&mut self, p: (f32, f32)) {
        self.at = p;
        self.dragging |= (p.0 - self.start.0).hypot(p.1 - self.start.1) >= 5.;
    }
}

const ID_NATIVE: u32 = 91;
const ID_EDIT_PINS: u32 = 92;
const ID_RESET_PINS: u32 = 93;

const WM_MOUSEMOVE: u32 = 0x200;
const WM_LBUTTONDOWN: u32 = 0x201;
const WM_LBUTTONUP: u32 = 0x202;
const WM_LBUTTONDBLCLK: u32 = 0x203;
const WM_RBUTTONDOWN: u32 = 0x204;
const WM_RBUTTONUP: u32 = 0x205;
const WM_CONTEXTMENU: u32 = 0x7B;
const NIN_SELECT: u32 = 0x400;
const NIN_POPUPOPEN: u32 = 0x406;
const NIN_POPUPCLOSE: u32 = 0x407;

// Native WeChat hover opens a second window and dismisses the flyout before a click.
#[derive(Clone, Copy)]
enum Input { Enter, Leave, Press, Click }

pub(crate) fn invoke_icon(ic: &tray::Receiver, right: bool) {
    if right {
        tray::send_mouse(ic, WM_RBUTTONDOWN);
        tray::send_mouse(ic, WM_RBUTTONUP);
        if ic.version >= 3 {
            tray::send_mouse(ic, WM_CONTEXTMENU);
        }
        return;
    }
    let wechat = crate::wechat::is_tray_receiver(ic.hwnd);
    for event in [Input::Press, Input::Click] {
        for &msg in messages(event, wechat, ic.version) {
            tray::send_mouse(ic, msg);
        }
    }
}

fn messages(event: Input, wechat: bool, version: u32) -> &'static [u32] {
    use Input::*;
    match (event, wechat) {
        (Click, true) => &[WM_LBUTTONDBLCLK, WM_LBUTTONUP],
        (_, true) => &[],
        (Enter, _) if version >= 4 => &[WM_MOUSEMOVE, NIN_POPUPOPEN],
        (Enter, _) => &[WM_MOUSEMOVE],
        (Leave, _) if version >= 4 => &[NIN_POPUPCLOSE],
        (Leave, _) => &[],
        (Press, _) => &[WM_LBUTTONDOWN],
        (Click, _) if version >= 3 => &[WM_LBUTTONUP, NIN_SELECT],
        (Click, _) => &[WM_LBUTTONUP],
    }
}

#[test]
fn wechat_hover_is_local_and_click_activates_once() {
    for version in [0, 3, 4] {
        for action in [Input::Enter, Input::Leave, Input::Press] {
            assert!(messages(action, true, version).is_empty());
        }
        assert_eq!(messages(Input::Click, true, version), [WM_LBUTTONDBLCLK, WM_LBUTTONUP]);
    }
    assert_eq!(messages(Input::Enter, false, 4), [WM_MOUSEMOVE, NIN_POPUPOPEN]);
    assert_eq!(messages(Input::Click, false, 4), [WM_LBUTTONUP, NIN_SELECT]);
    assert_eq!(messages(Input::Click, false, 0), [WM_LBUTTONUP]);
}

// A tray menu lives in another process. While it owns focus the flyout
// cannot receive a second WM_ACTIVATE on an outside click.
pub struct MenuWatch {
    owner: u32,
    down: bool,
}

impl MenuWatch {
    pub fn new(owner: u32) -> Self { Self { owner, down: false } }

    fn outside_press(&mut self, down: bool, inside: impl FnOnce() -> bool) -> bool {
        let was_down = std::mem::replace(&mut self.down, down);
        down && !was_down && !inside()
    }

    pub fn dismiss(&mut self, panel: windows::Win32::Foundation::HWND) -> bool {
        use windows::Win32::Foundation::POINT;
        use windows::Win32::UI::{Input::KeyboardAndMouse::GetAsyncKeyState, WindowsAndMessaging::*};
        unsafe {
            if GetAsyncKeyState(0x1b) < 0 || (GetAsyncKeyState(0x12) < 0 && GetAsyncKeyState(9) < 0) {
                return true;
            }
            let down = [1, 2, 4].into_iter().any(|vk| GetAsyncKeyState(vk) < 0);
            let owner = self.owner;
            self.outside_press(down, || {
                let mut point = POINT::default();
                if GetCursorPos(&mut point).is_err() { return true; }
                let hit = GetAncestor(WindowFromPoint(point), GA_ROOT);
                if hit == panel { return true; }
                let mut buf = [0u16; 32];
                let n = GetClassNameW(hit, &mut buf).max(0) as usize;
                let native_menu = buf[..n].iter().copied().eq("#32768".encode_utf16());
                let popup = GetWindowLongPtrW(hit, GWL_STYLE) as u32 & WS_POPUP.0 != 0;
                native_menu || (popup && crate::shell::window_pid(hit) == owner)
            })
        }
    }
}

#[test]
fn tray_menu_click_does_not_become_an_outside_click_when_the_menu_disappears() {
    let mut watch = MenuWatch::new(5);
    for _ in 0..3 {
        assert!(!watch.outside_press(true, || true));
        assert!(!watch.outside_press(true, || false));
        assert!(!watch.outside_press(false, || false));
    }
    assert!(watch.outside_press(true, || false));
}

// A held mouse button follows neither a renewed callback nor a new
// registration that happens to use the same HWND, UID and GUID.
type Target = tray::Receiver;

pub struct TrayFly {
    opened: Instant,
    hosted: bool,
    shown: Vec<Option<Target>>,
    held: Option<Target>,
    pressed_grid: Vec<Option<Target>>,
    allow_pins: bool,
    editing: bool,
    pin_error: bool,
    pins: Vec<tray::order::Token>,
    pin_press: Option<PinPress>,
    drag: Option<Drag>,
    grid: tray::grid::Grid,
    ready: bool,
    hot: Option<(u32, Target)>,
    filter: Option<Box<search::Filter>>,
    recall: Option<crate::wechat::Session>,
}

impl TrayFly {
    pub fn new(order: &[tray::order::Token]) -> TrayFly {
        TrayFly {
            opened: Instant::now(),
            hosted: false,
            shown: Vec::new(),
            held: None,
            pressed_grid: Vec::new(),
            allow_pins: false,
            editing: false,
            pin_error: false,
            pins: vec![],
            pin_press: None,
            drag: None,
            grid: tray::grid::Grid::new(order),
            ready: false,
            hot: None,
            filter: None,
            recall: None,
        }
    }

    pub fn for_wechat(session: crate::wechat::Session, order: &[tray::order::Token]) -> TrayFly {
        TrayFly { recall: Some(session), ..Self::new(order) }
    }

    pub fn pin_controls(mut self, cfg: &crate::config::Config) -> Self {
        self.allow_pins = cfg.tray_favorites;
        self.pins = tray::pins::normalize(&cfg.tray_pins);
        self
    }
    // Separate from the notification grid. Also works for an offline app,
    // for which no native receiver or thumbnail currently exists.
    fn pin_pointer(&mut self, event: ItemPointer) -> Option<Cmd> {
        match event {
            ItemPointer::Down(id, p) => {
                if pin_slot(id)? >= self.pins.len() {
                    return None;
                }
                self.pin_press = Some(PinPress { id, start: p, at: p, dragging: false });
                self.grid.freeze(true);
            }
            ItemPointer::Move(p) => self.pin_press.as_mut()?.update(p),
            ItemPointer::Cancel => {
                self.pin_press.take()?;
                self.grid.freeze(false);
            }
            ItemPointer::Up(p, over) => {
                let mut held = self.pin_press.take()?;
                self.grid.freeze(false);
                held.update(p);
                let from = pin_slot(held.id)?;
                let Some(to) = over.and_then(pin_slot).filter(|&to| to < self.pins.len()) else { return Some(Cmd::None) };
                if from < self.pins.len() {
                    if held.id < ID_UNPIN && held.dragging && from != to {
                        let key = self.pins.remove(from);
                        self.pins.insert(to, key);
                    } else if held.id >= ID_UNPIN && !held.dragging && over == Some(held.id) {
                        self.pins.remove(from);
                    } else {
                        return Some(Cmd::None);
                    }
                    self.pin_error = false;
                    return Some(Cmd::TrayPins(self.pins.clone()));
                }
            }
        }
        Some(Cmd::None)
    }

    fn draw_pins(&self, ui: &mut Ui, y: f32) {
        let width = ui.w / tray::pins::MAX as f32;
        let drag = self.pin_press.as_ref().filter(|p| p.dragging && p.id < ID_UNPIN);
        tray::with_icons(|icons| {
            let icons = icons.as_deref().map(Vec::as_slice).unwrap_or_default();
            let cells = tray::presented(icons, Instant::now());
            let mut ghost = None;
            for (i, &key) in self.pins.iter().enumerate() {
                let x = i as f32 * width;
                let over = ui.hit(ID_PIN + i as u32, x, y, width - 18., 31.);
                let remove = ui.hit(ID_UNPIN + i as u32, x + width - 18., y, 17., 31.);
                let active = drag.is_some_and(|d| pin_slot(d.id) == Some(i));
                ui.fill(
                    x + 1.,
                    y,
                    width - 3.,
                    30.,
                    8.,
                    if (over || remove) && drag.is_some() {
                        (18, 109, 192, 210)
                    } else {
                        white(if over || active { 46 } else { 22 })
                    },
                );
                ui.text_mid(x + 5., y + 15., &(i + 1).to_string(), 10., 600, white(212), 10.);
                let image = tray::pins::index(key, &cells, icons).and_then(|j| icons[j].image.as_deref());
                if active {
                    ghost = image;
                }
                if let Some(img) = image.filter(|_| !active) {
                    ui.image(img, x + 16., y + 7., 16., 16.);
                } else {
                    ui.fill(x + 20., y + 14., 9., 2., 1., white(128));
                }
                ui.glyph(x + width - 10., y + 15., '\u{E711}', 9., white(if remove { 255 } else { 170 }));
            }
            if let Some(d) = drag {
                let x = d.at.0.clamp(12., ui.w - 12.);
                ui.fill(x - 12., y + 3., 24., 24., 7., (32, 48, 78, 251));
                if let Some(img) = ghost {
                    ui.image(img, x - 9., y + 6., 18., 18.);
                } else {
                    ui.fill(x - 4., y + 14., 8., 2., 1., white(184));
                }
            }
        });
    }

    fn dispatch(&self, target: Target, event: Input) {
        self.with_receiver(target, |ic| {
            for &msg in messages(event, crate::wechat::is_tray_receiver(ic.hwnd), ic.version) {
                tray::send_mouse(ic, msg);
            }
        });
    }

    fn leave_hover(&mut self) {
        // A repaint while the pointer stands still can replace a slot.
        // Only the receiver that got NIN_POPUPOPEN can get NIN_POPUPCLOSE.
        if let Some((_, target)) = self.hot.take() {
            self.dispatch(target, Input::Leave);
        }
    }

    fn live_pair(&self, a: Option<Target>, b: Option<Target>) -> bool {
        let (Some(a), Some(b)) = (a, b) else { return false };
        tray::with_icons(|icons| {
            let Some(icons) = icons else { return false };
            let current = tray::presented(icons, Instant::now());
            [a, b].iter().all(|target| {
                current.iter().any(|&i| {
                    let ic = &icons[i];
                    Target::of(ic) == *target && ic.active() && ic.owner_matches()
                })
            })
        })
    }

    fn with_icon(&self, id: u32, f: impl FnOnce(&Target)) {
        let Some(&Some(target)) = self.shown.get(id.wrapping_sub(ID_ICON) as usize) else { return };
        if let Some(filter)=self.filter.as_ref(){
            if !tray::with_icons(|icons|icons.is_some_and(|icons|icons.iter().any(|ic|Target::of(ic)==target && filter.still_matches(id,ic)))){return;}
        }
        self.with_receiver(target, f);
    }

    fn with_receiver(&self, target: Target, f: impl FnOnce(&Target)) {
        // Release the host borrow before dispatch: same-thread callbacks
        // can synchronously recreate or delete an icon.
        let live = tray::with_icons(|icons| {
            let Some(icons) = icons else {
                return false;
            };
            tray::presented(icons, Instant::now())
                .into_iter()
                .any(|i| Target::of(&icons[i]) == target && icons[i].actionable())
        });
        if live {
            f(&target);
        }
    }
}

impl Content for TrayFly {
    fn width(&self) -> f32 {
        5.0 * CELL + 2.0 * 14.0 + 2.0 * 13.0 + 4.0
    }

    fn opened(&mut self, hwnd: isize) {
        crate::taskbar::end_native_tray();
        self.hosted = tray::start(hwnd, &mut self.grid);
        self.opened = Instant::now();
    }

    fn closing(&mut self) {
        self.leave_hover();
        self.filter=None;
        if self.hosted && self.ready {
            self.grid.remember();
        }
        let shown: Vec<_> = self.shown.iter().flatten().map(|t| (t.hwnd, t.uid, t.guid)).collect();
        tray::stop(&shown);
    }

    fn period_ms(&self) -> u32 {
        // repaint while "Loading…" can still turn into "Nothing running"
        if self.recall.is_some() { 120 } else { 500 }
    }

    fn data(&mut self) {
        self.ready = true;
    }

    fn animating(&self) -> bool {
        self.filter.is_none() && crate::flyout::motion() && (self.grid.fading() || self.drag.as_ref().is_some_and(Drag::moving))
    }

    fn tick(&mut self) {
        // A periodic fallback also covers a failed timer or a quiet desktop.
        self.ready |= self.opened.elapsed().as_millis() >= 200;
        // Let the receiver finish NIM_ADD and NIM_SETVERSION before choosing the message layout.
        if self.recall.is_some_and(|s| self.opened.elapsed().as_millis() > 1400 || s.invoke_tray()) {
            self.recall = None;
        }
    }

    fn draw(&mut self, ui: &mut Ui) -> f32 {
        let w = ui.w;
        let mut shown=std::mem::take(&mut self.shown);
        shown.clear();
        let h = tray::with_icons(|icons| {
            let now = Instant::now();
            let icons = icons.map(|v| v.as_slice()).unwrap_or_default();
            let elapsed = self.opened.elapsed().as_millis() as u64;
            let visible = if self.ready { tray::presented(icons, now) } else { Vec::new() };
            if self.ready { self.grid.update(icons, &visible, elapsed); }
            if let Some(filter)=self.filter.as_mut(){
                shown.extend((0..self.grid.len()).map(|i|self.grid.index(i).and_then(|k|icons.get(k))
                    .filter(|ic|ic.active() && ic.actionable()).map(Target::of)));
                return filter.draw(ui,&self.grid,icons,&shown);
            }
            let n = visible.len();
            let drag = self.drag.as_ref().filter(|d| d.active);
            let hot_tip = self.hot.and_then(|(id,_)| self.grid.index(id.wrapping_sub(ID_ICON) as usize))
                .and_then(|i| icons.get(i))
                .map(|i| i.tip.lines().next().map(str::trim).filter(|t| !t.is_empty()).unwrap_or(&i.name))
                .filter(|t| !t.is_empty());
            let title = match drag {
                None if self.pin_press.as_ref().is_some_and(|p|p.dragging && p.id<ID_UNPIN)=>crate::i18n::t("Drag to reorder"),
                None if self.editing && self.pin_error=>crate::i18n::t("Full or ambiguous icon"),
                None if self.editing=>crate::i18n::t("Click icons to pin or unpin"),
                Some(d) if d.to.is_some() && d.to != Some(d.from) => crate::i18n::t("Release to place"),
                Some(_) => crate::i18n::t("Release to cancel"),
                None => hot_tip.unwrap_or_else(|| crate::i18n::t("Background apps")),
            };
            let label = drag.and_then(|d| d.to)
                .map_or_else(|| n.to_string(), |i| format!("{} / {}", i + 1, self.grid.len()));
            let can_sort = if self.editing {
                self.pins.len() > 1 && self.pin_press.is_none() && !self.pin_error
            } else {
                n > 1 && hot_tip.is_none() && drag.is_none()
            };
            // In edit mode the pin count is already on the Done button.
            // Prefer a short drag hint if this language fits on one line.
            let counter = if self.editing { 0. } else { ui.text_w(&label, 11.5, 400) + 42. };
            if !self.editing {
                let active=ui.hit(search::OPEN, w-26.,-2.,26.,23.);
                if active{ui.fill(w-26.,-2.,26.,23.,7.,white(35));}
                ui.glyph(w-13.,9.5,'',13.,white(if active{255}else{200}));
            }
            if n > 0 && !self.editing {
                ui.text_mid(w - counter + 11., 9., &label, 11.5, 400, white(160), counter - 40.);
            }
            if can_sort {
                let hint = crate::i18n::t("Drag to reorder");
                let size = if self.editing { 10. } else { 10.5 };
                let width = ui.text_w(hint, size, 400);
                if width + ui.text_w(title, 13., 600) + counter + 12. < w {
                    ui.text_mid(w - counter - width - 2., 9., hint, size, 400, white(184), width + 1.);
                }
            }
            ui.text_mid(2., 9., title, 13., 600, white(242), w - counter - 4.);
            let mut y = TOP;
            if n == 0 && (!self.hosted || self.grid.len()==0) {
                let msg = if !self.hosted {
                    crate::i18n::t("The notification area could not be hosted.")
                } else if self.opened.elapsed().as_secs_f32() < 1.4 {
                    crate::i18n::t("Loading…")
                } else {
                    crate::i18n::t("Nothing running in the background.")
                };
                y += 6.0;
                let lh = ui.text_wrap(4.0, y, msg, 12.0, 400, white(0x80), w - 8.0);
                return y + lh + 2.0;
            }
            if let Some(to)=drag.and_then(|d|d.to) {
                let (x,y)=drag::origin(to);
                ui.fill(x+3.,y+2.,CELL-6.,ROW-4.,9.,(82,162,252,65));
                ui.outline(x+3.,y+2.,CELL-6.,ROW-4.,9.,1.3,(117,201,255,236));
            }
            for i in 0..self.grid.len() {
                let (sx,sy)=drag::origin(i);
                let (cx,cy)=drag.map_or((sx,sy),|d| d.position(i,now));
                let Some(ic) = self.grid.index(i).and_then(|index| icons.get(index)) else {
                    ui.fill(cx+(CELL-16.)*0.5,cy+(ROW-16.)*0.5,16.,16.,5.,white(22));
                    shown.push(None);
                    continue;
                };
                shown.push(ic.active().then_some(Target::of(ic)));
                let id = ID_ICON + i as u32;
                if ic.active() && ui.hit(id,sx,sy,CELL,ROW) && drag.is_none() {
                    ui.fill(cx,cy,CELL,ROW,9.,white(0x24));
                }
                if drag.is_some_and(|d|d.from==i) {continue;}
                if let Some(img)=&ic.image {
                    let x=cx+(CELL-20.)/2.;
                    let y=cy+(ROW-20.)/2.;
                    let alpha=if crate::flyout::motion() {self.grid.opacity(i,elapsed)} else {1.};
                    if alpha < 1. {
                        ui.layer(x,y,20.,20.,alpha,1.,[0.;4], |ui| ui.image(img,x,y,20.,20.));
                    } else {
                        ui.image(img,x,y,20.,20.);
                    }
                }
                if self.editing {
                    if let Some(rank)=self.pins.iter().position(|k|tray::pins::matches_pin(*k,ic.preference)){
                        ui.outline(cx+3.,cy+1.,CELL-6.,ROW-2.,8.,1.4,(96,198,252,255));
                        ui.fill(cx+CELL-15.,cy,14.,14.,7.,(27,102,178,255));
                        ui.text_mid(cx+CELL-11.,cy+7.,&(rank+1).to_string(),9.,700,white(255),11.);
                    }
                }
            }
            y+=self.grid.len().div_ceil(COLS) as f32 * ROW;
            if let Some(d)=drag {
                if let Some(img)=self.grid.index(d.from).and_then(|i|icons.get(i))
                    .filter(|ic| ic.active() && Some(Target::of(ic))==self.held)
                    .and_then(|ic|ic.image.as_ref()) {
                    let x=d.at.0.clamp(17., w-17.);
                    let y=d.at.1.clamp(TOP+16., (y-16.).max(TOP+16.));
                    ui.fill(x-17.,y-14.,34.,34.,10.,(0,0,0,64));
                    ui.fill(x-16.,y-16.,32.,32.,9.,(35,45,60,225));
                    ui.outline(x-16.,y-16.,32.,32.,9.,1.,white(144));
                    ui.image(img,x-12.,y-12.,24.,24.);
                }
            }
            y
        });
        self.shown = shown;
        if self.filter.is_some(){return h+2.;}
        let mut y=h+9.;
        if self.allow_pins {
            if self.editing && !self.pins.is_empty(){
                self.draw_pins(ui,y);
                y+=36.;
            }
            let width=if self.editing{w*0.57}else{w};
            let over=ui.hit(ID_EDIT_PINS,0.,y,width,29.);
            ui.fill(0.,y,width,29.,9.,if self.editing{(18,109,192,210)}else{white(if over{46}else{19})});
            let label=format!("{}  ·  {} / 4",crate::i18n::t(if self.editing{"Done pinning"}else{"Pin to menu bar"}),self.pins.len());
            ui.text_mid(10.,y+14.5,&label,12.,500,white(246),width-16.);
            if self.editing {
                let x=width+4.;
                let hover=ui.hit(ID_RESET_PINS,x,y,w-x,29.);
                ui.fill(x,y,w-x,29.,9.,white(if hover{46}else{19}));
                ui.text_mid(x+9.,y+14.5,crate::i18n::t("Clear pins"),11.5,500,white(245),w-x-12.);
            }
            y+=36.;
        }
        ui.line(2.,y-3.,w-2.,y-3.,0.8,white(36));
        let hover=ui.hit(ID_NATIVE,0.,y,w,34.) && self.drag.is_none();
        ui.fill(0.,y,w,34.,10.,white(if hover{46}else{19}));
        ui.glyph(17.,y+17.,'\u{ECAA}',14.,(139,203,255,255));
        ui.text_mid(32.,y+17.,crate::i18n::t("Windows notification area"),12.5,500,white(240),w-53.);
        ui.glyph(w-13.,y+17.,'\u{E76C}',10.,white(176));
        y+39.+ui.text_wrap(4.,y+39.,crate::i18n::t("Missing an icon? For 20 seconds, use the right end of the taskbar."),11.5,400,white(178),w-8.)
    }

    fn placed(&mut self, spots: &[Spot], origin: (i32, i32), dpi: f32) {
        let shown = &self.shown;
        tray::with_icons(|icons| {
            let Some(icons) = icons else { return };
            for s in spots.iter().filter(|s| s.id >= ID_ICON) {
                let Some(&Some(target)) = shown.get((s.id - ID_ICON) as usize) else { continue };
                if let Some(ic) = icons.iter_mut().find(|i| Target::of(i) == target) {
                    let (l, t) = (origin.0 + (s.x * dpi) as i32, origin.1 + (s.y * dpi) as i32);
                    ic.place = windows::Win32::Foundation::RECT { left: l, top: t, right: l + (s.w * dpi) as i32, bottom: t + (s.h * dpi) as i32 };
                }
            }
        });
    }

    fn hover(&mut self, id: Option<u32>) {
        if self.drag.is_some() || self.editing || self.filter.is_some() {
            return;
        }
        let hot = id.and_then(|i| {
            let slot = i.checked_sub(ID_ICON)? as usize;
            self.shown.get(slot)?.map(|receiver| (i, receiver))
        });
        if hot == self.hot {
            return;
        }
        self.leave_hover();
        self.hot = hot;
        if let Some((_, receiver)) = hot {
            self.dispatch(receiver, Input::Enter);
        }
    }

    fn press(&mut self, id: u32, _fx: f32) {
        self.recall = None;
        self.held = self.shown.get(id.wrapping_sub(ID_ICON) as usize).copied().flatten();
    }

    fn item_pointer(&mut self, event: ItemPointer) -> Option<Cmd> {
        if let Some(filter)=self.filter.as_mut(){
            match event {
                ItemPointer::Down(id,p)=>filter.press(id,p),
                ItemPointer::Move(p)=>filter.drag(p),
                ItemPointer::Cancel=>{filter.release();self.held=None;},
                ItemPointer::Up(p,over)=>{
                    filter.drag(p);
                    if let Some(id)=filter.release().filter(|&id|over==Some(id)){
                        return Some(self.click(id,0.5));
                    }
                    self.held=None;
                }
            }
            return Some(Cmd::None);
        }
        if self.editing {
            return self.pin_pointer(event);
        }
        match event {
            ItemPointer::Down(id, p) => {
                self.held?;
                let from = id.checked_sub(ID_ICON)? as usize;
                self.pressed_grid.clone_from(&self.shown);
                self.drag = Some(Drag::new(from, p));
                self.grid.freeze(true);
                self.leave_hover();
            }
            ItemPointer::Move(p) => self.drag.as_mut()?.update(p, &self.shown),
            ItemPointer::Cancel => {
                self.drag.take()?;
                self.pressed_grid.clear();
                self.held = None;
                self.grid.freeze(false);
            }
            ItemPointer::Up(p, over) => {
                let mut d = self.drag.take()?;
                let original = std::mem::take(&mut self.pressed_grid);
                self.grid.freeze(false);
                d.update(p, &self.shown);
                let id = ID_ICON + d.from as u32;
                if !d.active && over == Some(id) {
                    return Some(self.click(id, 0.5));
                }
                let held = self.held.take();
                if let Some(to) = d.to.filter(|&i| i != d.from) {
                    let shown = |i| self.shown.get(i).copied().flatten();
                    // The last notification may be newer than the last paint.
                    // Revalidate both ends against the current presented receivers.
                    if held.is_some()
                        && held == shown(d.from)
                        && original.get(to).copied().flatten() == shown(to)
                        && self.live_pair(held, shown(to))
                    {
                        if let Some(order) = self.grid.move_to(d.from, to) {
                            return Some(Cmd::TrayOrder(order));
                        }
                    }
                }
            }
        }
        Some(Cmd::None)
    }

    fn click(&mut self, id: u32, _fx: f32) -> Cmd {
        if id==search::OPEN && !self.editing && self.drag.is_none(){
            self.leave_hover();
            self.held=None;
            self.recall=None;
            self.filter=Some(Box::default());
            return Cmd::None;
        }
        if let Some(filter)=self.filter.as_mut(){
            match id{
                search::BACK=>self.filter=None,
                search::CLEAR=>filter.clear(),
                search::PREV=>filter.scroll(6*120),
                search::NEXT=>filter.scroll(-6*120),
                _ if id>=ID_ICON=>{},
                _=>return Cmd::None,
            }
            if id<ID_ICON {self.held=None;return Cmd::None;}
        }
        if id == ID_NATIVE {
            return Cmd::NativeTray;
        }
        if self.allow_pins && id == ID_EDIT_PINS {
            self.editing = !self.editing;
            self.pin_error = false;
            self.leave_hover();
            return Cmd::None;
        }
        if self.editing && id == ID_RESET_PINS {
            self.pins.clear();
            self.pin_error = false;
            return Cmd::TrayPins(vec![]);
        }
        if id < ID_ICON {
            return Cmd::None;
        }
        // A registration can disappear or change callback while held.
        let Some(held) = self.held.take() else { return Cmd::None };
        if self.shown.get((id - ID_ICON) as usize) != Some(&Some(held)) {
            return Cmd::None;
        }
        if !self.live_pair(Some(held), Some(held)) {
            return Cmd::None;
        }
        if self.editing {
            let token = tray::with_icons(|v| {
                let v = v?;
                let ic = v.iter().find(|ic| Target::of(ic) == held && ic.active() && ic.owner_matches())?;
                if !ic.pin_allowed || !ic.actionable() {
                    return None;
                }
                let count = tray::presented(v, Instant::now())
                    .into_iter()
                    .filter(|&j| v[j].active() && tray::pins::matches_pin(v[j].preference, ic.preference))
                    .count();
                (count == 1).then_some(ic.preference)
            });
            self.pin_error = !token.is_some_and(|key| tray::pins::toggle(&mut self.pins, key));
            return if self.pin_error { Cmd::None } else { Cmd::TrayPins(self.pins.clone()) };
        }
        // Delay even WM_LBUTTONDOWN until an ordinary click is certain.
        let mut invoked = false;
        self.with_icon(id, |ic| {
            invoke_icon(ic, false);
            invoked = true;
        });
        if !invoked {
            return Cmd::None;
        }
        // a left click usually opens the app's window: get out of its way
        Cmd::Close
    }

    fn tray_search(&self)->bool{self.filter.is_some()}

    fn char(&mut self,c:char)->Cmd{
        if let Some(filter)=self.filter.as_mut(){filter.input(c);}
        Cmd::None
    }

    fn key(&mut self,vk:u32)->Cmd{
        let Some(filter)=self.filter.as_mut() else{return Cmd::None;};
        if vk==13{
            if let Some((id,target))=filter.choice(){
                self.held=Some(target);
                return self.click(id,0.5);
            }
        }else{filter.arrows(vk);}
        Cmd::None
    }

    fn wheel(&mut self,delta:i32){
        if let Some(filter)=self.filter.as_mut(){filter.scroll(delta);}
    }

    fn escape(&mut self)->Cmd{
        if let Some(filter)=self.filter.as_mut(){
            if filter.text.is_empty(){self.filter=None;}else{filter.clear();}
            self.held=None;
            Cmd::None
        }else{Cmd::Close}
    }

    fn right_press(&mut self,id:Option<u32>){
        if let Some(filter)=self.filter.as_mut(){
            filter.right_down(id.and_then(|id|Some((id,(*self.shown.get(id.checked_sub(ID_ICON)? as usize)?)?))));
        }
    }

    fn right_click(&mut self, id: u32) -> Cmd {
        if let Some(filter)=self.filter.as_mut(){
            let Some((from,target))=filter.right_up() else{return Cmd::None;};
            if from!=id || !filter.visible(id,target) {return Cmd::None;}
        }
        if self.editing {
            return Cmd::None;
        }
        self.recall = None;
        let mut result = Cmd::None;
        self.with_icon(id, |ic| {
            let owner = crate::shell::window_pid(windows::Win32::Foundation::HWND(ic.hwnd as usize as *mut _));
            if owner != ic.pid {
                return;
            }
            result = Cmd::TrayMenu(owner);
            tray::send_mouse(ic, WM_RBUTTONDOWN);
            tray::send_mouse(ic, WM_RBUTTONUP);
            if ic.version >= 3 {
                tray::send_mouse(ic, WM_CONTEXTMENU);
            }
        });
        result
    }
}

#[test]
fn native_tray_is_reachable_even_when_there_are_no_registered_icons(){
    let mut panel=TrayFly::new(&[]);
    let (_,hit)=crate::flyout::pointer_preview(&mut panel,1.25,None,None);
    assert!(hit.iter().any(|s|s.id==ID_NATIVE));
    assert!(matches!(panel.click(ID_NATIVE,0.),Cmd::NativeTray));
}

#[test]
fn pin_editor_is_explicit_and_never_sends_icon_actions() {
    let cfg = crate::config::Config::default();
    let mut fly = TrayFly::new(&[]).pin_controls(&cfg);
    assert!(matches!(fly.click(ID_EDIT_PINS, 0.), Cmd::None));
    assert!(fly.editing);
    assert!(matches!(fly.right_click(ID_ICON), Cmd::None));
    fly.pins.push([123, 3, 45]);
    assert!(matches!(fly.click(ID_RESET_PINS,0.),Cmd::TrayPins(v) if v.is_empty()));
    assert!(matches!(fly.click(ID_EDIT_PINS, 0.), Cmd::None));
    assert!(!fly.editing && fly.pins.is_empty());
}

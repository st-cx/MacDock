//! The ^ extra (port of TrayFlyout.cs): the notification area icons in a grid. Hosting starts when the flyout
//! opens (apps answer TaskbarCreated within a moment and the grid fills live) and stops when it closes.

use std::time::Instant;

use crate::flyout::{white, Cmd, Content, ItemPointer, Spot, Ui};
use crate::tray;

mod drag;
use drag::{Drag, CELL, COLS, ROW, TOP};
const ID_ICON: u32 = 100;
const ID_NATIVE:u32=91;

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

pub fn invoke_icon(ic:&tray::Icon, right:bool) {
    if right {
        tray::send_mouse(ic,WM_RBUTTONDOWN);
        tray::send_mouse(ic,WM_RBUTTONUP);
        if ic.version>=3 {tray::send_mouse(ic,WM_CONTEXTMENU);}
        return;
    }
    let wechat=crate::wechat::is_tray_receiver(ic.hwnd);
    for event in [Input::Press,Input::Click] {
        for &msg in messages(event,wechat,ic.version){tray::send_mouse(ic,msg);}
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

/// A held mouse button must not follow a slot to a new receiver. A GUID
/// can change owner and a (HWND, uID) can change callback without moving.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Target {
    hwnd: u32,
    uid: u32,
    guid: Option<windows::core::GUID>,
    callback: u32,
    version: u32,
}

impl Target {
    fn of(ic: &tray::Icon) -> Self {
        Self { hwnd: ic.hwnd, uid: ic.uid, guid: ic.guid, callback: ic.callback, version: ic.version }
    }
}

pub struct TrayFly {
    opened: Instant,
    hosted: bool,
    shown: Vec<Option<Target>>,
    held: Option<Target>,
    drag: Option<Drag>,
    grid: tray::grid::Grid,
    ready: bool,
    hot: Option<u32>,
    recall: Option<crate::wechat::Session>,
}

impl TrayFly {
    pub fn new(order: &[tray::order::Token]) -> TrayFly {
        TrayFly { opened: Instant::now(), hosted: false, shown: Vec::new(), held: None, drag: None, grid: tray::grid::Grid::new(order), ready: false, hot: None, recall: None }
    }

    pub fn for_wechat(session: crate::wechat::Session, order: &[tray::order::Token]) -> TrayFly {
        TrayFly { recall: Some(session), ..Self::new(order) }
    }

    fn dispatch(&self, id: u32, event: Input) -> bool {
        let mut matched = false;
        self.with_icon(id, |ic| {
            matched = true;
            for &msg in messages(event, crate::wechat::is_tray_receiver(ic.hwnd), ic.version) {
                tray::send_mouse(ic, msg);
            }
        });
        matched
    }

    fn live_pair(&self, a: Option<Target>, b: Option<Target>) -> bool {
        let (Some(a),Some(b))=(a,b) else {return false};
        tray::with_icons(|icons| {
            let Some(icons)=icons else {return false};
            let current=tray::presented(icons,Instant::now());
            [a,b].iter().all(|target| current.iter().any(|&i| {
                let ic=&icons[i];
                Target::of(ic)==*target && ic.active() && ic.owner_matches()
            }))
        })
    }

    fn with_icon(&self, id: u32, f: impl FnOnce(&tray::Icon)) {
        let Some(&Some(target)) = self.shown.get(id.wrapping_sub(ID_ICON) as usize) else { return };
        tray::with_icons(|icons| {
            if let Some(ic) = icons.and_then(|v| v.iter().find(|i| Target::of(i) == target && i.active() && i.owner_matches())) {
                f(ic);
            }
        });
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
        if let Some(id) = self.hot.take() {
            self.dispatch(id, Input::Leave);
        }
        if self.hosted && self.ready { self.grid.remember(); }
        let shown: Vec<_>=self.shown.iter().flatten().map(|t|(t.hwnd,t.uid)).collect();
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
        crate::flyout::motion() && (self.grid.fading() || self.drag.as_ref().is_some_and(Drag::moving))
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
        let mut shown = Vec::new();
        let h = tray::with_icons(|icons| {
            let now = Instant::now();
            let icons = icons.map(|v| v.as_slice()).unwrap_or_default();
            let elapsed = self.opened.elapsed().as_millis() as u64;
            let visible = if self.ready { tray::presented(icons, now) } else { Vec::new() };
            if self.ready { self.grid.update(icons, &visible, elapsed); }
            let n = visible.len();
            let drag = self.drag.as_ref().filter(|d| d.active);
            let hot_tip = self.hot.and_then(|id| self.grid.index(id.wrapping_sub(ID_ICON) as usize))
                .and_then(|i| icons.get(i))
                .map(|i| i.tip.lines().next().map(str::trim).filter(|t| !t.is_empty()).unwrap_or(&i.name))
                .filter(|t| !t.is_empty());
            let title = match drag {
                Some(d) if d.to.is_some() && d.to != Some(d.from) => crate::i18n::t("Release to place"),
                Some(_) => crate::i18n::t("Release to cancel"),
                None => hot_tip.unwrap_or_else(|| crate::i18n::t("Background apps")),
            };
            let label = drag.and_then(|d|d.to).map_or_else(||n.to_string(), |i|format!("{} / {}", i+1, self.grid.len()));
            let cw=ui.text_w(&label,11.5,400);
            if n > 0 {
                ui.text_mid(w-2.-cw,9.,&label,11.5,400,white(160),cw+2.);
            }
            if n > 1 && hot_tip.is_none() && drag.is_none() {
                let hint=crate::i18n::t("Drag to reorder");
                let width=ui.text_w(hint,10.5,400);
                if width + ui.text_w(title,13.,600) + cw + 26. < w {
                    ui.text_mid(w-cw-13.-width,9.,hint,10.5,400,white(160),width+1.);
                }
            }
            ui.text_mid(2.,9.,title,13.,600,white(242),w-cw-12.);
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
        let y=h+9.;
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
        if self.drag.is_some() { return; }
        let id = id.filter(|&i| i >= ID_ICON);
        if id == self.hot {
            return;
        }
        if let Some(old) = self.hot {
            self.dispatch(old, Input::Leave);
        }
        self.hot = id;
        if let Some(new) = id {
            self.dispatch(new, Input::Enter);
        }
    }

    fn press(&mut self, id: u32, _fx: f32) {
        self.recall = None;
        self.held = self.shown.get(id.wrapping_sub(ID_ICON) as usize).copied().flatten();
    }

    fn item_pointer(&mut self, event: ItemPointer) -> Option<Cmd> {
        match event {
            ItemPointer::Down(id,p) => {
                self.held?;
                let from = id.checked_sub(ID_ICON)? as usize;
                self.drag=Some(Drag::new(from,p));
                self.grid.freeze(true);
                if let Some(old)=self.hot.take() { self.dispatch(old,Input::Leave); }
            }
            ItemPointer::Move(p) => self.drag.as_mut()?.update(p,&self.shown),
            ItemPointer::Cancel => {
                self.drag.take()?;
                self.held=None;
                self.grid.freeze(false);
            }
            ItemPointer::Up(p,over) => {
                let mut d=self.drag.take()?;
                self.grid.freeze(false);
                d.update(p,&self.shown);
                let id=ID_ICON+d.from as u32;
                if !d.active && over==Some(id) {
                    return Some(self.click(id,0.5));
                }
                let held=self.held.take();
                if let Some(to)=d.to.filter(|&i| i!=d.from) {
                    let shown = |i| self.shown.get(i).copied().flatten();
                    // The last notification may be newer than the last paint.
                    // Revalidate both ends against the current presented receivers.
                    if held.is_some() && held==shown(d.from) && self.live_pair(held,shown(to)) {
                        if let Some(order)=self.grid.move_to(d.from,to) {
                            return Some(Cmd::TrayOrder(order));
                        }
                    }
                }
            }
        }
        Some(Cmd::None)
    }

    fn click(&mut self, id: u32, _fx: f32) -> Cmd {
        if id==ID_NATIVE{return Cmd::NativeTray;}
        if id < ID_ICON {
            return Cmd::None;
        }
        // A registration can disappear or change callback while held.
        let Some(held) = self.held.take() else { return Cmd::None };
        if self.shown.get((id-ID_ICON) as usize) != Some(&Some(held)) { return Cmd::None; }
        if !self.live_pair(Some(held),Some(held)) { return Cmd::None; }
        // Delay even WM_LBUTTONDOWN until an ordinary click is certain.
        let mut invoked=false;
        self.with_icon(id, |ic| { invoke_icon(ic,false); invoked=true; });
        if !invoked {return Cmd::None;}
        // a left click usually opens the app's window: get out of its way
        Cmd::Close
    }

    fn right_click(&mut self, id: u32) -> Cmd {
        self.recall = None;
        let mut result = Cmd::None;
        self.with_icon(id, |ic| {
            let owner = crate::shell::window_pid(windows::Win32::Foundation::HWND(ic.hwnd as usize as *mut _));
            if owner != 0 && ic.callback != 0 { result = Cmd::TrayMenu(owner); }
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

//! A reversible two-window layout, local to one monitor. Never edit groups
//! or use global snap shortcuts. The property disappears with the native HWND.
use super::*;
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONULL};

const TOKEN: windows::core::PCWSTR = w!("MacDock.Stage.TemporaryPair");
pub(super) const VERIFY: usize = 10;
static NEXT: AtomicUsize = AtomicUsize::new(1);

pub(super) fn forget_orphan(h: HWND) {
    unsafe {
        if !GetPropW(h, TOKEN).is_invalid() {
            let _ = RemovePropW(h, TOKEN);
        }
    }
}

fn tiles(screen: RECT, work: RECT, gap: i32, scale: f32) -> Option<[RECT; 2]> {
    if !scale.is_finite()
        || scale <= 0.
        || gap < 0
        || width(work).saturating_sub(gap) < (640. * scale).ceil() as i32
        || height(work) < (255. * scale).ceil() as i32
        || !contains(
            screen,
            POINT {
                x: work.left,
                y: work.top,
            },
        )
        || work.right > screen.right
        || work.bottom > screen.bottom
    {
        return None;
    }
    // WINDOWPLACEMENT uses workspace coordinates for non-tool windows.
    let w = (width(work) - gap) / 2;
    Some([
        rect(screen.left, screen.top, w, height(work)),
        rect(
            screen.left + w + gap,
            screen.top,
            width(work) - w - gap,
            height(work),
        ),
    ])
}

fn work_area(screen: RECT) -> Option<RECT> {
    unsafe {
        let m = MonitorFromPoint(
            POINT {
                x: screen.left + width(screen) / 2,
                y: screen.top + height(screen) / 2,
            },
            MONITOR_DEFAULTTONULL,
        );
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        (GetMonitorInfoW(m, &mut info).as_bool() && info.rcMonitor == screen).then_some(info.rcWork)
    }
}

fn placement(h: HWND) -> Option<WINDOWPLACEMENT> {
    let mut place = WINDOWPLACEMENT {
        length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
        ..Default::default()
    };
    unsafe { GetWindowPlacement(h, &mut place) }.ok()?;
    Some(place)
}

fn resizable(id: Id) -> bool {
    id.valid() && unsafe { eligible(id.0) && GetWindowLongW(id.0, GWL_STYLE) as u32 & WS_THICKFRAME.0 != 0 }
}

fn near(a: RECT, b: RECT) -> bool {
    a.left.abs_diff(b.left) <= 4
        && a.top.abs_diff(b.top) <= 4
        && a.right.abs_diff(b.right) <= 4
        && a.bottom.abs_diff(b.bottom) <= 4
}

struct Side {
    id: Id,
    before: WINDOWPLACEMENT,
    parked: bool,
    target: RECT,
    token: usize,
    changed: bool,
}

impl Side {
    fn prepare(e: &Entry, target: RECT) -> Option<Self> {
        let id = e.id;
        if !resizable(id) || unsafe { !GetPropW(id.0, TOKEN).is_invalid() } {
            return None;
        }
        let parked = id.marked();
        if unsafe { IsIconic(id.0).as_bool() } != parked {
            return None;
        }
        let mut before = placement(id.0)?;
        if parked {
            if let Some(original) = e.layout {
                before = original;
            } else {
                before.showCmd = if before.flags.0 & WPF_RESTORETOMAXIMIZED.0 != 0 {
                    SW_SHOWMAXIMIZED.0 as u32
                } else {
                    SW_SHOWNOACTIVATE.0 as u32
                };
            }
        }
        let token = NEXT.fetch_add(1, Ordering::Relaxed).max(1);
        unsafe { SetPropW(id.0, TOKEN, HANDLE(token as *mut _)) }.ok()?;
        Some(Self {
            id,
            before,
            parked,
            target,
            token,
            changed: false,
        })
    }

    fn owned(&self) -> bool {
        self.id.valid() && unsafe { GetPropW(self.id.0, TOKEN) }.0 as usize == self.token
    }

    fn place(&mut self) -> bool {
        if !self.owned()
            || self.id.marked() != self.parked
            || unsafe { IsIconic(self.id.0).as_bool() } != self.parked
        {
            return false;
        }
        let mut next = self.before;
        next.rcNormalPosition = self.target;
        next.flags = WPF_ASYNCWINDOWPLACEMENT;
        next.showCmd = SW_SHOWNOACTIVATE.0 as u32;
        unsafe {
            if SetWindowPlacement(self.id.0, &next).is_err() {
                return false;
            }
            self.changed = true;
            if self.parked {
                let _ = RemovePropW(self.id.0, MARK);
            }
        }
        true
    }

    fn intact(&self) -> bool {
        self.owned()
            && unsafe {
                IsWindowVisible(self.id.0).as_bool()
                    && !IsIconic(self.id.0).as_bool()
                    && !IsZoomed(self.id.0).as_bool()
            }
            && placement(self.id.0).is_some_and(|p| near(p.rcNormalPosition, self.target))
    }

    fn finish(&mut self, repark: bool) {
        if !self.changed || !self.owned() {
            return;
        }
        self.changed = false;
        let mut after = self.before;
        let was_max = after.showCmd == SW_SHOWMAXIMIZED.0 as u32;
        after.flags = WPF_ASYNCWINDOWPLACEMENT;
        unsafe {
            let park = repark
                && self.parked
                && SetPropW(self.id.0, MARK, HANDLE(self.id.1 as usize as *mut _)).is_ok();
            if park {
                if was_max {
                    after.flags |= WPF_RESTORETOMAXIMIZED;
                }
                after.showCmd = SW_SHOWMINNOACTIVE.0 as u32;
            } else if !was_max {
                after.showCmd = SW_SHOWNOACTIVATE.0 as u32;
            }
            if SetWindowPlacement(self.id.0, &after).is_err() && park {
                let _ = RemovePropW(self.id.0, MARK);
            }
        }
    }
}
impl Drop for Side {
    fn drop(&mut self) {
        // Roll back partially applied layouts as well as the normal shutdown path.
        self.finish(false);
        if self.owned() {
            unsafe {
                let _ = RemovePropW(self.id.0, TOKEN);
            }
        }
    }
}

pub(super) struct Pair {
    sides: [Side; 2],
    settled: bool,
}

impl Pair {
    fn new(a: &Entry, b: &Entry, slots: [RECT; 2]) -> Option<Self> {
        if a.id == b.id || a.id.marked() {
            return None;
        }
        let mut sides = [Side::prepare(a, slots[0])?, Side::prepare(b, slots[1])?];
        if !sides.iter_mut().all(Side::place) {
            for s in &mut sides {
                s.finish(true);
            }
            return None;
        }
        let settled = sides.iter().all(Side::intact);
        Some(Self { sides, settled })
    }

    pub(super) fn contains(&self, h: HWND) -> bool {
        self.sides.iter().any(|s| s.id.0 == h && s.owned())
    }

    pub(super) fn finish(mut self, repark: bool) {
        for s in &mut self.sides {
            // A manual move, maximize or minimize supersedes us. Do not undo it.
            if self.settled && !s.intact() {
                s.changed = false;
            }
            s.finish(repark);
        }
    }

    // EXITSIZEMOVE is explicit user intent even if a target app has not
    // processed the initial placement request on its own UI queue yet.
    fn manual_move(&mut self, h: HWND) -> bool {
        let Some(s) = self.sides.iter_mut().find(|s| s.id.0 == h && s.owned()) else {
            return false;
        };
        if s.intact() {
            return false;
        }
        s.changed = false;
        true
    }
}

impl Rail {
    // Keep normal edge navigation. The same Ctrl-click toggles the
    // original positions, with no separate overlay or permanent hit target.
    pub(super) fn toggle_pair(&mut self, id: Id) {
        if !PAIR_ENABLED.get() || self.blocked || !id.valid() {
            return;
        }
        if let Some(existing) = self.pair.as_ref() {
            let restore = existing.contains(id.0);
            self.end_pair(true);
            if restore {
                return;
            }
        }
        self.start_pair(id);
    }

    pub(super) fn start_pair(&mut self, id: Id) -> bool {
        if !PAIR_ENABLED.get()
            || !self.engaged
            || self.blocked
            || self.flight.is_some()
            || self.direct.is_some()
            || self.pair.is_some()
            || self.peek.is_some()
        {
            return false;
        }
        let Some(work) = work_area(self.screen) else {
            return false;
        };
        let Some(targets) = tiles(self.screen, work, self.px(10.), self.scale) else {
            return false;
        };
        let Some(active) = self.groups.first().and_then(|g| g.first()) else {
            return false;
        };
        let Some(side) = self.groups.iter().skip(1).flatten().find(|w| w.id == id) else {
            return false;
        };
        // Cards can outlive a move to another monitor or an F11 transition.
        // Recheck both endpoints before touching either native window.
        if [active, side].iter().any(|e| {
            crate::window_monitor(e.id.0) != Some(self.screen) || crate::fullscreen_rect(e.id.0).is_some()
        }) {
            return false;
        }
        let Some(pair) = Pair::new(active, side, targets) else {
            return false;
        };
        self.follow = None;
        for t in [START, RETURN, SETTLE, FOLLOW, MOTION] {
            cancel(self.host, t);
        }
        self.collapse();
        self.pair = Some(pair);
        if unsafe { SetTimer(self.host, VERIFY, 360, None) } == 0 {
            self.end_pair(true);
            return false;
        }
        true
    }

    pub(super) fn release_pair(&mut self, repark: bool) {
        if let Some(pair) = self.pair.take() {
            cancel(self.host, VERIFY);
            pair.finish(repark);
        }
    }

    pub(super) fn end_pair(&mut self, repark: bool) {
        if self.pair.is_some() {
            self.release_pair(repark);
            self.collapse();
            if !self.blocked {
                timer(self.host, SETTLE, 180);
            }
        }
    }

    pub(super) fn check_pair(&mut self, verify: bool) {
        let Some(pair) = self.pair.as_mut() else {
            return;
        };
        if self.blocked {
            return;
        }
        if pair.sides.iter().all(Side::intact) {
            pair.settled = true;
        } else if verify || pair.settled || pair.sides.iter().any(|s| !s.owned()) {
            self.end_pair(true);
        }
    }

    pub(super) fn pair_moved(&mut self, h: HWND) {
        if self.blocked {
            return;
        }
        if self.pair.as_mut().is_some_and(|p| p.manual_move(h)) {
            self.end_pair(true);
        } else {
            self.check_pair(false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Scene {
        display: display::Display,
        clients: Vec<Entry>,
    }
    impl Scene {
        fn new() -> Self {
            let display = display::Display::primary();
            let work = work_area(display.rect).unwrap();
            let mut clients = Vec::new();
            unsafe {
                for i in 0..3 {
                    let bounds = rect(work.left + 40 + 80 * i, work.top + 45 + 26 * i, 445, 305);
                    let h = CreateWindowExW(
                        WINDOW_EX_STYLE::default(),
                        w!("STATIC"),
                        w!("MacDock pair client"),
                        WS_OVERLAPPEDWINDOW,
                        bounds.left,
                        bounds.top,
                        width(bounds),
                        height(bounds),
                        None,
                        None,
                        GetModuleHandleW(None).unwrap(),
                        None,
                    )
                    .unwrap();
                    let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
                    let mut e = Entry {
                        id: Id(h, shell::window_pid(h)),
                        bounds,
                        app: i.to_string(),
                        title: "Synthetic".into(),
                        layout: None,
                    };
                    e.remember();
                    clients.push(e);
                }
            }
            PAIR_ENABLED.set(true);
            ICONS_ONLY.set(true);
            clients[1].id.park();
            pump();
            assert!(clients[1].id.marked());
            Self { display, clients }
        }
        fn rail(&self) -> Rail {
            let mut r = Rail::new(self.display).unwrap();
            r.engaged = true;
            r.groups = vec![vec![self.clients[0].clone()], vec![self.clients[1].clone()]];
            r
        }
    }
    impl Drop for Scene {
        fn drop(&mut self) {
            drop(RAILS.take());
            for e in &self.clients {
                unsafe {
                    if e.id.valid() {
                        let _ = DestroyWindow(e.id.0);
                    }
                }
            }
            ICONS_ONLY.set(false);
            PAIR_ENABLED.set(true);
            crate::EVENTS.take();
        }
    }
    fn pump() {
        unsafe {
            let mut msg = MSG::default();
            for _ in 0..300 {
                if !PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    break;
                }
                DispatchMessageW(&msg);
            }
        }
    }
    fn rail<T>(f: impl FnOnce(&mut Rail) -> T) -> T {
        RAILS.with(|v| f(&mut v.borrow_mut()[0]))
    }
    fn show_card() -> POINT {
        rail(|r| {
            r.unfold();
            r.reveal.v = 1.;
            r.reveal.speed = 0.;
            r.paint();
            assert_eq!(r.visible, 1);
            let slot = r.slot(0);
            POINT {
                x: r.area.left + slot.left + width(slot) / 2,
                y: r.area.top + slot.top + height(slot) / 2,
            }
        })
    }
    // Only messages addressed to a test-owned host on the isolated desktop.
    // The real WndProc converts each client point and queues a Stage event.
    fn send(msg: u32, wp: usize, point: POINT) {
        let (host, r) = rail(|r| (r.host, r.area));
        let x = (point.x - r.left) as i16 as u16 as isize;
        let y = (point.y - r.top) as i16 as u16 as isize;
        unsafe {
            SendMessageW(host, msg, WPARAM(wp), LPARAM(x | (y << 16)));
        }
        let mut sent = false;
        for event in crate::EVENTS.take() {
            if let crate::Ev::Stage(h, m, w, p) = event {
                if h == host && m == msg && w == wp {
                    sent = true;
                    if matches!(msg, WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP) {
                        assert_eq!(p, Some(point));
                    }
                    super::super::event(h, m, w, p, None);
                }
            }
        }
        assert!(sent, "the native host did not queue {msg}");
    }

    #[test]
    #[ignore = "private desktop only, dispatches messages exclusively to test-owned hosts"]
    fn pair_card_ctrl_cancel_game_and_foreground() {
        let _desktop = crate::desktop_tests::Desktop::isolated();
        let scene = Scene::new();
        let a = scene.clients[0].id;
        let b = scene.clients[1].id;
        let c = scene.clients[2].id;
        RAILS.set(vec![scene.rail()]);
        let card = show_card();
        send(WM_MOUSEMOVE, 0, card);
        // The opening frame can already be pending. Pointer samples are
        // coalesced into the next compositor frame, just as in main().
        assert!(rail(|r| r.hot == Some(0)));
        super::super::frame();
        let p = show_card();
        // A normal press, even in a corner, must never opt into tiling.
        send(WM_LBUTTONDOWN, 1, p);
        assert!(rail(|r| !r.pair_down && r.drag.is_some()));
        send(WM_CANCELMODE, 0, p);
        send(WM_LBUTTONDOWN, 9, p);
        assert!(rail(|r| r.pair_down));
        send(WM_CANCELMODE, 0, p);
        assert!(!rail(|r| r.pair_down
            || r.drag.is_some()
            || unsafe { GetCapture() } == r.host));
        send(WM_LBUTTONUP, 0, p);
        assert!(rail(|r| r.pair.is_none()));
        send(WM_LBUTTONDOWN, 9, p);
        send(WM_LBUTTONUP, 0, p);
        send(WM_TIMER, VERIFY, p);
        assert!(rail(|r| r.pair.is_some() && !r.open && r.thumbs.is_empty()));
        super::super::foreground(a.0);
        super::super::foreground(b.0);
        assert!(rail(|r| r.pair.is_some() && r.follow.is_none()));
        assert!(rail(|r| width(r.area) == r.px(4.).max(3) && r.overlay.is_none()));
        let card = show_card();
        send(WM_LBUTTONDOWN, 9, card);
        super::super::fullscreen(Some(scene.display.rect));
        assert!(rail(|r| r.blocked
            && r.pair.is_some()
            && unsafe {
                !IsWindowVisible(r.host).as_bool()
                    && GetCapture() != r.host
                    && KillTimer(r.host, VERIFY).is_err()
            }));
        super::super::fullscreen(None);
        assert!(rail(|r| !r.blocked
            && r.pair.is_some()
            && unsafe { IsWindowVisible(r.host).as_bool() }));
        send(WM_LBUTTONUP, 0, card);
        assert!(rail(|r| r.pair.is_some() && !r.open));
        let card = show_card();
        send(WM_LBUTTONDOWN, 9, card);
        send(WM_LBUTTONUP, 0, card);
        assert!(rail(|r| r.pair.is_none()));
        pump();
        assert!(b.marked());
        let card = show_card();
        send(WM_LBUTTONDOWN, 0x0009, card);
        send(WM_LBUTTONUP, 0, card); // Ctrl released before dispatch
        assert!(rail(|r| r.pair.is_some()));
        super::super::foreground(c.0);
        assert!(rail(|r| r.pair.is_none() && r.follow == Some(c)));
        assert!(b.marked());
        rail(|r| {
            assert_eq!(r.groups.len(), 2);
            assert_eq!(r.groups[0][0].id, a);
            assert_eq!(r.groups[1][0].id, b);
        });
    }

    #[test]
    #[ignore = "private desktop only, tests manual resize, stale ownership and program shutdown"]
    fn pair_teardown_does_not_undo_manual_actions_or_touch_reused_handles() {
        let _desktop = crate::desktop_tests::Desktop::isolated();
        let scene = Scene::new();
        let a = scene.clients[0].id;
        let b = scene.clients[1].id;
        let mut r = scene.rail();
        assert!(r.start_pair(b));
        r.pair.as_mut().unwrap().settled = false;
        unsafe {
            SetWindowPos(a.0, None, 120, 125, 430, 275, SWP_NOACTIVATE | SWP_NOZORDER).unwrap();
        }
        let manual = placement(a.0).unwrap().rcNormalPosition;
        r.pair_moved(a.0);
        assert!(r.pair.is_none());
        assert_eq!(placement(a.0).unwrap().rcNormalPosition, manual);
        assert!(b.marked());
        assert!(r.start_pair(b));
        r.check_pair(true);
        unsafe {
            // Destruction erases the cookie, even on same-process HWND reuse.
            let _ = RemovePropW(b.0, TOKEN);
            SetPropW(b.0, TOKEN, HANDLE(0x5afeusize as *mut _)).unwrap();
            SetWindowPos(b.0, None, 165, 165, 421, 285, SWP_NOACTIVATE | SWP_NOZORDER).unwrap();
        }
        let other = placement(b.0).unwrap().rcNormalPosition;
        r.check_pair(false);
        assert!(r.pair.is_none());
        assert_eq!(other, placement(b.0).unwrap().rcNormalPosition);
        assert!(!b.marked());
        assert_eq!(unsafe { RemovePropW(b.0, TOKEN) }.unwrap().0 as usize, 0x5afe);
        assert!(r.start_pair(b));
        r.check_pair(true);
        unsafe {
            SetWindowPos(a.0, None, 148, 148, 468, 303, SWP_NOACTIVATE | SWP_NOZORDER).unwrap();
        }
        let moved = placement(a.0).unwrap().rcNormalPosition;
        drop(r);
        assert_eq!(placement(a.0).unwrap().rcNormalPosition, moved);
        assert_eq!(placement(b.0).unwrap().rcNormalPosition, other);
        assert!([a, b]
            .iter()
            .all(|w| unsafe { GetPropW(w.0, TOKEN).is_invalid() }));
    }

    #[test]
    #[ignore = "private desktop only, verifies native minimum sizes and failed layout rollback"]
    fn pair_rejects_unavailable_clients_without_rearranging_the_other() {
        let _desktop = crate::desktop_tests::Desktop::isolated();
        let scene = Scene::new();
        let mut r = scene.rail();
        let a = scene.clients[0].id;
        let b = scene.clients[1].id;
        let saved = placement(a.0).unwrap().rcNormalPosition;
        unsafe {
            let style = GetWindowLongW(b.0, GWL_STYLE) as u32;
            SetWindowLongW(b.0, GWL_STYLE, (style & !WS_THICKFRAME.0) as i32);
            assert!(!r.start_pair(b));
            SetWindowLongW(b.0, GWL_STYLE, style as i32);
            assert_eq!(saved, placement(a.0).unwrap().rcNormalPosition);
            assert!(b.marked() && GetPropW(a.0, TOKEN).is_invalid());
            let host = GetModuleHandleW(None).unwrap();
            let class = w!("MacDockPairMinimumSizeFixture");
            unsafe extern "system" fn proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
                if msg == WM_GETMINMAXINFO {
                    let info = &mut *(lp.0 as *mut MINMAXINFO);
                    info.ptMinTrackSize.x = GetSystemMetrics(SM_CXSCREEN) * 2 / 3;
                    return LRESULT(0);
                }
                DefWindowProcW(h, msg, wp, lp)
            }
            RegisterClassW(&WNDCLASSW {
                hInstance: host.into(),
                lpszClassName: class,
                lpfnWndProc: Some(proc),
                ..Default::default()
            });
            let h = CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                class,
                w!("Cannot fit half screen"),
                WS_OVERLAPPEDWINDOW,
                50,
                40,
                GetSystemMetrics(SM_CXSCREEN) * 3 / 4,
                360,
                None,
                None,
                host,
                None,
            )
            .unwrap();
            let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
            let id = Id(h, shell::window_pid(h));
            let mut e = Entry {
                id,
                bounds: RECT::default(),
                app: "constrained".into(),
                title: "Synthetic".into(),
                layout: None,
            };
            e.remember();
            let before = placement(h).unwrap().rcNormalPosition;
            r.groups.push(vec![e]);
            id.park();
            pump();
            assert!(id.marked());
            if r.start_pair(id) {
                pump();
                r.check_pair(true);
            }
            assert!(
                r.pair.is_none(),
                "a minimum width larger than half a screen must roll back"
            );
            assert!(id.marked() && IsIconic(h).as_bool());
            assert_eq!(saved, placement(a.0).unwrap().rcNormalPosition);
            assert_eq!(before, placement(h).unwrap().rcNormalPosition);
            assert!(GetPropW(h, TOKEN).is_invalid());
            DestroyWindow(h).unwrap();
            let _ = UnregisterClassW(class, host);
        }
    }

    #[test]
    #[ignore = "private desktop only, paints five supported display layouts"]
    fn pair_is_ctrl_only_across_dpi_and_portrait() {
        let _desktop = crate::desktop_tests::Desktop::isolated();
        let scene = Scene::new();
        let b = scene.clients[1].id;
        for (left, top, w, h, scale) in [
            (0, 0, 2560, 1440, 1.),
            (-1920, -100, 1920, 1080, 1.75),
            (0, 0, 3840, 2160, 2.),
            (0, 0, 860, 1024, 1.25),
            (1280, 0, 1080, 1920, 2.5),
        ] {
            let display = display::Display {
                rect: rect(left, top, w, h),
                scale,
                ..scene.display
            };
            let mut r = Rail::new(display).unwrap();
            r.engaged = true;
            r.groups = vec![vec![scene.clients[0].clone()], vec![scene.clients[1].clone()]];
            r.unfold();
            r.reveal.v = 1.;
            r.reveal.speed = 0.;
            r.lift[0].v = 1.;
            r.hot = Some(0);
            r.paint();
            let hit = r.slot(0);
            let p = POINT {
                x: r.area.left + hit.left + width(hit) / 2,
                y: r.area.top + hit.top + height(hit) / 2,
            };
            assert_eq!(r.index(p), Some(0));
            assert_eq!(r.rows.ids[0], Some(b));
            if !r.wide() {
                assert!(r.overlay.is_none() && r.badge_buf.is_none());
            }
            r.event_at(WM_LBUTTONDOWN, 1, p);
            assert!(!r.pair_down);
            r.event_at(WM_CANCELMODE, 0, p);
            r.event_at(WM_LBUTTONDOWN, 9, p);
            assert!(r.pair_down);
            r.event_at(WM_CANCELMODE, 0, p);
            assert!(!r.pair_down && r.drag.is_none());
            PAIR_ENABLED.set(false);
            r.paint();
            r.event_at(WM_LBUTTONDOWN, 9, p);
            assert!(!r.pair_down);
            r.event_at(WM_CANCELMODE, 0, p);
            PAIR_ENABLED.set(true);
            r.collapse();
            assert!(r.badge_buf.is_none() && r.thumbs.is_empty());
        }
    }
    #[test]
    fn work_area_insets_are_applied_once_with_negative_origins() {
        let a = rect(-1920, -360, 1920, 1080);
        let [l, r] = tiles(a, rect(-1870, -320, 1870, 1010), 12, 1.5).unwrap();
        assert_eq!(l, rect(-1920, -360, 929, 1010));
        assert_eq!(r.left - l.right, 12);
        assert_eq!(r.right, -50);
        assert!(tiles(a, rect(-1920, -360, 640, 400), 12, 1.5).is_none());
        assert!(tiles(a, rect(0, 0, 1920, 1080), 10, 1.).is_none());
        assert!(tiles(a, rect(-1920, -360, 644, 480), 12, 1.).is_none());
        assert!(tiles(a, a, 12, f32::NAN).is_none());
    }

    #[test]
    #[ignore = "private desktop only, creates two disposable Win32 windows"]
    fn pair_restores_parked_maximized_and_manual_changes() {
        let _desktop = crate::desktop_tests::Desktop::isolated();
        let scene = Scene::new();
        let work = work_area(scene.display.rect).unwrap();
        let mut r = scene.rail();
        let [left, right] = [scene.clients[0].id, scene.clients[1].id];
        unsafe {
            let _ = ShowWindow(left.0, SW_SHOWMAXIMIZED);
            r.groups[0][0].remember();
            let a = placement(left.0).unwrap();
            let b = scene.clients[1].layout.unwrap();
            assert!(IsZoomed(left.0).as_bool());
            assert!(right.marked() && IsIconic(right.0).as_bool());
            assert!(r.start_pair(right));
            pump();
            r.check_pair(true);
            assert!(
                r.pair.is_some(),
                "placements after split {:?}, {:?}",
                placement(left.0),
                placement(right.0)
            );
            assert!(!right.marked() && !IsIconic(right.0).as_bool() && !IsZoomed(left.0).as_bool());
            assert!(
                placement(left.0).unwrap().rcNormalPosition.right
                    < placement(right.0).unwrap().rcNormalPosition.left
            );
            r.toggle_pair(right);
            pump();
            assert!(r.pair.is_none());
            assert!(IsZoomed(left.0).as_bool());
            assert_eq!(a.rcNormalPosition, placement(left.0).unwrap().rcNormalPosition);
            assert!(right.marked() && IsIconic(right.0).as_bool());
            assert_eq!(b.rcNormalPosition, placement(right.0).unwrap().rcNormalPosition);
            assert!(r.start_pair(right));
            r.check_pair(true);
            assert!(r.pair.is_some());
            SetWindowPos(
                left.0,
                None,
                work.left + 25,
                work.top + 25,
                665,
                432,
                SWP_NOACTIVATE | SWP_NOZORDER,
            )
            .unwrap();
            let manual = placement(left.0).unwrap();
            r.check_pair(false);
            assert!(r.pair.is_none());
            assert_eq!(
                manual.rcNormalPosition,
                placement(left.0).unwrap().rcNormalPosition
            );
            assert!(r.start_pair(right));
            r.check_pair(true);
            DestroyWindow(right.0).unwrap();
            r.check_pair(false);
            assert!(r.pair.is_none());
            assert!(GetPropW(left.0, TOKEN).is_invalid());
            assert_eq!(
                manual.rcNormalPosition,
                placement(left.0).unwrap().rcNormalPosition
            );
        }
    }
}

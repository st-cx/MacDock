//! Opt-in workload on a private Win32 desktop, with real DWM thumbnails.
//! No system input, focus request, external HWND, wallpaper or catalog scan.
use super::*;
use std::time::Duration;
thread_local! {
    pub(super) static TESTING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    pub(super) static COUNTS: std::cell::Cell<[u32;5]> = const { std::cell::Cell::new([0;5]) };
    pub(super) static FOREGROUND: std::cell::Cell<Option<HWND>> = const { std::cell::Cell::new(None) };
    static CLOCK: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
}
// A slow debug raster or a second compiler must not add real time to the
// requested test interval and turn a reversal into a completed animation.
pub(super) fn frame_time() -> Instant {
    CLOCK.get().unwrap_or_else(Instant::now)
}
pub(super) fn count(i: usize) {
    if TESTING.get() {
        let mut c = COUNTS.get();
        c[i] += 1;
        COUNTS.set(c);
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
    crate::EVENTS.take();
}
fn resources() -> (u32, u32) {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetGuiResources(h: isize, kind: u32) -> u32;
    }
    unsafe { (GetGuiResources(-1, 0), GetGuiResources(-1, 1)) }
}
struct Scene {
    originals: Vec<Entry>,
    display: display::Display,
}
impl Scene {
    fn new() -> Self {
        TESTING.set(true);
        CLOCK.set(Some(Instant::now()));
        SIDEBAR.set(true);
        PAIR_ENABLED.set(true);
        ICONS_ONLY.set(false);
        crate::flyout::set_motion(true);
        crate::gfx::load_fonts();
        let display = display::Display {
            rect: rect(0, 0, 2560, 1440),
            scale: 1.5,
            ..display::Display::primary()
        };
        let mut originals = vec![];
        unsafe {
            for i in 0..6 {
                let bounds = rect(580 + 12 * i, 90 + 8 * i, 1050, 630);
                let h = CreateWindowExW(
                    WINDOW_EX_STYLE::default(),
                    w!("STATIC"),
                    w!("Stage test client"),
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
                let icon = LoadIconW(None, IDI_INFORMATION).unwrap();
                SendMessageW(h, WM_SETICON, WPARAM(ICON_BIG as usize), LPARAM(icon.0 as isize));
                let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
                let mut e = Entry {
                    id: Id(h, std::process::id()),
                    bounds,
                    app: i.to_string(),
                    title: format!("Client {i}"),
                    layout: None,
                };
                e.remember();
                originals.push(e);
            }
        }
        pump();
        Self { originals, display }
    }
    fn open(&self) -> Rail {
        let mut r = Rail::new(self.display).unwrap();
        r.groups = self.originals.iter().cloned().map(|e| vec![e]).collect();
        r.apply(false);
        pump();
        r.open = true;
        r.reveal.v = 1.;
        r.paint();
        assert_eq!(r.visible, 4);
        assert!(r.thumbs.iter().all(|t| !t.parts.is_empty()), "live DWM required");
        r
    }
    fn reset(&self, mut r: Rail) {
        r.collapse();
        assert!(r.thumbs.is_empty() && r.overlay.is_none() && r.badge_buf.is_none() && r.scratch.is_none());
        drop(r);
        for e in &self.originals {
            e.restore();
        }
        pump();
        for e in &self.originals {
            assert!(!e.id.marked() && unsafe { !IsIconic(e.id.0).as_bool() });
            let mut bounds = RECT::default();
            unsafe { GetWindowRect(e.id.0, &mut bounds).unwrap() };
            assert_eq!(bounds, e.bounds);
        }
    }
}
impl Drop for Scene {
    fn drop(&mut self) {
        for e in &self.originals {
            unsafe {
                let _ = DestroyWindow(e.id.0);
            }
        }
        TESTING.set(false);
        CLOCK.set(None);
        crate::EVENTS.take();
    }
}
fn clickable(r: &Rail) -> (POINT,Id) {
    let (p, i) = (0..r.visible)
        .map(|offset| (offset + 1) % r.visible)
        .find_map(|i| {
            let s = r.slot(i);
            let p = POINT {
                x: r.area.left + (s.left + s.right) / 2,
                y: r.area.top + (s.top + s.bottom) / 2,
            };
            (r.index(p) == Some(i)).then_some((p, i))
        })
        .unwrap_or_else(|| {
            panic!(
                "no clickable card: open={} closing={} visible={} reveal={} offsets={:?} opacity={:?}",
                r.open, r.closing, r.visible, r.reveal.v, r.rows.offset, r.rows.opacity
            )
        });
    (p, r.rows.ids[i].unwrap())
}
fn click_card(r: &mut Rail) -> Id {
    let (p,selected) = clickable(r);
    r.event_at(WM_LBUTTONDOWN, 0, p);
    r.event_at(WM_LBUTTONUP, 0, p);
    assert_eq!(r.pending(), Some(selected));
    selected
}
fn advance(r: &mut Rail, ms: u64) {
    CLOCK.set(Some(frame_time() + Duration::from_millis(ms)));
    if r.flight.is_some() {
        r.motion_tick();
    }
    if r.open && r.reveal_pending {
        r.animate();
    }
    pump();
}
fn check_active(r: &Rail, selected: Id) {
    assert!(r.flight.is_none() && r.pending().is_none());
    assert!(r.spare.is_none() && r.faces.is_empty() && r.scratch.is_none() && r.badge_buf.is_none());
    assert_eq!(r.groups[0][0].id, selected);
    for (i, group) in r.groups.iter().enumerate() {
        for e in group {
            assert_eq!(e.id.marked(), i != 0);
            assert_eq!(unsafe { IsIconic(e.id.0).as_bool() }, i != 0);
        }
    }
}

#[test]
#[ignore = "private Win32 desktop, no foreground request or system input"]
fn direct_dock_switch_keeps_a_real_window_until_the_target_is_ready() {
    crate::desktop_tests::resource_test(
        "stage::stress::direct_dock_switch_keeps_a_real_window_until_the_target_is_ready",
        || {
            let _desktop = crate::desktop_tests::Desktop::isolated();
            let scene = Scene::new();
            let (a, b, c, d) = (
                scene.originals[0].id,
                scene.originals[1].id,
                scene.originals[2].id,
                scene.originals[3].id,
            );
            let visible = |id: Id| unsafe { IsWindowVisible(id.0).as_bool() && !IsIconic(id.0).as_bool() };
            let switch = |r: Rail, target: Id, owned: bool| {
                RAILS.set(vec![r]);
                assert_eq!(activate_direct(target.0), owned);
                let r = RAILS.take().pop().unwrap();
                pump();
                assert!(r.flight.is_none());
                assert_eq!(r.pending(), Some(target));
                r
            };
            let tick = |r: &mut Rail, fg: Id, ms: u64| {
                CLOCK.set(Some(frame_time() + Duration::from_millis(ms)));
                r.direct_tick(fg.0);
                pump();
                assert!(scene.originals.iter().any(|e| visible(e.id)), "desktop gap");
            };
            let settle = |r: &mut Rail, old: Id, target: Id| {
                assert!(visible(old) && !old.marked() && visible(target));
                tick(r, target, 0);
                tick(r, target, 17);
                assert!(visible(old) && !old.marked());
                // IsIconic/foreground alone used to park the old window at
                // 24ms even if no destination frame had been committed.
                tick(r, target, 12);
                assert!(visible(old) && !old.marked());
                for _ in 0..16 {
                    tick(r, target, 17);
                }
                assert!(visible(target) && old.marked());
                for _ in 0..36 {
                    advance(r, 17);
                }
                check_active(r, target);
            };
            let mut r = switch(scene.open(), b, true);
            for _ in 0..12 {
                r = switch(r, b, true);
            }
            settle(&mut r, a, b);
            scene.originals[2].restore();
            pump();
            r = switch(r, c, false);
            settle(&mut r, b, c);
            // A superseded timer cannot finish the previous selection.
            r = switch(r, a, true);
            tick(&mut r, a, 0);
            r = switch(r, d, true);
            tick(&mut r, a, 31);
            assert!(visible(c) && !c.marked());
            settle(&mut r, c, d);
            // No foreground confirmation. A background window must never
            // minimize the actual foreground just because a timer expired.
            r = switch(r, b, true);
            tick(&mut r, d, 700);
            assert!(visible(d) && !d.marked());
            tick(&mut r, d, 201);
            assert!(visible(d) && !d.marked() && r.pending().is_none());
            assert_eq!((COUNTS.get()[0], COUNTS.get()[2]), (0, 0));
            scene.reset(r);
        },
    );
}

#[test]
#[ignore = "private Win32 desktop, Dock interruption of a moving Stage group"]
fn dock_click_retires_an_obsolete_sidebar_flight() {
    crate::desktop_tests::resource_test(
        "stage::stress::dock_click_retires_an_obsolete_sidebar_flight",
        || {
            let _desktop = crate::desktop_tests::Desktop::isolated();
            let scene = Scene::new();
            let mut r = scene.open();
            let original = scene.originals[0].id;
            let desired = scene.originals[3].id;
            let abandoned = click_card(&mut r);
            let motion = r.flight.as_ref().unwrap().host;
            advance(&mut r, 20);
            assert!(original.marked() && abandoned.marked());
            RAILS.set(vec![r]);
            assert!(activate_direct(desired.0));
            let mut r = RAILS.take().pop().unwrap();
            pump();
            assert!(
                unsafe { IsWindow(motion).as_bool() },
                "interrupted cover was dropped in the gap"
            );
            assert!(r.flight.is_none() && !original.marked() && !desired.marked());
            assert!(abandoned.marked());
            r.direct_tick(desired.0);
            advance(&mut r, 32);
            r.direct_tick(desired.0);
            assert!(unsafe { IsWindow(motion).as_bool() });
            advance(&mut r, 225);
            r.direct_tick(desired.0);
            // The cover must be gone now, even though the empty host can
            // still be reused. Advance() changes frame time, not Win32 timers.
            assert!(r.direct.is_none());
            let empty = r.idle_motion.as_deref().expect("hidden motion host");
            assert_eq!(empty.host, motion);
            assert!(!unsafe { IsWindowVisible(motion) }.as_bool());
            assert!(empty.tracks.is_empty() && empty.still.is_none() && empty.handoff.is_none());
            assert!(empty.pending.is_none() && empty.restoring.is_none() && empty.outgoing.is_none());
            // Require the real timer to fire on this private desktop. The
            // local Rail is detached from RAILS, so route its message here.
            let deadline = Instant::now() + Duration::from_secs(3);
            loop {
                let mut msg = MSG::default();
                if unsafe { PeekMessageW(&mut msg, r.host, WM_TIMER, WM_TIMER, PM_REMOVE) }.as_bool()
                    && msg.wParam.0 == RETIRE_HOST
                {
                    r.event_at(WM_TIMER, RETIRE_HOST, POINT::default());
                    break;
                }
                assert!(Instant::now() < deadline, "motion host retirement timer missing");
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(r.idle_motion.is_none());
            assert!(
                !unsafe { IsWindow(motion).as_bool() },
                "stale cover was not released"
            );
            for _ in 0..48 {
                advance(&mut r, 17);
            }
            check_active(&r, desired);
            assert_eq!(COUNTS.get()[2], 0);
            scene.reset(r);
        },
    );
}

#[test]
#[ignore = "private desktop, shifted dock and stationary pointer over a moving card"]
fn shifted_rail_hits_only_visible_cards() {
    crate::desktop_tests::resource_test("stage::stress::shifted_rail_hits_only_visible_cards", || {
        let _desktop = crate::desktop_tests::Desktop::isolated();
        let scene = Scene::new();
        let r = scene.open();
        let area = r.area;
        let slot = r.monitor_slot(1);
        let dest = r.return_slot();
        let screen = r.screen;
        RAILS.set(vec![r]);
        set_dock_inset(Some((screen, 84)));
        let mut r = RAILS.take().pop().unwrap();
        assert_eq!(r.area.left, area.left + 84);
        assert_eq!(r.monitor_slot(1).left, slot.left + 84);
        assert_eq!(r.return_slot().left, dest.left + 84);
        let selected = click_card(&mut r);
        advance(&mut r, 20);
        advance(&mut r, 92);
        let first = r.slot(0);
        let p = POINT {
            x: r.area.left + (first.left + first.right) / 2,
            y: r.area.top + (first.top + first.bottom) / 2,
        };
        assert!(r.rows.opacity[0] > 0.15);
        assert_ne!(r.index(p), Some(0), "the outgoing window is still in flight");
        r.event_at(WM_MOUSEMOVE, 0, p);
        assert_ne!(r.hot, Some(0));
        advance(&mut r, 178);
        assert_eq!(r.index(p), Some(0));
        assert_eq!(r.hot, Some(0));
        assert_eq!(r.index(POINT { x: 10, y: p.y }), None);
        for _ in 0..48 {
            advance(&mut r, 17);
        }
        check_active(&r, selected);
        scene.reset(r);
        set_dock_inset(None);
    });
}

#[test]
#[ignore = "private Win32 desktop only, queued hover samples and nested rail callbacks"]
fn hover_burst_and_reentrant_dispatch() {
    crate::desktop_tests::resource_test("stage::stress::hover_burst_and_reentrant_dispatch", || {
        let _desktop = crate::desktop_tests::Desktop::isolated();
        let scene = Scene::new();
        let mut r = scene.open();
        let before = COUNTS.get()[3];
        for turn in 0..100 {
            let slot = turn % 4;
            let s = r.slot(slot);
            let p = POINT {
                x: r.area.left + (s.left + s.right) / 2,
                y: r.area.top + (s.top + s.bottom) / 2,
            };
            r.event_at(WM_MOUSEMOVE, 0, p);
            assert_eq!(r.hot, Some(slot));
        }
        assert_eq!(COUNTS.get()[3], before + 1);
        assert!(r.reveal_pending);
        advance(&mut r, 17);
        assert_eq!(COUNTS.get()[3], before + 2);
        assert!(r.lift[3].v > 0.);
        let target = scene.originals[1].id;
        RAILS.set(vec![r]);
        RAILS.with(|rails| {
            let shared = rails.borrow();
            assert!(parked(target.0));
            assert!(!activate_parked(target.0));
            with_rails_mut(|_| panic!("nested update"));
            frame();
            assert_eq!(shared.len(), 1);
            drop(shared);
            let exclusive = rails.borrow_mut();
            assert!(!parked(target.0) && !activate_parked(target.0));
            frame();
            assert_eq!(exclusive.len(), 1);
        });
        let mut r = RAILS.take().pop().unwrap();
        for _ in 0..48 {
            advance(&mut r, 17);
        }
        check_active(&r, scene.originals[0].id);
        scene.reset(r);
    });
}
fn summary(times: &mut [f64]) -> String {
    times.sort_by(f64::total_cmp);
    let n = times.len();
    let (mean, p95, p99) = (
        times.iter().sum::<f64>() / n as f64,
        times[n * 95 / 100],
        times[n * 99 / 100],
    );
    format!("{n} mean={mean:.3} p95={p95:.3} p99={p99:.3} ms")
}

#[test]
#[ignore = "private Win32 desktop, actual DWM and layered surfaces, accelerated animation clock"]
fn rapid_card_switches() {
    crate::desktop_tests::resource_test("stage::stress::rapid_card_switches", || {
        let _desktop = crate::desktop_tests::Desktop::isolated();
        let scene = Scene::new();
        let mut clicks = Vec::new();
        let mut frames = Vec::new();
        let mut initial = (0, 0);
        for iteration in 0..4 {
            if iteration == 1 {
                COUNTS.set([0; 5]);
                clicks.clear();
                frames.clear();
                initial = resources();
            }
            let mut r = scene.open();
            for _ in 0..2 {
                let mut selected = None;
                for _ in 0..9 {
                    let now = Instant::now();
                    selected = Some(click_card(&mut r));
                    clicks.push(now.elapsed().as_secs_f64() * 1000.);
                    for _ in 0..4 {
                        let now = Instant::now();
                        advance(&mut r, 17);
                        frames.push(now.elapsed().as_secs_f64() * 1000.);
                    }
                }
                for _ in 0..48 {
                    if r.flight.is_none() && !r.reveal_pending {
                        break;
                    }
                    let now = Instant::now();
                    advance(&mut r, 17);
                    frames.push(now.elapsed().as_secs_f64() * 1000.);
                }
                check_active(&r, selected.unwrap());
            }
            scene.reset(r);
        }
        let after = resources();
        println!("Stage stress click {} frame {} counts [hosts, DWM, capture, paint, icon] {:?} GDI/USER={initial:?}->{after:?}",summary(&mut clicks),summary(&mut frames),COUNTS.get());
        assert!(after.0 <= initial.0 + 2 && after.1 <= initial.1 + 2);
    });
}

#[test]
#[ignore = "private Win32 desktop, synthetic handoff pixels and a mid-fade reversal"]
fn landing_fades_once_then_reverses() {
    crate::desktop_tests::resource_test("stage::stress::landing_fades_once_then_reverses", || {
        use windows::Win32::Graphics::Gdi::{GetDC, GetPixel, ReleaseDC};
        let _desktop = crate::desktop_tests::Desktop::isolated();
        // First exercise full coverage. Move the synthetic Dock across the
        // next target to verify the cropped handoff and its live edge too.
        let exercise = |dock_top| {
            let scene = Scene::new();
            let mut r = scene.open();
            let dock = unsafe {
                CreateWindowExW(
                    WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
                    w!("STATIC"),
                    w!("Dock fixture"),
                    WS_POPUP,
                    850,
                    dock_top,
                    380,
                    74,
                    None,
                    None,
                    None,
                    None,
                )
                .unwrap()
            };
            unsafe {
                let _ = ShowWindow(dock, SW_SHOWNOACTIVATE);
            }
            crate::overlay::set_docks(std::iter::once(dock));
            let behind_dock = |mut overlay: HWND| {
                for _ in 0..32 {
                    let Ok(previous) = (unsafe { GetWindow(overlay, GW_HWNDPREV) }) else {
                        return false;
                    };
                    if previous == dock {
                        return true;
                    }
                    overlay = previous;
                }
                false
            };
            let original = scene.originals[0].id;
            let selected = click_card(&mut r);
            assert!(behind_dock(r.flight.as_ref().unwrap().host));
            advance(&mut r, 20);
            advance(&mut r, 330);
            advance(&mut r, 17);
            let f = r.flight.as_ref().unwrap();
            assert!(f.still.is_some() && f.restoring.is_none());
            assert!(selected.marked() && unsafe { IsIconic(selected.0).as_bool() });
            let incoming = f.tracks.iter().find(|t| t.id == selected).unwrap();
            assert_eq!(incoming.last.get(), Some((incoming.to, 255)));
            advance(&mut r, 2);
            assert!(selected.marked(), "restored on the same compositor tick");
            advance(&mut r, 34);
            let f = r.flight.as_ref().unwrap();
            let layer = f.still.as_ref().expect("handoff layer").hwnd;
            let mut frozen = RECT::default();
            unsafe { GetWindowRect(layer, &mut frozen).unwrap() };
            assert!(frozen.bottom <= dock_top);
            let host = f.host;
            assert!(behind_dock(host) && behind_dock(layer));
            let alpha = || unsafe {
                let mut a = 0;
                GetLayeredWindowAttributes(layer, None, Some(&mut a), None).unwrap();
                let dst = GetDC(layer);
                let pixel = GetPixel(dst, 5, 5);
                ReleaseDC(layer, dst);
                assert_eq!(pixel, COLORREF(0x00ff_ffff), "the retained test image was erased");
                a
            };
            assert_eq!(alpha(), 255);
            assert!(f.restoring.is_some());
            advance(&mut r, 12);
            advance(&mut r, 250);
            let f = r.flight.as_mut().unwrap();
            assert_eq!(alpha(), 255, "late restore must not skip the full handoff");
            assert!(f.restoring.is_none() && f.landed.is_some());
            if dock_top == 590 {
                assert_eq!(frozen.bottom, dock_top);
                let live = f.tracks.iter().find(|t| t.id == selected).unwrap();
                assert_eq!(live.last.get(), Some((live.to, 255)));
            } else {
                assert!(f.tracks.iter().all(|t| t.last.get().unwrap().1 == 0));
            }
            f.landed = Some(frame_time() - Duration::from_millis(77));
            assert!(f.step());
            assert!((1..=170).contains(&alpha()));
            let index = r.rows.ids.iter().position(|id| *id == Some(original)).unwrap();
            let before = COUNTS.get()[1];
            r.choose(original, false, index);
            let f = r.flight.as_ref().unwrap();
            assert_eq!(
                (f.host, f.outgoing, r.pending()),
                (host, Some(selected), Some(original))
            );
            assert!(!unsafe { IsWindow(layer).as_bool() });
            assert!(behind_dock(f.host));
            assert!(f.still.is_none() && f.landed.is_none() && f.restoring.is_none());
            assert_eq!(COUNTS.get()[1], before);
            let outgoing = f.tracks.iter().find(|t| t.id == selected).unwrap();
            assert_eq!(outgoing.last.get().unwrap().1, 255);
            for _ in 0..48 {
                advance(&mut r, 17);
            }
            check_active(&r, original);
            crate::overlay::set_docks(std::iter::empty());
            unsafe {
                DestroyWindow(dock).unwrap();
            }
            scene.reset(r);
        };
        exercise(1350);
        exercise(590);
    });
}

#[test]
#[ignore = "private Win32 desktop, simultaneous DWM Stage and synthetic Genie workload"]
fn alternating_stage_and_genie() {
    crate::desktop_tests::resource_test("stage::stress::alternating_stage_and_genie", || {
        let _desktop = crate::desktop_tests::Desktop::isolated();
        let scene = Scene::new();
        let mut genie = crate::genie::Genie::new();
        let mut tile = tiny_skia::Pixmap::new(1050, 630).unwrap();
        tile.fill(tiny_skia::Color::from_rgba8(43, 119, 242, 255));
        let tile = std::sync::Arc::new(crate::genie::Frame::from(tile));
        let mut inputs = vec![];
        let mut frames = vec![];
        let mut initial = (0, 0);
        let mut gpu = 0;
        let mut reversed = 0;
        for run in 0..4 {
            if run == 1 {
                initial = resources();
                COUNTS.set([0; 5]);
                inputs.clear();
                frames.clear();
                gpu = 0;
                reversed = 0;
            }
            let mut r = scene.open();
            for restore in [true, false] {
                let mut selected = None;
                for turn in 0..9 {
                    let now = Instant::now();
                    selected = Some(click_card(&mut r));
                    if turn == 0 {
                        gpu += u32::from(genie.burst_play(&tile, restore));
                    } else if restore && turn >= 2 {
                        genie.burst_reverse();
                        reversed += 1;
                    }
                    inputs.push(now.elapsed().as_secs_f64() * 1000.);
                    for _ in 0..5 {
                        let now = Instant::now();
                        advance(&mut r, 17);
                        if genie.busy() {
                            genie.burst_advance(Duration::from_millis(17));
                        }
                        frames.push(now.elapsed().as_secs_f64() * 1000.);
                    }
                }
                for _ in 0..64 {
                    if r.flight.is_none() && !r.reveal_pending && !genie.busy() {
                        break;
                    }
                    let now = Instant::now();
                    advance(&mut r, 17);
                    if genie.busy() {
                        genie.burst_advance(Duration::from_millis(17));
                    }
                    frames.push(now.elapsed().as_secs_f64() * 1000.);
                }
                assert!(!genie.busy() && !r.reveal_pending);
                check_active(&r, selected.unwrap());
                assert!(r.spare.is_none() && r.faces.is_empty() && r.scratch.is_none());
            }
            scene.reset(r);
        }
        let after = resources();
        let counts = COUNTS.get();
        println!("Stage + Genie input {} frame {} counts [hosts, DWM, capture, paint, icon] {counts:?} GPU starts={gpu}/6 reversals={reversed} GDI/USER={initial:?}->{after:?}", summary(&mut inputs), summary(&mut frames));
        assert_eq!((counts[0], counts[2], reversed), (6, 6, 21));
        assert!(after.0 <= initial.0 + 2 && after.1 <= initial.1 + 2);
        genie.burst_close();
    });
}

#[test]
fn latest_wallpaper_request_survives_a_busy_provider() {
    let tap = |seq| DesktopTap {
        host: 1,
        seq,
        start: Instant::now(),
        up: POINT::default(),
        down: POINT::default(),
    };
    let mut q = TapQueue::default();
    assert!(q.enqueue(tap(1)));
    assert_eq!(q.next().unwrap().seq, 1);
    for seq in 2..=50 {
        assert!(!q.enqueue(tap(seq)));
    }
    assert_eq!(q.next().unwrap().seq, 50);
    assert!(q.next().is_none());
    assert!(q.enqueue(tap(51)));
}

#[test]
#[ignore = "private Win32 desktop only, rapid reversal and handoff ownership"]
fn rapid_reversal_and_switcher_handoff() {
    crate::desktop_tests::resource_test("stage::stress::rapid_reversal_and_switcher_handoff", || {
        let _desktop = crate::desktop_tests::Desktop::isolated();
        let scene = Scene::new();
        let mut r = scene.open();
        let a = scene.originals[0].id;
        let b = scene.originals[1].id;
        let c = scene.originals[2].id;
        let d = scene.originals[3].id;
        // No UI-thread state is needed for the switcher hint. A stale PID
        // or a marker left by an unrelated rail must not claim the target.
        assert!(marked_for_switch(b.0, b.1));
        assert!(!marked_for_switch(b.0, b.1 + 1));
        assert!(!parked(b.0));
        let first = click_card(&mut r);
        assert_eq!(first, c);
        let host = r.flight.as_ref().unwrap().host;
        let before = COUNTS.get();
        RAILS.with(|rails| rails.borrow_mut().push(r));
        assert!(parked(first.0));
        assert!(!parked(a.0));
        for _ in 0..32 {
            assert!(activate_parked(first.0));
        }
        assert_eq!(COUNTS.get(), before);
        assert!(activate_parked(d.0));
        let mut r = RAILS.take().pop().unwrap();
        let f = r.flight.as_ref().unwrap();
        assert_eq!((f.host, f.outgoing), (host, Some(a)));
        assert_eq!(r.pending(), Some(d));
        advance(&mut r, 18);
        advance(&mut r, 75);
        let shown = |r: &Rail, id: Id| {
            r.flight
                .as_ref()
                .unwrap()
                .tracks
                .iter()
                .find(|t| t.id == id)
                .unwrap()
                .last
                .get()
                .unwrap()
                .0
        };
        let last_visible = shown(&r, d);
        let last_leaving = shown(&r, a);
        let i = r.rows.ids.iter().position(|id| *id == Some(a)).unwrap();
        let registrations = COUNTS.get()[1];
        r.choose(a, false, i);
        assert_eq!(r.pending(), Some(a));
        let f = r.flight.as_ref().unwrap();
        assert!(f.duration < TRAVEL && !f.priming && f.host == host);
        assert_eq!(COUNTS.get()[1], registrations);
        assert_eq!(shown(&r, d), last_visible);
        assert_eq!(shown(&r, a), last_leaving);
        for _ in 0..48 {
            advance(&mut r, 17);
        }
        check_active(&r, a);
        assert!(r.spare.is_none() && r.faces.is_empty());
        assert_eq!(
            COUNTS.get()[2],
            1,
            "only the final request may capture at handoff"
        );
        scene.reset(r);
    });
}

#[test]
#[ignore = "private Win32 desktop only, repeated wallpaper sweeps and group restoration"]
fn wallpaper_reversal_preserves_split_and_releases_previews() {
    crate::desktop_tests::resource_test(
        "stage::stress::wallpaper_reversal_preserves_split_and_releases_previews",
        || {
            let _desktop = crate::desktop_tests::Desktop::isolated();
            let scene = Scene::new();
            let mut r = scene.open();
            let other = r.groups.remove(1);
            r.groups[0].extend(other);
            r.apply(false);
            pump();
            let expected = r.groups[0].iter().map(|e| e.id).collect::<Vec<_>>();
            r.wallpaper(false);
            let host = r.flight.as_ref().unwrap().host;
            let group_preview_count = r.flight.as_ref().unwrap().tracks.len();
            assert_eq!(group_preview_count, 2);
            for turn in 0..15 {
                advance(&mut r, 24);
                let prior = r
                    .flight
                    .as_ref()
                    .unwrap()
                    .tracks
                    .iter()
                    .map(|t| (t.id, t.last.get().unwrap().0))
                    .collect::<Vec<_>>();
                r.wallpaper(false);
                let f = r.flight.as_ref().unwrap();
                assert!(f.host == host && f.sweeping);
                assert_eq!(r.pending().is_some(), turn % 2 == 0);
                assert_eq!(r.peek.is_some(), turn % 2 == 1);
                assert_eq!(f.tracks.len(), group_preview_count);
                for (id, shown) in prior {
                    let t = f.tracks.iter().find(|t| t.id == id).unwrap();
                    assert_eq!(t.from, shown);
                    assert!(id.marked());
                }
            }
            for _ in 0..48 {
                advance(&mut r, 17);
            }
            check_active(&r, expected[0]);
            assert_eq!(expected, r.groups[0].iter().map(|e| e.id).collect::<Vec<_>>());
            assert_eq!(COUNTS.get()[0], 1);
            assert_eq!(COUNTS.get()[2], 0);
            r.wallpaper(false);
            advance(&mut r, 20);
            r.block(true);
            assert!(!r.open && r.flight.is_none() && r.spare.is_none() && r.faces.is_empty());
            scene.reset(r);
        },
    );
}

#[test]
#[ignore = "isolated desktop, a second GUI thread intentionally defers message and paint processing"]
fn direct_switch_waits_for_another_thread_and_its_first_paint() {
    use std::sync::mpsc;
    use windows::Win32::Graphics::Gdi::{GetUpdateRect, InvalidateRect};
    use windows::Win32::System::{
        StationsAndDesktops::{GetThreadDesktop, SetThreadDesktop, HDESK},
        Threading::GetCurrentThreadId,
    };
    let _hidden = crate::desktop_tests::Desktop::isolated();
    let scene = Scene::new();
    let active = scene.originals[0].id;
    let desktop = unsafe { GetThreadDesktop(GetCurrentThreadId()).unwrap() }.0 as isize;
    let (request, work) = mpsc::channel::<bool>();
    let (send, answer) = mpsc::channel::<isize>();
    // Every handle belongs to this fixture. No call sets foreground or
    // switches input desktops. Let only sent messages through while dirty.
    let owner = std::thread::spawn(move || unsafe {
        SetThreadDesktop(HDESK(desktop as *mut _)).unwrap();
        let h = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            w!("STATIC"),
            w!("Slow paint"),
            WS_OVERLAPPEDWINDOW,
            60,
            80,
            1200,
            740,
            None,
            None,
            GetModuleHandleW(None).unwrap(),
            None,
        )
        .unwrap();
        let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
        pump();
        send.send(h.0 as isize).unwrap();
        while let Ok(paint) = work.recv_timeout(Duration::from_secs(5)) {
            if paint {
                pump();
            } else {
                let _ = InvalidateRect(h, None, false);
                let mut msg = MSG::default();
                let _ = PeekMessageW(&mut msg, None, WM_NULL, WM_NULL, PM_NOREMOVE);
            }
            if send.send(0).is_err() {
                break;
            }
        }
        let _ = DestroyWindow(h);
    });
    let reply = || answer.recv_timeout(Duration::from_secs(4)).unwrap();
    let id = Id(HWND(reply() as *mut _), std::process::id());
    let advance_owner = |paint| {
        request.send(paint).unwrap();
        assert_eq!(reply(), 0);
        pump();
    };
    let mut r = scene.open();
    let mut e = Entry {
        id,
        bounds: RECT::default(),
        app: "delayed".into(),
        layout: None,
        title: "Delayed".into(),
    };
    e.remember();
    r.groups.push(vec![e]);
    id.park();
    // Redundant parking while WM_SHOWWINDOW has not yet been processed
    // cannot schedule a second minimize.
    id.park();
    advance_owner(true);
    assert!(id.marked() && unsafe { IsIconic(id.0).as_bool() });
    RAILS.set(vec![r]);
    assert!(activate_direct(id.0));
    let mut r = RAILS.take().pop().unwrap();
    let sample = |r: &mut Rail, ms| {
        CLOCK.set(Some(frame_time() + Duration::from_millis(ms)));
        r.direct_tick(id.0);
        pump();
    };
    let source_stays = |r: &Rail| {
        assert!(r.direct.is_some());
        assert!(!active.marked() && !unsafe { IsIconic(active.0).as_bool() });
    };
    sample(&mut r, 70);
    source_stays(&r);
    advance_owner(true);
    assert!(!unsafe { IsIconic(id.0).as_bool() });
    sample(&mut r, 1);
    // Simulate a renderer reporting foreground before pumping a sent
    // message. Neither 24ms nor a full quarter second should remove A.
    sample(&mut r, 250);
    source_stays(&r);
    advance_owner(false);
    assert!(unsafe { GetUpdateRect(id.0, None, false).as_bool() });
    sample(&mut r, 90);
    sample(&mut r, 130);
    source_stays(&r);
    advance_owner(true);
    sample(&mut r, 5);
    source_stays(&r);
    sample(&mut r, 17);
    source_stays(&r);
    sample(&mut r, 214);
    assert!(r.direct.is_none() && active.marked());
    assert!(!unsafe { IsIconic(id.0).as_bool() });
    drop(request);
    owner.join().unwrap();
    r.groups.retain(|g| g[0].id != id);
    scene.reset(r);
}

#[test]
#[ignore = "isolated desktop with delayed transparency and child content"]
fn ordinary_restore_holds_the_source_through_transparency_and_a_dirty_child() {
    use windows::Win32::Graphics::Gdi::{GetUpdateRect, InvalidateRect};
    let _desktop = crate::desktop_tests::Desktop::isolated();
    let scene=Scene::new();
    let (a,b,c)=(scene.originals[0].id,scene.originals[1].id,scene.originals[2].id);
    let mut r=scene.open();
    r.collapse();
    SIDEBAR.set(false);
    scene.originals[1].restore();
    pump();
    unsafe {
        // B is minimized by a title bar, not Stage. Selecting its Dock icon
        // must guard A even though Genie owns the actual restore.
        let _=ShowWindow(b.0,SW_SHOWMINNOACTIVE);
        let style=GetWindowLongW(b.0,GWL_EXSTYLE);
        SetWindowLongW(b.0,GWL_EXSTYLE,style|WS_EX_LAYERED.0 as i32);
        SetLayeredWindowAttributes(b.0,COLORREF(0),0,LWA_ALPHA).unwrap();
        assert!(IsIconic(b.0).as_bool() && !b.marked());
        RAILS.set(vec![r]);
        assert!(!activate_direct(b.0));
        r=RAILS.take().pop().unwrap();
        assert_eq!(r.pending(), Some(b));
        let _=ShowWindow(b.0,SW_SHOWNOACTIVATE);
        let child=CreateWindowExW(WINDOW_EX_STYLE::default(),w!("STATIC"),w!("Client"),
            WS_CHILD|WS_VISIBLE,0,0,940,530,b.0,None,GetModuleHandleW(None).unwrap(),None).unwrap();
        pump();
        let tick=|r:&mut Rail,ms|{
            CLOCK.set(Some(frame_time()+Duration::from_millis(ms)));
            r.direct_tick(b.0);
        };
        for ms in [1,30,60,160] { tick(&mut r,ms); }
        assert!(r.direct.is_some() && !a.marked() && !IsIconic(a.0).as_bool());
        SetLayeredWindowAttributes(b.0,COLORREF(0),255,LWA_ALPHA).unwrap();
        pump();
        let _=InvalidateRect(child,None,false);
        assert!(GetUpdateRect(child,None,false).as_bool());
        assert!(!GetUpdateRect(b.0,None,false).as_bool());
        for ms in [1,40,60,150] { tick(&mut r,ms); }
        assert!(r.direct.is_some() && !a.marked() && !IsIconic(a.0).as_bool());
        pump();
        tick(&mut r,5);
        tick(&mut r,59);
        assert!(r.direct.is_some() && !a.marked());
        tick(&mut r,160);
        pump();
        assert!(r.direct.is_none() && a.marked());
        assert!(!IsIconic(b.0).as_bool());
        DestroyWindow(child).unwrap();
        SetWindowLongW(b.0,GWL_EXSTYLE,style);
    }
    // C wasn't in the previous inventory. Its status must not be inferred
    // from the first foreground callback, or the 82ms follow timer.
    scene.originals[2].restore();
    pump();
    r.groups.retain(|g|g[0].id!=c);
    RAILS.set(vec![r]);
    assert!(!activate_direct(c.0));
    let mut r=RAILS.take().pop().unwrap();
    assert_eq!(r.pending(), Some(c));
    r.direct_tick(c.0);
    CLOCK.set(Some(frame_time()+Duration::from_millis(85)));
    r.direct_tick(c.0);
    assert!(r.direct.is_some() && !b.marked() && !unsafe{IsIconic(b.0).as_bool()});
    r.cancel_direct();
    scene.reset(r);
}

#[test]
#[ignore = "private Stage, opaque thumbnail and a late Chromium-style content child"]
fn rail_landing_waits_for_opaque_and_painted_content() {
    use windows::Win32::Graphics::Gdi::{GetUpdateRect, InvalidateRect};
    let _desktop = crate::desktop_tests::Desktop::isolated();
    let scene = Scene::new();
    let mut r = scene.open();
    let target = click_card(&mut r);
    advance(&mut r, 22);
    advance(&mut r, 330);
    unsafe {
        let style = GetWindowLongW(target.0, GWL_EXSTYLE);
        SetWindowLongW(target.0, GWL_EXSTYLE, style | WS_EX_LAYERED.0 as i32);
        SetLayeredWindowAttributes(target.0, COLORREF(0), 0, LWA_ALPHA).unwrap();
        advance(&mut r, 10);
        assert!(target.marked());
        advance(&mut r, 34);
            let layer = r.flight.as_ref().unwrap().still.as_ref().unwrap().hwnd;
        let assert_covered = |r: &Rail| {
            let f = r.flight.as_ref().unwrap();
            let mut a = 0;
            GetLayeredWindowAttributes(layer, None, Some(&mut a), None).unwrap();
            assert!(f.landed.is_none() && f.restoring.is_some());
            assert_eq!(a,255);
            assert!(f.tracks.iter().all(|t| t.last.get().unwrap().1==0));
        };
        advance(&mut r, 70);
        assert_covered(&r);
        assert!(!IsIconic(target.0).as_bool());
        SetLayeredWindowAttributes(target.0,COLORREF(0),255,LWA_ALPHA).unwrap();
        let child = CreateWindowExW(WINDOW_EX_STYLE::default(),w!("STATIC"),w!("Renderer"),
            WS_CHILD|WS_VISIBLE,0,0,940,530,target.0,None,GetModuleHandleW(None).unwrap(),None).unwrap();
        pump();
        for ms in [15, 50, 64] {
            let _ = InvalidateRect(child, None, false);
            assert!(GetUpdateRect(child, None, false).as_bool());
            CLOCK.set(Some(frame_time() + Duration::from_millis(ms)));
            r.motion_tick();
            assert_covered(&r);
        }
        pump();
        advance(&mut r,10);
        assert_covered(&r);
        for _ in 0..22 {advance(&mut r,17);}
        assert!(!IsWindow(layer).as_bool());
        DestroyWindow(child).unwrap();
        SetWindowLongW(target.0,GWL_EXSTYLE,style);
    }
    check_active(&r, target);
    scene.reset(r);
}

use crate::desktop_tests::footprint;

#[test]
#[ignore = "private Win32 desktop, actual rail dispatch with interrupted QHD Dock gestures"]
fn user_alternates_rail_and_dock_without_parallel_overlays() {
    crate::desktop_tests::resource_test("stage::stress::user_alternates_rail_and_dock_without_parallel_overlays", || {
        let _desktop = crate::desktop_tests::Desktop::isolated();
        let scene = Scene::new();
        let mut genie = crate::genie::Genie::new();
        let mut img = tiny_skia::Pixmap::new(2560,1392).unwrap();
        img.fill(tiny_skia::Color::from_rgba8(54,156,94,255));
        let tile = std::sync::Arc::new(crate::genie::Frame::from(img));
        let mut peak = footprint();
        let mut timings = Vec::new();
        let mut initial = (0,0);
        let mut track = || {
            let (ws, private, pws) = footprint();
            peak = (peak.0.max(ws),peak.1.max(private),peak.2.max(pws));
        };
        let runs = if cfg!(debug_assertions) {2} else {5};
        for run in 0..runs {
            let mut r = scene.open();
            if run == 1 { initial = resources(); }
            let created = COUNTS.get()[0];
            for j in 0..6 {
                let restore = j%2 == 0;
                genie.burst_play(&tile,restore);
                genie.burst_advance(Duration::from_millis(12));
                track();
                let host = r.host;
                let (pt, selected) = clickable(&r);
                let original = r.groups[0][0].id;
                RAILS.set(vec![r]);
                event(host,WM_MOUSEMOVE,0,Some(pt),Some(&mut genie));
                event(host,WM_LBUTTONDOWN,0,Some(pt),Some(&mut genie));
                assert!(genie.busy(),"hover or press cancelled a live gesture");
                let now = Instant::now();
                event(host,WM_LBUTTONUP,0,Some(pt),Some(&mut genie));
                timings.push(now.elapsed().as_secs_f64()*1e3);
                assert!(!genie.busy(),"rail and Dock both own an animation");
                assert_eq!(std::sync::Arc::strong_count(&tile),1,"old large screenshot still held");
                assert!(reselecting(original.0));
                r = RAILS.take().pop().unwrap();
                assert_eq!(r.pending(), Some(selected));
                advance(&mut r,21);
                // Interrupt once during travel, once during destination handoff.
                if j%2 != 0 { advance(&mut r,330); advance(&mut r,14); }
                track();
                let desired = r.groups.iter().flatten()
                    .find(|e|e.id!=original && e.id!=selected && e.id.marked()).unwrap().id;
                RAILS.set(vec![r]);
                assert!(activate_direct(desired.0));
                genie.yield_to_switch(desired.0);
                r = RAILS.take().pop().unwrap();
                assert!(r.flight.is_none() && !genie.busy());
                pump();
                for _ in 0..24 {
                    r.direct_tick(desired.0);
                    advance(&mut r,17);
                    track();
                }
                assert!(r.direct.is_none());
                assert_eq!(r.groups[0][0].id,desired);
                if j==5 {
                    for _ in 0..40 {advance(&mut r,17);}
                    check_active(&r,desired);
                }
            }
            let made = COUNTS.get()[0] - created;
            assert_eq!(made, 1, "six quick handoffs should share the first motion host");
            let parked = r.idle_motion.as_deref().expect("interrupted host");
            let raw = parked.host;
            assert!(parked.tracks.is_empty() && parked.still.is_none() && parked.handoff.is_none());
            assert!(parked.pending.is_none() && parked.restoring.is_none() && parked.outgoing.is_none());
            assert!(!unsafe { IsWindowVisible(raw) }.as_bool());
            r.event_at(WM_TIMER, RETIRE_HOST, POINT::default());
            assert!(r.idle_motion.is_none() && !unsafe { IsWindow(raw) }.as_bool());
            if run > 0 {
                let after = resources();
                assert!(after.0<=initial.0+8 && after.1<=initial.1+4,"GDI/USER {initial:?} -> {after:?}");
            }
            scene.reset(r);
            println!("mixed run {run} end KiB (WS, private commit, private WS) {:?}",footprint());
        }
        println!("mixed QHD peak KiB (WS, private commit, private WS) {peak:?}, selection {}",summary(&mut timings));
        genie.burst_close();
    });
}

pub(super) fn chrome_landings(mut r: Rail, id: Id) {
    TESTING.set(true);
    crate::flyout::set_motion(true);
    let chrome=r.groups[0][0].clone();
    assert!(shell::composited_client(id.0));
    let client = unsafe {
        let w=CreateWindowExW(WINDOW_EX_STYLE::default(),w!("STATIC"),w!("Stage source"),
            WS_OVERLAPPEDWINDOW,100,90,910,610,None,None,GetModuleHandleW(None).unwrap(),None).unwrap();
        let _=ShowWindow(w,SW_SHOWNOACTIVATE);
        let mut e=Entry{id:Id(w,std::process::id()),bounds:RECT::default(),app:"Fixture".into(),title:"Synthetic source".into(),layout:None};
        e.remember();
        e
    };
    for j in 0..3 {
        r.groups=vec![vec![client.clone()],vec![chrome.clone()]];
        r.apply(false);
        let then=Instant::now();
        loop {
            pump();
            if unsafe {IsIconic(id.0).as_bool() && !IsIconic(client.id.0).as_bool()} {break;}
            assert!(then.elapsed()<Duration::from_secs(2));
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(id.marked());
        if j==0 { dock_switch::probe_foreground_cover(r.screen,&client,id); }
        r.unfold();r.reveal.v=1.;r.paint();
        let i=r.rows.ids.iter().position(|&v|v==Some(id)).unwrap();
        let start=Instant::now();
        r.choose(id,false,i);
        assert_eq!(r.pending(),Some(id));
        let mut restored=None;
        let mut landed=None;
        let mut held=false;
        while r.flight.is_some() {
            assert!(start.elapsed()<Duration::from_secs(2));
            pump();
            r.motion_tick();
            if let Some(f)=&r.flight {
                held |= f.still.is_some() && f.restoring.is_some();
                if !unsafe{IsIconic(id.0).as_bool()} {restored.get_or_insert(start.elapsed());}
                if f.landed.is_some(){landed.get_or_insert(start.elapsed());}
            }
            std::thread::sleep(Duration::from_millis(7));
        }
        let wait=landed.unwrap().saturating_sub(restored.unwrap());
        assert!(held && wait>=Duration::from_millis(90),"browser landing {wait:?}");
        assert!(client.id.marked() && !id.marked() && !unsafe{IsIconic(id.0).as_bool()});
        println!("Chrome rail pass {j} to fade {}ms after restore, total {}ms",wait.as_millis(),start.elapsed().as_millis());
        r.collapse();
    }
    r.groups.clear();
    client.restore();
    pump();
    unsafe{DestroyWindow(client.id.0).unwrap();}
    TESTING.set(false);
}

#[test]
#[ignore = "private Win32 desktop, no keyboard, cursor or foreground changes"]
fn keyboard_and_dock_keep_the_last_real_source_on_rapid_redirects() {
    crate::desktop_tests::resource_test(
        "stage::stress::keyboard_and_dock_keep_the_last_real_source_on_rapid_redirects",
        || {
            let _desktop = crate::desktop_tests::Desktop::isolated();
            let scene = Scene::new();
            let mut r = scene.open();
            let (a, b, c) = (scene.originals[0].id, scene.originals[1].id, scene.originals[2].id);
            let visible = |id: Id| unsafe {
                !id.marked() && IsWindowVisible(id.0).as_bool() && !IsIconic(id.0).as_bool()
            };
            crate::switcher::search_host(r.host, false);
            ACTIVE.store(true, Ordering::Release);
            let stale = |id: Id| crate::switcher::take_stage(id.0.0 as isize, id.1).is_none();
            let mut fg = a;
            let changes = [b, a, b, c, a, b, a, c, b, c, a, c];
            let mut holds = 0;
            for (n, &target) in changes.iter().cycle().take(48).enumerate() {
                assert!(visible(fg));
                FOREGROUND.set(Some(fg.0));
                let parked = target.marked();
                if n % 5 != 3 {
                    // A stale release cannot consume the next request. The
                    // reverse destination may have no parking marker at all.
                    assert!(crate::switcher::queue_test_selection(&[fg.0]));
                    assert!(crate::switcher::queue_test_selection(&[target.0, fg.0]));
                    assert!(stale(fg));
                    assert!(crate::switcher::take_stage(target.0.0 as isize, target.1 + 1).is_none());
                    let wins = crate::switcher::take_stage(target.0.0 as isize, target.1).unwrap();
                    assert_eq!(wins, [target.0, fg.0]);
                    assert!(stale(target));
                }
                RAILS.set(vec![r]);
                assert_eq!(activate_direct(target.0), parked);
                r = RAILS.take().pop().unwrap();
                assert!(r.flight.is_none() && r.pending() == Some(target));
                assert!(r.direct.as_ref().unwrap().prior_foreground(fg.0));
                pump();
                assert!(visible(fg) && visible(target), "blank before focus at {n}");
                let old = fg;
                fg = target;
                FOREGROUND.set(Some(fg.0));
                for ms in [1, 8, 16, 9, 16] {
                    CLOCK.set(Some(frame_time() + Duration::from_millis(ms)));
                    r.direct_tick(fg.0);
                    pump();
                    assert!(visible(fg));
                    if parked {
                        assert!(visible(old), "old window retired with the first paint pending");
                        holds += 1;
                    }
                }
                if n % 3 == 2 {
                    for _ in 0..22 {
                        advance(&mut r, 17);
                        r.direct_tick(fg.0);
                        pump();
                        assert!(visible(fg));
                    }
                    assert!(r.direct.is_none() && r.groups[0][0].id == fg);
                }
            }
            for _ in 0..40 { advance(&mut r, 17); }
            check_active(&r, fg);
            assert!(holds >= 80);
            let [hosts, _, full_size, ..] = COUNTS.get();
            assert!(hosts > 0, "native DWM transitions were skipped");
            assert_eq!(full_size, 0, "a direct switch performed a desktop readback");
            println!("48 mixed redirects: {holds} overlap checks, {hosts} DWM covers, {full_size} readbacks");
            FOREGROUND.set(None);
            ACTIVE.store(false, Ordering::Release);
            crate::switcher::search_host(HWND::default(), false);
            scene.reset(r);
        },
    );
}

#[test]
#[ignore = "private desktop, interrupt a Dock fade from the rail before parking"]
fn rail_interrupt_uses_the_visible_window_during_a_dock_fade() {
    crate::desktop_tests::resource_test(
        "stage::stress::rail_interrupt_uses_the_visible_window_during_a_dock_fade",
        || {
            let _desktop = crate::desktop_tests::Desktop::isolated();
            let scene = Scene::new();
            let [a, b, c] = [0, 1, 2].map(|i| scene.originals[i].id);
            for (delay, visible, join) in [(105, b, false), (25, a, false), (105, b, true), (25, a, true)] {
                FOREGROUND.set(Some(a.0));
                RAILS.set(vec![scene.open()]);
                assert!(activate_direct(b.0));
                let mut r = RAILS.take().pop().unwrap();
                pump();
                FOREGROUND.set(Some(b.0));
                r.direct_tick(b.0);
                advance(&mut r, 1);
                r.direct_tick(b.0);
                advance(&mut r, delay - 1);
                r.direct_tick(b.0);
                assert_eq!(r.pending(), Some(b));
                assert_eq!(r.groups[0][0].id, a, "must test before the delayed park");
                assert!(!a.marked() && !b.marked());
                let i = r.rows.ids.iter().position(|&entry| entry == Some(c)).unwrap();
                r.choose(c, join, i);
                assert!(r.direct.is_none() && r.pending() == Some(c));
                let flight = r.flight.as_ref().unwrap();
                if join {
                    assert_eq!(r.groups[0].iter().map(|e|e.id).collect::<Vec<_>>(), [c, visible]);
                    assert!(flight.outgoing.is_none());
                } else {
                    assert_eq!(flight.outgoing, Some(visible), "stale image after {delay} ms");
                    assert!(flight.priming);
                }
                for _ in 0..60 { advance(&mut r, 17); }
                check_active(&r, c);
                scene.reset(r);
            }
            FOREGROUND.set(None);
        },
    );
}

#[test]
#[ignore = "private desktop, rail to Dock and back in one unfinished animation"]
fn rail_dock_rail_keeps_the_last_submitted_geometry() {
    crate::desktop_tests::resource_test(
        "stage::stress::rail_dock_rail_keeps_the_last_submitted_geometry",
        || {
            let _desktop = crate::desktop_tests::Desktop::isolated();
            let scene = Scene::new();
            let [a, b, c, d] = [0, 1, 2, 3].map(|i| scene.originals[i].id);
            for (travel, shown) in [(30, a), (260, c)] {
                let mut r = scene.open();
                assert_eq!(click_card(&mut r), c);
                advance(&mut r, 20);
                advance(&mut r, travel);
                let motion = r.flight.as_ref().unwrap();
                let host = motion.host;
                let shown_rect = motion.tracks.iter().find(|t| t.id == shown).unwrap().last.get().unwrap().0;
                RAILS.set(vec![r]);
                assert!(activate_direct(d.0));
                let mut r = RAILS.take().pop().unwrap();
                pump();
                assert!(r.flight.is_none() && r.pending() == Some(d));
                assert!(unsafe { IsWindow(host).as_bool() });
                r.open = true;
                r.reveal.v = 1.;
                r.paint();
                let slot = r.rows.ids.iter().position(|&id| id == Some(b)).unwrap();
                r.choose(b, false, slot);
                assert!(r.direct.is_none() && r.pending() == Some(b));
                let next = r.flight.as_ref().unwrap();
                assert_eq!(next.host, host, "replaced the visible DWM surface");
                assert_eq!(next.outgoing, Some(shown));
                let kept = next.tracks.iter().find(|t| t.id == shown).unwrap();
                assert_eq!(kept.last.get().unwrap().0, shown_rect);
                for _ in 0..60 { advance(&mut r, 17); }
                check_active(&r, b);
                scene.reset(r);
            }
        },
    );
}

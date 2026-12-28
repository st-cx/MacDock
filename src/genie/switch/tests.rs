//! No input or foreground requests. Only synthetic clients created on the
//! non-input desktop are shown. The foreground samples are passed by value.
use super::*;

const WIN: R = R {
    x: 40.,
    y: 60.,
    w: 200.,
    h: 140.,
};
const ICON: R = R {
    x: 240.,
    y: 390.,
    w: 36.,
    h: 36.,
};

fn isolated(test: impl FnOnce(&mut Genie, [HWND; 3])) {
    let _desktop = crate::desktop_tests::Desktop::isolated();
    let mut g = Genie::new();
    g.gpu_tried = true;
    let windows = [40, 280, 520].map(|x| unsafe {
        let h = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            w!("STATIC"),
            w!("Switch fixture"),
            WS_OVERLAPPEDWINDOW,
            x,
            60,
            200,
            140,
            None,
            None,
            None,
            None,
        )
        .unwrap();
        let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
        h
    });
    test(&mut g, windows);
    assert!(!g.busy());
    g.reset_overlay();
    OVERLAY.store(0, Ordering::Relaxed);
    unsafe {
        for h in windows {
            DestroyWindow(h).unwrap();
        }
        DestroyWindow(g.hwnd).unwrap();
    }
}

fn begin(g: &mut Genie, h: HWND) {
    let mut image = Pixmap::new(200, 140).unwrap();
    image.fill(tiny_skia::Color::from_rgba8(40, 80, 180, 255));
    assert!(g.play(
        h.0 as isize,
        Arc::new(image.into()),
        WIN,
        ICON,
        false,
        Then::Minimize(vec![h]),
        Then::Nothing,
        Pour::Down
    ));
    assert!(unsafe { IsWindowVisible(g.overlay()) }.as_bool());
}

fn take_minimize(h: HWND) -> bool {
    let mut m = MSG::default();
    unsafe { PeekMessageW(&mut m, h, WM_SYSCOMMAND, WM_SYSCOMMAND, PM_REMOVE) }.as_bool()
        && m.wParam.0 == SC_MINIMIZE as usize
}

fn pump_restore(h: HWND) {
    // ShowWindowAsync queues work even when the fixture owns the HWND.
    // Service only this synthetic client; the real application has its own loop.
    let start = Instant::now();
    unsafe {
        let mut msg = MSG::default();
        while IsIconic(h).as_bool() && start.elapsed() < Duration::from_millis(500) {
            while PeekMessageW(&mut msg, h, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&msg);
            }
            std::thread::yield_now();
        }
    }
}

fn minimized_snapshot(g: &mut Genie, h: HWND) {
    assert!(unsafe { IsIconic(h) }.as_bool());
    let mut tile = Pixmap::new(WIN.w as u32, WIN.h as u32).unwrap();
    tile.fill(tiny_skia::Color::from_rgba8(28, 101, 201, 255));
    g.store(h.0 as isize, tile, WIN);
}

fn fly_to_endpoint(g: &mut Genie) {
    for _ in 0..80 {
        g.burst_advance(Duration::from_millis(17));
        if g.anim.as_ref().is_some_and(|a| a.finished.is_some()) {
            return;
        }
    }
    panic!("animation never landed");
}

// The client, like a busy app, owns its own message queue. It cannot display
// anything until explicitly released, even if the renderer pumps messages.
fn slow_client(test: impl FnOnce(HWND, &mut dyn FnMut())) {
    use std::sync::mpsc::sync_channel;
    use windows::Win32::System::StationsAndDesktops::{GetThreadDesktop, SetThreadDesktop, HDESK};
    let desktop = unsafe { GetThreadDesktop(GetCurrentThreadId()) }.unwrap().0 as isize;
    let (tx, rx) = sync_channel(1);
    let (resume, gate) = sync_channel(1);
    std::thread::scope(|scope| {
        scope.spawn(move || unsafe {
            SetThreadDesktop(HDESK(desktop as *mut _)).unwrap();
            let h = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                w!("STATIC"),
                w!("Delayed client"),
                WS_OVERLAPPEDWINDOW,
                40,
                60,
                200,
                140,
                None,
                None,
                None,
                None,
            )
            .unwrap();
            let _ = ShowWindow(h, SW_SHOWMINNOACTIVE);
            tx.send(h.0 as isize).unwrap();
            if gate.recv() == Ok(true) {
                pump_restore(h);
                let _ = tx.send(h.0 as isize);
                let _ = gate.recv();
            }
            DestroyWindow(h).unwrap();
        });
        let h = hwnd_of(rx.recv_timeout(Duration::from_secs(2)).unwrap());
        let mut service = move || {
            resume.send(true).unwrap();
            rx.recv_timeout(Duration::from_secs(2)).unwrap();
        };
        // The channels are closed on unwind so a failed assertion cannot
        // leave a window thread waiting for a controller that no longer exists.
        test(h, &mut service);
    });
}

#[test]
#[ignore = "private desktop, actual delayed owner queue, no input"]
fn overlapping_restores_keep_the_endpoint_until_a_real_window_is_ready() {
    isolated(|g, [b, _, _]| {
        g.secs = (0.5, 0.5);
        for after_landing in [false, true] {
            slow_client(|a, resume| {
                unsafe {
                    let _ = ShowWindow(b, SW_SHOWMINNOACTIVE);
                }
                minimized_snapshot(g, a);
                minimized_snapshot(g, b);
                g.restore(a, vec![a], ICON, Pour::Down);
                g.burst_advance(Duration::from_millis(17));
                g.burst_advance(Duration::from_millis(17));
                if after_landing {
                    fly_to_endpoint(g);
                }
                let old = g.intent;
                assert!(!g.reverse_click(&[b]));
                g.restore(b, vec![b], ICON, Pour::Down);
                if !after_landing {
                    fly_to_endpoint(g);
                }
                assert!(!can_focus(old));
                assert!(unsafe { IsIconic(a) }.as_bool());
                for _ in 0..4 {
                    g.burst_advance(Duration::from_millis(17));
                    let landing = g.anim.as_ref().unwrap();
                    assert!(landing.finished.is_some() && landing.shown.is_none());
                    assert_eq!(landing.items[0].h, a.0 as isize);
                    assert!(unsafe { IsWindowVisible(g.overlay()) }.as_bool());
                    assert!(g.snaps.contains_key(&(b.0 as isize)));
                }
                resume();
                assert!(visible_client(a));
                g.frame();
                assert!(g.anim.as_ref().unwrap().shown.is_some());
                g.burst_advance(Duration::from_millis(17));
                assert_eq!(g.anim.as_ref().unwrap().items[0].h, a.0 as isize);
                g.burst_advance(Duration::from_millis(55));
                assert_eq!(g.anim.as_ref().unwrap().items[0].h, b.0 as isize);
                assert!(g.restores.is_empty() && can_focus(g.intent) && !current(old));
                fly_to_endpoint(g);
                pump_restore(b);
                assert!(visible_client(a) && visible_client(b));
                g.frame();
                g.burst_advance(Duration::from_millis(180));
                assert!(!g.busy());
            });
        }
    });
}

#[test]
#[ignore = "private desktop, synthetic browser frame and unpainted child"]
fn browser_landing_waits_for_a_visible_client_and_bounds_dirty_content() {
    use windows::Win32::Foundation::COLORREF;
    unsafe extern "system" fn proc(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        unsafe { DefWindowProcW(h, msg, w, l) }
    }
    isolated(|g, _| unsafe {
        let name = w!("Chrome_WidgetWin_MacDockFixture");
        let instance = GetModuleHandleW(None).unwrap();
        let class = WNDCLASSW {
            hInstance: instance.into(),
            lpszClassName: name,
            lpfnWndProc: Some(proc),
            ..Default::default()
        };
        assert_ne!(RegisterClassW(&class), 0);
        let h = CreateWindowExW(
            WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_LAYERED,
            name,
            w!("Synthetic browser"),
            WS_POPUP,
            40,
            60,
            200,
            140,
            None,
            None,
            instance,
            None,
        )
        .unwrap();
        let child = CreateWindowExW(
            WS_EX_NOACTIVATE,
            w!("STATIC"),
            w!("Synthetic content"),
            WS_VISIBLE | WS_CHILD,
            0,
            0,
            190,
            130,
            h,
            None,
            None,
            None,
        )
        .unwrap();
        SetLayeredWindowAttributes(h, COLORREF(0), 0, LWA_ALPHA).unwrap();
        let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
        assert!(composited_client(h));
        assert!(g.play(
            h.0 as isize,
            Arc::new(Pixmap::new(200, 140).unwrap().into()),
            WIN,
            ICON,
            true,
            Then::Nothing,
            Then::Nothing,
            Pour::Down
        ));
        fly_to_endpoint(g);
        g.frame();
        assert!(g.anim.as_ref().unwrap().shown.is_none());
        SetLayeredWindowAttributes(h, COLORREF(0), 255, LWA_ALPHA).unwrap();
        assert!(ValidateRect(h, None).as_bool());
        assert!(InvalidateRect(child, None, false).as_bool());
        g.frame();
        let a = g.anim.as_ref().unwrap();
        assert_eq!(a.landing.grace, COMPOSITED_PAINT);
        assert!(a.shown.is_some());
        g.burst_advance(Duration::from_millis(58));
        assert!(!g.anim.as_ref().unwrap().landing.fading);
        g.burst_advance(Duration::from_millis(64));
        assert_eq!(g.anim.as_ref().unwrap().landing.grace, DIRTY_LIMIT);
        assert!(!g.anim.as_ref().unwrap().landing.fading);
        g.burst_advance(Duration::from_millis(64));
        assert!(g.anim.as_ref().unwrap().landing.fading);
        g.burst_advance(Duration::from_millis(135));
        assert!(!g.busy());
        DestroyWindow(h).unwrap();
        UnregisterClassW(name, instance).unwrap();
    });
}

#[test]
#[ignore = "private desktop, stalled owner and rapid selection changes"]
fn stalled_landing_skips_a_second_flight_and_cannot_reclaim_focus() {
    isolated(|g, [b, c, _]| {
        slow_client(|a, _| {
            unsafe {
                let _ = ShowWindow(b, SW_SHOWMINNOACTIVE);
                let _ = ShowWindow(c, SW_SHOWMINNOACTIVE);
            }
            for h in [a, b, c] {
                minimized_snapshot(g, h);
            }
            g.restore(a, vec![a], ICON, Pour::Down);
            g.restore(b, vec![b], ICON, Pour::Down);
            assert!(g.reverse_click(&[a]));
            assert!(g.restores.is_empty() && g.anim.as_ref().unwrap().restore);
            fly_to_endpoint(g);
            let old = g.intent;
            g.restore(b, vec![b], ICON, Pour::Down);
            g.restore(c, vec![c], ICON, Pour::Down);
            assert_eq!(g.restores.len(), 1);
            assert!(!can_focus(old));
            g.burst_advance(BACKING_LIMIT);
            assert!(g.anim.is_none() && g.restores.is_empty() && !current(old));
            assert_eq!(g.cover.as_ref().unwrap().target, c);
            assert!(unsafe { IsWindowVisible(g.overlay()) }.as_bool());
            pump_restore(c);
            assert!(visible_client(c));
            assert!(!can_focus(old));
            let started = g.cover.as_ref().unwrap().started;
            let _ = unsafe { ShowWindow(b, SW_SHOWMINNOACTIVE) };
            g.restore(b, vec![b], ICON, Pour::Down);
            assert_eq!(g.cover.as_ref().unwrap().target, b);
            assert_eq!(g.cover.as_ref().unwrap().started, started);
            pump_restore(b);
            assert!(visible_client(b));
            g.cover.as_mut().unwrap().started -= COVER_LIMIT;
            g.frame();
            assert!(!g.busy());
        });
    });
}

#[test]
#[ignore = "only the private desktop's synthetic window is minimized"]
fn selecting_a_rail_card_during_restore_keeps_the_unshown_window_pixels() {
    isolated(|g, [h, _, _]| {
        unsafe { let _ = ShowWindow(h, SW_SHOWMINNOACTIVE); }
        minimized_snapshot(g, h);
        let key = h.0 as isize;
        let ptr = g.snaps[&key].img.data().as_ptr();
        g.restore(h, vec![h], ICON, Pour::Down);
        assert!(g.anim.is_some() && !g.snaps.contains_key(&key));
        g.yield_to_stage();
        assert!(!g.busy() && unsafe { IsIconic(h) }.as_bool());
        let saved = g.snaps.get_mut(&key).unwrap();
        assert!(saved.minimized);
        saved.at -= Duration::from_secs(10);
        assert!(source::restorable(saved, h));
        assert_eq!(saved.img.data().as_ptr(), ptr);
        assert!(!unsafe { IsWindowVisible(g.overlay()) }.as_bool());
    });
}

#[test]
#[ignore = "private desktop, synthetic compositor frame and focus samples"]
fn retained_frame_is_bounded_and_never_runs_old_actions() {
    isolated(|g, [a, b, c]| {
        begin(g, a);
        g.yield_to_switch(b);
        assert!(g.anim.is_none() && g.busy() && unsafe { IsWindowVisible(g.overlay()) }.as_bool());
        let cover = g.cover.as_mut().unwrap();
        let origin = cover.started;
        let ms = |n| origin + Duration::from_millis(n);
        assert!(cover.keep(ms(3), b));
        unsafe {
            let _ = ShowWindow(b, SW_SHOWMINNOACTIVE);
        }
        assert!(cover.keep(ms(24), b));
        unsafe {
            let _ = ShowWindow(b, SW_SHOWNOACTIVATE);
        }
        assert!(cover.keep(ms(45), b));
        assert!(cover.keep(ms(49), b));
        assert!(!cover.keep(ms(68), b));
        g.yield_to_switch(c);
        let cover = g.cover.as_mut().unwrap();
        assert_eq!(cover.started, origin);
        assert!(!cover.keep(origin + COVER_LIMIT, c));
        cover.pid ^= 1;
        g.frame();
        assert!(!g.busy() && !unsafe { IsWindowVisible(g.overlay()) }.as_bool());
        assert!(!take_minimize(a));
        begin(g, a);
        g.yield_to_switch(c);
        g.paused = true;
        g.frame();
        assert!(!g.busy() && !take_minimize(a));
    });
}

#[test]
#[ignore = "private desktop, intentionally delayed WM_SYSCOMMAND"]
fn reversal_keeps_cover_until_minimize_acknowledgement() {
    isolated(|g, [a, b, _]| {
        begin(g, a);
        g.frame();
        g.frame();
        assert!(take_minimize(a) && !take_minimize(a));
        assert!(g.reverse_click(&[a]));
        let mut anim = g.anim.take().unwrap();
        anim.finished = Some(Instant::now());
        anim.prepare_undo();
        assert!(!g.complete_restore(&mut anim));
        assert!(matches!(anim.done, Then::Restore(..)));
        assert!(unsafe { IsWindowVisible(g.overlay()) }.as_bool());
        // A second job queued before the acknowledgement owns activation.
        // This branch must restore the first window without focusing it.
        g.restores.push_back(WaitingRestore {
            wins: vec![(b, shell::window_pid(b))],
            icon: ICON,
            pour: Pour::Down,
        });
        unsafe {
            let _ = ShowWindow(a, SW_SHOWMINNOACTIVE);
        }
        assert!(unsafe { IsIconic(a) }.as_bool());
        assert!(g.complete_restore(&mut anim));
        assert!(matches!(anim.done, Then::Nothing));
        pump_restore(a);
        assert!(!unsafe { IsIconic(a) }.as_bool());
        assert!(!take_minimize(b));
        g.restores.clear();
        g.hide_overlay();
    });
}

#[test]
#[ignore = "private desktop, late and superseded window commands"]
fn stale_actions_and_declined_minimize_cannot_reactivate_a_client() {
    isolated(|g, [a, b, _]| {
        begin(g, a);
        g.frame();
        supersede_restore();
        g.frame();
        assert!(!g.busy() && !take_minimize(a));
        g.new_intent();
        begin(g, b);
        g.frame();
        g.frame();
        assert!(take_minimize(b) && g.reverse_click(&[b]));
        let mut anim = g.anim.take().unwrap();
        anim.finished = Some(Instant::now() - UNDO_LIMIT);
        anim.prepare_undo();
        assert!(g.complete_restore(&mut anim));
        assert!(matches!(anim.done, Then::Nothing));
        assert!(!take_minimize(b) && !unsafe { IsIconic(b) }.as_bool());
        g.hide_overlay();
    });
}

#[test]
#[ignore = "private desktop, single restore worker with synthetic windows only"]
fn asynchronous_restore_waits_off_thread_and_preserves_maximize() {
    use windows::Win32::System::StationsAndDesktops::{GetThreadDesktop, SetThreadDesktop, HDESK};
    isolated(|_, [a, b, _]| unsafe {
        let desktop = GetThreadDesktop(GetCurrentThreadId()).unwrap().0 as isize;
        let pid = std::process::id();
        for (h, zoomed) in [(a, false), (b, true)] {
            if zoomed {
                let _ = ShowWindow(h, SW_SHOWMAXIMIZED);
            }
            shell::observe_placement(h);
            let _ = ShowWindow(h, SW_SHOWMINNOACTIVE);
            assert!(IsIconic(h).as_bool());
            let retired = claim();
            let active = claim();
            restore_single(h, pid, retired);
            assert!(IsIconic(h).as_bool());
            let key = h.0 as isize;
            let worker = std::thread::spawn(move || {
                SetThreadDesktop(HDESK(desktop as *mut _)).unwrap();
                restore_single(hwnd_of(key), pid, active);
            });
            pump_restore(h);
            worker.join().unwrap();
            assert!(!IsIconic(h).as_bool());
            assert_eq!(IsZoomed(h).as_bool(), zoomed);
        }
    });
}

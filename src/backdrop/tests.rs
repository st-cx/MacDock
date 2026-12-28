use super::*;
use std::time::{Duration, Instant};
use windows::core::w;

#[test]
fn restore_filters_a_transient_empty_catalog_with_or_without_a_device() {
    for idle in [true, false] {
        let mut out = Publication::reopened(true, false);
        let empty = |out: &mut Publication, ms| {
            if idle { out.idle_empty(ms, true) } else { out.send(ms, true, true, false) }
        };
        assert!(!empty(&mut out, 10), "a single empty snapshot flashed wallpaper, idle={idle}");
        assert!(!empty(&mut out, 48));
        assert_eq!(out.deadline(), Some(130), "layout traffic cannot postpone the retry");
        assert!(!out.send(78, true, false, false));
        assert_eq!(out.deadline(), Some(263));
        assert!(!out.send(79, true, false, true), "a rear layer is not a complete scene");
        assert!(out.send(92, true, true, true));
        assert!(out.deadline().is_none() && out.has_pixels);
    }
}

#[test]
fn restore_still_clears_a_real_desktop_and_times_out_a_missing_window() {
    for idle in [false, true] {
        let empty = |out: &mut Publication, ms| {
            if idle { out.idle_empty(ms, true) } else { out.send(ms, true, true, false) }
        };
        let mut out = Publication::reopened(true, true);
        assert!(empty(&mut out, 10), "an actual desktop must clear immediately");
        assert!(out.deadline().is_none());
        let mut out = Publication::reopened(true, false);
        assert!(!empty(&mut out, 200));
        assert!(!empty(&mut out, 319));
        assert!(empty(&mut out, 320), "the absent window cannot leave old content indefinitely");
        assert!(!out.has_pixels && out.deadline().is_none());
        let mut out = Publication::reopened(true, false);
        assert!(!empty(&mut out, 400));
        assert!(!out.send(520, true, false, false));
        assert!(!out.send(704, false, false, false));
        assert!(out.send(705, false, false, false));
        assert!(out.send(802, true, true, true), "late pixels must still arrive");
    }
    let mut clear = Publication::reopened(false, false);
    assert!(!clear.idle_empty(0, false));
    assert!(clear.deadline().is_none());
}
#[test]
fn retirement_caps_churn_wakes_once_and_detects_a_stuck_closer() {
    let state = Retiring::default();
    state.since.store(10, Ordering::Release);
    for n in 0..MAX_WINDOWS {
        state.count.store(n, Ordering::SeqCst);
        assert_eq!(state.admit(1), n < 3);
    }
    assert!(!state.stuck(10 + STUCK_MS - 1));
    assert!(state.stuck(10 + STUCK_MS));
    state.count.store(3, Ordering::SeqCst);
    assert!(state.done());
    assert!(!state.done());
    assert!(state.admit(MAX_WINDOWS - 1));
    assert!(!state.stuck(10 + STUCK_MS));
}

fn captures() -> (SharedDevice, Captures) {
    let device = capture_device().unwrap();
    let (dev, ctx, rt) = device.get().clone();
    let c = Captures {
        fixture: None,
        panel: false,
        dev,
        ctx,
        rt,
        caps: HashMap::new(),
        order: Vec::new(),
        notify: 0,
        pending: Arc::new(AtomicBool::new(false)),
        staging: None,
        region: RECT::default(),
        closer: spawn_closer(Arc::new(Shared::default()), 0),
    };
    (device, c)
}

#[test]
fn mapped_glass_handles_pitch_alpha_and_every_changed_row() {
    assert!(read_rows(0, 9, None, |_| panic!()).is_none());
    assert!(read_rows(1, 0, None, |_| panic!()).is_none());
    let (w, h, pitch) = (13, 17, 64);
    let mut bytes = vec![77; pitch * h];
    let load = |bytes: &[u8], previous: Option<&Pixmap>| {
        read_rows(w as u32, h as u32, previous, |y| &bytes[y * pitch..][..w * 4])
            .unwrap().normalize(previous)
    };
    for (raw, expected) in [
        ([2, 3, 4, 200], [2, 3, 4, 200]),
        ([0, 0, 0, 0], [0, 0, 0, 0]),
        ([0, 0, 0, 255], [0, 0, 0, 150]),
        ([0, 0, 0, 72], [0, 0, 0, 72]),
        ([1, 0, 0, 0], [1, 0, 0, 255]),
    ] {
        for line in bytes.chunks_exact_mut(pitch) {
            line[..w * 4].as_chunks_mut::<4>().0.fill(raw);
        }
        let StripRead::Pixels(image) = load(&bytes, None) else { panic!() };
        assert!(image.data().as_chunks::<4>().0.iter().all(|p| *p == expected));
        for line in bytes.chunks_exact_mut(pitch) { line[w * 4..].fill(29); }
        assert!(matches!(load(&bytes, Some(&image)), StripRead::Unchanged));
        let rotated = Pixmap::new(h as u32, w as u32).unwrap();
        assert!(matches!(load(&bytes, Some(&rotated)), StripRead::Pixels(_)));
        for row in 0..h {
            let offset = row * pitch + (w - 1) * 4;
            bytes[offset] ^= 1;
            let StripRead::Pixels(actual) = load(&bytes, Some(&image)) else { panic!() };
            let StripRead::Pixels(reference) = load(&bytes, None) else { panic!() };
            assert!(actual.data() == reference.data());
            bytes[offset] ^= 1;
        }
    }
}

#[test]
#[ignore = "private desktop, synthetic D3D source only"]
fn isolated_static_move_crop_gpu() {
    let _desktop = crate::desktop_tests::Desktop::isolated();
    let _com = crate::fly_wifi::mta();
    let (_dev, mut c) = captures();
    let (w, h) = (2560u32, 1440u32);
    let data: Vec<_> = (0..w * h)
        .map(|i| [(i % w) as u8, (i / w) as u8, 113, 255])
        .collect();
    let desc = D3D11_TEXTURE2D_DESC {
        Width: w,
        Height: h,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        ..Default::default()
    };
    let init = D3D11_SUBRESOURCE_DATA {
        pSysMem: data.as_ptr().cast(),
        SysMemPitch: w * 4,
        SysMemSlicePitch: 0,
    };
    let mut tex = None;
    unsafe {
        c.dev
            .CreateTexture2D(&desc, Some(&init), Some(&mut tex))
            .unwrap();
    }
    let tex = tex.unwrap();
    let strip = RECT {
        left: -2100,
        top: 670,
        right: -500,
        bottom: 748,
    };
    for i in 0..64 {
        let (x, y) = (-2540 + i * 6, -660 + i * 17);
        let bounds = RECT {
            left: x,
            top: y,
            right: x + w as i32,
            bottom: y + h as i32,
        };
        let (screen, src) = coverage::crop(bounds, strip, (w, h)).unwrap();
        assert_eq!(screen, strip);
        c.copy_strip(&tex, src).unwrap();
        if i == 0 {
            assert!(c.read(RECT::default(), None).is_none());
            assert!(c.read(RECT { left: i32::MIN, ..src }, None).is_none());
        }
        let StripRead::Pixels(pm) = c.read(src, None).unwrap() else { panic!() };
        assert!(matches!(c.read(src, Some(&pm)), Some(StripRead::Unchanged)));
        for (n, p) in pm.data().as_chunks::<4>().0.iter().enumerate() {
            let (dx, dy) = (n % 1600, n / 1600);
            assert_eq!(
                *p,
                data[(src.top as usize + dy) * w as usize + src.left as usize + dx]
            );
        }
    }
    let (_, tw, th) = c.staging.as_ref().unwrap();
    assert!(*tw <= 1664 && *th <= 80);
    println!("64 moved crops byte exact; staging {tw}x{th}, source {w}x{h}");
}

#[test]
#[ignore = "private non-input desktop, only the test's own synthetic HWND"]
fn isolated_wgc_lease_advances_and_retires() {
    let _desktop = crate::desktop_tests::Desktop::isolated();
    exercise_lease(false);
}

#[test]
#[ignore = "opt-in WGC on one synthetic off-screen, non-activating HWND only"]
fn offscreen_own_client_frame_delivery() {
    assert_eq!(std::env::var("MACDOCK_TEST_OFFSCREEN_WGC").as_deref(), Ok("1"));
    exercise_lease(true);
}

fn exercise_lease(offscreen: bool) {
    let _com = crate::fly_wifi::mta();
    let (_dev, mut c) = captures();
    unsafe {
        let x = if offscreen { GetSystemMetrics(SM_XVIRTUALSCREEN) - 4096 } else { 30 };
        let h = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED,
            w!("STATIC"),
            w!("Lease"),
            WS_POPUP,
            x,
            30,
            800,
            600,
            HWND::default(),
            HMENU::default(),
            None,
            None,
        )
        .unwrap();
        let mut bounds = RECT::default();
        GetWindowRect(h, &mut bounds).unwrap();
        if offscreen {
            use windows::Win32::Graphics::Gdi::{MonitorFromRect, MONITOR_DEFAULTTONULL};
            assert!(MonitorFromRect(&bounds, MONITOR_DEFAULTTONULL).0.is_null());
        }
        SetWindowPos(h, HWND_BOTTOM, 0, 0, 0, 0,
            SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_NOSIZE | SWP_NOMOVE).unwrap();
        GetWindowRect(h, &mut bounds).unwrap();
        assert_eq!(crate::shell::window_pid(h), GetCurrentProcessId());
        let id = h.0 as isize;
        c.fixture = Some(id);
        let roi = RECT {
            left: bounds.left + 70,
            top: bounds.top + 310,
            right: bounds.left + 650,
            bottom: bounds.top + 390,
        };
        let mut count = 0;
        let mut first = None;
        let mut changed = false;
        let mut latest = None;
        let mut layer = crate::gfx::Surface::new(800, 600).unwrap();
        for i in 0..48 {
            layer.pixmap().fill(if i / 4 % 2 == 0 { tiny_skia::Color::WHITE } else { tiny_skia::Color::BLACK });
            layer.present(h, x, 30);
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&msg);
            }
            c.update_list(roi, vec![(id, bounds)]);
            if i == 0 && c.caps.is_empty() {
                break;
            }
            if let Some(cap) = c.caps.get(&id) {
                latest = Some(Arc::downgrade(&cap.latest));
                count = cap.latest.lock().unwrap().arrivals;
                if let Some((r, pm)) = &cap.crop {
                    assert_eq!(*r, roi);
                    let value = pm.data()[0];
                    changed |= first.get_or_insert(value).abs_diff(value) > 100;
                }
            }
            std::thread::sleep(Duration::from_millis(28));
        }
        c.clear();
        let start = Instant::now();
        while c.closer.state.retiring.count.load(Ordering::SeqCst) > 0
            && start.elapsed() < Duration::from_secs(2)
        {
            std::thread::sleep(Duration::from_millis(2));
        }
        DestroyWindow(h).unwrap();
        println!(
            "own offscreen={offscreen}, frame arrivals={count}, pixels={}, changed={changed}, close={:?}",
            first.is_some(),
            start.elapsed()
        );
        assert_eq!(c.closer.state.retiring.count.load(Ordering::SeqCst), 0);
        if offscreen {
            assert!(count >= 4 && changed, "no alternating black/white synthetic frames");
        }
        if latest.is_none() {
            eprintln!("No private-desktop WGC support; frame cadence not tested");
            return;
        }
        assert!(latest.is_some_and(|s| s.upgrade().is_none()));
        if count==0 {
            eprintln!("No compositor frames on private desktop; frame cadence not tested");
            return;
        }
        assert!(
            count >= 4 && first.is_some(),
            "WGC delivered too few frames on the non-input desktop"
        );
    }
}

#[test]
fn two_slots_deliver_the_newest_frame_through_skipped_reads_resizes_and_shutdown() {
    struct Ticket<'a> {
        number: u64,
        live: &'a AtomicUsize,
    }
    impl Drop for Ticket<'_> {
        fn drop(&mut self) {
            self.live.fetch_sub(1, Ordering::SeqCst);
        }
    }
    let live = AtomicUsize::new(0);
    let state = Arc::new(Mutex::new(Latest::new((1440, 900))));
    let producer = Arc::downgrade(&state);
    for number in 1..=2048 {
        assert!(
            live.fetch_add(1, Ordering::SeqCst) < 2,
            "the producer ran out of slots"
        );
        let event = Ticket {
            number,
            live: &live,
        };
        let target = producer.upgrade().unwrap();
        let mut slot = target.lock().unwrap();
        if number % 113 == 0 {
            let old = slot.resize((1440 + number as i32, 900));
            drop(slot);
            drop(old);
            drop(event);
            assert_eq!(
                live.load(Ordering::SeqCst),
                0,
                "recreate must have an empty pool"
            );
            continue;
        }
        let old = slot.replace(event);
        drop(slot);
        drop(old);
        assert_eq!(live.load(Ordering::SeqCst), 1);
        if number % 7 == 0 {
            let mut slot = state.lock().unwrap();
            assert!(slot.fresh);
            assert_eq!(slot.frame.as_ref().unwrap().number, number);
            slot.fresh = false;
            // A subsequent move reuses this frame even without a new arrival.
            assert_eq!(slot.frame.as_ref().unwrap().number, number);
        }
    }
    drop(state);
    assert_eq!(live.load(Ordering::SeqCst), 0);
    assert!(producer.upgrade().is_none());
}

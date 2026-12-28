//! Synthetic frames for the mixed Stage/Genie regression on a private
//! desktop. Never enable a mouse hook, change system animations, capture
//! another window or request foreground activation from this harness.
use super::*;

impl Genie {
    pub(crate) fn burst_play(&mut self, img: &Arc<Frame>, restore: bool) -> bool {
        let win = R {
            x: 700.,
            y: 240.,
            w: img.width() as f64,
            h: img.height() as f64,
        };
        let icon = R {
            x: 1140.,
            y: 1320.,
            w: 72.,
            h: 72.,
        };
        assert!(!self.busy());
        // Same request as a Dock press with no artificial press-to-release
        // delay. The first gesture can run on the CPU while D3D warms up.
        self.warm_device();
        assert!(self.play(
            0,
            img.clone(),
            win,
            icon,
            restore,
            Then::Nothing,
            Then::Nothing,
            Pour::Down
        ));
        assert!(self.gpu_area.is_some() || self.surface.is_some());
        self.gpu.is_some()
    }

    pub(crate) fn burst_reverse(&mut self) {
        // Only reverse a synthetic restore. Changing direction on a normal
        // minimize would schedule a real foreground restore at the endpoint.
        let a = self.anim.as_ref().unwrap();
        assert!(a.initial_restore && a.finished.is_none());
        let position = a.head.time;
        assert!(self.reverse_click(&[HWND::default()]));
        assert_eq!(self.anim.as_ref().unwrap().head.time, position);
    }

    pub(crate) fn burst_advance(&mut self, interval: Duration) {
        if let Some(a) = self.anim.as_mut() {
            if a.frame >= 1 {
                a.vsync = None;
                a.start = Instant::now() - Duration::from_secs_f64(a.head.last) - interval;
            }
            if let Some(t) = a.finished.as_mut() {
                *t -= interval;
            }
            if let Some(t) = a.shown.as_mut() {
                *t -= interval;
            }
        }
        self.frame();
        if !self.busy() {
            assert!(self.gpu_area.is_none() && self.surface.is_none());
            assert!(!unsafe { IsWindowVisible(self.overlay()) }.as_bool());
        }
    }

    pub(crate) fn burst_close(mut self) {
        assert!(!self.busy());
        self.reset_overlay();
        assert!(self.gpu.is_none() && self.snaps.is_empty());
        OVERLAY.store(0, Ordering::Relaxed);
        unsafe { DestroyWindow(self.hwnd).unwrap() };
    }
}

#[test]
#[ignore = "private desktop, real display clock, synthetic pixels, no hooks or capture"]
fn first_frames_on_private_desktop() {
    crate::desktop_tests::resource_test(
        "genie::burst_tests::first_frames_on_private_desktop",
        || {
            let _desktop = crate::desktop_tests::Desktop::isolated();
            let mut clock = crate::frame_clock::FrameClock::new();
            let mut tile = Pixmap::new(1680, 960).unwrap();
            tile.fill(tiny_skia::Color::from_rgba8(71, 110, 222, 255));
            let tile = Arc::new(Frame::from(tile));
            let cpu = std::env::var("MACDOCK_TEST_GENIE_CPU").as_deref() == Ok("1");
            let p95 = |samples: &mut [f64]| {
                samples.sort_by(f64::total_cmp);
                samples[samples.len() * 95 / 100]
            };
            for first_restore in [false, true] {
                let mut player = Genie::new();
                player.gpu_tried = cpu;
                for (turn, restore) in [first_restore, !first_restore, first_restore]
                    .into_iter()
                    .enumerate()
                {
                    let mut submit = Vec::with_capacity(180);
                    let mut interval = Vec::with_capacity(180);
                    let mut first = Vec::with_capacity(4);
                    let start = Instant::now();
                    let gpu = player.burst_play(&tile, restore);
                    let setup = start.elapsed().as_secs_f64() * 1e3;
                    while player.busy() {
                        assert!(
                            start.elapsed()
                                < Duration::from_secs(if cfg!(debug_assertions) { 60 } else { 12 })
                        );
                        let now = Instant::now();
                        player.frame();
                        let cost = now.elapsed().as_secs_f64() * 1e3;
                        clock.submitted(cost);
                        while !clock.ready(true) {
                            unsafe {
                                let mut msg = MSG::default();
                                for _ in 0..100 {
                                    if !PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                                        break;
                                    }
                                    DispatchMessageW(&msg);
                                }
                            }
                            crate::EVENTS.take();
                        }
                        let dt = now.elapsed().as_secs_f64() * 1e3;
                        if first.len() < 4 {
                            let progress = player.anim.as_ref().unwrap().head.time * 1e3;
                            first.push((cost, dt, progress));
                        }
                        submit.push(cost);
                        interval.push(dt);
                    }
                    assert_eq!(first.len(), 4);
                    assert!(first.windows(2).all(|w| w[0].2 <= w[1].2));
                    assert!(!unsafe { IsWindowVisible(player.overlay()) }.as_bool());
                    // submit includes driver work on the UI thread. The display
                    // interval includes compositor wait, not a GPU timestamp query.
                    println!("Genie restore={restore} gpu={gpu} cold={} setup={setup:.3} ms first4(submit,interval,playhead)={first:.3?} frames={} P95 submit={:.3} interval={:.3} ms",
                    turn == 0, submit.len(), p95(&mut submit), p95(&mut interval));
                }
                player.burst_close();
            }
        },
    );
}

// Use a fresh owner on each click. Replaying a single Arc would miss driver
// uploads and duplicated full-resolution decode buffers during a real burst.
#[test]
#[ignore = "private desktop, synthetic QHD snapshots, no keyboard, mouse or screen capture"]
fn rapid_qhd_sources() {
    let _desktop = crate::desktop_tests::Desktop::isolated();
    let mut g = Genie::new();
    let mut start_ms = Vec::new();
    let mut present_ms = Vec::new();
    let mut submitted = 0;
    let mut gpu_starts = 0;
    for turn in 0..24 {
        let (w, h) = if turn % 4 < 2 {
            (2560, 1400)
        } else {
            (2028, 1256)
        };
        let mut tile = Pixmap::new(w, h).unwrap();
        tile.fill(tiny_skia::Color::from_rgba8(17, turn * 10, 25, 255));
        let tile = Arc::new(Frame::from(tile));
        let then = Instant::now();
        gpu_starts += usize::from(g.burst_play(&tile, turn % 2 == 0));
        start_ms.push(then.elapsed().as_secs_f64() * 1000.);
        for _ in 0..9 {
            let start = Instant::now();
            g.burst_advance(Duration::from_millis(12));
            present_ms.push(start.elapsed().as_secs_f64() * 1000.);
            unsafe {
                windows::Win32::Graphics::Dwm::DwmFlush().unwrap();
            }
            submitted += 1;
        }
        g.yield_to_stage();
        assert!(!g.busy());
        assert_eq!(Arc::strong_count(&tile), 1);
    }
    g.burst_close();
    start_ms.sort_by(f64::total_cmp);
    present_ms.sort_by(f64::total_cmp);
    println!("QHD sources GPU={gpu_starts} ticks={submitted} setup_p50={:.3} setup_p95={:.3} draw_p95={:.3}",
        start_ms[start_ms.len()/2], start_ms[start_ms.len()*95/100], present_ms[present_ms.len()*95/100]);
}

#[test]
#[ignore = "synthetic opaque QHD image, writes only a test fixture in a temporary directory"]
fn snapshot_io_peak() {
    let (w, h) = (2560u32, 1400u32);
    let dir = std::env::temp_dir().join(format!("macdock-codec-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("synthetic.png");
    let file = path.to_string_lossy();
    let pattern = |n: usize| [n as u8, (n / 53) as u8, (n / w as usize) as u8, 255];
    {
        let mut tile = Pixmap::new(w, h).unwrap();
        for (i, p) in tile
            .data_mut()
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .enumerate()
        {
            *p = pattern(i);
        }
        assert!(crate::gfx::save_png(&file, w, h, tile.data()));
    }
    let mut durations = vec![];
    for _ in 0..10 {
        let start = Instant::now();
        let tile = crate::gfx::bounded_image_file(&file, 4096, 12_000_000).unwrap();
        durations.push(start.elapsed().as_secs_f64() * 1e3);
        assert_eq!((tile.width(), tile.height()), (w, h));
        assert!(tile
            .data()
            .as_chunks::<4>()
            .0
            .iter()
            .enumerate()
            .all(|(n, p)| *p == pattern(n)));
    }
    durations.sort_by(f64::total_cmp);
    println!(
        "QHD PNG decode ms P50={:.3} max={:.3}",
        durations[5], durations[9]
    );
    std::fs::remove_file(&path).unwrap();
    std::fs::remove_dir(&dir).unwrap();
}

#[test]
#[ignore = "private desktop, two-minute-old synthetic snapshot, no input or desktop reads"]
fn idle_single_window_restore_adopts_the_pressed_image() {
    let _desktop = crate::desktop_tests::Desktop::isolated();
    let rect = R {
        x: 70.,
        y: 70.,
        w: 1920.,
        h: 1080.,
    };
    let icon = R {
        x: 985.,
        y: 1310.,
        w: 78.,
        h: 78.,
    };
    let mut g = Genie::new();
    g.secs = (0.5, 0.5);
    std::fs::create_dir_all(snap_dir()).unwrap();
    let mut img = Pixmap::new(1920, 1080).unwrap();
    for (i, p) in img.data_mut().as_chunks_mut::<4>().0.iter_mut().enumerate() {
        *p = [i as u8, (i / 53) as u8, (i / 1920) as u8, 255];
    }
    let small = Arc::new(Frame::from(cold_frame(img.as_ref()).unwrap()));
    // Arrival retires a restored window's PNG. Give each trial a new
    // window and its own file so deletion cannot race the next read.
    for hold in [0, 75, 35] {
        let h = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                windows::core::w!("STATIC"),
                windows::core::w!("Idle client"),
                WS_POPUP,
                70,
                70,
                1920,
                1080,
                None,
                None,
                None,
                None,
            )
            .unwrap()
        };
        unsafe {
            let _ = ShowWindow(h, SW_SHOWMINNOACTIVE);
        }
        let pid = std::process::id();
        let key = h.0 as isize;
        let path = archive::snapshot_path(key, pid, rect);
        assert!(crate::gfx::save_png(&path, 1920, 1080, img.data()));
        let old = Instant::now() - Duration::from_secs(120);
        g.last_overlay = old;
        g.handle(GenieEv::Timer(TIMER_COOL));
        g.handle(GenieEv::Timer(TIMER_WARM));
        assert!(g.gpu.is_none() && g.surface.is_none() && g.warm.is_none());
        g.snaps.insert(
            key,
            Snap {
                pid,
                minimized: true,
                cold: true,
                at: old,
                rect,
                img: small.clone(),
            },
        );
        g.prime_press(h, icon, Pour::Down, false);
        assert!(g.read_ahead.is_none());
        g.cancel_press();
        g.prime_press(h, icon, Pour::Down, true);
        let ahead = g.read_ahead.is_some();
        if !ahead {
            assert!(under_memory_pressure());
        }
        assert!(unsafe { IsIconic(h) }.as_bool() && !g.busy());
        std::thread::sleep(Duration::from_millis(hold));
        let start = Instant::now();
        g.restore(h, vec![h], icon, Pour::Down);
        let begin = start.elapsed();
        assert!(g.read_ahead.is_none());
        // Never send a Restore to an external app or change focus. Keep
        // production timing and drawing up to the final handoff.
        let a = g.anim.as_mut().expect("animated restore");
        assert!(a.restore && a.detail.is_some());
        a.done = Then::Nothing;
        g.cancel_press();
        let mut full = None;
        let mut frames = 0;
        let mut pos = 0.;
        let mut costs = vec![];
        loop {
            let now = Instant::now();
            g.frame();
            costs.push(now.elapsed().as_secs_f64() * 1000.);
            let a = g.anim.as_ref().unwrap();
            let dt = a.head.time - pos;
            assert!((-0.000001..=0.040001).contains(&dt));
            pos = a.head.time;
            frames += 1;
            if a.items[0].img.width() == 1920 && full.is_none() {
                full = Some(start.elapsed());
            }
            if a.finished.is_some() {
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(15));
            unsafe {
                windows::Win32::Graphics::Dwm::DwmFlush().unwrap();
            }
        }
        let motion = start.elapsed();
        assert_eq!(pos, 0.5);
        assert!(frames >= 12 && unsafe { IsIconic(h) }.as_bool());
        assert!(full.is_some());
        costs.sort_by(f64::total_cmp);
        println!("idle hold={hold} ahead={ahead} frames={frames} setup_ms={:.3} detail_ms={:.3} motion_ms={:.3} p95_ms={:.3}",
            begin.as_secs_f64()*1e3,full.unwrap().as_secs_f64()*1e3,motion.as_secs_f64()*1e3,costs[frames*95/100]);
        g.finish_dissolve(None);
        unsafe {
            DestroyWindow(h).unwrap();
        }
        g.prune();
        assert!(!g.snaps.contains_key(&key));
        let _ = std::fs::remove_file(path);
    }
    g.burst_close();
}

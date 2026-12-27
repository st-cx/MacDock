//! Synthetic frames for the mixed Stage/Genie regression on a private
//! desktop. Never enable a mouse hook, change system animations, capture
//! another window or request foreground activation from this harness.
use super::*;

impl Genie {
    pub(crate) fn burst_play(&mut self, img: &Arc<Pixmap>, restore: bool) -> bool {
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
    crate::desktop_tests::resource_test("genie::burst_tests::first_frames_on_private_desktop", || {
        let _desktop = crate::desktop_tests::Desktop::isolated();
        let mut clock = crate::frame_clock::FrameClock::new();
        let mut tile = Pixmap::new(1680, 960).unwrap();
        tile.fill(tiny_skia::Color::from_rgba8(71, 110, 222, 255));
        let tile = Arc::new(tile);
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
                        start.elapsed() < Duration::from_secs(if cfg!(debug_assertions) { 60 } else { 12 })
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
    });
}

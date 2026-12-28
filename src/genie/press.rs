//! Prepare expensive work from positive Dock intent. A hover never reads
//! screen pixels. A press may take one foreground picture, but cannot post
//! a minimize, change focus, persist anything, or show the overlay.
use super::*;
use crate::genie_gpu::Pipeline;
use std::sync::mpsc::{sync_channel, Receiver, TryRecvError};

static PREPARING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
struct Reserved;
impl Drop for Reserved {
    fn drop(&mut self) {
        PREPARING.store(false, Ordering::Release);
    }
}

pub(super) struct Prepared {
    result: Receiver<Option<Pipeline>>,
    extent: Arc<Mutex<Option<(u32, u32)>>>,
}

impl Prepared {
    fn new(result: Receiver<Option<Pipeline>>) -> Self {
        Self { result, extent: Arc::default() }
    }

    fn hint(&self, size: Option<(u32, u32)>) {
        if let Ok(mut extent) = self.extent.try_lock() {
            *extent = size;
        }
    }
}

impl Genie {
    pub(crate) fn warm_device(&mut self) {
        if self.paused || self.busy() || self.gpu_tried || self.warm.is_some() || crate::game::active() {
            return;
        }
        if PREPARING.swap(true, Ordering::AcqRel) {
            return;
        }
        let permit = Reserved;
        let (tx, rx) = sync_channel(1);
        let prepared = Prepared::new(rx);
        let extent = Arc::downgrade(&prepared.extent);
        let spawned = std::thread::Builder::new()
            .name("genie-device".into())
            .spawn(move || {
                let _reserved = permit;
                let mut pipeline = Pipeline::prepare().ok();
                // Only the worker owns this context. No mutex is held across
                // a driver call, and a cancelled press cannot retain a swap.
                let size = extent.upgrade().and_then(|e| e.try_lock().ok().and_then(|v| *v));
                if let (Some(p), Some(size)) = (&mut pipeline, size) {
                    p.prepare_extent(size);
                }
                let _ = tx.send(pipeline);
            });
        if spawned.is_ok() {
            self.warm = Some(prepared);
            unsafe {
                SetTimer(self.hwnd, TIMER_WARM, 3500, None);
            }
        }
    }

    pub(super) fn prepare_renderer(&mut self) {
        if self.gpu_tried {
            return;
        }
        let result = match self.warm.as_ref().map(|ready| ready.result.try_recv()) {
            Some(Ok(Some(p))) => Gpu::attach(p),
            Some(Ok(None) | Err(TryRecvError::Disconnected)) => {
                self.clear_warm();
                self.gpu_tried = true;
                self.defer_gpu_retry();
                return;
            }
            // Production never initializes a driver on the UI thread.
            // Tests also cover a deliberate cold start on the calling thread.
            #[cfg(test)]
            None => Gpu::new(),
            #[cfg(not(test))]
            None => return,
            Some(Err(TryRecvError::Empty)) => {
                if let Some(ready) = &self.warm { ready.hint(None); }
                return;
            }
        };
        self.clear_warm();
        self.gpu_tried = true;
        match result {
            Ok(g) => self.gpu = Some(g),
            Err(e) => {
                self.defer_gpu_retry();
                log(&format!("GPU genie unavailable, using the CPU: {e}"));
            }
        }
    }

    pub(super) fn clear_warm(&mut self) {
        if self.warm.take().is_some() {
            unsafe {
                let _ = KillTimer(self.hwnd, TIMER_WARM);
            }
        }
    }

    pub(crate) fn prime_press(&mut self, h: HWND, icon: R, pour: Pour, single: bool) {
        self.cancel_press();
        if self.paused
            || self.busy()
            || icon.blocked()
            || crate::game::on_game_display(h)
            || crate::fullscreen_rect(h).is_some()
            || crate::stage::parked(h)
            || crate::stage::reselecting(h)
        {
            return;
        }
        let iconic = unsafe { IsIconic(h).as_bool() };
        // Switching to another open window does not play a mesh.
        if !iconic && unsafe { GetForegroundWindow() } != h { return; }
        self.warm_device();
        if iconic {
            // A down event can hide most of the PNG latency after a long
            // idle. No work on mere hover or when the target is ambiguous.
            if single && !under_memory_pressure() {
                let preview = self.snaps.get(&(h.0 as isize)).cloned();
                self.read_ahead = preview.as_ref().and_then(|s| {
                    archive::ReadAhead::start(h, s, || self.retire_before_pixels(Instant::now(), None))
                });
                if self.read_ahead.is_some() && unsafe { SetTimer(self.hwnd, TIMER_PRESS, 175, None) == 0 } {
                    self.read_ahead = None;
                }
                if self.read_ahead.is_some() {
                    if let (Some(ready), Some(s)) = (&self.warm, self.snaps.get(&(h.0 as isize))) {
                        let area = frame_bounds(icon, std::iter::once((s.rect, look_of(s.rect).margin)));
                        ready.hint(Some(super::surface_size(area.grow(2.))));
                    }
                }
            }
            return;
        }
        // The same foreground, process, bounds and age have to pass again
        // at button-up. No active jobs are created by this speculative read.
        if let Some(job) = self.new_capture(h, &[h], icon, pour) {
            self.press = Some(job);
            unsafe {
                SetTimer(self.hwnd, TIMER_PRESS, 175, None);
            }
        }
    }

    pub(super) fn take_pressed_detail(&mut self, h: HWND) -> Option<archive::Detail> {
        let job = self.read_ahead.take()?;
        unsafe { let _ = KillTimer(self.hwnd, TIMER_PRESS); }
        job.accept(h, self.snaps.get(&(h.0 as isize))?)
    }

    pub(crate) fn cancel_press(&mut self) {
        let restore = self.read_ahead.take().is_some();
        if restore { self.clear_warm(); }
        if self.press.take().is_some() || restore {
            unsafe {
                let _ = KillTimer(self.hwnd, TIMER_PRESS);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::overlay::{
        set_docks,
        tests::{above, layer},
    };
    use windows::core::w;
    use windows::Win32::Graphics::Dwm::DwmFlush;
    fn image() -> Arc<Frame> {
        let mut board = Pixmap::new(960, 540).unwrap();
        board.fill(tiny_skia::Color::from_rgba8(26, 95, 220, 255));
        Arc::new(Frame::from(board))
    }
    fn flight(g: &mut Genie, h: HWND, started: Then, restore: bool) -> bool {
        g.play(
            h.0 as isize,
            image(),
            R {
                x: 46.,
                y: 34.,
                w: 960.,
                h: 540.,
            },
            R {
                x: 435.,
                y: 684.,
                w: 68.,
                h: 68.,
            },
            restore,
            started,
            Then::Nothing,
            Pour::Down,
        )
    }

    #[test]
    #[ignore = "private desktop, never touches the input desktop or captures the screen"]
    fn cover_first_dock_order_and_cancelled_driver() {
        let _desktop = crate::desktop_tests::Desktop::isolated();
        let mut g = Genie::new();
        unsafe {
            let dock = layer();
            let _ = ShowWindow(dock, SW_SHOWNOACTIVATE);
            set_docks(std::iter::once(dock));
            let app = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                w!("STATIC"),
                w!("Fake input"),
                WS_OVERLAPPEDWINDOW,
                46,
                34,
                960,
                540,
                None,
                None,
                None,
                None,
            )
            .unwrap();
            let _ = ShowWindow(app, SW_SHOWNOACTIVATE);
            // Deliberately keep the channel empty. Waiting on it would hang.
            let (_tx, rx) = sync_channel(1);
            g.warm = Some(Prepared::new(rx));
            let mut msg = MSG::default();
            let mut minimize =
                || PeekMessageW(&mut msg, app, WM_SYSCOMMAND, WM_SYSCOMMAND, PM_REMOVE).as_bool();
            assert!(flight(&mut g, app, Then::Minimize(vec![app]), false));
            assert!(g.gpu.is_none() && g.surface.is_some() && IsWindowVisible(g.overlay()).as_bool());
            assert!(above(dock, g.overlay()));
            g.frame();
            assert!(!minimize());
            assert!(g.reverse_click(&[app]));
            assert!(!g.busy() && !minimize() && !IsWindowVisible(g.overlay()).as_bool());
            assert!(flight(&mut g, app, Then::Minimize(vec![app]), false));
            g.frame();
            assert!(!minimize());
            DwmFlush().unwrap();
            g.frame();
            assert!(minimize() && !minimize());
            assert!(above(dock, g.overlay()) && g.anim.as_ref().unwrap().head.time > 0.);
            g.anim = None;
            g.hide_overlay();
            assert!(flight(&mut g, app, Then::Nothing, true));
            assert!(g.anim.as_ref().unwrap().head.time > 0.);
            g.frame();
            assert!(above(dock, g.overlay()));
            g.anim = None;
            g.reset_overlay();
            assert!(g.warm.is_none() && g.press.is_none() && g.surface.is_none());
            set_docks(std::iter::empty());
            for h in [g.hwnd, app, dock] {
                DestroyWindow(h).unwrap();
            }
        }
    }

    #[test]
    #[ignore = "private desktop with worker-created D3D pipeline, synthetic image"]
    fn device_prepared_off_thread_preserves_first_frame() {
        let _desktop = crate::desktop_tests::Desktop::isolated();
        let mut g = Genie::new();
        let start = Instant::now();
        g.warm_device();
        let queue = start.elapsed();
        assert!(!g.busy() && !unsafe { IsWindowVisible(g.hwnd) }.as_bool());
        let p = g
            .warm
            .as_ref()
            .unwrap()
            .result
            .recv_timeout(Duration::from_secs(10))
            .unwrap()
            .unwrap();
        let created = start.elapsed();
        let (tx, rx) = sync_channel(1);
        tx.send(Some(p)).unwrap();
        g.warm = Some(Prepared::new(rx));
        let dock = layer();
        unsafe {
            let _ = ShowWindow(dock, SW_SHOWNOACTIVATE);
        }
        set_docks(std::iter::once(dock));
        let begin = Instant::now();
        g.prepare_renderer();
        let attached = begin.elapsed();
        let board = image();
        let paint = Instant::now();
        assert!(g.play(
            0,
            board,
            R {
                x: 46.,
                y: 34.,
                w: 960.,
                h: 540.
            },
            R {
                x: 435.,
                y: 684.,
                w: 68.,
                h: 68.
            },
            true,
            Then::Nothing,
            Then::Nothing,
            Pour::Down
        ));
        println!("attach={attached:?}, present={:?}", paint.elapsed());
        println!(
            "warmup dispatch={queue:?}, device ready={created:?}, attach + 960x540 present={:?}",
            begin.elapsed()
        );
        assert!(g.gpu.is_some() && g.warm.is_none() && g.anim.as_ref().unwrap().head.time > 0.);
        assert!(above(dock, g.overlay()));
        g.frame();
        unsafe {
            DwmFlush().unwrap();
        }
        g.frame();
        assert!(above(dock, g.overlay()) && unsafe { IsWindowVisible(g.overlay()).as_bool() });
        g.anim = None;
        g.reset_overlay();
        set_docks(std::iter::empty());
        unsafe {
            DestroyWindow(dock).unwrap();
            DestroyWindow(g.hwnd).unwrap();
        }
    }

    #[test]
    #[ignore = "private desktop, interrupted group action, no actual focus changes"]
    fn direct_switch_supersedes_restore_and_group_request() {
        let _desktop = crate::desktop_tests::Desktop::isolated();
        let mut g = Genie::new();
        g.gpu_tried = true;
        let app = layer();
        let other = layer();
        let icon = R {
            x: 435.,
            y: 684.,
            w: 68.,
            h: 68.,
        };
        assert!(flight(&mut g, app, Then::Nothing, true));
        g.minimize_from_dock(app, vec![app, other], icon, Pour::Down);
        assert_eq!(g.minimizes.len(), 1);
        assert_eq!(g.minimizes[0].others, [(other, shell::window_pid(other))]);
        g.restores.push_back(WaitingRestore {
            wins: vec![(other, shell::window_pid(other))],
            icon,
            pour: Pour::Down,
        });
        // A destroyed or invalid destination gets no retained overlay.
        g.yield_to_switch(HWND::default());
        assert!(!g.busy() && !unsafe { IsWindowVisible(g.overlay()).as_bool() });
        assert!(g.snaps.contains_key(&(app.0 as isize)));
        for _ in 0..6 {
            g.frame();
            assert!(!g.busy());
        }
        g.reset_overlay();
        unsafe {
            DestroyWindow(other).unwrap();
            DestroyWindow(app).unwrap();
            DestroyWindow(g.hwnd).unwrap();
        }
    }

    #[test]
    #[ignore = "private desktop, synthetic captures only"]
    fn switch_retires_large_uncommitted_previews_and_preserves_reversals() {
        let _desktop = crate::desktop_tests::Desktop::isolated();
        let mut g = Genie::new();
        let (source, minimized, target) = (layer(), layer(), layer());
        let rect = R { x: 0., y: 0., w: 1920., h: 1080. };
        let img = Arc::new(Frame::from(Pixmap::new(1920, 1080).unwrap()));
        let pid = std::process::id();
        for h in [source, minimized, target] {
            g.snaps.insert(h.0 as isize, Snap {
                pid, cold: false, minimized: h == minimized, rect,
                img: img.clone(), at: Instant::now(),
            });
        }
        let slot = Arc::new(Mutex::new(None));
        let reader = Arc::downgrade(&slot);
        g.capture = Some((source.0 as isize, rect, slot));
        g.pending = Some((Instant::now(), source.0 as isize, pid));
        g.yield_to_switch(target);
        assert!(reader.upgrade().is_none() && g.pending.is_none());
        assert!(!g.snaps.contains_key(&(source.0 as isize)));
        assert!(g.snaps.contains_key(&(target.0 as isize)));
        assert!(g.snaps[&(minimized.0 as isize)].minimized);
        g.yield_to_stage();
        assert_eq!(g.snaps.len(), 1);
        assert_eq!(Arc::strong_count(&img), 2);
        assert!(Arc::ptr_eq(&g.snaps[&(minimized.0 as isize)].img, &img));
        g.reset_overlay();
        unsafe {
            for h in [source, minimized, target, g.hwnd] { DestroyWindow(h).unwrap(); }
        }
    }

    #[test]
    #[ignore = "private desktop, identity checks during a slow restore"]
    fn second_click_before_activation_is_remembered_once() {
        let _desktop = crate::desktop_tests::Desktop::isolated();
        let mut g = Genie::new();
        g.gpu_tried = true;
        let app = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW,
                w!("STATIC"),
                w!("Async restore"),
                WS_OVERLAPPEDWINDOW,
                46,
                34,
                960,
                540,
                None,
                None,
                None,
                None,
            )
            .unwrap()
        };
        unsafe {
            let _ = ShowWindow(app, SW_SHOWMINNOACTIVE);
        }
        assert!(unsafe { IsIconic(app) }.as_bool());
        assert!(flight(&mut g, app, Then::Nothing, true));
        g.anim.as_mut().unwrap().finished = Some(Instant::now());
        assert!(g.reverse_click(&[app]));
        g.frame();
        assert_eq!(g.minimizes.len(), 1);
        assert!(g.reverse_click(&[app]) && g.minimizes.is_empty());
        assert!(g.reverse_click(&[app]) && g.minimizes.len() == 1);
        g.minimizes[0].pid ^= 1;
        g.frame();
        assert!(g.minimizes.is_empty() && unsafe { IsIconic(app) }.as_bool());
        g.reset_overlay();
        unsafe {
            DestroyWindow(app).unwrap();
            DestroyWindow(g.hwnd).unwrap();
        }
    }
}

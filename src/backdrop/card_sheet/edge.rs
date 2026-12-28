//! A minimized DWM image can go blank as Explorer restores its backing
//! window. Freeze just the missing edge of that image on the return trip.
//! The only WGC target is our own narrow off-screen sheet, never the Dock,
//! a monitor, or the source application.
use super::*;
mod stack;
use stack::Plan;
pub(crate) use stack::{Patch, MAX_CLIENTS};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use windows::Win32::UI::HiDpi::{
    SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};

// No full-window pool or standing cache. One QHD x 180 BGRA strip is 1.76 MiB.
const MAX_PIXELS: i32 = 1_310_720;
const READ: Duration = Duration::from_millis(285);
const EXPIRE: Duration = Duration::from_millis(720);
static BUSY: AtomicBool = AtomicBool::new(false);
struct Permit;
impl Drop for Permit {
    fn drop(&mut self) {
        BUSY.store(false, Ordering::Release);
    }
}

#[derive(Clone, Copy)]
struct Crop {
    bounds: RECT,
    band: RECT,
    size: (i32, i32),
}

impl Crop {
    fn new(bounds: RECT, band: RECT) -> Option<Self> {
        let width = bounds.right.checked_sub(bounds.left)?;
        let height = bounds.bottom.checked_sub(bounds.top)?;
        let w = band.right.checked_sub(band.left)?;
        let h = band.bottom.checked_sub(band.top)?;
        if !(24..=16384).contains(&width)
            || !(24..=16384).contains(&height)
            || band.left < bounds.left
            || band.top < bounds.top
            || band.right > bounds.right
            || band.bottom > bounds.bottom
            || w <= 0
            || h <= 0
            || w.min(h) > 512
            || w * h > MAX_PIXELS
            || (w == width && h == height)
        {
            return None;
        }
        Some(Self {
            bounds,
            band,
            size: (w, h),
        })
    }

    fn source_rect(self, (sw, sh): (i32, i32)) -> Option<RECT> {
        // Match Plane's full-window destination, including invisible borders.
        // Reject resized windows and stale iconic stubs rather than stretch.
        let b = self.bounds;
        let (w, h) = (b.right - b.left, b.bottom - b.top);
        if sw <= 0 || sh <= 0 || sw.abs_diff(w) > 32 || sh.abs_diff(h) > 32 {
            return None;
        }
        let scale = |offset, full, actual| (offset * actual + full / 2) / full;
        let r = RECT {
            left: scale(self.band.left - b.left, w, sw),
            top: scale(self.band.top - b.top, h, sh),
            right: scale(self.band.right - b.left, w, sw),
            bottom: scale(self.band.bottom - b.top, h, sh),
        };
        (r.left < r.right && r.top < r.bottom).then_some(r)
    }
}

fn eligible(source: Source, bounds: RECT) -> bool {
    let h = HWND(source.0 as *mut _);
    if !permitted(source) || crate::game::protected(bounds) || crate::game::on_game_display(h) {
        return false;
    }
    unsafe {
        let ex = GetWindowLongPtrW(h, GWL_EXSTYLE) as u32;
        if ex & WS_EX_LAYERED.0 != 0 {
            // No colour key, per-pixel alpha or partially transparent window.
            let (mut alpha, mut flags) = (0, LWA_ALPHA);
            if GetLayeredWindowAttributes(h, None, Some(&mut alpha), Some(&mut flags)).is_err()
                || flags != LWA_ALPHA
                || alpha != 255
            {
                return false;
            }
        }
        IsIconic(h).as_bool()
            && ex & WS_EX_TRANSPARENT.0 == 0
            && GetAncestor(h, GA_ROOT) == h
            && crate::shell::window_pid(h) == source.1
    }
}

pub(crate) struct Request {
    plan: Arc<Plan>,
    start: Instant,
    pixels: Receiver<Patch>,
    cancelled: Arc<AtomicBool>,
    wake: SyncSender<()>,
}

impl Drop for Request {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
        let _ = self.wake.try_send(());
    }
}

impl Request {
    pub(crate) fn start(source: HWND, pid: u32, bounds: RECT, band: RECT) -> Option<Self> {
        Self::launch(Plan::single(source, pid, bounds, band)?)
    }

    /// Pass clients front first, with physical pre-minimize bounds.
    pub(crate) fn stack(windows: &[(HWND, u32, RECT)], band: RECT) -> Option<Self> {
        Self::launch(Plan::stack(windows, band)?)
    }

    fn launch(plan: Plan) -> Option<Self> {
        if !plan.current() || BUSY.swap(true, Ordering::AcqRel) {
            return None;
        }
        let plan = Arc::new(plan);
        let worker_plan = Arc::clone(&plan);
        let permit = Permit;
        let start = Instant::now();
        let (send, pixels) = sync_channel(1);
        let (wake, ready) = sync_channel(1);
        let cancelled = Arc::new(AtomicBool::new(false));
        let worker_cancel = cancelled.clone();
        let signal = wake.clone();
        std::thread::Builder::new()
            .name("desktop-edge".into())
            .spawn(move || {
                let _permit = permit;
                let until = start + READ;
                let valid = || !worker_cancel.load(Ordering::Acquire) && Instant::now() < until;
                if !valid() || !worker_plan.current() {
                    return;
                }
                let _apt = crate::fly_wifi::mta();
                unsafe {
                    let _ =
                        SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
                }
                let _ = read(&worker_plan, until, &valid, signal, ready, send);
            })
            .ok()?;
        Some(Self {
            plan,
            start,
            pixels,
            cancelled,
            wake,
        })
    }

    #[cfg(test)]
    pub(crate) fn take(&mut self) -> Option<Pixmap> {
        let patch = self.take_patch()?;
        patch.holes.is_empty().then_some(patch.image)
    }
    pub(crate) fn take_patch(&mut self) -> Option<Patch> {
        let pixels = self.pixels.try_recv().ok()?;
        (self.start.elapsed() <= EXPIRE && self.plan.current()).then_some(pixels)
    }
}

fn read(
    plan: &Plan,
    until: Instant,
    valid: &impl Fn() -> bool,
    signal: SyncSender<()>,
    ready: Receiver<()>,
    send: SyncSender<Patch>,
) -> Option<()> {
    let size = plan.size;
    let (w, h) = size;
    // A DirectComposition client can have transparent visuals even when the
    // HWND isn't layered. An opaque backdrop would flatten them to alpha 255.
    // Leave one keyed row outside the thumbnail to prove this compositor
    // preserves transparency before trusting the image.
    let sheet = Sheet::new(w, h)?;
    if plan.keyed {
        unsafe {
            SetLayeredWindowAttributes(
                sheet.0,
                COLORREF(BACKGROUND),
                255,
                LWA_ALPHA | LWA_COLORKEY,
            )
            .ok()?;
        }
    }
    let mut thumbnails = Vec::with_capacity(plan.parts.len());
    let rect = RECT {
        left: 0,
        top: 0,
        right: w,
        bottom: h,
    };
    let tile = Tile {
        source: plan.parts.first()?.source,
        rect,
        index: 0,
    };
    for part in &plan.parts {
        let source = part.source;
        let pic = Picture::bind(sheet.0, HWND(source.0 as *mut _), source.1)?;
        if !valid()
            || !eligible(source, part.crop.bounds)
            || !pic.update(&DWM_THUMBNAIL_PROPERTIES {
                dwFlags: 15,
                rcSource: part.crop.source_rect(pic.size)?,
                rcDestination: part.dest,
                opacity: 255,
                fVisible: true.into(),
                ..Default::default()
            })
        {
            return None;
        }
        thumbnails.push(pic);
    }
    if !valid() {
        return None;
    }
    let gpu = capture_device()?;
    let (dev, ctx, rt) = gpu.get();
    let session = open_session(&sheet, size, rt, valid)?;
    let handler =
        TypedEventHandler::<Direct3D11CaptureFramePool, IInspectable>::new(move |_, _| {
            let _ = signal.try_send(());
            Ok(())
        });
    // Wait on frame notifications only. Dropping the request wakes this
    // wait too. The handler has no reference to the pool or image.
    let token = session.0.FrameArrived(&handler).ok()?;
    let result = (|| {
        if !valid() || !plan.current() || !sheet.outside() {
            return None;
        }
        session.1.as_ref()?.StartCapture().ok()?;
        // The first notification can precede the first thumbnail paint.
        // Admit at most one retry so an invalid feed cannot churn staging
        // textures every refresh until the deadline.
        for _ in 0..2 {
            if !valid() {
                return None;
            }
            ready
                .recv_timeout(until.saturating_duration_since(Instant::now()))
                .ok()?;
            if !valid() || !sheet.outside() || !plan.current() {
                return None;
            }
            let frame = Lease(session.0.TryGetNextFrame().ok()?);
            let dims = frame.0.ContentSize().ok()?;
            if (dims.Width, dims.Height) != size {
                return None;
            }
            let mut batch = read_tiles(
                dev,
                ctx,
                &frame.texture()?,
                std::slice::from_ref(&tile),
                (w as u32, size.1 as u32),
            )?;
            drop(frame);
            if let Some((_, image)) = batch.pop() {
                let Some(patch) = plan.finish(image) else {
                    continue;
                };
                if valid() && plan.current() {
                    // Return the sole BGRA allocation before WGC teardown.
                    send.try_send(patch).ok()?;
                }
                return Some(());
            }
        }
        None
    })();
    let _ = session.0.RemoveFrameArrived(token);
    result
}

fn strip_key(image: Pixmap) -> Option<Pixmap> {
    let (w, h) = (image.width(), image.height().checked_sub(1)?);
    let mut data = image.take();
    let end = data.len() - w as usize * 4;
    if data[end..].as_chunks::<4>().0.iter().any(|c| c[3] != 0) {
        return None;
    }
    data.truncate(end); // reuse the frame allocation, without the probe row
    Pixmap::from_vec(data, tiny_skia::IntSize::from_wh(w, h)?)
}

fn opaque(image: &Pixmap) -> bool {
    // read_tiles already rejects black/empty frames. Refuse an interrupted
    // paint exposing the sheet's background or a transparent edge.
    let key = (BACKGROUND << 8 | 255).to_be_bytes();
    image
        .data()
        .as_chunks::<4>()
        .0
        .iter()
        .all(|c| c[3] == 255 && *c != key)
}

#[cfg(test)]
mod composition;

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Graphics::Dwm::DwmFlush;

    const B: RECT = RECT {
        left: -2570,
        top: -11,
        right: 10,
        bottom: 1451,
    };
    const R: RECT = RECT {
        left: -2560,
        top: 1250,
        right: 0,
        bottom: 1440,
    };

    #[test]
    fn physical_source_mapping_and_budgets() {
        let c = Crop::new(B, R).unwrap();
        assert_eq!(c.size, (2560, 190));
        assert_eq!(
            c.source_rect((2580, 1462)),
            Some(RECT {
                left: 10,
                top: 1261,
                right: 2570,
                bottom: 1451
            })
        );
        assert!(c.source_rect((320, 176)).is_none());
        assert_eq!(c.source_rect((2560, 1440)).unwrap().bottom, 1429);
        for bad in [
            B,
            RECT { right: 11, ..R },
            RECT { left: -2571, ..R },
            RECT { top: 1440, ..R },
            RECT { top: i32::MIN, ..R },
            RECT { bottom: 1500, ..R },
            RECT { top: 100, ..R },
        ] {
            assert!(Crop::new(B, bad).is_none());
        }
        let big = RECT { left: -5000, ..B };
        assert!(Crop::new(
            big,
            RECT {
                left: -5000,
                top: 1000,
                ..R
            }
        )
        .is_none());
        assert!(Crop::new(B, RECT { right: -2440, ..B }).is_some());
        assert!(Request::start(HWND::default(), 0, B, R).is_none());
    }

    #[test]
    fn key_requires_a_transparent_guard_and_reuses_the_strip() {
        let mut image = Pixmap::new(900, 83).unwrap();
        image.data_mut()[..900 * 82 * 4].fill(255);
        let mut flattened = image.clone();
        *flattened.data_mut().last_mut().unwrap() = 255;
        assert!(strip_key(flattened).is_none());
        let ptr = image.data().as_ptr();
        let strip = strip_key(image).unwrap();
        assert_eq!(strip.data().as_ptr(), ptr);
        assert_eq!((strip.width(), strip.height()), (900, 82));
        assert!(opaque(&strip));
    }

    #[test]
    fn never_accept_transparency_or_an_exposed_sheet() {
        let mut p = Pixmap::new(240, 16).unwrap();
        p.data_mut().fill(255);
        assert!(opaque(&p));
        p.data_mut()[207] = 0;
        assert!(!opaque(&p));
        p.data_mut()[204..208].copy_from_slice(&[23, 2, 29, 255]);
        assert!(!opaque(&p));
    }

    #[test]
    fn dropping_an_unfinished_request_wakes_only_its_reader() {
        let (send, pixels) = sync_channel(1);
        let (wake, ready) = sync_channel(1);
        let cancelled = Arc::new(AtomicBool::new(false));
        let mut request = Request {
            plan: Arc::new(Plan::single(HWND::default(), 0, B, R).unwrap()),
            start: Instant::now(),
            pixels,
            cancelled: cancelled.clone(),
            wake,
        };
        assert!(request.take().is_none());
        assert!(ready.try_recv().is_err());
        drop(request);
        assert!(cancelled.load(Ordering::Acquire));
        assert_eq!(ready.try_recv(), Ok(()));
        assert!(send
            .try_send(Patch {
                image: Pixmap::new(10, 10).unwrap(),
                holes: vec![]
            })
            .is_err());
    }

    const FIELD: u32 = 0x003a87d3;
    const BOTTOM: u32 = 0x00bf7835;
    const MARK: u32 = 0x0042bf93;

    pub(super) unsafe fn client(w: i32, h: i32) -> (Sheet, RECT) {
        let x = GetSystemMetrics(SM_XVIRTUALSCREEN) - 2 * w - 768;
        let y = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let win = Sheet(
            CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                w!("STATIC"),
                w!("Edge fixture"),
                WS_POPUP,
                x,
                y,
                w,
                h,
                None,
                None,
                None,
                None,
            )
            .unwrap(),
        );
        assert!(win.outside());
        SetLayeredWindowAttributes(win.0, COLORREF(0), 255, LWA_ALPHA).unwrap();
        SetWindowPos(
            win.0,
            HWND_BOTTOM,
            0,
            0,
            0,
            0,
            SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_NOMOVE | SWP_NOSIZE,
        )
        .unwrap();
        assert!(win.outside());
        let _ = UpdateWindow(win.0);
        let mut bounds = RECT::default();
        GetWindowRect(win.0, &mut bounds).unwrap();
        assert_eq!(
            bounds,
            RECT {
                left: x,
                top: y,
                right: x + w,
                bottom: y + h
            }
        );
        let dc = GetDC(win.0);
        assert!(!dc.is_invalid());
        for (r, rgb) in [
            (
                RECT {
                    left: 0,
                    top: 0,
                    right: w,
                    bottom: h,
                },
                FIELD,
            ),
            (
                RECT {
                    left: 0,
                    top: h - 112,
                    right: w,
                    bottom: h,
                },
                BOTTOM,
            ),
            (
                RECT {
                    left: 75,
                    top: h - 85,
                    right: 142,
                    bottom: h - 5,
                },
                MARK,
            ),
        ] {
            let brush = CreateSolidBrush(COLORREF(rgb));
            assert!(!brush.is_invalid());
            assert_ne!(FillRect(dc, &r, brush), 0);
            let _ = DeleteObject(brush);
        }
        assert_eq!(
            windows::Win32::Graphics::Gdi::GetPixel(dc, 30, h - 80).0,
            BOTTOM
        );
        ReleaseDC(win.0, dc);
        assert!(GdiFlush().as_bool());
        for _ in 0..3 {
            DwmFlush().unwrap();
        }
        (win, bounds)
    }

    #[test]
    #[ignore = "opt-in only, synthetic off-screen DirectComposition and redirected clients"]
    fn offscreen_minimized_physical_edge() {
        assert_eq!(
            std::env::var("MACDOCK_TEST_OFFSCREEN_EDGE").as_deref(),
            Ok("1")
        );
        // Keep the lifetime of the host and the process coupled, just like
        // the UI executable. A later, unrelated GPU test must never become
        // the first COM apartment in a process with retired WGC callbacks.
        crate::desktop_tests::resource_test(
            "backdrop::card_sheet::edge::tests::offscreen_minimized_physical_edge",
            offscreen_host,
        );
    }

    fn offscreen_host() {
        use windows::Win32::System::Com::{
            CoDecrementMTAUsage, CoIncrementMTAUsage, CO_MTA_USAGE_COOKIE,
        };
        use windows::Win32::System::Ole::{OleInitialize, OleUninitialize};

        // Model the persistent OLE UI and the capture apartment. Keep the
        // latter alive between workers and through OLE teardown. No capture
        // sessions, graphics devices or module handles are held by this guard.
        struct Usage(CO_MTA_USAGE_COOKIE);
        impl Drop for Usage {
            fn drop(&mut self) {
                unsafe { CoDecrementMTAUsage(self.0).unwrap() };
            }
        }
        struct Host;
        impl Drop for Host {
            fn drop(&mut self) {
                unsafe { OleUninitialize() };
            }
        }
        let _usage = Usage(unsafe { CoIncrementMTAUsage().unwrap() });
        unsafe { OleInitialize(None).unwrap() };
        let _host = Host;
        // A second complete cycle also exercises delayed destruction and
        // reuse across separate D3D devices without sleeping out a timeout.
        for pass in 1..=2 {
            println!("offscreen edge pass {pass}");
            std::thread::spawn(super::composition::offscreen_no_redirect)
                .join()
                .unwrap();
            std::thread::spawn(redirected_client).join().unwrap();
            assert!(!BUSY.load(Ordering::Acquire));
        }
        // Submit the final thumbnail removals before dropping the host.
        unsafe { DwmFlush().unwrap() };
    }

    fn redirected_client() {
        let _apt = crate::fly_wifi::mta();
        unsafe {
            let _ = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let (source, bounds) = client(2560, 1440);
            let pid = std::process::id();
            let h = source.0;
            let bottom = RECT {
                top: bounds.bottom - 180,
                ..bounds
            };
            let left = RECT {
                right: bounds.left + 190,
                ..bounds
            };
            assert_eq!(crate::shell::window_pid(h), pid);
            assert!(Request::start(h, pid, bounds, bottom).is_none());
            let _ = ShowWindow(h, SW_SHOWMINNOACTIVE);
            for _ in 0..3 {
                DwmFlush().unwrap();
            }
            assert!(IsIconic(h).as_bool());
            assert!(Request::start(h, pid.wrapping_add(1), bounds, bottom).is_none());
            let retired = || {
                let began = Instant::now();
                while BUSY.load(Ordering::Acquire) {
                    assert!(began.elapsed() < Duration::from_secs(1));
                    std::thread::sleep(Duration::from_millis(2));
                }
            };
            for (n, band) in [bottom, left, bottom, left, bottom, bottom]
                .into_iter()
                .enumerate()
            {
                if n == 3 {
                    // An abandoned bottom strip must never reach the next side request.
                    drop(Request::start(h, pid, bounds, bottom).unwrap());
                    retired();
                }
                let began = Instant::now();
                let mut req = Request::start(h, pid, bounds, band).expect("accepted source");
                let launch = began.elapsed();
                assert!(Request::start(h, pid, bounds, band).is_none());
                let pixels = loop {
                    if let Some(p) = req.take() {
                        break p;
                    }
                    assert!(
                        began.elapsed() < EXPIRE,
                        "no image from own offscreen client at {:?}",
                        began.elapsed()
                    );
                    std::thread::sleep(Duration::from_millis(1));
                };
                let elapsed = began.elapsed();
                let w = (band.right - band.left) as usize;
                let height = (band.bottom - band.top) as usize;
                assert_eq!((pixels.width(), pixels.height()), (w as u32, height as u32));
                assert!(req.take().is_none());
                assert!(IsIconic(h).as_bool());
                let mut bad = 0usize;
                for (i, px) in pixels.data().as_chunks::<4>().0.iter().enumerate() {
                    let (x, from_bottom) = (i % w, height - i / w);
                    let rgb = if (75..142).contains(&x) && (6..=85).contains(&from_bottom) {
                        MARK
                    } else if from_bottom <= 112 {
                        BOTTOM
                    } else {
                        FIELD
                    };
                    let expected = (rgb << 8 | 255).to_be_bytes();
                    bad += usize::from(*px != expected);
                }
                println!(
                    "QHD {n} {w}x{height}, start {launch:?}, frame {elapsed:?}, different {bad}"
                );
                assert_eq!(bad, 0);
                retired();
            }
            let mut abandoned = Request::start(h, pid, bounds, bottom).unwrap();
            retired();
            SetLayeredWindowAttributes(h, COLORREF(0), 160, LWA_ALPHA).unwrap();
            assert!(abandoned.take().is_none());
            assert!(Request::start(h, pid, bounds, bottom).is_none());
            SetLayeredWindowAttributes(h, COLORREF(0), 255, LWA_ALPHA).unwrap();
            if SetWindowDisplayAffinity(h, WDA_EXCLUDEFROMCAPTURE).is_ok() {
                assert!(Request::start(h, pid, bounds, bottom).is_none());
                SetWindowDisplayAffinity(h, WDA_NONE).unwrap();
            }
        }
    }
}

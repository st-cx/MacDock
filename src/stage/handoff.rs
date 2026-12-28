//! A short-lived landing cover. Only the compositor readback runs on a
//! worker. HWND ownership and all drawing stay on the rail's UI thread.
use super::*;
use std::{
    sync::{
        mpsc::{self, Receiver, TryRecvError},
        Arc,
    },
    task::Poll,
    time::Duration,
};
use windows::Win32::Graphics::Gdi::*;

// One refresh and a QHD readback can exceed 42 ms on a busy compositor.
// A fast reader returns immediately. A stalled driver cannot block the UI
// thread, grow a queue, or attach its pixels to a newer selection.
const WAIT: Duration = Duration::from_millis(84);
const EXPIRY: Duration = Duration::from_millis(106);

pub(super) struct Handoff {
    start: Instant,
    bounds: RECT,
    complete: bool,
    pixels: Receiver<gfx::CapturedDib>,
    cancelled: Arc<AtomicBool>,
}

impl Drop for Handoff {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
    }
}

impl Handoff {
    pub(super) fn begin(host: HWND, dest: RECT, id: Id) -> Option<Self> {
        let mut bounds = RECT::default();
        unsafe { GetWindowRect(host, &mut bounds) }.ok()?;
        let left = dest.left.max(0);
        let top = dest.top.max(0);
        let w = dest.right.min(width(bounds)).saturating_sub(left);
        let h = dest.bottom.min(height(bounds)).saturating_sub(top);
        if w < 32 || h < 32 || w as i64 * h as i64 > 4_194_304 {
            return None;
        }
        if !id.marked() || !unsafe { IsIconic(id.0) }.as_bool() {
            return None;
        }
        // Compute the crop on the UI thread: the worker does not own the
        // per-monitor Dock registry. Never read a second Dock into a still.
        let requested = rect(bounds.left + left, bounds.top + top, w, h);
        let bounds = crate::overlay::above_docks(requested);
        let complete = bounds == requested;
        let (w, h) = (width(bounds), height(bounds));
        if w < 32 || h < 32 { return None; }
        let (tx, pixels) = mpsc::sync_channel(1);
        let cancelled = Arc::new(AtomicBool::new(false));
        let start = frame_time();
        #[cfg(test)]
        if stress::TESTING.get() {
            // The rapid-click fixture advances its own clock. Give that
            // fixture deterministic pixels without racing a real thread.
            stress::count(2);
            let mut sf = gfx::Surface::new(w as u32, h as u32)?;
            sf.bytes().fill(255);
            tx.try_send(sf.into_capture()?).ok()?;
            return Some(Self {
                start,
                bounds,
                complete,
                pixels,
                cancelled,
            });
        }
        read_once(host, id, bounds, start, Arc::clone(&cancelled), tx)?;
        Some(Self {
            start,
            bounds,
            complete,
            pixels,
            cancelled,
        })
    }

    pub(super) fn poll(&self, host: HWND) -> Poll<Option<Still>> {
        let elapsed = frame_time().saturating_duration_since(self.start);
        match self.pixels.try_recv() {
            Ok(data) if elapsed <= EXPIRY && crate::overlay::above_docks(self.bounds) == self.bounds => {
                Poll::Ready(unsafe { Still::present(host, self.bounds, self.complete, data) })
            }
            Err(TryRecvError::Empty) if elapsed < WAIT => Poll::Pending,
            _ => Poll::Ready(None),
        }
    }
}

fn read_once(
    host: HWND,
    id: Id,
    bounds: RECT,
    start: Instant,
    cancelled: Arc<AtomicBool>,
    tx: mpsc::SyncSender<gfx::CapturedDib>,
) -> Option<()> {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetThreadDesktop(id: u32) -> isize;
        fn SetThreadDesktop(desktop: isize) -> BOOL;
    }
    let desktop = unsafe { GetThreadDesktop(windows::Win32::System::Threading::GetCurrentThreadId()) };
    if desktop == 0 {
        return None;
    }
    // A stuck display driver can occupy one worker at most. Never join
    // it from the frame loop. A new flight retains the live preview.
    static READING: AtomicBool = AtomicBool::new(false);
    struct Guard;
    impl Drop for Guard {
        fn drop(&mut self) {
            READING.store(false, Ordering::Release);
        }
    }
    if READING.swap(true, Ordering::AcqRel) {
        return None;
    }
    let guard = Guard;
    let owner = host.0 as isize;
    let source = (id.0 .0 as isize, id.1);
    std::thread::Builder::new()
        .name("stage-handoff".into())
        .spawn(move || unsafe {
            let _guard = guard;
            let stale = || cancelled.load(Ordering::Acquire) || start.elapsed() > WAIT;
            if stale() || !SetThreadDesktop(desktop).as_bool() || DwmFlush().is_err() || stale() {
                return;
            }
            let id = Id(HWND(source.0 as *mut _), source.1);
            if !id.marked() || !IsIconic(id.0).as_bool() || !IsWindowVisible(HWND(owner as *mut _)).as_bool() {
                return;
            }
            let (w, h) = (width(bounds), height(bounds));
            let Some(sf) = gfx::Surface::new(w as u32, h as u32) else {
                return;
            };
            if stale() {
                return;
            }
            #[cfg(test)]
            let copied = PatBlt(sf.dc(), 0, 0, w, h, WHITENESS).as_bool();
            #[cfg(not(test))]
            let copied = {
                let dc = GetDC(HWND::default());
                if dc.is_invalid() {
                    return;
                }
                let result = BitBlt(
                    sf.dc(),
                    0,
                    0,
                    w,
                    h,
                    dc,
                    bounds.left,
                    bounds.top,
                    SRCCOPY | CAPTUREBLT,
                );
                ReleaseDC(HWND::default(), dc);
                result.is_ok()
            };
            if !copied || stale() || !id.marked()
                || !IsIconic(id.0).as_bool() || !IsWindowVisible(HWND(owner as *mut _)).as_bool()
            {
                return;
            }
            // No HDC crosses threads. The receiving window uses constant alpha,
            // so the unused alpha bytes need no per-pixel conversion.
            // Transfer ownership of the only full-size bitmap. Previously a
            // second 14 MiB Vec was allocated and copied at every QHD landing.
            if let Some(image) = sf.into_capture() {
                if !stale() { let _ = tx.try_send(image); }
            }
        })
        .ok()?;
    Some(())
}

#[test]
fn abandoned_or_slow_captures_cannot_block_or_reach_a_new_flight() {
    let (tx, pixels) = mpsc::sync_channel(1);
    let cancelled = Arc::new(AtomicBool::new(false));
    let mut read = Handoff {
        start: frame_time() + Duration::from_secs(1),
        bounds: rect(0, 0, 64, 64),
        complete: true,
        pixels,
        cancelled: Arc::clone(&cancelled),
    };
    assert!(read.poll(HWND::default()).is_pending());
    read.start = frame_time() - WAIT;
    assert!(matches!(read.poll(HWND::default()), Poll::Ready(None)));
    let image = || gfx::Surface::new(1,1).unwrap().into_capture().unwrap();
    assert!(tx.try_send(image()).is_ok());
    read.start = frame_time() - EXPIRY - Duration::from_millis(1);
    assert!(matches!(read.poll(HWND::default()), Poll::Ready(None)));
    drop(read);
    assert!(cancelled.load(Ordering::Acquire));
    assert!(tx.try_send(image()).is_err());
}

// A live DWM thumbnail also mirrors blank frames from a restoring app.
// Retain only the composited destination pixels during this handoff.
pub(super) struct Still {
    pub(super) hwnd: HWND,
    alpha: std::cell::Cell<Option<u8>>,
    submitted: Submission,
    complete: bool,
}

pub(crate) struct Submission {
    at: Instant,
    displayed: Option<u64>,
}
impl Submission {
    pub(crate) fn mark() -> Self {
        Self { at: frame_time(), displayed: dock_switch::composition() }
    }
    pub(crate) fn presented(&self) -> bool {
        self.ready(frame_time(), dock_switch::composition())
    }
    fn ready(&self, now: Instant, displayed: Option<u64>) -> bool {
        let elapsed = now.saturating_duration_since(self.at);
        // The clock is global. Two advances avoid counting a presentation
        // which was already queued before our GDI surface became opaque.
        elapsed >= Duration::from_millis(34) || (
            elapsed >= Duration::from_millis(6)
            && self.displayed.zip(displayed).is_some_and(|(a,b)| b.saturating_sub(a) >= 2)
        )
    }
}

#[test]
fn a_submitted_still_must_overlap_the_live_preview_before_restore() {
    let at = Instant::now();
    let sent = Submission { at, displayed: Some(40) };
    let after = |ms| at + Duration::from_millis(ms);
    assert!(!sent.ready(after(0), Some(42)));
    assert!(!sent.ready(after(16), Some(41)));
    assert!(sent.ready(after(17), Some(42)));
    assert!(!sent.ready(after(21), Some(5)));
    assert!(!sent.ready(after(30), None));
    assert!(sent.ready(after(34), Some(40)));
    assert!(Submission { at, displayed: None }.ready(after(34), None));
}
impl Drop for Still {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}
impl Still {
    pub(super) fn composited(&self) -> bool {
        self.submitted.ready(frame_time(), dock_switch::composition())
    }

    /// Only a full, visible still can replace the entire live thumbnail.
    pub(super) fn fade_and_covers(&self, alpha: u8) -> bool {
        self.fade(alpha) && self.complete
    }

    fn fade(&self, alpha: u8) -> bool {
        let Some(previous) = self.alpha.get() else {
            return false;
        };
        if previous == alpha {
            return true;
        }
        if unsafe { SetLayeredWindowAttributes(self.hwnd, COLORREF(0), alpha, LWA_ALPHA) }.is_err() {
            self.alpha.set(None);
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
            return false;
        }
        self.alpha.set(Some(alpha));
        true
    }
    unsafe fn present(host: HWND, bounds: RECT, complete: bool, frame: gfx::CapturedDib) -> Option<Self> {
        let (x, y, w, h) = (bounds.left, bounds.top, width(bounds), height(bounds));
        if w <= 0 || h <= 0 || w as i64 * h as i64 > 4_194_304 {
            return None;
        }
        let data = frame.pixels(w as u32, h as u32)?;
        // Use a redirected, uniform-alpha window throughout. Its class has
        // no background brush or STATIC control to erase the stored image.
        // UpdateLayeredWindow with a null source cannot change ULW_ALPHA.
        let class = crate::overlay::surface_class()?;
        let instance = GetModuleHandleW(None).ok()?;
        let mut layer = Self {
            hwnd: CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                class,
                w!("Stage handoff"),
                WS_POPUP,
                x,
                y,
                w,
                h,
                host,
                None,
                instance,
                None,
            )
            .ok()?,
            alpha: std::cell::Cell::new(Some(0)),
            submitted: Submission { at: frame_time(), displayed: None },
            complete,
        };
        SetLayeredWindowAttributes(layer.hwnd, COLORREF(0), 0, LWA_ALPHA).ok()?;
        crate::overlay::show_below_dock(layer.hwnd);
        let dst = GetDC(layer.hwnd);
        if dst.is_invalid() {
            return None;
        }
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let rows = SetDIBitsToDevice(
            dst,
            0,
            0,
            w as u32,
            h as u32,
            0,
            0,
            0,
            h as u32,
            data.as_ptr().cast(),
            &info,
            DIB_RGB_COLORS,
        );
        ReleaseDC(layer.hwnd, dst);
        if rows != h || !GdiFlush().as_bool() || !layer.fade(255) {
            return None;
        }
        layer.submitted = Submission::mark();
        Some(layer)
    }
}

#[test]
fn detached_bitmap_survives_worker_exit_with_exact_pixels() {
    let result = std::thread::spawn(|| {
        let mut sf = gfx::Surface::new(193, 97).unwrap();
        for (i, byte) in sf.bytes().iter_mut().enumerate(){ *byte = (i*211) as u8; }
        sf.into_capture().unwrap()
    }).join().unwrap();
    assert!(result.pixels(97,193).is_none());
    assert!(result.pixels(193,97).unwrap().iter().enumerate().all(|(i,b)|*b==(i*211) as u8));
}

//! What is really behind the dock. Each app window under the plate is captured live with Windows.Graphics.Capture,
//! one capture per contributing window. At most one frame of a two-buffer
//! WGC pool is leased between updates. The worker copies just the plate's
//! intersection into reusable staging memory, even when a static window moves.
//!
//! All of that runs on a worker thread with a D3D device of its own; the UI thread only sends it the plate's region
//! and takes finished strips, it never waits on it. Twice the capture API blocked for good (3 and 4 Dec 2026:
//! Close(), then a capture start waiting on the device lock a stuck Close() held), and each time it froze the dock.
//! A worker stuck that long is logged to hang.log and replaced; the dock shows the plain wallpaper glass meanwhile.

mod coverage;
pub(crate) mod card_sheet;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex, Weak};

use tiny_skia::{Pixmap, PixmapPaint, Transform};
use windows::core::{IInspectable, Interface};
use windows::Foundation::TypedEventHandler;
use windows::Graphics::Capture::{Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::System::Threading::{GetCurrentProcessId, GetCurrentThreadId};
use windows::Win32::System::WinRT::Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::WindowsAndMessaging::*;

/// Posted to the dock window: wParam 0 = a captured window drew a new frame, 1 = windows moved, opened or closed,
/// 2 = the capture worker finished new strips (Backdrop::take).
pub const WM_BACKDROP: u32 = WM_APP + 20;

const MAX_WINDOWS: usize = 8;
/// A worker busy this long is stuck in the capture API or the driver, not slow: a job takes a few ms.
const STUCK_MS: u64 = 3000;
/// Workers replaced per dock before live glass gives up for the run (a stuck one keeps its thread and device).
const MAX_RESTARTS: u32 = 3;
/// borderless window capture is missing (Windows 10): live backdrop off for the rest of the run
static NO_BORDERLESS: AtomicBool = AtomicBool::new(false);

/// COM pointers moved into the frame handler. D3D11 is made thread-safe below (SetMultithreadProtected).
struct Sendable<T>(T);
unsafe impl<T> Send for Sendable<T> {}
unsafe impl<T> Sync for Sendable<T> {}
impl<T> Sendable<T> {
    // a method call makes closures capture the whole wrapper, not its !Send field
    fn get(&self) -> &T {
        &self.0
    }
}

// A checked-out WGC frame is immutable until Close. Keep exactly one
// of the pool's two frames, leaving the other available for the next
// update. A still window may move without producing a new frame.
struct Lease(Direct3D11CaptureFrame);
impl Drop for Lease {
    fn drop(&mut self) { let _=self.0.Close(); }
}
impl Lease {
    fn texture(&self) -> Option<ID3D11Texture2D> {
        unsafe { self.0.Surface().ok()?.cast::<IDirect3DDxgiInterfaceAccess>().ok()?.GetInterface().ok() }
    }
}
struct Latest<T=Lease> {
    frame: Option<T>,
    size: (i32,i32),
    fresh: bool,
    #[cfg(test)] arrivals: u64,
}
impl<T> Latest<T> {
    fn new(size:(i32,i32))->Self{
        Self { frame:None, size, fresh:false, #[cfg(test)] arrivals:0 }
    }
    fn replace(&mut self,frame:T)->Option<T>{
        self.fresh=true;
        #[cfg(test)] { self.arrivals+=1; }
        self.frame.replace(frame)
    }
    fn resize(&mut self,size:(i32,i32))->Option<T>{
        self.size=size;
        self.fresh=false;
        self.frame.take()
    }
}

// Do not replace more sessions than the closer can retire. The queue is
// logically bounded by active + retired <= MAX_WINDOWS + 2. An admission
// failure arms a single retry when capacity returns, never a spin loop.
#[derive(Default)]
struct Retiring {
    count: AtomicUsize,
    blocked: AtomicBool,
    since: AtomicU64,
}
impl Retiring {
    fn admit(&self,active:usize)->bool {
        let room=|| {
            let n=self.count.load(Ordering::SeqCst);
            n < 3 && n + active < MAX_WINDOWS + 2
        };
        if room() {return true;}
        self.blocked.store(true,Ordering::SeqCst);
        // Cover completion between the first load and arming the wakeup.
        // If capacity returned already, no worker retry is outstanding.
        let ready=room();
        if ready { self.blocked.store(false,Ordering::SeqCst); }
        ready
    }
    fn done(&self)->bool {
        self.count.fetch_sub(1,Ordering::SeqCst);
        self.blocked.swap(false,Ordering::SeqCst)
    }
    fn stuck(&self,now:u64)->bool {
        let t=self.since.load(Ordering::Acquire);
        t!=0 && now.saturating_sub(t)>=STUCK_MS && self.blocked.load(Ordering::Acquire)
    }
}

type Teardown = Sendable<(GraphicsCaptureSession, Direct3D11CaptureFramePool, i64)>;
type Strip = (RECT, Arc<Pixmap>);
#[derive(Clone)]
struct Closer {
    tx: Sender<Teardown>,
    state: Arc<Shared>,
}
struct Cap {
    live: Option<Teardown>,
    latest: Arc<Mutex<Latest>>,
    rect: RECT,
    pid: u32,
    crop: Option<Strip>,
    closer: Closer,
}

fn spawn_closer(shared: Arc<Shared>,notify:isize) -> Closer {
    let (tx,rx)=channel::<Teardown>();
    let closer=Closer {tx,state:shared.clone()};
    let _=std::thread::Builder::new().name("capture-close".into()).spawn(move || {
        shared.closer.store(unsafe { GetCurrentThreadId() }, Ordering::Relaxed);
        crate::hang::register("capture-close");
        let _com = crate::fly_wifi::mta();
        for t in rx {
            shared.retiring.since.store(now_ms(),Ordering::Release);
            let (session,pool,token)=&t.0;
            let _=pool.RemoveFrameArrived(windows::Foundation::EventRegistrationToken { Value:*token });
            let _=session.Close();
            let _=pool.Close();
            drop(t);
            shared.retiring.since.store(0,Ordering::Release);
            if shared.retiring.done() && notify!=0 {
                unsafe {let _=PostMessageW(HWND(notify as *mut _),WM_BACKDROP,WPARAM(0),LPARAM(0));}
            }
        }
    });
    closer
}

impl Drop for Cap {
    fn drop(&mut self) {
        if let Some(t)=self.live.take() {
            // Callbacks use a Weak reference; retired sessions cannot
            // pin the last frame, copy pixels or post additional events.
            self.closer.state.retiring.count.fetch_add(1,Ordering::SeqCst);
            if self.closer.tx.send(t).is_err() {
                self.closer.state.retiring.done();
            }
        }
    }
}

type Device = (ID3D11Device, ID3D11DeviceContext, IDirect3DDevice);

/// The capture workers' D3D device, never the UI thread's (gfx::d3d, which the GPU genie uses): a stuck Close()
/// holding its lock then stalls only capture. Dropped when a worker is replaced, so the next one starts on a fresh
/// device instead of the one that may still be locked.
type SharedDevice = Arc<Sendable<Device>>;
static CAP_DEV: Mutex<Option<std::sync::Weak<Sendable<Device>>>> = Mutex::new(None);

fn capture_device() -> Option<SharedDevice> {
    let mut slot = CAP_DEV.lock().ok()?;
    if let Some(d) = slot.as_ref().and_then(|w| w.upgrade()) {
        if unsafe { d.get().0.GetDeviceRemovedReason() }.is_ok() {
            return Some(d);
        }
    }
    let (dev, ctx) = crate::gfx::new_d3d()?;
    let rt: IDirect3DDevice = unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dev.cast::<IDXGIDevice>().ok()?) }.ok()?.cast().ok()?;
    let handle = Arc::new(Sendable((dev,ctx,rt)));
    *slot = Some(Arc::downgrade(&handle));
    Some(handle)
}

fn forget_capture_device() {
    if let Ok(mut slot) = CAP_DEV.lock() {
        *slot = None;
    }
}

/// Between a dock and its worker.
#[derive(Default)]
struct Shared {
    busy_since: AtomicU64, // ms (now_ms) when the running job began, 0 = idle
    worker: AtomicU32,     // thread ids, for hang.log
    closer: AtomicU32,
    retiring: Retiring,
    // Tag in-flight work across a clear/reopen. A late frame from the
    // previous reveal must never replace the current wallpaper or window.
    out: Mutex<Option<(u64, Vec<Strip>)>>,
    // The worker can prove the desktop was unobstructed without waking the
    // UI. Epoch+1 reserves zero for "not yet inspected". This distinguishes
    // a genuinely new app from a slow first texture, without a time guess.
    desktop_epoch: AtomicU64,
}

fn now_ms() -> u64 {
    static T0: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    T0.get_or_init(std::time::Instant::now).elapsed().as_millis() as u64 + 1
}

enum Job {
    Update { region: RECT, epoch: u64, had_pixels: bool, restoring: bool },
    Approach(Approach),
    Clear,
}

// Sample just the physical strip before an auto-hidden Dock becomes visible.
// This is a one-shot DWM composite, including translucent windows and shadows.
// Once the Dock has appeared only per-window WGC is allowed to update the glass.
const PREVIEW_MS: u64 = 165;
const MAX_OPEN_PIXELS: u32 = 2 * 1024 * 1024;
type Owner = (isize, u32);
type PreviewSlot = Mutex<Option<Pixmap>>;

fn owner() -> Owner {
    let h = unsafe { GetForegroundWindow() };
    (h.0 as isize, crate::shell::window_pid(h))
}

fn open_size(r: RECT) -> Option<(u32, u32)> {
    let w = u32::try_from(r.right.checked_sub(r.left)?).ok()?;
    let h = u32::try_from(r.bottom.checked_sub(r.top)?).ok()?;
    (1..=MAX_OPEN_PIXELS).contains(&w.checked_mul(h)?).then_some((w, h))
}

fn open_pixels(r: RECT) -> Option<Pixmap> {
    let (w, h) = open_size(r)?;
    // The desktop-slide flag belongs to the UI thread, which already checked
    // it. Recheck the shared protected-display map on the worker as well.
    if crate::game::protected(r) { return None; }
    crate::gfx::capture_screen(r.left, r.top, w, h)
}

struct Approach {
    region: RECT,
    until: u64,
    slot: Weak<PreviewSlot>,
}

impl Approach {
    fn sample(self) -> Option<(u64, Arc<PreviewSlot>)> {
        if now_ms() >= self.until || self.slot.strong_count() == 0 {
            return None;
        }
        let image = open_pixels(self.region)?;
        // Cancelling while BitBlt was in flight must also discard its result.
        let slot = self.slot.upgrade()?;
        if now_ms() >= self.until {
            return None;
        }
        *slot.lock().ok()? = Some(image);
        Some((self.until, slot))
    }
}

struct Preview {
    owner: Owner,
    until: u64,
    slot: Arc<PreviewSlot>,
}

#[derive(Default)]
struct Opening {
    // No screen image is retained while idle. Keep only the bounds last used
    // before fully clearing the layered window, including fractional scaling.
    last: RECT,
    near: bool,
    preview: Option<Preview>,
    #[cfg(test)]
    tint: Option<tiny_skia::Color>,
    #[cfg(test)]
    test_row: Option<fn(i32) -> u8>,
}

impl Opening {
    fn approaching(&mut self, now: u64, p: POINT) -> bool {
        let r = self.last;
        if open_size(r).is_none() {
            return false;
        }
        let margin = if self.near { 112 } else { 72 };
        let near = (r.left.saturating_sub(margin)..r.right.saturating_add(margin)).contains(&p.x)
            && (r.top.saturating_sub(margin)..r.bottom.saturating_add(margin)).contains(&p.y);
        if !near || self.preview.as_ref().is_some_and(|q| now >= q.until) {
            self.preview = None;
        }
        let entered = near && !self.near;
        self.near = near;
        entered
    }

    fn request(&mut self, now: u64, owner: Owner) -> Approach {
        let slot = Arc::new(Mutex::new(None));
        let until = now.saturating_add(PREVIEW_MS);
        let job = Approach { region: self.last, until, slot: Arc::downgrade(&slot) };
        self.preview = Some(Preview { owner, until, slot });
        job
    }

    fn take(&mut self, now: u64, region: RECT, owner: Owner) -> Option<Pixmap> {
        self.near = false;
        let q = self.preview.take()?;
        if region != self.last || now >= q.until || owner != q.owner {
            return None;
        }
        let image = q.slot.try_lock().ok()?.take()?;
        (open_size(region)? == (image.width(), image.height())).then_some(image)
    }
}

// A foreground change can produce a transient empty window catalog before
// the incoming window reaches its restored bounds. Publish the final state,
// not a wallpaper frame in the middle. The deadline is absolute: input and
// late WGC callbacks cannot extend it indefinitely.
#[derive(Clone, Copy)]
enum Waiting {
    Window(u64),
    Empty(u64),
}

#[derive(Default)]
struct Publication {
    waiting: Option<Waiting>,
    has_pixels: bool,
    // The UI kept its old glass through the slide. The new catalog still
    // needs all its sources before its first frame can safely replace it.
    retained: bool,
    // On restore a settled Dock can be displaying an opening sample even
    // when WGC had no live strips before the slide.
    restoring: bool,
}

impl Publication {
    fn reopened(had_pixels: bool, desktop: bool) -> Self {
        Self { retained: had_pixels && !desktop, ..Self::default() }
    }

    fn returning()->Self {
        Self { retained:true, restoring:true, ..Self::default() }
    }

    fn idle_empty(&mut self, now: u64, had_pixels: bool) -> bool {
        self.send(now, had_pixels, true, false)
    }

    fn deadline(&self) -> Option<u64> {
        self.waiting.map(|wait| match wait {
            Waiting::Window(t) | Waiting::Empty(t) => t,
        })
    }

    fn send(&mut self, now: u64, changed: bool, ready: bool, pixels: bool) -> bool {
        if !changed && self.waiting.is_none() {
            return false;
        }
        if !ready {
            // A real incoming window supersedes a transient empty catalog.
            // Give its first frame a bounded chance to arrive.
            if !matches!(self.waiting, Some(Waiting::Window(_))) {
                self.waiting = Some(Waiting::Window(now + 185));
            }
        } else if !pixels && (self.has_pixels || self.retained) {
            self.waiting.get_or_insert(Waiting::Empty(now + 120));
        } else {
            self.waiting = None;
        }
        if self.deadline().is_some_and(|t| now < t) {
            return false;
        }
        self.waiting = None;
        self.retained = false;
        self.restoring = false;
        self.has_pixels = pixels;
        true
    }
}

/// The worker's side: the captures and the device they live on.
struct Captures {
    #[cfg(test)]
    fixture:Option<isize>,
    panel: bool,
    dev: ID3D11Device,
    ctx: ID3D11DeviceContext,
    rt: IDirect3DDevice,
    caps: HashMap<isize, Cap>,
    order: Vec<isize>, // top to bottom
    notify: isize,
    pending: Arc<AtomicBool>,
    staging: Option<(ID3D11Texture2D, u32, u32)>,
    region: RECT,
    closer: Closer,
}

fn spawn_worker(panel: bool, notify: isize, pending: Arc<AtomicBool>, shared: Arc<Shared>) -> Option<Sender<Job>> {
    let (tx, rx) = channel::<Job>();
    std::thread::Builder::new()
        .name("glass-capture".into())
        .spawn(move || {
            shared.worker.store(unsafe { GetCurrentThreadId() }, Ordering::Relaxed);
            crate::hang::register("glass-capture");
            let _com = crate::fly_wifi::mta();
            // A clear desktop needs neither a capture session nor a graphics device.
            let mut active: Option<(SharedDevice,Captures)> = None;
            let closer = spawn_closer(shared.clone(),notify);
            let mut next_frame=Publication::default();
            let mut epoch=0;
            let mut region = RECT::default();
            let mut empty_since = std::time::Instant::now();
            let mut opening: Option<(u64, Arc<PreviewSlot>)> = None;
            loop {
                use std::sync::mpsc::RecvTimeoutError;
                let mut job = if let Some((until, slot)) = opening.take() {
                    // A stopped timer or an abandoned approach must not retain
                    // screen pixels. Any new job also invalidates this sample.
                    let wait = std::time::Duration::from_millis(until.saturating_sub(now_ms()));
                    let result = rx.recv_timeout(wait);
                    if let Ok(mut image) = slot.lock() { *image = None; }
                    match result {
                        Ok(j) => j,
                        Err(RecvTimeoutError::Timeout) => continue,
                        Err(RecvTimeoutError::Disconnected) => break,
                    }
                } else if let Some(deadline)=next_frame.deadline() {
                    match rx.recv_timeout(std::time::Duration::from_millis(deadline.saturating_sub(now_ms()))) {
                        Ok(j)=>j,
                        Err(RecvTimeoutError::Disconnected)=>break,
                        Err(RecvTimeoutError::Timeout)=>{
                            // Re-enumerate once on the worker. If Explorer
                            // skipped a layout event, this still discovers the
                            // incoming window. An actual desktop clears once.
                            // A retained UI image can outlive an idle device.
                            // Retrying an empty catalog must not require one.
                            if crate::game::protected(region) { Job::Clear } else {
                                Job::Update { region, epoch, had_pixels: next_frame.has_pixels || next_frame.retained, restoring:next_frame.restoring }
                            }
                        }
                    }
                } else if shared.retiring.blocked.load(Ordering::Acquire) {
                    // A stuck closer may leave no capture to post frame
                    // notifications. Give the UI's existing watchdog an
                    // independent wakeup, without joining it from here.
                    match rx.recv_timeout(std::time::Duration::from_millis(STUCK_MS)) {
                        Ok(j)=>j,
                        Err(RecvTimeoutError::Disconnected)=>break,
                        Err(RecvTimeoutError::Timeout)=>{
                            if shared.retiring.stuck(now_ms()) && notify!=0 {
                                unsafe { let _=PostMessageW(HWND(notify as *mut _),WM_BACKDROP,WPARAM(0),LPARAM(0)); }
                            }
                            continue;
                        }
                    }
                } else if active.as_ref().is_some_and(|(_,c)| c.caps.is_empty()) {
                    let wait = std::time::Duration::from_millis(1250).saturating_sub(empty_since.elapsed());
                    if wait.is_zero() { active=None; continue; }
                    match rx.recv_timeout(wait) {
                        Ok(j)=>j,
                        Err(RecvTimeoutError::Timeout)=>{active=None; continue;}
                        Err(RecvTimeoutError::Disconnected)=>break,
                    }
                } else {
                    let Ok(j)=rx.recv() else {break};
                    j
                };
                while let Ok(j) = rx.try_recv() {
                    job = j; // only the latest region matters
                }
                shared.busy_since.store(now_ms(), Ordering::Relaxed);
                // Coalesced jobs may skip Clear. Keep only the latest
                // region and discard deadlines from all previous epochs.
                let mut reopened = false;
                if let Job::Update { region: r, epoch: next, had_pixels, restoring } = &job {
                    region = *r;
                    reopened = epoch != *next;
                    if reopened {
                        epoch = *next;
                        next_frame = if *restoring && !panel {
                            Publication::returning()
                        } else {
                            let desktop = *had_pixels && !panel && crate::is_desktop(unsafe { GetForegroundWindow() });
                            Publication::reopened(*had_pixels, desktop)
                        };
                    }
                } else {
                    next_frame = Publication::default();
                }
                if let Job::Approach(request) = job {
                    // A coalesced Clear must still close the preceding WGC
                    // sessions. A preview never opens a device or a session.
                    if let Some((_, c)) = &mut active {
                        if !c.caps.is_empty() { empty_since = std::time::Instant::now(); }
                        c.clear();
                        c.staging = None;
                    }
                    opening = request.sample();
                    shared.busy_since.store(0, Ordering::Relaxed);
                    continue;
                }
                let mut first_catalog = None;
                if active.is_none() {
                    let needed = match &job {
                        Job::Update { region: r, epoch: next, had_pixels, .. } => {
                            let list = windows_under(&visible_region(*r, panel));
                            let needed = !list.is_empty();
                            if needed {
                                first_catalog = Some((std::time::Instant::now(), list));
                            }
                            if !panel && !needed {
                                // The Dock may have held the last good image while a
                                // desktop slide outlived the idle worker's device.
                                // Retire that image without spinning D3D back up.
                                let publish = next_frame.idle_empty(now_ms(), *had_pixels || next_frame.retained);
                                if next_frame.deadline().is_none() {
                                    shared.desktop_epoch.store(next.wrapping_add(1), Ordering::Release);
                                }
                                if publish {
                                    shared.publish(notify, *next, Vec::new());
                                }
                            }
                            needed
                        }
                        Job::Clear | Job::Approach(_) => false,
                    };
                    if !needed {
                        shared.busy_since.store(0, Ordering::Relaxed);
                        continue;
                    }
                    let Some(device) = capture_device() else {
                        shared.busy_since.store(0, Ordering::Relaxed);
                        return;
                    };
                    let (dev,ctx,rt) = device.get().clone();
                    active = Some((device,Captures {
                        #[cfg(test)] fixture:None,
                        panel,dev,ctx,rt,caps:HashMap::new(),order:Vec::new(),notify,
                        pending:pending.clone(),staging:None,region:RECT::default(),closer:closer.clone(),
                    }));
                    empty_since=std::time::Instant::now();
                }
                let (_,c)=active.as_mut().unwrap();
                let had_windows=!c.caps.is_empty();
                let changed = match job {
                    // Reuse only this request's enumeration when obtaining a
                    // shared device was immediate. A cold driver may have taken
                    // several frames, in which case refresh the Z order.
                    Job::Update { region: r, .. } => {
                        let fresh = first_catalog.filter(|(at,_)|
                            at.elapsed() < std::time::Duration::from_millis(4));
                        let changed = match fresh {
                            Some((_, list)) => c.update_list(r, list),
                            None => c.update(r),
                        };
                        changed || reopened
                    }
                    Job::Clear | Job::Approach(_) => {
                        c.clear();
                        false
                    }
                };
                shared.busy_since.store(0, Ordering::Relaxed);
                if had_windows && c.caps.is_empty() {
                    empty_since=std::time::Instant::now();
                    c.staging=None;
                }
                // A narrow foreground window, e.g. a chat popup, can be
                // ready before the much larger window behind it. Publishing
                // the partial set would paint wallpaper across the rest of
                // the plate. Keep the existing bounded wait for Dock sources.
                let ready = if panel {
                    c.order.first().is_none_or(|h| c.caps.get(h).is_some_and(|cap| cap.crop.is_some()))
                } else if next_frame.has_pixels {
                    // Never reapply the startup wait to a playing video
                    // merely because a lower-priority source cannot capture.
                    c.order.first().is_none_or(|h| c.caps.get(h).is_some_and(|cap| cap.crop.is_some()))
                } else {
                    c.order.iter().all(|h| c.caps.get(h).is_some_and(|cap| cap.crop.is_some()))
                };
                // Empty/zero-filled WGC textures are common before a restored
                // GPU client submits its first frame. Keep the previous glass
                // until valid pixels arrive or the absolute deadline expires.
                let ready = ready && (!next_frame.restoring || c.order.iter().all(|h| {
                    c.caps.get(h).and_then(|cap|cap.crop.as_ref())
                        .is_some_and(|(_,pm)| restored_content(pm))
                }));
                let publish=if panel {
                    changed && ready
                } else {
                    next_frame.send(now_ms(),changed,ready,c.caps.values().any(|cap|cap.crop.is_some()))
                };
                if !panel && matches!(job, Job::Update { .. }) && c.order.is_empty() && next_frame.deadline().is_none() {
                    shared.desktop_epoch.store(epoch.wrapping_add(1), Ordering::Release);
                }
                if publish {
                    shared.publish(notify, epoch, c.strips());
                }
            }
        })
        .ok()?;
    Some(tx)
}

impl Shared {
    fn publish(&self, notify: isize, epoch: u64, strips: Vec<Strip>) {
        if let Ok(mut out) = self.out.lock() {
            *out = Some((epoch, strips));
        }
        if notify != 0 {
            unsafe { let _ = PostMessageW(HWND(notify as *mut _), WM_BACKDROP, WPARAM(2), LPARAM(0)); }
        }
    }
}

thread_local! {
    static NOTIFY: std::cell::Cell<isize> = const { std::cell::Cell::new(0) };
    static LAYOUT_PENDING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

unsafe extern "system" fn on_event(_: HWINEVENTHOOK, _: u32, h: HWND, obj: i32, _: i32, _: u32, _: u32) {
    if NOTIFY.get()==0 || obj != 0 || h.0.is_null() || LAYOUT_PENDING.get() || GetAncestor(h, GA_ROOT) != h {
        return;
    }
    LAYOUT_PENDING.set(true);
    if PostMessageW(HWND(NOTIFY.get() as *mut _), WM_BACKDROP, WPARAM(1), LPARAM(0)).is_err() {
        LAYOUT_PENDING.set(false);
    }
}

fn rect_of(h: HWND) -> Option<RECT> {
    let mut r = RECT::default();
    unsafe { DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS, &mut r as *mut _ as *mut _, std::mem::size_of::<RECT>() as u32).ok()? };
    (r.right > r.left && r.bottom > r.top).then_some(r)
}

fn visible_region(r:RECT,panel:bool)->RECT {
    if !panel {return r;}
    let m=12.min((r.right-r.left-1)/2).min((r.bottom-r.top-1)/2).max(0);
    RECT{left:r.left+m,top:r.top+m,right:r.right-m,bottom:r.bottom-m}
}

#[test]
fn shadow_only_overlap_is_ignored_for_panels() {
    let r=RECT{left:-420,top:23,right:-58,bottom:437};
    let edge=RECT{left:-420,top:23,right:-58,bottom:34};
    assert!(intersect(&visible_region(r,true),&edge).is_none());
    assert_eq!(visible_region(r,false),r);
    assert!(intersect(&visible_region(r,true),&RECT{bottom:36,..edge}).is_some());
}

fn intersect(a: &RECT, b: &RECT) -> Option<RECT> {
    let r = RECT { left: a.left.max(b.left), top: a.top.max(b.top), right: a.right.min(b.right), bottom: a.bottom.min(b.bottom) };
    (r.right > r.left && r.bottom > r.top).then_some(r)
}

/// Visible, uncloaked app windows overlapping `region`, top to bottom, down to the first opaque one covering it all.
fn desktop_class(name: &[u16]) -> bool {
    ["Progman", "WorkerW", "Shell_TrayWnd", "Shell_SecondaryTrayWnd"]
        .iter().any(|s| name.len() == s.len() && name.iter().copied().eq(s.encode_utf16()))
}

#[test]
fn desktop_class_matches_only_the_shell_surfaces() {
    for name in ["Progman", "WorkerW", "Shell_TrayWnd", "Shell_SecondaryTrayWnd"] {
        assert!(desktop_class(&name.encode_utf16().collect::<Vec<_>>()));
    }
    for name in ["", "ProgmanX", "workerW", "Shell_TrayWnd2", "Worker中"] {
        assert!(!desktop_class(&name.encode_utf16().collect::<Vec<_>>()));
    }
}

fn windows_under(region: &RECT) -> Vec<(isize, RECT)> {
    struct S {
        coverage: coverage::Coverage,
        me: u32,
        out: Vec<(isize, RECT)>,
    }
    unsafe extern "system" fn each(h: HWND, l: LPARAM) -> BOOL {
        let s = &mut *(l.0 as *mut S);
        if !IsWindowVisible(h).as_bool() || IsIconic(h).as_bool() {
            return true.into();
        }
        let mut pid = 0;
        GetWindowThreadProcessId(h, Some(&mut pid));
        if pid == s.me {
            return true.into();
        }
        let Some(r) = rect_of(h) else { return true.into() };
        if !s.coverage.overlaps(r) {
            return true.into();
        }
        let ex = GetWindowLongW(h, GWL_EXSTYLE) as u32;
        if ex & WS_EX_TRANSPARENT.0 != 0 {
            return true.into(); // click-through overlays
        }
        if ex & WS_EX_LAYERED.0 != 0 {
            // a layered window faded all the way out (overlays, hidden tool windows) shows nothing
            let (mut alpha, mut flags) = (255u8, LAYERED_WINDOW_ATTRIBUTES_FLAGS(0));
            if GetLayeredWindowAttributes(h, None, Some(&mut alpha), Some(&mut flags)).is_ok() && flags.0 & LWA_ALPHA.0 != 0 && alpha == 0 {
                return true.into();
            }
        }
        let mut cloaked = 0u32;
        let _ = DwmGetWindowAttribute(h, DWMWA_CLOAKED, &mut cloaked as *mut _ as *mut _, 4);
        if cloaked != 0 {
            return true.into();
        }
        let mut cls = [0u16; 64];
        let n = GetClassNameW(h, &mut cls) as usize;
        if desktop_class(&cls[..n]) {
            return true.into();
        }
        if s.coverage.admit(r,ex & WS_EX_LAYERED.0 == 0) {
            s.out.push((h.0 as isize,r));
        }
        (!s.coverage.complete() && s.out.len()<MAX_WINDOWS).into()
    }
    let mut s = S { coverage:coverage::Coverage::new(*region), me:unsafe {GetCurrentProcessId()}, out:Vec::new() };
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut s as *mut S as isize));
    }
    s.out
}

// Only used at the start of a desktop return. As soon as one non-black
// visible texel is seen the strip counts as painted. Genuinely black
// windows are allowed by the same bounded fallback as a missing frame.
fn restored_content(pm:&Pixmap)->bool {
    pm.data().as_chunks::<4>().0.iter().any(|p|p[3]!=0 && (p[0]|p[1]|p[2])!=0)
}

enum StripRead {
    Unchanged,
    Pixels(Pixmap),
}

/// A window can repaint many times without changing the narrow strip under
/// the Dock. Read only visible row bytes, skipping GPU pitch padding. The
/// first differing row starts a copy; preceding rows already match the
/// immutable crop and need not be read back from staging a second time.
fn read_rows<'a>(w: u32, h: u32, previous: Option<&Pixmap>,
                 row: impl Fn(usize) -> &'a [u8]) -> Option<StripRead> {
    if w == 0 || h == 0 { return None; }
    let stride = (w as usize).checked_mul(4)?;
    let previous = previous.filter(|p| (p.width(), p.height()) == (w, h));
    let mut first = 0;
    if let Some(p) = previous {
        for saved in p.data().chunks_exact(stride) {
            if saved != row(first) { break; }
            first += 1;
        }
        if first == h as usize { return Some(StripRead::Unchanged); }
    }
    let mut pm = Pixmap::new(w, h)?;
    let (prefix, rest) = pm.data_mut().split_at_mut(first * stride);
    if let Some(p) = previous { prefix.copy_from_slice(&p.data()[..prefix.len()]); }
    for (i, dst) in rest.chunks_exact_mut(stride).enumerate() {
        dst.copy_from_slice(row(first + i));
    }
    Some(StripRead::Pixels(pm))
}

impl StripRead {
    /// Repair missing alpha or opaque black only after releasing the GPU
    /// mapping. Only such repairs can turn a raw difference into a match.
    fn normalize(self, previous: Option<&Pixmap>) -> Self {
        let Self::Pixels(mut pm) = self else { return self; };
        let dst = pm.data_mut();
        let alpha = dst.chunks_exact(4).any(|p| p[3] != 0);
        let rgb = crate::gfx::has_rgb(dst);
        if alpha && !rgb {
            // A blank opaque capture must not mask the entire wallpaper.
            dst.chunks_exact_mut(4).for_each(|p| p[3] = p[3].min(150));
        } else if !alpha && rgb {
            // Some apps omit alpha. An all-zero overlay still stays clear.
            dst.chunks_exact_mut(4).for_each(|p| p[3] = 255);
        } else {
            return Self::Pixels(pm);
        }
        if previous.is_some_and(|p| p.width() == pm.width() && p.height() == pm.height() && p.data() == pm.data()) {
            Self::Unchanged
        } else {
            Self::Pixels(pm)
        }
    }
}

impl Captures {
    fn clear(&mut self) {
        self.closer.state.retiring.blocked.store(false,Ordering::SeqCst);
        self.caps.clear();
        self.staging=None;
        self.order.clear();
        self.region = RECT::default();
    }

    fn start(&self, h: isize, bounds:RECT) -> Option<Cap> {
        #[track_caller]
        fn init<T>(v:windows::core::Result<T>)->Option<T> {
            #[cfg(test)]
            if let Err(e)=&v {eprintln!("WGC unavailable at {}: {:?}",std::panic::Location::caller(),e.code());}
            v.ok()
        }
        unsafe {
            if NO_BORDERLESS.load(Ordering::Relaxed)
                || !self.closer.state.retiring.admit(self.caps.len()) {return None;}
            let pid=crate::shell::window_pid(HWND(h as *mut _));
            if pid==0 {return None;}
            let interop = init(windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>())?;
            let item: GraphicsCaptureItem = init(interop.CreateForWindow(HWND(h as *mut _)))?;
            #[cfg(test)]
            let own_fixture = self.fixture == Some(h) && pid == GetCurrentProcessId();
            #[cfg(not(test))]
            let own_fixture = false;
            let mut size = init(item.Size())?;
            if size.Width<=0 || size.Height<=0 {
                // A non-input desktop may return 0x0. Only the opt-in
                // fixture knows its own painted client size independently.
                if !own_fixture {return None;}
                if !IsWindowVisible(HWND(h as *mut _)).as_bool()
                    || IsIconic(HWND(h as *mut _)).as_bool() { return None; }
                let (w,h)=(bounds.right.checked_sub(bounds.left)?,bounds.bottom.checked_sub(bounds.top)?);
                if !(1..=16384).contains(&w) || !(1..=16384).contains(&h)
                    || w.checked_mul(h)?>36_000_000 { return None; }
                #[cfg(test)] eprintln!("Private WGC initial size {}x{}; using physical bounds {}x{}",size.Width,size.Height,w,h);
                size.Width=w;
                size.Height=h;
            }
            let fmt = DirectXPixelFormat::B8G8R8A8UIntNormalized;
            let count=2;
            let pool=init(Direct3D11CaptureFramePool::CreateFreeThreaded(&self.rt,fmt,count,size))?;
            let latest=Arc::new(Mutex::new(Latest::new((size.Width,size.Height))));
            let (l2,rt)=(Arc::downgrade(&latest),Sendable(self.rt.clone()));
            let (pending,notify)=(self.pending.clone(),self.notify);
            let first=AtomicBool::new(!self.panel);
            let handler=TypedEventHandler::<Direct3D11CaptureFramePool, IInspectable>::new(move |pool,_| {
                let (Some(pool),Some(slot))=(pool.as_ref(),l2.upgrade()) else{return Ok(())};
                let frame=Lease(pool.TryGetNextFrame()?);
                let size=frame.0.ContentSize()?;
                let dims=(size.Width,size.Height);
                if dims.0<=0 || dims.1<=0 {return Ok(());}
                let Ok(mut latest)=slot.lock() else{return Ok(())};
                if latest.size!=dims {
                    // Recreate requires all frames returned first. The worker
                    // only holds this mutex through CopySubresourceRegion,
                    // never while waiting on Map or on another capture.
                    let old=latest.resize(dims);
                    drop(latest);
                    drop(old);
                    drop(frame);
                    pool.Recreate(rt.get(),DirectXPixelFormat::B8G8R8A8UIntNormalized,count,size)?;
                    return Ok(());
                }
                let old=latest.replace(frame);
                drop(latest);
                drop(old);
                let urgent=first.swap(false,Ordering::Relaxed);
                if notify!=0 && (!pending.swap(true,Ordering::AcqRel) || urgent) {
                    let _=PostMessageW(HWND(notify as *mut _),WM_BACKDROP,WPARAM(if urgent {3}else{0}),LPARAM(0));
                }
                Ok(())
            });
            // Windows 10 has no borderless capture (IsBorderRequired is Windows 11 / 20348+): every captured window
            // would get a yellow frame. Skip live capture there; the dock keeps its wallpaper glass.
            let session = init(pool.CreateCaptureSession(&item))?;
            // Only a private synthetic HWND can use the default system
            // border in tests. Production always requires borderless capture.
            if init(session.SetIsBorderRequired(false)).is_none() && !own_fixture {
                NO_BORDERLESS.store(true, Ordering::Relaxed);
                return None;
            }
            let _ = session.SetIsCursorCaptureEnabled(false);
            // Pace the source too, before WGC copies any full-window textures.
            // Older systems still use the Dock's consumer-side frame governor.
            let _=session.SetMinUpdateInterval(windows::Foundation::TimeSpan{Duration:if self.panel {800_000} else {500_000}});
            let token = init(pool.FrameArrived(&handler))?.Value;
            // from here on a Cap exists, so every way out stops the capture on the closer thread
            let cap = Cap { live: Some(Sendable((session, pool, token))), latest, pid, rect: bounds, crop: None, closer: self.closer.clone() };
            init(cap.live.as_ref()?.0 .0.StartCapture())?;
            Some(cap)
        }
    }

    /// Copy `r` (texture pixels) of `tex` to the CPU.
    fn copy_strip(&mut self, tex:&ID3D11Texture2D,r:RECT)->Option<()> {
        let (w,h)=((r.right-r.left) as u32,(r.bottom-r.top) as u32);
        unsafe {
            if self.staging.as_ref().is_none_or(|s| s.1<w || s.2<h) {
                // One scratch area handles different widths in a tiled layout.
                let (mut w,mut h)=(w.next_multiple_of(64),h.next_multiple_of(8));
                if let Some((_,old_w,old_h))=&self.staging {
                    // For differently shaped overlapping windows grow to the
                    // union of dimensions, but never carry the long axis of
                    // an old monitor orientation into the new one.
                    let (a,b)=(w.max(*old_w),h.max(*old_h));
                    let rw=self.region.right.abs_diff(self.region.left);
                    let rh=self.region.bottom.abs_diff(self.region.top);
                    if a<=rw.saturating_add(63) && b<=rh.saturating_add(7) {
                        (w,h)=(a,b);
                    }
                }
                let d = D3D11_TEXTURE2D_DESC {
                    Width: w, Height: h, MipLevels: 1, ArraySize: 1, Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, Usage: D3D11_USAGE_STAGING,
                    CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32, ..Default::default()
                };
                let mut t = None;
                self.dev.CreateTexture2D(&d, None, Some(&mut t)).ok()?;
                self.staging = Some((t?, w, h));
            }
            let st = &self.staging.as_ref()?.0;
            let bx = D3D11_BOX { left: r.left as u32, top: r.top as u32, front: 0, right: r.right as u32, bottom: r.bottom as u32, back: 1 };
            self.ctx.CopySubresourceRegion(st, 0, 0, 0, 0, tex, 0, Some(&bx));
        }
        Some(())
    }

    fn read(&self,r:RECT,previous:Option<&Pixmap>)->Option<StripRead>{
        let (w,h)=(r.right.checked_sub(r.left)? as u32,r.bottom.checked_sub(r.top)? as u32);
        let (st,width,height)=self.staging.as_ref()?;
        if w==0 || h==0 || w>*width || h>*height {return None;}
        let row = (w as usize).checked_mul(4)?;
        unsafe {
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            self.ctx.Map(st, 0, D3D11_MAP_READ, 0, Some(&mut m)).ok()?;
            if m.pData.is_null() || (m.RowPitch as usize)<row || (m.RowPitch as usize)>isize::MAX as usize / h as usize {
                self.ctx.Unmap(st,0);
                return None;
            }
            let pixels = read_rows(w, h, previous, |y| {
                let start=m.pData.cast::<u8>().add(y*m.RowPitch as usize);
                std::slice::from_raw_parts(start,row)
            });
            self.ctx.Unmap(st, 0);
            Some(pixels?.normalize(previous))
        }
    }

    /// Bring the captures in line with the windows behind `region` (screen pixels) and re-read the strips
    /// that changed. True when what the dock shows would look different.
    fn update(&mut self, region: RECT) -> bool {
        // The transparent margin carries only a painted shadow. A sliver of
        // uncovered margin must not start a second full window capture.
        // Keep the original region for sampling the blur beyond the lens.
        let list = windows_under(&visible_region(region,self.panel));
        self.update_list(region,list)
    }

    fn update_list(&mut self,region:RECT,list:Vec<(isize,RECT)>)->bool {
        let region_moved=region!=self.region;
        self.region=region;
        let before=self.caps.len();
        // A new catalog supersedes the old, possibly blocked request.
        self.closer.state.retiring.blocked.store(false,Ordering::SeqCst);
        self.caps.retain(|h,cap|list.iter().any(|(w,_)|w==h)
            && cap.pid==crate::shell::window_pid(HWND(*h as *mut _)));
        // A transiently saturated closer will send one new frame wakeup
        // after a slot frees. Do not flash the desktop in the meantime.
        let mut changed = self.caps.len() != before;
        for (h, bounds) in &list {
            if !self.caps.contains_key(h) {
                if let Some(c) = self.start(*h,*bounds) {
                    self.caps.insert(*h, c);
                }
            }
        }
        let handles = list.iter().map(|(h, _)| *h);
        if !self.order.iter().copied().eq(handles.clone()) {
            self.order.clear();
            self.order.extend(handles);
            changed = true;
        }
        for (h, rect) in &list {
            let Some(cap) = self.caps.get(h) else { continue };
            let latest=cap.latest.clone();
            let Ok(mut l)=latest.lock() else{continue;};
            if !(l.fresh || region_moved || cap.rect!=*rect || cap.crop.is_none()) {continue;}
            let Some(tex)=l.frame.as_ref().and_then(Lease::texture) else{continue;};
            let mut desc=D3D11_TEXTURE2D_DESC::default();
            unsafe {tex.GetDesc(&mut desc);}
            let dims=(desc.Width.min(l.size.0 as u32),desc.Height.min(l.size.1 as u32));
            let Some((screen,source))=coverage::crop(*rect,region,dims) else{continue;};
            if self.copy_strip(&tex,source).is_none(){continue;}
            drop(tex);
            l.fresh=false;
            drop(l);
            let previous = self.caps.get(h).and_then(|c| c.crop.as_ref())
                .filter(|(r, _)| *r == screen).map(|(_, p)| p.as_ref());
            let Some(read) = self.read(source, previous) else { continue; };
            let Some(cap) = self.caps.get_mut(h) else { continue; };
            if let StripRead::Pixels(pm) = read {
                cap.crop = Some((screen, Arc::new(pm)));
                changed = true;
            }
            // Store the complete bounds so a later move resamples the
            // immutable source even if the window never repaints.
            cap.rect = *rect;
        }
        changed
    }

    /// The crops to draw, bottom to top.
    fn strips(&self) -> Vec<Strip> {
        self.order.iter().rev().filter_map(|h| self.caps.get(h)?.crop.clone()).collect()
    }
}

/// The dock's side. Nothing here waits on the worker: jobs go out on a channel, strips come back through
/// `Shared::out` (WM_BACKDROP 2 says when).
pub struct Backdrop {
    hooks: Vec<HWINEVENTHOOK>,
    panel: bool,
    notify: isize,
    pending: Arc<AtomicBool>,
    shared: Arc<Shared>,
    jobs: Option<Sender<Job>>, // None: live glass is off (no worker would start, or too many got stuck)
    restarts: u32,
    strips: Vec<Strip>,
    epoch: u64,
    restoring: bool,
    region: RECT,
    opening: Opening,
}

impl Drop for Backdrop {
    fn drop(&mut self) {
        for hook in self.hooks.drain(..) {unsafe {let _=UnhookWinEvent(hook);}}
        if NOTIFY.get()==self.notify {
            NOTIFY.set(0);
            LAYOUT_PENDING.set(false);
        }
    }
}

pub static PANEL_LIVE: AtomicBool = AtomicBool::new(true);
pub const PANEL_TIMER: usize = 0x55af;

#[derive(Default)]
pub struct PanelFeed {
    source: Option<Backdrop>,
    checked: u64,
}

impl PanelFeed {
    pub fn arm(hwnd: HWND) {
        if PANEL_LIVE.load(Ordering::Relaxed) && !NO_BORDERLESS.load(Ordering::Relaxed) {
            unsafe { SetTimer(hwnd, PANEL_TIMER, 155, None); }
        }
    }

    // Coalesce frame notifications. A static scene only needs a layout check.
    pub fn frame(&mut self, hwnd: HWND, (x,y):(i32,i32), w:u32, h:u32, seed:Option<&Pixmap>) -> Option<Pixmap> {
        if !PANEL_LIVE.load(Ordering::Relaxed) || NO_BORDERLESS.load(Ordering::Relaxed) {
            unsafe {let _=KillTimer(hwnd,PANEL_TIMER);}
            self.source=None;
            return None;
        }
        if unsafe { IsIconic(hwnd).as_bool() } {
            self.source = None;
            return None;
        }
        if self.source.is_none() {
            unsafe { let _ = KillTimer(hwnd, PANEL_TIMER); }
            self.source = Some(Backdrop::create(hwnd,false,true)?);
            unsafe { SetTimer(hwnd, PANEL_TIMER, 64, None); }
        }
        let src = self.source.as_mut()?;
        let r = RECT {left:x,top:y,right:x+w as i32,bottom:y+h as i32};
        let now = now_ms();
        let changed = if src.region != r || src.pending.load(Ordering::Acquire) || now.saturating_sub(self.checked)>=320 {
            self.checked = now;
            src.handled(false);
            src.update(r)
        } else { src.take() };
        if !changed { return None; }
        if let Some(image) = src.covering(r) { return Some(image.clone()); }
        let mut pm = Pixmap::new(w,h)?;
        // Opaque even if a late tray icon adds a row beyond the opening seed.
        pm.fill(tiny_skia::Color::from_rgba8(48,48,52,255));
        if let Some(bg) = seed { crate::gfx::blit_over(&mut pm.as_mut(),bg,0,0); }
        src.draw(r,&mut pm);
        Some(pm)
    }
}

impl Backdrop {
    pub fn new(notify: HWND, primary: bool) -> Option<Backdrop> {
        Self::create(notify,primary,false)
    }

    fn create(notify: HWND, primary: bool, panel: bool) -> Option<Backdrop> {
        unsafe {
            if !crate::platform::features().live_glass || NO_BORDERLESS.load(Ordering::Relaxed) || !GraphicsCaptureSession::IsSupported().ok()? {
                return None;
            }
            let notify = notify.0 as isize;
            let pending = Arc::new(AtomicBool::new(false));
            let shared = Arc::new(Shared::default());
            let jobs = Some(spawn_worker(panel, notify, pending.clone(), shared.clone())?);
            let mut hooks = Vec::new();
            // The primary window broadcasts layout changes; capture frame notifications stay per dock.
            if primary {
                NOTIFY.set(notify);
                // window opened, closed, moved, raised, minimized or restored
                for (a, b) in [(0x0003u32, 0x0003u32), (0x000B,0x000B), (0x0016, 0x0017), (0x8001, 0x8003), (0x800B, 0x800B), (0x8017,0x8018)] {
                    let hook=SetWinEventHook(a, b, None, Some(on_event), 0, 0, WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS);
                    if !hook.is_invalid() {hooks.push(hook);}
                }
            }
            Some(Backdrop { hooks, panel, notify, pending, shared, jobs, restarts: 0, strips: Vec::new(), epoch:0, restoring:false, region: RECT::default(), opening:Opening::default() })
        }
    }

    /// The dock handled a WM_BACKDROP: let the next one through.
    pub fn handled(&mut self, layout: bool) {
        if layout {
            LAYOUT_PENDING.set(false);
            // Moving the same HWND can expose a completely different image.
            // Cancel its pending preview without rearming a stationary cursor.
            self.opening.preview = None;
        } else {
            self.pending.store(false, Ordering::Release);
        }
    }

    /// Invalidate outstanding callbacks and retire the old frame pools
    /// off the UI thread. Keep the tiny published strips and their physical
    /// coordinates when the desktop animation still needs them.
    pub(crate) fn pause_capture(&mut self) {
        self.restoring = false;
        self.opening = Opening { last: self.region, ..Opening::default() };
        self.epoch=self.epoch.wrapping_add(1);
        if let Ok(mut out)=self.shared.out.try_lock(){*out=None;}
        self.pending.store(false,Ordering::Release);
        self.send(Job::Clear);
    }

    /// Stop every capture (dock hidden, or no glass wanted).
    pub fn clear(&mut self) {
        self.pause_capture();
        self.strips.clear();
        self.region = RECT::default(); // start again on the next render
    }

    /// Called only by the existing hidden-edge timer. No repeated grabs when
    /// the pointer rests near the Dock, even after the short preview expires.
    pub(crate) fn approach(&mut self) {
        if self.panel || self.jobs.is_none() || NO_BORDERLESS.load(Ordering::Relaxed) || self.region != RECT::default()
            || self.opening.last == RECT::default()
        {
            return;
        }
        let mut p = POINT::default();
        if unsafe { GetCursorPos(&mut p) }.is_err() { return; }
        let now = now_ms();
        if self.opening.approaching(now, p) && !crate::game::protected(self.opening.last) {
            let request = self.opening.request(now, owner());
            self.send(Job::Approach(request));
        }
    }

    /// Consume an exact, recent preview or sample once before the first
    /// visible layered bitmap is presented. Never sample a partially open Dock.
    pub(crate) fn open_strip(&mut self, region: RECT, source: Owner) -> Option<Pixmap> {
        if self.panel || self.region != RECT::default() || self.has_pixels()
            || crate::game::protected(region) || crate::desktop_slide::active()
        {
            return None;
        }
        #[cfg(test)]
        if self.notify == -1 {
            if let Some(row) = self.opening.test_row.take() {
                return Some(Self::test_rows(region, row));
            }
            let (w, h) = open_size(region)?;
            let color = self.opening.tint.take()?;
            let mut image = Pixmap::new(w, h)?;
            image.fill(color);
            return Some(image);
        }
        if self.jobs.is_none() || NO_BORDERLESS.load(Ordering::Relaxed) { return None; }
        self.opening.take(now_ms(), region, source).or_else(|| open_pixels(region))
    }

    /// Keep the visible strip and existing sessions until the worker has
    /// re-enumerated the *final* layout. Even an unchanged static window must
    /// be republished: the result in the mailbox may predate the last click.
    pub(crate) fn resume_after_slide(&mut self, region: RECT) -> bool {
        self.restoring = false;
        self.epoch = self.epoch.wrapping_add(1);
        self.update(region)
    }

    /// Restart the existing worker behind the return cover, not after
    /// its fade. Carry the intent through coalesced layout notifications.
    pub(crate) fn resume_restoring(&mut self, region: RECT) -> bool {
        self.restoring = !self.panel;
        self.epoch = self.epoch.wrapping_add(1);
        self.update(region)
    }

    fn refresh_job(&self) -> Job {
        Job::Update { region:self.region, epoch:self.epoch,
            had_pixels:self.has_pixels() || self.restoring, restoring:self.restoring }
    }

    /// Ask the worker to bring the captures in line with the windows behind `region` (screen pixels). True when
    /// what the dock shows changed since the last call: strips arrived, or a stuck worker was dropped.
    pub fn update(&mut self, region: RECT) -> bool {
        if crate::game::protected(region){
            let changed=self.has_pixels();
            if changed || self.restoring || self.region!=RECT::default(){self.clear();}
            return changed;
        }
        if self.region == RECT::default() {
            self.opening.near = false;
            self.opening.preview = None;
        }
        self.region = region;
        self.send(self.refresh_job());
        self.take()
    }

    /// Take the strips the worker finished. True when there were any, or the glass fell back to the wallpaper.
    pub fn take(&mut self) -> bool {
        let mut changed = self.check_stuck();
        if let Ok(mut o) = self.shared.out.try_lock() {
            if let Some((_,v)) = o.take().filter(|(epoch,_)|*epoch==self.epoch) {
                self.strips = v;
                self.restoring = false;
                changed = true;
            }
        }
        changed
    }

    pub fn has_pixels(&self) -> bool { !self.strips.is_empty() }

    pub(crate) fn saw_desktop(&self) -> bool {
        self.shared.desktop_epoch.load(Ordering::Acquire) == self.epoch.wrapping_add(1)
    }

    fn send(&mut self, job: Job) {
        let Some(tx) = &self.jobs else { return };
        if let Err(e) = tx.send(job) {
            // the worker ended (its device was lost): start another
            self.replace_worker("capture worker ended");
            if let Some(tx) = &self.jobs {
                let _ = tx.send(e.0);
            }
        }
    }

    /// A job running for STUCK_MS: leave that worker (and its device) behind and start a fresh one.
    fn check_stuck(&mut self) -> bool {
        let since = self.shared.busy_since.load(Ordering::Relaxed);
        let now=now_ms();
        if self.jobs.is_none() || (!self.shared.retiring.stuck(now)
            && (since==0 || now.saturating_sub(since)<STUCK_MS)) {
            return false;
        }
        let threads = [
            ("glass-capture", self.shared.worker.load(Ordering::Relaxed)),
            ("capture-close", self.shared.closer.load(Ordering::Relaxed)),
        ];
        crate::hang::report_threads("live glass capture stuck for 3 s, worker replaced", &threads);
        self.replace_worker("stuck");
        if let Some(tx) = &self.jobs {
            let _ = tx.send(self.refresh_job());
        }
        let had = !self.strips.is_empty();
        self.strips.clear();
        had
    }

    fn replace_worker(&mut self, _why: &str) {
        self.jobs = None;
        self.restarts += 1;
        if self.restarts > MAX_RESTARTS {
            return; // wallpaper glass for the rest of the run
        }
        forget_capture_device();
        self.shared = Arc::new(Shared::default());
        self.pending = Arc::new(AtomicBool::new(false));
        self.jobs = spawn_worker(self.panel, self.notify, self.pending.clone(), self.shared.clone());
    }

    pub fn region(&self) -> RECT {
        self.region
    }

    /// The final strip is the frontmost window. If it is fully opaque the
    /// wallpaper and all lower windows would be completely overwritten.
    pub(crate) fn covering(&self, region: RECT) -> Option<&Pixmap> {
        let (bounds, pixels) = self.strips.last()?;
        (*bounds == region && pixels.data().as_chunks::<4>().0.iter().all(|p| p[3] == 255))
            .then_some(pixels.as_ref())
    }

    /// Draw the captured windows, bottom to top, over `out` (the wallpaper under `region` already in it).
    pub fn draw(&self, region: RECT, out: &mut Pixmap) {
        for (r, pm) in &self.strips {
            out.draw_pixmap(r.left - region.left, r.top - region.top, pm.as_ref().as_ref(), &PixmapPaint::default(), Transform::identity(), None);
        }
    }
}

#[test]
#[ignore]
fn capture_switch_live() {
    let _com=crate::fly_wifi::mta();
    let region=RECT{left:-32000,top:-32000,right:32000,bottom:32000};
    let list:Vec<_>=windows_under(&region).into_iter()
        .filter(|(_,r)|r.right-r.left>460 && r.bottom-r.top>360).take(2).collect();
    assert_eq!(list.len(),2,"need two visible application windows");
    let device=capture_device().unwrap();
    let (dev,ctx,rt)=device.get().clone();
    let mut c=Captures{fixture:None,panel:true,dev,ctx,rt,caps:HashMap::new(),order:Vec::new(),notify:0,
        pending:Arc::new(AtomicBool::new(false)),staging:None,region:RECT::default(),
        closer:spawn_closer(Arc::new(Shared::default()),0)};
    for i in 0..5 {
        let (h,r)=list[i%2];
        let roi=RECT{left:r.left+48,top:r.top+80,right:r.left+400,bottom:r.top+if c.panel {304}else{142}};
        let t=now_ms();
        loop {
            c.update_list(roi,vec![(h,r)]);
            if c.caps.get(&h).is_some_and(|cap|cap.crop.is_some()) {break}
            assert!(now_ms()-t<1600,"source unavailable");
            std::thread::sleep(std::time::Duration::from_millis(4));
        }
        println!("panel={} first crop={}ms",c.panel,now_ms()-t);
        let same=c.caps[&h].latest.clone();
        for _ in 0..4 {
            std::thread::sleep(std::time::Duration::from_millis(55));
            c.update_list(roi,vec![(h,r)]);
            assert_eq!(c.caps[&h].rect,r);
            assert!(Arc::ptr_eq(&same,&c.caps[&h].latest));
            assert_eq!(c.strips()[0].0,roi);
        }
        if i==0 {c.clear();c.panel=false;}
    }
}

#[cfg(test)]
impl Backdrop {
    /// Deterministic asynchronous strip delivery, no hooks or GPU capture.
    pub(crate) fn test_source() -> Self {
        Self {
            hooks:Vec::new(),panel:false,notify:-1,pending:Arc::new(AtomicBool::new(false)),
            shared:Arc::new(Shared::default()), jobs:None,restarts:0,strips:Vec::new(),epoch:0,restoring:false,region:RECT::default(),
            opening:Opening::default(),
        }
    }

    pub(crate) fn test_open_color(&mut self, tint: tiny_skia::Color) {
        self.opening.tint = Some(tint);
    }

    pub(crate) fn test_open_rows(&mut self, row: fn(i32) -> u8) {
        self.opening.test_row = Some(row);
    }

    pub(crate) fn test_new_window_after_desktop(&mut self, r: RECT) {
        self.shared.desktop_epoch.store(self.epoch.wrapping_add(1), Ordering::Release);
        self.region = r;
        self.publish_test_strip(tiny_skia::Color::WHITE);
        assert!(self.take());
    }

    fn test_rows(r: RECT, row: fn(i32) -> u8) -> Pixmap {
        let (w, h) = open_size(r).unwrap();
        let mut image = Pixmap::new(w, h).unwrap();
        for (y, bytes) in image.data_mut().chunks_exact_mut(w as usize * 4).enumerate() {
            let v = row(r.top + y as i32);
            bytes.as_chunks_mut::<4>().0.fill([v, v, v, 255]);
        }
        image
    }

    pub(crate) fn publish_test_rows(&self, row: fn(i32) -> u8) {
        let r = self.region;
        let image = Self::test_rows(r, row);
        *self.shared.out.lock().unwrap() = Some((self.epoch, vec![(r, Arc::new(image))]));
    }

    pub(crate) fn publish_test_strip(&self, tint:tiny_skia::Color) {
        let r=self.region;
        let mut pm=Pixmap::new((r.right-r.left) as u32,(r.bottom-r.top) as u32).unwrap();
        pm.fill(tint);
        *self.shared.out.lock().unwrap()=Some((self.epoch,vec![(r,Arc::new(pm))]));
    }
}

#[cfg(test)]
mod reveal_tests {
    use super::*;

    const REGION: RECT = RECT { left: -1930, top: -125, right: -10, bottom: -25 };
    const OWNER: Owner = (17, 9);

    #[test]
    fn restoring_glass_survives_coalesced_requests_and_stale_desktop_mail() {
        let mut b=Backdrop::test_source();
        let (tx,rx)=channel();
        b.jobs=Some(tx);
        let old=b.epoch;
        assert!(!b.has_pixels());
        // The only visible pixels may live in the Dock's material strip.
        assert!(!b.resume_restoring(REGION));
        let first=rx.try_recv().unwrap();
        let Job::Update{restoring:true, had_pixels:true, epoch, ..}=first else{panic!()};
        assert_ne!(old,epoch);
        b.shared.publish(0,old,Vec::new());
        assert!(!b.update(REGION));
        assert!(matches!(rx.try_recv(),Ok(Job::Update{restoring:true,had_pixels:true,epoch:e,..}) if e==epoch));
        b.publish_test_rows(|_|63);
        assert!(b.take());
        assert_eq!(b.covering(REGION).unwrap().data()[0],63);
        assert!(!b.update(REGION));
        assert!(matches!(rx.try_recv(),Ok(Job::Update{restoring:false,had_pixels:true,..})));
        assert!(!b.resume_restoring(REGION));
        assert!(matches!(rx.try_recv(),Ok(Job::Update{restoring:true,..})));
        b.clear();
        assert!(!b.restoring && matches!(rx.try_recv(),Ok(Job::Clear)));
        assert!(!b.update(REGION));
        assert!(matches!(rx.try_recv(),Ok(Job::Update{restoring:false,had_pixels:false,..})));
    }

    #[test]
    fn restore_skips_black_and_empty_frames_without_postponing_the_first_good_strip(){
        let mut pm=Pixmap::new(1024,4).unwrap();
        let mut state=Publication::returning();
        assert!(!state.idle_empty(10,true));
        for alpha in [0,150,255] {
            pm.data_mut().as_chunks_mut::<4>().0.fill([0,0,0,alpha]);
            assert!(!restored_content(&pm));
            assert!(!state.send(22,true,restored_content(&pm),true));
            assert_eq!(state.deadline(),Some(207));
        }
        // A single changed texel at the far edge of a dark image is enough.
        pm.data_mut().as_chunks_mut::<4>().0.last_mut().unwrap()[1]=1;
        assert!(restored_content(&pm));
        assert!(state.send(23,true,restored_content(&pm),true));
        assert!(!state.restoring && state.deadline().is_none());
        // Real black windows must still work if no other frame ever arrives.
        let mut black=Publication::returning();
        assert!(!black.send(300,true,false,true));
        for t in 301..485 {assert!(!black.send(t,true,false,true));}
        assert!(black.send(485,false,false,true));
        assert!(black.has_pixels && !black.restoring);
    }

    #[test]
    fn pause_retires_the_pool_before_return_without_blank_or_stale_pixels() {
        let mut b = Backdrop::test_source();
        let (tx, rx) = channel();
        b.jobs = Some(tx);
        b.test_new_window_after_desktop(REGION);
        let old = b.epoch;
        let shown = b.covering(REGION).unwrap().data().as_ptr();
        b.publish_test_rows(|_| 44);
        b.pause_capture();
        assert!(matches!(rx.try_recv(), Ok(Job::Clear)));
        assert!(rx.try_recv().is_err());
        assert_ne!(old, b.epoch);
        assert_eq!(b.region(), REGION);
        assert_eq!(b.covering(REGION).unwrap().data().as_ptr(), shown);
        b.shared.publish(0, old, Vec::new());
        assert!(!b.take(), "a late callback from the retired pool cannot clear the strip");
        assert_eq!(b.covering(REGION).unwrap().data()[0], 255);
        assert!(!b.resume_restoring(REGION));
        let Job::Update { epoch, restoring:true, had_pixels:true, .. } = rx.try_recv().unwrap() else { panic!() };
        assert_ne!(epoch, old);
        b.publish_test_rows(|_| 88);
        assert!(b.take());
        assert_eq!(b.covering(REGION).unwrap().data()[0], 88);
        b.clear();
        assert_eq!(b.region(), RECT::default());
        assert!(!b.has_pixels());
        assert!(matches!(rx.try_recv(), Ok(Job::Clear)) && rx.try_recv().is_err());
    }

    #[test]
    fn desktop_slide_rejects_old_strips_and_resumes_once_at_the_final_region() {
        let mut b = Backdrop::test_source();
        let (tx, rx) = channel();
        b.jobs = Some(tx);
        b.test_new_window_after_desktop(REGION);
        let old = b.epoch;
        let next = RECT { right: REGION.right + 5, ..REGION };
        b.publish_test_rows(|_| 17);
        assert!(!b.resume_after_slide(next));
        let Job::Update { region, epoch, had_pixels, restoring:false } = rx.try_recv().unwrap() else { panic!() };
        assert!(rx.try_recv().is_err() && had_pixels);
        assert_eq!(region, next);
        assert_ne!(epoch, old);
        assert!(!b.saw_desktop());
        assert_eq!(b.covering(REGION).unwrap().data()[0], 255, "keep the settled image");
        b.shared.publish(0, old, Vec::new());
        assert!(!b.take() && b.has_pixels(), "late empty desktop");
        b.shared.publish(0, epoch, Vec::new());
        assert!(b.take() && !b.has_pixels());
        assert!(!b.resume_after_slide(next));
        assert!(matches!(rx.try_recv(), Ok(Job::Update { had_pixels: false, .. })));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn approach_is_one_shot_with_hysteresis_and_a_hard_expiry() {
        let mut o = Opening { last: REGION, ..Opening::default() };
        let outside = POINT { x: -40, y: -500 };
        let nearby = POINT { x: -23, y: -174 };
        assert!(!o.approaching(10, outside));
        assert!(o.approaching(20, nearby));
        let task = o.request(20, OWNER);
        for i in 0..2000 {
            assert!(!o.approaching(21 + i, nearby));
        }
        assert!(o.preview.is_none());
        assert!(task.slot.upgrade().is_none());
        assert!(!o.approaching(3000, POINT { x: 74, y: -107 }));
        assert!(!o.approaching(3001, nearby));
        assert!(!o.approaching(3002, outside));
        assert!(o.approaching(3003, nearby));
        let task = o.request(3003, OWNER);
        assert!(!o.approaching(3004, outside));
        assert!(task.slot.upgrade().is_none());
    }

    #[test]
    fn only_fresh_exact_physical_strip_for_the_same_owner_can_be_consumed_once() {
        for (age, region, owner, width, ok) in [
            (PREVIEW_MS - 1, REGION, OWNER, 1920, true),
            (PREVIEW_MS, REGION, OWNER, 1920, false),
            (2, REGION, (17, 11), 1920, false),
            (2, RECT { left: -1929, right: -9, ..REGION }, OWNER, 1920, false),
            (2, REGION, OWNER, 1919, false),
        ] {
            let mut o = Opening { last: REGION, ..Opening::default() };
            let task = o.request(700, OWNER);
            *task.slot.upgrade().unwrap().lock().unwrap() = Pixmap::new(width, 100);
            assert_eq!(o.take(700 + age, region, owner).is_some(), ok);
            assert!(o.take(700 + age, region, owner).is_none());
            assert!(task.slot.upgrade().is_none());
        }
    }

    #[test]
    fn malformed_or_excessive_screen_strips_are_rejected_before_gdi() {
        assert_eq!(open_size(REGION), Some((1920, 100)));
        assert_eq!(open_size(RECT::default()), None);
        assert_eq!(open_size(RECT { right: -2000, ..REGION }), None);
        assert_eq!(open_size(RECT { left: i32::MIN, right: i32::MAX, ..REGION }), None);
        assert_eq!(open_size(RECT { right: 100_000, bottom: 100_000, ..REGION }), None);
        assert_eq!(open_size(RECT { right: 4096, bottom: 2048, ..RECT::default() }), None);
    }

    #[test]
    fn visible_dock_and_panel_can_never_screen_sample() {
        let mut b = Backdrop::test_source();
        b.test_open_color(tiny_skia::Color::WHITE);
        b.region = REGION;
        assert!(b.open_strip(REGION, OWNER).is_none());
        b.region = RECT::default();
        b.panel = true;
        assert!(b.open_strip(REGION, OWNER).is_none());
        b.panel = false;
        assert!(b.open_strip(REGION, OWNER).is_some());
    }

    #[test]
    fn only_the_exact_opaque_frontmost_layer_can_bypass_composition() {
        let mut b = Backdrop::test_source();
        let r = RECT { left: -140, top: 20, right: -40, bottom: 60 };
        let opaque = Arc::new(Backdrop::test_rows(r, |_| 211));
        b.strips.push((r, opaque.clone()));
        assert_eq!(b.covering(r).unwrap().data()[0], 211);
        assert!(b.covering(RECT {left: r.left - 1, ..r}).is_none());
        let mut transparent = Backdrop::test_rows(r, |_| 5);
        transparent.data_mut()[87] = 210;
        b.strips.push((r, Arc::new(transparent)));
        assert!(b.covering(r).is_none());
        b.strips.push((r, opaque));
        assert_eq!(b.covering(r).unwrap().data()[0], 211);
    }

    #[test]
    fn new_reveal_does_not_inherit_a_previous_desktop_observation() {
        let mut b = Backdrop::test_source();
        b.test_new_window_after_desktop(REGION);
        assert!(b.saw_desktop());
        b.clear();
        assert!(!b.saw_desktop());
        b.shared.desktop_epoch.store(b.epoch, Ordering::Release);
        assert!(!b.saw_desktop(), "late result from the preceding reveal");
    }

    #[test]
    fn geometry_change_cancels_preload_even_when_foreground_is_unchanged() {
        let mut b = Backdrop::test_source();
        b.opening.last = REGION;
        let p = POINT { x: -60, y: -84 };
        assert!(b.opening.approaching(10, p));
        let task = b.opening.request(10, OWNER);
        b.handled(true);
        assert!(task.slot.upgrade().is_none());
        assert!(!b.opening.approaching(16, p));
        assert!(b.opening.take(17, REGION, OWNER).is_none());
    }

    #[test]
    fn empty_catalog_between_apps_never_publishes_a_wallpaper_frame() {
        let mut out=Publication::default();
        assert!(out.send(10,true,true,true));
        assert!(!out.send(20,true,true,false));  // outgoing app hidden
        assert_eq!(out.deadline(),Some(140));
        assert!(!out.send(95,false,true,false)); // no layout change
        assert_eq!(out.deadline(),Some(140));
        assert!(!out.send(140,true,false,false)); // incoming app discovered on recheck
        assert_eq!(out.deadline(),Some(325));
        assert!(!out.send(184,true,false,true)); // rear app arrives before foreground
        assert!(out.send(194,true,true,true));
        assert!(out.has_pixels && out.deadline().is_none());
    }

    #[test]
    fn persistent_desktop_and_unavailable_app_each_clear_once() {
        let mut out=Publication::default();
        assert!(out.send(0,true,true,true));
        assert!(!out.send(1,true,true,false));
        assert!(!out.send(120,true,true,false));
        assert!(out.send(121,false,true,false));
        assert!(!out.has_pixels && out.deadline().is_none());
        assert!(!out.send(200,false,true,false));
        assert!(out.send(500,true,true,true));
        assert!(!out.send(510,true,false,false));
        assert!(!out.send(694,true,false,false));
        assert!(out.send(695,false,false,false));
        assert!(!out.send(696,false,false,false));
        assert!(out.send(710,true,true,true)); // late texture is welcome
        assert!(out.deadline().is_none());
    }

    #[test]
    fn dismiss_late_strips_after_auto_hide_or_rapid_reopen() {
        let mut b=Backdrop::test_source();
        let shared=b.shared.clone();
        let crop=||vec![(RECT::default(),Arc::new(Pixmap::new(1,1).unwrap()))];
        *shared.out.lock().unwrap()=Some((0,crop()));
        b.clear();
        assert!(!b.take() && !b.has_pixels());
        *shared.out.lock().unwrap()=Some((0,crop()));
        assert!(!b.take() && !b.has_pixels());
        *shared.out.lock().unwrap()=Some((1,crop()));
        assert!(b.take() && b.has_pixels());
        *shared.out.lock().unwrap()=Some((0,Vec::new()));
        assert!(!b.take() && b.has_pixels());
        *shared.out.lock().unwrap()=Some((1,Vec::new()));
        assert!(b.take() && !b.has_pixels());
    }
}

#[cfg(test)]
mod tests;

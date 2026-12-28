//! Small compositor images for a fan opening or a desktop transition edge.
//! Windows may provide a DWM thumbnail of a minimized window even when
//! PrintWindow cannot.
//! DWM draws into axis-aligned rectangles only. Read the thumbnail sheet
//! once, before the first animation frame, so the ordinary card renderer
//! can clip, rotate, overlap and shade the whole face as one texture.
//!
//! Never capture the desktop or move/restore source windows. Only the
//! off-screen sheet owned by this worker is passed to GraphicsCaptureItem.
//! The worker may outlive a hover if the driver stalls while closing.
pub(crate) mod edge;

use super::*;
use crate::preview::Picture;
use std::time::{Duration, Instant};
use windows::core::w;
use windows::Win32::{
    Foundation::COLORREF,
    Graphics::{
        Dwm::DWM_THUMBNAIL_PROPERTIES,
        Gdi::{
            CreateSolidBrush, DeleteObject, FillRect, GdiFlush, GetDC, MonitorFromRect, ReleaseDC,
            UpdateWindow, MONITOR_DEFAULTTONULL,
        },
    },
};

type Source = (isize, u32);
type Images = Vec<(usize, Pixmap)>;
static IN_FLIGHT: AtomicBool = AtomicBool::new(false);
// Only for a deliberate multi-window hover with a minimized source.
// Overlap cold device creation with the existing hover delay. No window
// handles or images enter this job. A stalled driver cannot queue more.
pub(crate) fn prepare() {
    static WARMING: AtomicBool = AtomicBool::new(false);
    if WARMING
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Relaxed)
        .is_err()
    {
        return;
    }
    struct Warm;
    impl Drop for Warm {
        fn drop(&mut self) {
            WARMING.store(false, Ordering::Release);
        }
    }
    let guard = Warm;
    let until = Instant::now() + Duration::from_millis(480);
    let _ = std::thread::Builder::new()
        .name("card-device".into())
        .spawn(move || {
            let _guard = guard;
            let _apt = crate::fly_wifi::mta();
            let Some(device) = capture_device() else {
                return;
            };
            let _factory =
                windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>();
            // The capture worker checks out the same device via CAP_DEV's Weak.
            std::thread::sleep(until.saturating_duration_since(Instant::now()));
            drop(device);
        });
}

struct Ticket;
impl Drop for Ticket {
    fn drop(&mut self) {
        IN_FLIGHT.store(false, Ordering::Release);
    }
}

// Share one deadline with PrintWindow. A driver delay can never queue a
// second worker or keep a newer hover behind a stuck Close call.
pub(crate) fn fill(
    sources: &[Source],
    pictures: &mut [Option<Pixmap>],
    width: u32,
    deadline: Instant,
    current: impl Fn() -> bool + Send + Copy + 'static,
) {
    if sources.len() != pictures.len()
        || sources.len() > crate::fan::MAX_CARDS
        || !current()
        || Instant::now() >= deadline
    {
        return;
    }
    let pending: Vec<_> = sources
        .iter()
        .copied()
        .enumerate()
        .filter(|(i, s)| pictures[*i].is_none() && permitted(*s))
        .collect();
    if pending.is_empty()
        || IN_FLIGHT
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Relaxed)
            .is_err()
    {
        return;
    }
    let ticket = Ticket;
    let (send, receive) = std::sync::mpsc::sync_channel(1);
    let _ = std::thread::Builder::new()
        .name("card-sheet".into())
        .spawn(move || {
            let _ticket = ticket;
            let valid = || current() && Instant::now() < deadline;
            if !valid() {
                return;
            }
            let _apt = crate::fly_wifi::mta();
            // Deliver before closing WGC. Close may wait for the compositor.
            let _ = extract(&pending, width, &valid, |pics| {
                let _ = send.send(pics);
            });
        });
    while current() {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return;
        }
        match receive.recv_timeout(left.min(Duration::from_millis(5))) {
            Ok(batch) => {
                if !current() {
                    return;
                }
                for (idx, pic) in batch {
                    if permitted(sources[idx]) {
                        pictures[idx] = Some(pic);
                    }
                }
                return;
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
            Err(_) => return,
        }
    }
}

fn permitted((raw, pid): Source) -> bool {
    let src = HWND(raw as *mut _);
    if raw == 0 || pid == 0 || crate::shell::window_pid(src) != pid {
        return false;
    }
    let mut affinity = 0;
    unsafe {
        // Some ordinary non-layered windows do not expose affinity.
        // A documented opt-out always wins. DWM enforces its own policy.
        let _ = GetWindowDisplayAffinity(src, &mut affinity);
        affinity == WDA_NONE.0 && IsWindowVisible(src).as_bool()
    }
}

struct Sheet(HWND);
impl Drop for Sheet {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.0);
        }
    }
}
const BACKGROUND: u32 = 0x0017021d;
impl Sheet {
    fn outside(&self) -> bool {
        let mut bounds = RECT::default();
        unsafe {
            crate::shell::window_pid(self.0) == GetCurrentProcessId()
                && GetWindowRect(self.0, &mut bounds).is_ok()
                && MonitorFromRect(&bounds, MONITOR_DEFAULTTONULL).0.is_null()
        }
    }

    fn new(w: i32, h: i32) -> Option<Self> {
        unsafe {
            let x = GetSystemMetrics(SM_XVIRTUALSCREEN).checked_sub(w + 256)?;
            let y = GetSystemMetrics(SM_YVIRTUALSCREEN);
            let flags = WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT;
            let win = Sheet(
                CreateWindowExW(
                    flags,
                    w!("STATIC"),
                    w!(""),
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
                .ok()?,
            );
            if !win.outside() {
                return None;
            }
            SetLayeredWindowAttributes(win.0, COLORREF(0), 255, LWA_ALPHA).ok()?;
            SetWindowPos(
                win.0,
                HWND_BOTTOM,
                0,
                0,
                0,
                0,
                SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_NOMOVE | SWP_NOSIZE,
            )
            .ok()?;
            if !win.outside() {
                return None;
            }
            let _ = UpdateWindow(win.0);
            let dc = GetDC(win.0);
            if dc.is_invalid() {
                return None;
            }
            let brush = CreateSolidBrush(COLORREF(BACKGROUND));
            let ok = !brush.is_invalid()
                && FillRect(
                    dc,
                    &RECT {
                        left: 0,
                        top: 0,
                        right: w,
                        bottom: h,
                    },
                    brush,
                ) != 0;
            if !brush.is_invalid() {
                let _ = DeleteObject(brush);
            }
            ReleaseDC(win.0, dc);
            (ok && GdiFlush().as_bool()).then_some(win)
        }
    }
}

// Crop only what the normal card renderer would crop. Keep the title bar
// of tall windows and centre the useful part of very wide windows.
fn crop((sw, sh): (i32, i32), width: i32) -> (RECT, i32) {
    let h = ((width as f64 * sh as f64 / sw as f64).clamp(width as f64 * 0.5, width as f64 * 0.78))
        .round() as i32;
    let cw = ((sh as f64 * width as f64 / h as f64).round() as i32).clamp(1, sw);
    let ch = ((sw as f64 * h as f64 / width as f64).round() as i32).clamp(1, sh);
    let x = (sw - cw) / 2;
    (
        RECT {
            left: x,
            top: 0,
            right: x + cw,
            bottom: ch,
        },
        h,
    )
}

struct Tile {
    index: usize,
    source: Source,
    rect: RECT,
}
struct Session(Direct3D11CaptureFramePool, Option<GraphicsCaptureSession>);
impl Drop for Session {
    fn drop(&mut self) {
        if let Some(s) = self.1.take() {
            let _ = s.Close();
        }
        let _ = self.0.Close();
    }
}

fn extract(
    pending: &[(usize, Source)],
    width: u32,
    valid: &impl Fn() -> bool,
    send: impl FnOnce(Images),
) -> Option<()> {
    if pending.is_empty() || pending.len() > crate::fan::MAX_CARDS || !valid() {
        return None;
    }
    let cell = width.clamp(144, 384) as i32;
    let cell_h = ((cell as u32 * 78).div_ceil(100)) as i32;
    let columns = pending.len().min(3);
    let (w, h) = (
        columns as i32 * cell,
        pending.len().div_ceil(columns) as i32 * cell_h,
    );
    let sheet = Sheet::new(w, h)?;
    let mut tiles = Vec::new();
    let mut thumbnails = Vec::new();
    for (n, &(index, source)) in pending.iter().enumerate() {
        if !valid() {
            return None;
        }
        if !permitted(source) {
            continue;
        }
        let Some(pic) = Picture::bind(sheet.0, HWND(source.0 as *mut _), source.1) else {
            continue;
        };
        let (rc_source, th) = crop(pic.size, cell);
        let x = (n % columns) as i32 * cell;
        let y = (n / columns) as i32 * cell_h;
        let rect = RECT {
            left: x,
            top: y,
            right: x + cell,
            bottom: y + th,
        };
        if pic.update(&DWM_THUMBNAIL_PROPERTIES {
            dwFlags: 15,
            rcDestination: rect,
            rcSource: rc_source,
            opacity: 255,
            fVisible: true.into(),
            ..Default::default()
        }) {
            thumbnails.push(pic);
            tiles.push(Tile {
                index,
                source,
                rect,
            });
        }
    }
    if tiles.is_empty() || !valid() {
        return None;
    }
    capture(&sheet, &tiles, (w, h), valid, send)
}

#[cfg(test)]
pub(crate) fn inspect_fixture(hwnd: HWND, width: i32, height: i32) -> Option<Pixmap> {
    let view = std::mem::ManuallyDrop::new(Sheet(hwnd));
    if !view.outside() || width <= 0 || height <= 0 || width * height > 2_000_000 {
        return None;
    }
    let t = Tile {
        index: 0,
        source: (hwnd.0 as isize, std::process::id()),
        rect: RECT {
            left: 0,
            top: 0,
            right: width,
            bottom: height,
        },
    };
    let start = Instant::now();
    let mut pixels = None;
    capture(
        &view,
        &[t],
        (width, height),
        &|| start.elapsed() < Duration::from_millis(750),
        |mut v| pixels = v.pop().map(|e| e.1),
    )?;
    pixels
}

fn open_session(
    sheet: &Sheet,
    (w, h): (i32, i32),
    rt: &IDirect3DDevice,
    valid: &impl Fn() -> bool,
) -> Option<Session> {
    if !valid() || !sheet.outside() {
        return None;
    }
    // The free-threaded frame pool signals completed compositor work. An
    // extra DwmFlush here would wait for a full refresh before starting.
    let factory =
        windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>().ok()?;
    let target: GraphicsCaptureItem = unsafe { factory.CreateForWindow(sheet.0) }.ok()?;
    let size = target.Size().ok()?;
    if (size.Width, size.Height) != (w, h) || !valid() {
        return None;
    }
    let mut session = Session(
        Direct3D11CaptureFramePool::CreateFreeThreaded(
            rt,
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            1,
            size,
        )
        .ok()?,
        None,
    );
    session.1 = Some(session.0.CreateCaptureSession(&target).ok()?);
    let cap = session.1.as_ref()?;
    cap.SetIsCursorCaptureEnabled(false).ok()?;
    // Only this off-screen tool window is captured. It is safe to leave
    // the system indicator on in older builds without borderless support.
    let _ = cap.SetIsBorderRequired(false);
    if !valid() || !sheet.outside() {
        return None;
    }
    Some(session)
}

fn capture(
    sheet: &Sheet,
    tiles: &[Tile],
    (w, h): (i32, i32),
    valid: &impl Fn() -> bool,
    send: impl FnOnce(Images),
) -> Option<()> {
    let gpu = capture_device()?;
    let (dev, ctx, rt) = gpu.get();
    let session = open_session(sheet, (w, h), rt, valid)?;
    session.1.as_ref()?.StartCapture().ok()?;
    while valid() {
        let Ok(next) = session.0.TryGetNextFrame() else {
            std::thread::sleep(Duration::from_millis(2));
            continue;
        };
        let frame = Lease(next);
        if !sheet.outside() {
            return None;
        }
        let tex = frame.texture()?;
        let dims = frame.0.ContentSize().ok()?;
        if (dims.Width, dims.Height) != (w, h) {
            return None;
        }
        let batch = read_tiles(dev, ctx, &tex, tiles, (w as u32, h as u32))?;
        drop(frame);
        if batch.is_empty() {
            std::thread::sleep(Duration::from_millis(2));
            continue;
        }
        if valid() {
            send(batch);
        }
        return Some(());
    }
    None
}

fn read_tiles(
    dev: &ID3D11Device,
    ctx: &ID3D11DeviceContext,
    tex: &ID3D11Texture2D,
    tiles: &[Tile],
    (w, h): (u32, u32),
) -> Option<Images> {
    struct Mapped<'a>(&'a ID3D11DeviceContext, &'a ID3D11Texture2D);
    impl Drop for Mapped<'_> {
        fn drop(&mut self) {
            unsafe {
                self.0.Unmap(self.1, 0);
            }
        }
    }
    let mut src = D3D11_TEXTURE2D_DESC::default();
    unsafe {
        tex.GetDesc(&mut src);
    }
    if (src.Width, src.Height) != (w, h)
        || src.Format != DXGI_FORMAT_B8G8R8A8_UNORM
        || src.SampleDesc.Count != 1
        || src.MipLevels != 1
        || src.ArraySize != 1
    {
        return None;
    }
    let desc = D3D11_TEXTURE2D_DESC {
        Width: w,
        Height: h,
        MipLevels: 1,
        ArraySize: 1,
        Format: src.Format,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_STAGING,
        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
        ..Default::default()
    };
    let mut t = None;
    unsafe {
        dev.CreateTexture2D(&desc, None, Some(&mut t)).ok()?;
    }
    let copy = t?;
    let mut pixels = D3D11_MAPPED_SUBRESOURCE::default();
    unsafe {
        ctx.CopyResource(&copy, tex);
        ctx.Map(&copy, 0, D3D11_MAP_READ, 0, Some(&mut pixels))
            .ok()?;
    }
    let _mapped = Mapped(ctx, &copy);
    let stride = pixels.RowPitch as usize;
    if pixels.pData.is_null() || stride < w as usize * 4 {
        return None;
    }
    let mut images = Vec::new();
    for tile in tiles {
        let r = tile.rect;
        if !permitted(tile.source)
            || r.left < 0
            || r.top < 0
            || r.right > w as i32
            || r.bottom > h as i32
            || r.right <= r.left
            || r.bottom <= r.top
        {
            continue;
        }
        let tw = (r.right - r.left) as u32;
        let th = (r.bottom - r.top) as u32;
        let mut pm = Pixmap::new(tw, th)?;
        let width = tw as usize * 4;
        for (i, row) in pm.data_mut().chunks_exact_mut(width).enumerate() {
            let offset = (r.top as usize + i) * stride + r.left as usize * 4;
            // The checked tile lies in this exact BGRA texture. Read only
            // visible bytes, not pitch padding. The staging map stays live.
            let src =
                unsafe { std::slice::from_raw_parts(pixels.pData.cast::<u8>().add(offset), width) };
            row.copy_from_slice(src);
        }
        if content(&pm) {
            images.push((tile.index, pm));
        }
    }
    Some(images)
}

fn content(p: &Pixmap) -> bool {
    let base = BACKGROUND.to_be_bytes();
    // A full-size source can still be unpainted or protected. An empty
    // sheet, transparent surface or all-black frame needs a native fallback.
    p.data().as_chunks::<4>().0.iter().step_by(29).any(|c| {
        c[3] > 128
            && c[..3].iter().any(|v| *v > 10)
            && c[..3]
                .iter()
                .zip(&base[1..])
                .any(|(a, b)| a.abs_diff(*b) > 6)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sheet_crop_fills_rotated_card_without_stretching() {
        for w in [144, 174, 232, 290, 348, 384] {
            for (sw, sh) in [
                (2560, 1392),
                (3840, 1080),
                (484, 964),
                (2000, 1200),
                (400, 256),
                (640, 400),
                (65535, 240),
            ] {
                let (r, h) = crop((sw, sh), w);
                assert_eq!(r.top, 0);
                assert!(r.left >= 0 && r.bottom <= sh && r.right <= sw);
                assert!((w / 2..=(w * 78 + 99) / 100).contains(&h));
                assert!((sw - r.left - r.right).abs() <= 1);
                let err = ((r.right - r.left) * h - r.bottom * w).abs();
                assert!(err <= w, "bad aspect {sw}x{sh}");
            }
        }
        let mut p = Pixmap::new(232, 142).unwrap();
        for pixel in [[0, 0, 0, 0], [0, 0, 0, 255], [23, 2, 29, 255]] {
            for c in p.data_mut().as_chunks_mut::<4>().0 {
                c.copy_from_slice(&pixel);
            }
            assert!(!content(&p));
        }
        p.data_mut()[0..4].copy_from_slice(&[10, 128, 59, 255]);
        assert!(content(&p));
    }
}

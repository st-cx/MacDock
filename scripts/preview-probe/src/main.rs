//! Standalone opt-in pixel test for the production DWM preview binding.
//! Requires Windows 11, hardware D3D11, and working window capture.
//! Run with cargo run --locked --manifest-path scripts/preview-probe/Cargo.toml
//! A denied capture or missing live control fails the test, even when
//! DwmQueryThumbnailSourceSize reports valid source dimensions.
use windows::core::{w, Interface, Result};
use windows::Graphics::{
    Capture::{Direct3D11CaptureFramePool, GraphicsCaptureItem},
    DirectX::{Direct3D11::IDirect3DDevice, DirectXPixelFormat},
};
use windows::Win32::{
    Foundation::*,
    Graphics::{
        Direct3D::*,
        Direct3D11::*,
        Dwm::*,
        Dxgi::{Common::*, IDXGIDevice},
        Gdi::*,
    },
    System::WinRT::{
        Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess},
        Graphics::Capture::IGraphicsCaptureItemInterop,
        *,
    },
    UI::{HiDpi::*, WindowsAndMessaging::*},
};
#[path = "../../../src/preview.rs"]
mod preview;
mod shell {
    use super::*;
    pub fn window_pid(h: HWND) -> u32 {
        let mut p = 0;
        unsafe {
            GetWindowThreadProcessId(h, Some(&mut p));
        }
        p
    }
}
struct Window(HWND);
impl Drop for Window {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.0);
        }
    }
}
unsafe fn require_own(w: HWND) {
    assert_eq!(shell::window_pid(w), std::process::id());
    let mut b = RECT::default();
    GetWindowRect(w, &mut b).unwrap();
    assert!(MonitorFromRect(&b, MONITOR_DEFAULTTONULL).0.is_null());
}
unsafe fn setup(offset: i32) -> Result<Window> {
    let style = WS_EX_LAYERED | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW;
    let x = GetSystemMetrics(SM_XVIRTUALSCREEN) - 4400 + offset;
    let y = GetSystemMetrics(SM_YVIRTUALSCREEN) + 60;
    let w = Window(CreateWindowExW(
        style,
        w!("STATIC"),
        w!("Test"),
        WS_POPUP,
        x,
        y,
        400,
        256,
        None,
        None,
        None,
        None,
    )?);
    require_own(w.0);
    SetLayeredWindowAttributes(w.0, COLORREF(0), 255, LWA_ALPHA)?;
    SetWindowPos(
        w.0,
        HWND_BOTTOM,
        0,
        0,
        0,
        0,
        SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_NOMOVE | SWP_NOSIZE,
    )?;
    require_own(w.0);
    let _ = UpdateWindow(w.0);
    Ok(w)
}
unsafe fn paint(h: HWND, clr: u32) {
    require_own(h);
    let dc = GetDC(h);
    assert!(!dc.is_invalid());
    let b = CreateSolidBrush(COLORREF(clr));
    assert_ne!(
        FillRect(
            dc,
            &RECT {
                left: 0,
                top: 0,
                right: 400,
                bottom: 256
            },
            b
        ),
        0
    );
    let _ = DeleteObject(b);
    ReleaseDC(h, dc);
    let _ = GdiFlush();
}
unsafe fn main_test() -> Result<()> {
    let _ = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    RoInitialize(RO_INIT_MULTITHREADED)?;
    let (src, host) = (setup(0)?, setup(720)?);
    let pid = std::process::id();
    paint(src.0, 0x22dd44);
    paint(host.0, 0xee3311);
    for _ in 0..3 {
        DwmFlush()?;
    }
    let (mut dev, mut ctx) = (None, None);
    D3D11CreateDevice(
        None,
        D3D_DRIVER_TYPE_HARDWARE,
        HMODULE::default(),
        D3D11_CREATE_DEVICE_BGRA_SUPPORT,
        Some(&[D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_10_1]),
        D3D11_SDK_VERSION,
        Some(&mut dev),
        None,
        Some(&mut ctx),
    )?;
    let (dev, ctx) = (dev.unwrap(), ctx.unwrap());
    let _ = ctx
        .cast::<ID3D11Multithread>()?
        .SetMultithreadProtected(true);
    let rt: IDirect3DDevice =
        CreateDirect3D11DeviceFromDXGIDevice(&dev.cast::<IDXGIDevice>()?)?.cast()?;
    let factory = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
    require_own(host.0);
    let item: GraphicsCaptureItem = factory.CreateForWindow(host.0)?;
    assert_eq!((item.Size()?.Width, item.Size()?.Height), (400, 256));
    let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
        &rt,
        DirectXPixelFormat::B8G8R8A8UIntNormalized,
        2,
        item.Size()?,
    )?;
    let ss = pool.CreateCaptureSession(&item)?;
    ss.SetIsCursorCaptureEnabled(false)?;
    let _ = ss.SetIsBorderRequired(false);
    ss.StartCapture()?;
    let desc = D3D11_TEXTURE2D_DESC {
        Width: 1,
        Height: 1,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_STAGING,
        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
        ..Default::default()
    };
    let mut scratch = None;
    dev.CreateTexture2D(&desc, None, Some(&mut scratch))?;
    let st = scratch.unwrap();
    let mut seen = vec![];
    // Control, live green, live red, newly registered iconic red, control.
    // Paint the host repeatedly so WGC supplies fresh frames even if the
    // thumbnail itself stays unchanged. The source is never unminimized.
    for i in 0..5 {
        if i == 3 {
            let _ = ShowWindow(src.0, SW_SHOWMINNOACTIVE);
            for _ in 0..3 {
                DwmFlush()?;
            }
            assert!(IsIconic(src.0).as_bool());
        }
        if i == 2 {
            paint(src.0, 0x5023dd);
            DwmFlush()?;
        }
        let pic = if i > 0 && i < 4 {
            let pic = preview::Picture::bind(host.0, src.0, pid).expect("thumbnail");
            assert_eq!(pic.size, (400, 256));
            assert!(pic.update(&DWM_THUMBNAIL_PROPERTIES {
                dwFlags: 13,
                rcDestination: RECT {
                    left: 80,
                    top: 45,
                    right: 320,
                    bottom: 210
                },
                opacity: 255,
                fVisible: true.into(),
                ..Default::default()
            }));
            Some(pic)
        } else {
            None
        };
        let mut pts = vec![];
        for j in 0..15 {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&msg);
            }
            paint(host.0, 0xee3311 + (j % 2));
            DwmFlush()?;
            std::thread::sleep(std::time::Duration::from_millis(24));
            if let Ok(frame) = pool.TryGetNextFrame() {
                let t: ID3D11Texture2D = frame
                    .Surface()?
                    .cast::<IDirect3DDxgiInterfaceAccess>()?
                    .GetInterface()?;
                let bx = D3D11_BOX {
                    left: 200,
                    top: 125,
                    right: 201,
                    bottom: 126,
                    front: 0,
                    back: 1,
                };
                ctx.CopySubresourceRegion(&st, 0, 0, 0, 0, &t, 0, Some(&bx));
                let mut data = D3D11_MAPPED_SUBRESOURCE::default();
                ctx.Map(&st, 0, D3D11_MAP_READ, 0, Some(&mut data))?;
                assert!(!data.pData.is_null());
                let point = *(data.pData as *const [u8; 4]);
                ctx.Unmap(&st, 0);
                frame.Close()?;
                pts.push(point);
            }
        }
        assert!(
            pts.len() >= 4,
            "insufficient compositor frames at phase {i}"
        );
        println!(
            "phase {i} frames {} synthetic BGRA {:?}",
            pts.len(),
            pts.last()
        );
        seen.push(*pts.last().unwrap());
        drop(pic);
    }
    ss.Close()?;
    pool.Close()?;
    assert!(IsIconic(src.0).as_bool());
    assert!(seen[0][0] > 190 && seen[4][0] > 190);
    assert!(
        seen[1][1] >= 170 && seen[2][2] >= 170,
        "live thumbnail missing in WGC control"
    );
    assert!(seen[3][2] > 170 && seen[3][0] < 140 && seen[3][1] < 100);
    assert!(
        seen[2].iter().zip(seen[3]).all(|(a, b)| a.abs_diff(b) < 12),
        "minimized source changed colour"
    );
    println!("PASS: sampled last red frame after minimize and fresh bind, released preview returns host blue");
    Ok(())
}
fn main() -> Result<()> {
    // DWM and WGC only use the two HWNDs created by this process. No
    // monitor capture, input simulation, or access to another application.
    unsafe { main_test() }
}

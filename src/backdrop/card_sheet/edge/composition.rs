//! Opt-in compositor probe. Only an owned window entirely off every monitor
//! is rendered and minimized. WGC targets only the separate offscreen sheet.
use super::*;
use windows::Win32::Graphics::{
    DirectComposition::*,
    Dwm::DwmFlush,
    Dxgi::{Common::*, *},
};

const W: i32 = 2560;
const H: i32 = 1440;
const STRIP: i32 = 180;
const OPAQUE: [u8; 4] = [73, 138, 209, 255];
const INK: [u8; 4] = [183, 49, 110, 255];

fn pattern(x: i32, y: i32, mode: &str) -> [u8; 4] {
    if mode == "black" {
        return [0, 0, 0, 255];
    }
    if mode == "blank" {
        return [0; 4];
    }
    if mode == "almost" && x == 30 && y == H - 5 {
        return [190, 59, 41, 254];
    }
    if (190..283).contains(&x) && y >= H - 60 {
        if mode == "hole" {
            return [0; 4];
        }
        if mode == "mixed" {
            return [17, 54, 112, 136];
        }
    }
    if mode == "translucent" {
        return [17, 54, 112, 136];
    }
    if (21..106).contains(&x) || (H - 71..H - 42).contains(&y) {
        INK
    } else {
        OPAQUE
    }
}

#[test]
#[ignore = "only an explicitly opted-in offscreen synthetic DirectComposition client"]
fn offscreen_no_redirect() {
    assert_eq!(
        std::env::var("MACDOCK_TEST_OFFSCREEN_EDGE").as_deref(),
        Ok("1")
    );
    let _apt = crate::fly_wifi::mta();
    unsafe {
        let _ = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let x = GetSystemMetrics(SM_XVIRTUALSCREEN) - 2 * W - 1024;
        let y = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let (dev, ctx) = crate::gfx::new_d3d().unwrap();
        let dxgi: IDXGIDevice = dev.cast().unwrap();
        let f: IDXGIFactory2 = dxgi.GetAdapter().unwrap().GetParent().unwrap();
        let meta = DXGI_SWAP_CHAIN_DESC1 {
            Width: W as u32,
            Height: H as u32,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 2,
            Scaling: DXGI_SCALING_STRETCH,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
            AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
            ..Default::default()
        };
        let mut samples = vec![];
        for mode in [
            "opaque",
            "black",
            "blank",
            "hole",
            "translucent",
            "mixed",
            "almost",
            "protected",
            "opaque",
        ] {
            let h = Sheet(
                CreateWindowExW(
                    WS_EX_TOOLWINDOW
                        | WS_EX_NOACTIVATE
                        | WS_EX_NOREDIRECTIONBITMAP
                        | WS_EX_WINDOWEDGE,
                    w!("STATIC"),
                    w!("Composition probe"),
                    WS_POPUP,
                    x,
                    y,
                    W,
                    H,
                    None,
                    None,
                    None,
                    None,
                )
                .unwrap(),
            );
            assert!(h.outside());
            let hnd = h.0;
            let pid = std::process::id();
            assert_eq!(crate::shell::window_pid(hnd), pid);
            let swap = f.CreateSwapChainForComposition(&dev, &meta, None).unwrap();
            let comp: IDCompositionDevice = DCompositionCreateDevice(&dxgi).unwrap();
            let visual = comp.CreateVisual().unwrap();
            visual.SetContent(&swap).unwrap();
            let target = comp.CreateTargetForHwnd(hnd, true).unwrap();
            target.SetRoot(&visual).unwrap();
            let mut bytes = vec![[0u8; 4]; (W * H) as usize];
            for (n, c) in bytes.iter_mut().enumerate() {
                *c = pattern(n as i32 % W, n as i32 / W, mode);
            }
            let back: ID3D11Texture2D = swap.GetBuffer(0).unwrap();
            ctx.UpdateSubresource(&back, 0, None, bytes.as_ptr().cast(), W as u32 * 4, 0);
            drop(back);
            swap.Present(0, DXGI_PRESENT(0)).ok().unwrap();
            comp.Commit().unwrap();
            comp.WaitForCommitCompletion().unwrap();
            SetWindowPos(
                hnd,
                HWND_BOTTOM,
                0,
                0,
                0,
                0,
                SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_NOMOVE | SWP_NOSIZE,
            )
            .unwrap();
            assert!(h.outside());
            let mut bounds = RECT::default();
            GetWindowRect(hnd, &mut bounds).unwrap();
            assert_eq!(
                bounds,
                RECT {
                    left: x,
                    top: y,
                    right: x + W,
                    bottom: y + H
                }
            );
            for _ in 0..4 {
                DwmFlush().unwrap();
            }
            let _ = ShowWindow(hnd, SW_SHOWMINNOACTIVE);
            for _ in 0..4 {
                DwmFlush().unwrap();
            }
            assert!(IsIconic(hnd).as_bool());
            let band = RECT {
                top: bounds.bottom - STRIP,
                ..bounds
            };
            if mode == "protected" {
                SetWindowDisplayAffinity(hnd, WDA_EXCLUDEFROMCAPTURE).unwrap();
                assert!(Request::start(hnd, pid, bounds, band).is_none());
                eprintln!("protected rejected");
                continue;
            }
            let start = Instant::now();
            let mut pending =
                Request::start(hnd, pid, bounds, band).expect("admit synthetic DComp window");
            let enqueue = start.elapsed();
            let pixels = loop {
                if let Some(p) = pending.take() {
                    break Some(p);
                }
                if !BUSY.load(Ordering::Acquire) || start.elapsed() > EXPIRE {
                    break pending.take();
                }
                std::thread::sleep(Duration::from_millis(2));
            };
            let elapsed = start.elapsed();
            let mut ok = mode != "opaque" && pixels.is_none();
            if let Some(p) = pixels {
                let diff = p
                    .data()
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(&bytes[(W * (H - STRIP)) as usize..])
                    .filter(|(a, b)| a != b)
                    .count();
                let sample = &p.data().as_chunks::<4>().0[((STRIP - 20) * W + 244) as usize];
                eprintln!("case={mode}, launch={enqueue:?}, frame={elapsed:?}, mismatches={diff}, sample={sample:?}");
                ok = mode == "opaque"
                    && diff == 0
                    && p.width() == W as u32
                    && p.height() == STRIP as u32;
            } else {
                eprintln!("case={mode}, launch={enqueue:?}, fallback={elapsed:?}");
            }
            samples.push((mode, ok));
            while BUSY.load(Ordering::Acquire) {
                assert!(start.elapsed() < Duration::from_secs(2));
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        assert!(samples.iter().all(|(_, ok)| *ok), "{samples:?}");
    }
}

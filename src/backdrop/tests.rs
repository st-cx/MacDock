use super::*;
use std::time::{Duration, Instant};
use windows::core::w;
use windows::Win32::Foundation::LRESULT;
use windows::Win32::Graphics::Gdi::{
    BeginPaint, EndPaint, InvalidateRect, PatBlt, UpdateWindow, BLACKNESS, PAINTSTRUCT, WHITENESS,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;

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
        let pm = c.read(src).unwrap();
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
    let _com = crate::fly_wifi::mta();
    let (_dev, mut c) = captures();
    unsafe {
        unsafe extern "system" fn proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
            if msg == WM_PAINT {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(h, &mut ps);
                let op = if GetWindowLongPtrW(h, GWLP_USERDATA) % 2 == 0 {
                    WHITENESS
                } else {
                    BLACKNESS
                };
                let _ = PatBlt(dc, 0, 0, 840, 660, op);
                let _ = EndPaint(h, &ps);
                return LRESULT(0);
            }
            DefWindowProcW(h, msg, wp, lp)
        }
        let class = w!("MacDock.Test.WgcLease");
        let instance = GetModuleHandleW(None).unwrap();
        let wc = WNDCLASSW {
            lpszClassName: class,
            lpfnWndProc: Some(proc),
            hInstance: instance.into(),
            ..Default::default()
        };
        assert_ne!(RegisterClassW(&wc), 0);
        let h = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            class,
            w!("Lease"),
            WS_POPUP,
            30,
            30,
            800,
            600,
            HWND::default(),
            HMENU::default(),
            instance,
            None,
        )
        .unwrap();
        let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
        let mut bounds = RECT::default();
        GetWindowRect(h, &mut bounds).unwrap();
        let id = h.0 as isize;
        c.fixture = Some(id);
        let roi = RECT {
            left: 100,
            top: 340,
            right: 680,
            bottom: 420,
        };
        let mut count = 0;
        let mut first = None;
        let mut latest = None;
        for i in 0..48 {
            SetWindowLongPtrW(h, GWLP_USERDATA, i);
            let _ = InvalidateRect(h, None, false);
            let _ = UpdateWindow(h);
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
                    if first.is_none() {
                        first = Some(value);
                    }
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
        UnregisterClassW(class, wc.hInstance).unwrap();
        println!(
            "private desktop, frame arrivals={count}, pixels={}, close={:?}",
            first.is_some(),
            start.elapsed()
        );
        assert_eq!(c.closer.state.retiring.count.load(Ordering::SeqCst), 0);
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

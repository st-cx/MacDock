//! End-to-end tray message test. Never register Shell_TrayWnd or broadcast
//! TaskbarCreated. Both message-only windows are on a private desktop.
use super::*;
use crate::flyout::{control_preview, Cmd, Content, WM_FLY_DATA};

const CALLBACK: u32 = WM_APP + 191;
thread_local! {
    static EVENTS: RefCell<Vec<(usize, u32)>> = const { RefCell::new(Vec::new()) };
}

unsafe extern "system" fn receive(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == CALLBACK || msg == CALLBACK + 1 {
        EVENTS.with_borrow_mut(|events| events.push((wp.0, lp.0 as u32)));
        return LRESULT(1);
    }
    DefWindowProcW(h, msg, wp, lp)
}

fn make(name: windows::core::PCWSTR, proc: WNDPROC) -> HWND {
    unsafe {
        let instance = GetModuleHandleW(None).unwrap();
        let class = WNDCLASSW {
            lpfnWndProc: proc,
            hInstance: instance.into(),
            lpszClassName: name,
            ..Default::default()
        };
        RegisterClassW(&class);
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            name,
            None,
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            None,
            instance,
            None,
        )
        .unwrap()
    }
}

fn one_batch(wait_ms: u64) {
    let start = Instant::now();
    let mut n = 0;
    while start.elapsed() < Duration::from_millis(wait_ms) || n == 0 {
        unsafe {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, HWND::default(), 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_FLY_DATA {
                    n += 1;
                } else {
                    DispatchMessageW(&msg);
                }
            }
        }
        assert!(start.elapsed() < Duration::from_secs(3), "no tray refresh");
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(n, 1, "expected one paint request for a burst");
}

#[test]
#[ignore = "requires a private Win32 desktop"]
fn tray_batch_on_private_desktop() {
    let _desktop = crate::desktop_tests::Desktop::isolated();
    let host = make(w!("MacDockTestNotifyHost"), Some(wndproc));
    let target = make(w!("MacDockTestNotifyTarget"), Some(receive));
    HOST.with_borrow_mut(|slot| {
        *slot = Some(Host {
            hwnd: host,
            icons: vec![],
            notify: target.0 as isize,
            pending: false,
            delivered: false,
        })
    });
    let mask = [0u8; 128];
    let pixels = [0u8, 255, 0, 255].repeat(32 * 32);
    let icon = unsafe { CreateIcon(None, 32, 32, 1, 32, mask.as_ptr(), pixels.as_ptr()).unwrap() };
    let send = |id: u8, callback: u32| {
        let mut b = [0u8; 296];
        b[12..16].copy_from_slice(&(target.0 as usize as u32).to_le_bytes());
        b[16] = id;
        b[20] = 3;
        b[24..28].copy_from_slice(&callback.to_le_bytes());
        b[28..32].copy_from_slice(&(icon.0 as usize as u32).to_le_bytes());
        let data = COPYDATASTRUCT {
            dwData: 1,
            cbData: b.len() as u32,
            lpData: b.as_mut_ptr().cast(),
        };
        assert_eq!(
            unsafe {
                SendMessageW(
                    host,
                    WM_COPYDATA,
                    WPARAM(0),
                    LPARAM(&data as *const _ as isize),
                )
            }
            .0,
            1
        );
        if id == 28 || id == 32 {
            with_icons(|icons| icons.unwrap()[id as usize].menu_pid = std::process::id());
        }
    };
    let previous = crate::flyout::motion();
    crate::flyout::set_motion(true);
    let mut panel = crate::fly_tray::TrayFly::new();
    for i in 0..31 {
        send(i, CALLBACK);
    }
    one_batch(125);
    panel.data();
    let (_, initial) = control_preview(&mut panel, 1.25);
    assert_eq!(initial.iter().filter(|s| s.id >= 100).count(), 31);
    panel.press(128, 0.5);
    for _ in 0..3 {
        send(31, CALLBACK);
        send(32, CALLBACK);
    }
    one_batch(50);
    panel.data();
    let (first, spots) = control_preview(&mut panel, 1.25);
    assert_eq!(spots.iter().filter(|s| s.id >= 100).count(), 32);
    for s in initial.iter().filter(|s| s.id >= 100) {
        let after = spots.iter().find(|v| v.id == s.id).unwrap();
        assert_eq!((s.x, s.y), (after.x, after.y));
    }
    // The late icon is already visible at its own centre during the first
    // alpha layer. Painting in layer-local coordinates would leave it blank.
    let spot = spots.iter().find(|s| s.id == 131).unwrap();
    let green = |pm: &Pixmap| {
        let px = |v: f32| ((crate::flyout::MARGIN + 14. + v) * 1.25) as u32;
        let p = pm
            .pixel(px(spot.x + spot.w * 0.5), px(spot.y + spot.h * 0.5))
            .unwrap();
        i32::from(p.green()) - i32::from(p.red())
    };
    assert!(green(&first) > 28, "late icon missing: {}", green(&first));
    assert!(matches!(panel.click(128, 0.5), Cmd::None));
    panel.press(131, 0.5);
    send(31, CALLBACK + 1);
    assert!(matches!(panel.click(131, 0.5), Cmd::None));
    one_batch(175);
    let (last, _) = control_preview(&mut panel, 1.25);
    assert!(green(&last) > 230 && green(&last) > green(&first));
    assert!(!panel.animating());
    panel.press(128, 0.5);
    assert!(matches!(panel.click(128, 0.5), Cmd::Close));
    EVENTS.with_borrow(|events| {
        assert_eq!(
            events.as_slice(),
            [
                (28, WM_LBUTTONDOWN),
                (31, WM_LBUTTONDOWN),
                (32, WM_LBUTTONDOWN),
                (32, WM_LBUTTONUP)
            ]
        )
    });
    HOST.with_borrow_mut(Option::take);
    crate::flyout::set_motion(previous);
    unsafe {
        DestroyWindow(host).unwrap();
        DestroyWindow(target).unwrap();
        DestroyIcon(icon).unwrap();
    }
    println!(
        "31 initial registrations, 2 late IDs, 32 cells, 3 batches, stable pixels and callbacks"
    );
}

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
        notify(host, target, icon, id, callback);
        if id == 28 || id == 32 {
            with_icons(|icons| icons.unwrap()[id as usize].menu_pid = std::process::id());
        }
    };
    let previous = crate::flyout::motion();
    crate::flyout::set_motion(true);
    let mut panel = crate::fly_tray::TrayFly::new(&[]);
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
            [(32, WM_LBUTTONDOWN), (32, WM_LBUTTONUP)]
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

fn notify(host: HWND, target: HWND, icon: HICON, id: u8, callback: u32) {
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
}

// All windows are on a private desktop. Preinstall the in-process message
// host before Flyout::open; neither process broadcasts TaskbarCreated.
#[test]
#[ignore = "two isolated test processes and Win32 message receivers"]
fn tray_restart_on_private_desktop() {
    use crate::flyout::{FlyEv, Flyout};
    use std::{fs, path::PathBuf, process::Command};
    const PREVIOUS: &str = "MACDOCK_TEST_TRAY_PARENT";
    let _desktop = crate::desktop_tests::Desktop::isolated();
    let parent = std::env::var(PREVIOUS)
        .ok()
        .map(|s| s.parse::<u32>().unwrap());
    let current = PathBuf::from(crate::config::path());
    assert!(current.starts_with(std::env::temp_dir()));
    if let Some(pid) = parent {
        assert_ne!(pid, std::process::id());
        let saved = std::env::temp_dir()
            .join(format!("macdock-test-{pid}"))
            .join("config.json");
        fs::create_dir_all(current.parent().unwrap()).unwrap();
        fs::copy(saved, &current).unwrap();
    }
    let mut cfg = crate::config::Config::load();
    if parent.is_none() {
        cfg.tray_order.clear();
        cfg.dock_order = vec![330, 17];
        cfg.save();
    } else {
        assert_eq!(cfg.tray_order.len(), 33);
        assert_eq!(cfg.dock_order, [330, 17]);
    }
    let host = make(w!("MacDockTestReorderHost"), Some(wndproc));
    let target = make(w!("MacDockTestReorderReceiver"), Some(receive));
    HOST.with_borrow_mut(|slot| {
        *slot = Some(Host {
            hwnd: host,
            icons: vec![],
            notify: target.0 as isize,
            pending: false,
            delivered: false,
        })
    });
    let icon = unsafe {
        CreateIcon(
            None,
            32,
            32,
            1,
            32,
            [0u8; 128].as_ptr(),
            [0u8, 200, 150, 255].repeat(32 * 32).as_ptr(),
        )
        .unwrap()
    };
    let previous = crate::flyout::motion();
    crate::flyout::set_motion(false);
    let mut panel = Flyout::open(
        crate::menubar::Extra::Tray,
        Box::new(crate::fly_tray::TrayFly::new(&cfg.tray_order)),
        610,
        32,
        if parent.is_none() { 1.25 } else { 1.5 },
    );
    // 33 icons in the original process, fresh HWND and reverse registration
    // in the next one. Delay the moved icon until the first layout is ready.
    let send = |i: u8| notify(host, target, icon, i, CALLBACK);
    let cold = parent.is_some();
    if cold {
        for i in (0..32).rev() {
            send(i);
        }
    } else {
        for i in 0..33 {
            send(i);
        }
    }
    assert!(panel.handle(FlyEv::Data).is_none());
    let center = |p: &Flyout, id: u32| p.test_spot_center(id).unwrap();
    let press = |p: &mut Flyout, id| {
        let (x, y) = center(p, id);
        assert!(p.handle(FlyEv::Down(x, y)).is_none());
    };
    let release = |p: &mut Flyout, id| {
        let (x, y) = center(p, id);
        p.handle(FlyEv::Up(x, y))
    };
    if !cold {
        for stop in [
            FlyEv::Key(27),
            FlyEv::CancelPress,
            FlyEv::RightUp(0, 0),
            FlyEv::Up(-5, -5),
        ] {
            press(&mut panel, 132);
            let (x, y) = center(&panel, 101);
            assert!(panel.handle(FlyEv::Move(x, y)).is_none());
            assert!(panel.handle(stop).is_none());
            assert!(release(&mut panel, 101).is_none());
        }
        press(&mut panel, 132);
        let (x, y) = center(&panel, 101);
        assert!(panel.handle(FlyEv::Move(x, y)).is_none());
        assert!(release(&mut panel, 132).is_none()); // back to origin
        press(&mut panel, 132);
        let Some(Cmd::TrayOrder(order)) = release(&mut panel, 101) else {
            panic!("no drag command")
        };
        assert!(EVENTS.with_borrow(|v| v
            .iter()
            .all(|&(_, msg)| msg != WM_LBUTTONDOWN && msg != WM_LBUTTONUP)));
        cfg.tray_order = order;
        cfg.save();
        assert_eq!(crate::config::Config::load().tray_order, cfg.tray_order);
        assert!(panel.handle(FlyEv::CancelPress).is_none());
    } else {
        assert!(panel.test_spot_center(101).is_none());
        let stable = center(&panel, 102);
        send(32);
        panel.handle(FlyEv::Data);
        assert_eq!(stable, center(&panel, 102));
    }
    // Verify real receiver callbacks, not just the model or cached order.
    for (slot, uid) in [(1, 32), (0, 0), (2, 1), (32, 31)] {
        EVENTS.with_borrow_mut(Vec::clear);
        press(&mut panel, 100 + slot);
        assert!(EVENTS.with_borrow(|v| v.is_empty()));
        assert!(matches!(release(&mut panel, 100 + slot), Some(Cmd::Close)));
        EVENTS.with_borrow(|v| {
            assert_eq!(v.as_slice(), [(uid, WM_LBUTTONDOWN), (uid, WM_LBUTTONUP)])
        });
    }
    HOST.with_borrow_mut(Option::take);
    panel.close();
    crate::flyout::set_motion(previous);
    unsafe {
        DestroyWindow(host).unwrap();
        DestroyWindow(target).unwrap();
        DestroyIcon(icon).unwrap();
    }
    if !cold {
        let run = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "tray::desktop::tray_restart_on_private_desktop",
                "--ignored",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(PREVIOUS, std::process::id().to_string())
            .output()
            .unwrap();
        assert!(
            run.status.success() && String::from_utf8_lossy(&run.stdout).contains("1 passed"),
            "{run:?}"
        );
        println!("33 icons, 125% → 150% DPI, 2 processes, reverse registration, delayed #33, 5 cancellation paths, 8 verified clicks");
    }
}

/// Synthetic wallpaper and the same fixed sample of Windows icons as the Dock
/// demo. Never inspect Explorer's tray or the user's pinned applications.
#[test]
#[ignore = "render the real tray flyout on a private desktop"]
fn tray_drag_preview() {
    use crate::flyout::{pointer_preview, ItemPointer};
    use windows::Win32::System::Com::*;
    let _desktop = crate::desktop_tests::Desktop::isolated();
    let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() };
    crate::gfx::load_fonts();
    crate::i18n::set("zh-CN");
    let target = make(w!("DemoReceiver"), Some(receive));
    let items = crate::apps::tests::demo_items(true);
    let indices = [0, 1, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 2, 14];
    let icons = indices
        .iter()
        .map(|&index| {
            let (name, spec) = &items[index];
            let image = crate::shell::icon(spec, 64).or_else(|| crate::gfx::monogram(name, 64));
            assert!(image.is_some());
            Icon {
                hwnd: target.0 as usize as u32,
                uid: index as u32,
                guid: None,
                callback: CALLBACK,
                version: 0,
                tip: String::new(),
                name: name.clone(),
                menu_pid: 0,
                preference: [index as u64 + 1, 0, 1],
                hidden: false,
                deleted: false,
                withdrawn_at: None,
                image,
                place: RECT::default(),
            }
        })
        .collect();
    HOST.with_borrow_mut(|slot| {
        *slot = Some(Host {
            hwnd: HWND::default(),
            icons,
            notify: 0,
            pending: false,
            delivered: false,
        })
    });
    let save = |name: &str, frame: &Pixmap| {
        if let Some(dir) = std::env::var_os("MACDOCK_TRAY_PREVIEW") {
            let file = std::path::PathBuf::from(dir).join(format!("tray-{name}.png"));
            assert!(!file.exists());
            assert!(crate::gfx::save_png(
                file.to_str().unwrap(),
                frame.width(),
                frame.height(),
                frame.data()
            ));
        }
    };
    let previous = crate::flyout::motion();
    crate::flyout::set_motion(true);
    let mut p = crate::fly_tray::TrayFly::new(&[]);
    p.data();
    let (_, spots) = control_preview(&mut p, 2.);
    std::thread::sleep(Duration::from_millis(160));
    let center = |id| {
        let s = spots.iter().find(|s| s.id == id).unwrap();
        (s.x + s.w / 2., s.y + s.h / 2.)
    };
    let from = center(113);
    let to = center(101);
    let (before, _) = pointer_preview(&mut p, 2., Some(from), None);
    save("before", &before);
    p.press(113, 0.5);
    p.item_pointer(ItemPointer::Down(113, from));
    let at = (to.0 + 13., to.1 + 10.);
    p.item_pointer(ItemPointer::Move(at));
    assert!(p.animating());
    std::thread::sleep(Duration::from_millis(140));
    let (during, _) = pointer_preview(&mut p, 2., Some(at), Some(113));
    save("drag", &during);
    let Some(Cmd::TrayOrder(saved)) = p.item_pointer(ItemPointer::Up(to, Some(101))) else {
        panic!("no order")
    };
    assert_eq!(saved[1], [3, 0, 1]);
    assert!(!p.animating());
    let (after, _) = pointer_preview(&mut p, 2., Some(to), None);
    assert_eq!(before.width(), after.width());
    assert_ne!(before.data(), during.data());
    assert_ne!(before.data(), after.data());
    save("after", &after);
    assert!(EVENTS.with_borrow(|events| events.is_empty()));
    HOST.with_borrow_mut(Option::take);
    crate::flyout::set_motion(previous);
    unsafe {
        DestroyWindow(target).unwrap();
        if com {
            CoUninitialize();
        }
    }
}

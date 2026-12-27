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
    // Emulate a nested loop handling WM_TIMER inside WM_COPYDATA. The
    // batch must still reach the flyout once the host borrow is released.
    with_icons(|_| unsafe {
        SendMessageW(host, WM_TIMER, WPARAM(TIMER_BATCH), LPARAM(0));
    });
    one_batch(125);
    let cached = with_icons(|v| v.unwrap()[0].image.clone().unwrap());
    for _ in 0..24 {
        send_notify(host, target, icon, 0, CALLBACK, 1);
    }
    HOST.with_borrow(|v| {
        let h = v.as_ref().unwrap();
        assert!(!h.pending, "unchanged image scheduled unnecessary repaint");
        assert!(Rc::ptr_eq(&cached, h.icons[0].image.as_ref().unwrap()));
    });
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
    send_notify(host, target, icon, id, callback, 0);
}

fn send_notify(host: HWND, target: HWND, icon: HICON, id: u8, callback: u32, message: u8) {
    let mut b = [0u8; 296];
    b[4] = message;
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
        cfg.inline_tray = true;
        cfg.tray_favorites = true;
        cfg.tray_pins = with_icons(|v| {
            let icons = v.unwrap();
            [3, 32, 0, 2].map(|i| icons[i].preference).to_vec()
        });
        cfg.save();
        assert_eq!(crate::config::Config::load().tray_pins, cfg.tray_pins);
        assert_eq!(crate::config::Config::load().tray_order, cfg.tray_order);
        assert!(panel.handle(FlyEv::CancelPress).is_none());
    } else {
        assert!(panel.test_spot_center(101).is_none());
        let stable = center(&panel, 102);
        assert_eq!(cfg.tray_pins.len(), 4);
        inline(true);
        pins::configure(&cfg);
        let ids = || {
            pins::slots(&shortcuts())
                .unwrap()
                .iter()
                .map(|slot| slot.as_ref().and_then(|s| s.icon.map(|ic| ic.uid)))
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(), [Some(3), None, Some(0), Some(2)]);
        send(32);
        assert_eq!(ids(), [Some(3), Some(32), Some(0), Some(2)]);
        let slots = pins::slots(&shortcuts()).unwrap();
        EVENTS.with_borrow_mut(Vec::clear);
        for app in slots.iter().flatten() {
            app.invoke(false);
        }
        EVENTS.with_borrow(|events| {
            assert_eq!(
                events.to_vec(),
                [3usize, 32, 0, 2]
                    .into_iter()
                    .flat_map(|i| [(i, WM_LBUTTONDOWN), (i, WM_LBUTTONUP)])
                    .collect::<Vec<_>>()
            )
        });
        assert_eq!(cfg.tray_order.len(), 33);
        inline(false);
        cfg.inline_tray = false;
        pins::configure(&cfg);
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
        println!("33 icons, 125% → 150% DPI, 2 processes, reverse registration, delayed #33, 5 cancellation paths, 8 grid and 4 independently pinned clicks");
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
                owner_pid: std::process::id(),
                generation: next_generation(),
                pin_allowed: true,
                preference: [index as u64 + 1, 0, 1],
                hidden: false,
                deleted: false,
                withdrawn_at: None,
                image: image.map(Rc::new),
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
    crate::flyout::set_motion(false);
    let mut cfg = crate::config::Config::default();
    cfg.tray_favorites = true;
    cfg.inline_tray = true;
    cfg.tray_pins = with_icons(|v| v.unwrap().iter().take(4).map(|ic| ic.preference).collect());
    let mut edit = crate::fly_tray::TrayFly::new(&[]).pin_controls(&cfg);
    edit.data();
    edit.click(92, 0.);
    let (frame, hits) = control_preview(&mut edit, 2.);
    assert_eq!(hits.iter().filter(|s| (80..88).contains(&s.id)).count(), 8);
    save("pins", &frame);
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

#[test]
#[ignore = "private desktop with synthetic tray receivers only"]
fn tray_favorites_on_private_desktop() {
    use crate::flyout::ItemPointer;
    let _desktop = crate::desktop_tests::Desktop::isolated();
    let host = make(w!("MacDockTestPinHost"), Some(wndproc));
    let target = make(w!("MacDockTestPinReceiver"), Some(receive));
    HOST.with_borrow_mut(|cell| {
        *cell = Some(Host {
            hwnd: host,
            icons: Vec::new(),
            notify: 0, // start in the short, paint-free startup collection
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
            [0u8, 180, 210, 255].repeat(32 * 32).as_ptr(),
        )
        .unwrap()
    };
    for i in 0..6 {
        notify(host, target, icon, i, CALLBACK);
    }
    HOST.with_borrow(|h| assert!(!h.as_ref().unwrap().pending));
    // Take over the already installed message-only host. No Explorer
    // registration or TaskbarCreated broadcast is needed for this path.
    WARM_SLOTS.replace(vec![(765, [765, 0, 1])]);
    let mut startup = grid::Grid::new(&[]);
    assert!(running() && start(target.0 as isize, &mut startup));
    with_icons(|icons| {
        let v = icons.unwrap();
        startup.update(v, &presented(v, Instant::now()), 80);
    });
    assert_eq!((startup.len(), startup.index(6)), (7, None));
    assert!(WARM_SLOTS.take().is_empty());
    HOST.with_borrow(|h| assert_eq!(h.as_ref().unwrap().notify, target.0 as isize));
    unsafe {
        SendMessageW(host, WM_TIMER, WPARAM(TIMER_FAVORITES), LPARAM(0));
    }
    assert!(running());
    let mut cfg = crate::config::Config::default();
    cfg.tray_favorites = true;
    cfg.inline_tray = true;
    inline(true);
    let keys = with_icons(|v| {
        v.unwrap()
            .iter()
            .map(|ic| ic.preference)
            .collect::<Vec<_>>()
    });
    let mut panel = crate::fly_tray::TrayFly::new(&[]).pin_controls(&cfg);
    panel.data();
    control_preview(&mut panel, 1.25);
    // A new icon under the same pointer must not get a stray NIN_POPUPCLOSE.
    with_icons(|v| v.unwrap()[5].version = 4);
    control_preview(&mut panel, 1.25);
    panel.hover(Some(105));
    let events = EVENTS.take();
    assert_eq!(
        events.iter().map(|e| e.1 & 0xFFFF).collect::<Vec<_>>(),
        [WM_MOUSEMOVE, 0x406]
    );
    notify(host, target, icon, 5, CALLBACK);
    with_icons(|v| v.unwrap()[5].version = 4);
    control_preview(&mut panel, 1.25);
    panel.hover(None);
    assert!(EVENTS.with_borrow(Vec::is_empty));
    // Press/re-register/release has identical PID, HWND, UID and callback.
    panel.press(101, 0.5);
    notify(host, target, icon, 1, CALLBACK);
    assert!(matches!(panel.click(101, 0.5), Cmd::None));
    control_preview(&mut panel, 1.25);
    // Renew the destination while dragging. It cannot replace the target
    // from the beginning of the drag, even after a repaint.
    panel.press(100, 0.5);
    panel.item_pointer(ItemPointer::Down(100, (20., 40.)));
    notify(host, target, icon, 2, CALLBACK);
    control_preview(&mut panel, 1.25);
    assert!(matches!(
        panel.item_pointer(ItemPointer::Up((100., 40.), Some(102))),
        Some(Cmd::None)
    ));
    assert!(matches!(panel.click(92, 0.), Cmd::None));
    for (count, id) in [104, 101, 103, 100].into_iter().enumerate() {
        panel.press(id, 0.5);
        let Cmd::TrayPins(v) = panel.click(id, 0.5) else {
            panic!("pin {id}");
        };
        assert_eq!(v.len(), count + 1);
        cfg.tray_pins = v;
        pins::configure(&cfg);
    }
    assert_eq!(cfg.tray_pins, [keys[4], keys[1], keys[3], keys[0]]);
    panel.press(102, 0.5);
    assert!(matches!(panel.click(102, 0.5), Cmd::None));
    let (_, spots) = control_preview(&mut panel, 1.5);
    let center = |id| {
        let hit = spots.iter().find(|s| s.id == id).unwrap();
        (hit.x + hit.w / 2., hit.y + hit.h / 2.)
    };
    panel.item_pointer(ItemPointer::Down(80, center(80)));
    panel.item_pointer(ItemPointer::Move(center(82)));
    let Some(Cmd::TrayPins(order)) = panel.item_pointer(ItemPointer::Up(center(82), Some(82)))
    else {
        panic!("pin drag")
    };
    assert_eq!(order, [keys[1], keys[3], keys[4], keys[0]]);
    cfg.tray_pins = order;
    pins::configure(&cfg);
    assert!(EVENTS.with_borrow(Vec::is_empty));
    let slots = || pins::slots(&shortcuts()).unwrap();
    let old = slots()[0].clone().unwrap();
    old.invoke(false);
    assert_eq!(EVENTS.take(), [(1, WM_LBUTTONDOWN), (1, WM_LBUTTONUP)]);
    notify(host, target, icon, 1, CALLBACK);
    old.invoke(false);
    assert!(EVENTS.with_borrow(Vec::is_empty));
    let current = slots()[0].clone().unwrap();
    assert!(Rc::ptr_eq(&current.image, &old.image));
    assert!(!old.same_target(&current));
    // A hot setting change immediately invalidates even an in-flight click.
    inline(false);
    assert!(shortcuts().is_empty());
    cfg.inline_tray = false;
    assert!(pins::configure(&cfg));
    assert!(pins::slots(&shortcuts()).is_none());
    current.invoke(false);
    assert!(EVENTS.with_borrow(Vec::is_empty));
    inline(true);
    cfg.inline_tray = true;
    assert!(pins::configure(&cfg));
    assert!(!pins::configure(&cfg));
    assert!(slots()[0].as_ref().unwrap().same_target(&current));
    with_icons(|v| v.unwrap()[5].preference = keys[1]);
    assert!(slots()[0].is_none());
    current.invoke(false);
    with_icons(|v| v.unwrap()[5].preference = keys[5]);
    with_icons(|v| v.unwrap()[1].owner_pid = std::process::id() + 1);
    assert!(slots()[0].is_none());
    current.invoke(false);
    assert!(EVENTS.with_borrow(Vec::is_empty));
    // Remove just the absent pin without an application callback.
    panel.item_pointer(ItemPointer::Down(84, center(84)));
    let Some(Cmd::TrayPins(order)) = panel.item_pointer(ItemPointer::Up(center(84), Some(84)))
    else {
        panic!("unpin")
    };
    assert_eq!(order, [keys[3], keys[4], keys[0]]);
    assert!(EVENTS.with_borrow(Vec::is_empty));
    HOST.with_borrow_mut(Option::take);
    inline(false);
    cfg.inline_tray = false;
    pins::configure(&cfg);
    unsafe {
        DestroyWindow(host).unwrap();
        DestroyWindow(target).unwrap();
        DestroyIcon(icon).unwrap();
    }
}

#[test]
#[ignore="private desktop with synthetic tray messages, no Explorer registration"]
fn tray_search_keeps_order_and_targets_only_a_valid_result(){
    use crate::flyout::ItemPointer;
    let _desktop=crate::desktop_tests::Desktop::isolated();
    crate::gfx::load_fonts();
    crate::i18n::set("zh-CN");
    let target=make(w!("TestSearchReceiver"),Some(receive));
    let names=["输入法","天气","文件助手","日历","同步助手","蓝牙","应用中心","录音","下载管理","计算器","壁纸引擎"];
    let icons=names.into_iter().enumerate().map(|(i,name)|Icon{
        hwnd:target.0 as usize as u32,uid:i as u32,guid:None,callback:CALLBACK,version:0,
        tip:if i==2{"正在同步".into()}else{String::new()},name:name.into(),menu_pid:0,owner_pid:std::process::id(),
        generation:next_generation(),pin_allowed:true,preference:[i as u64+1,0,1],hidden:false,
        deleted:false,withdrawn_at:None,image:Some(Rc::new(crate::gfx::monogram(name,48).unwrap())),place:RECT::default(),
    }).collect();
    HOST.with_borrow_mut(|s|*s=Some(Host{hwnd:HWND::default(),icons,notify:0,pending:false,delivered:false}));
    let mut panel=crate::fly_tray::TrayFly::new(&[]);
    panel.data();
    let slots=|p:&mut crate::fly_tray::TrayFly|control_preview(p,1.25).1.into_iter().map(|s|s.id).filter(|&id|id>=100).collect::<Vec<_>>();
    let before=slots(&mut panel);
    assert_eq!(before.len(),names.len());
    assert!(matches!(panel.click(94,0.5),Cmd::None) && panel.tray_search());
    assert_eq!(slots(&mut panel).len(),6);
    panel.wheel(-60);
    let start=slots(&mut panel);
    panel.wheel(-60);
    assert_ne!(slots(&mut panel),start);
    for term in ["文件","wenjianzhushou","wjzs","zz tb"]{
        for c in term.chars(){panel.char(c);}
        let filtered=slots(&mut panel);
        assert_eq!(filtered.len(),1,"{term}");
        let id=filtered[0];
        assert_eq!(id,102);
        panel.press(id,0.5);
        panel.item_pointer(ItemPointer::Down(id,(20.,70.)));
        panel.item_pointer(ItemPointer::Move((75.,100.)));
        assert!(matches!(panel.item_pointer(ItemPointer::Up((21.,70.),Some(id))),Some(Cmd::None)));
        assert!(EVENTS.with_borrow(Vec::is_empty));
        if term=="wjzs"{
            for s in [1.,1.5,1.75,2.]{
                let (frame,spots)=control_preview(&mut panel,s);
                assert_eq!(spots.iter().filter(|s|s.id>=100).count(),1);
                if s==2. {
                    if let Some(dir)=std::env::var_os("MACDOCK_TRAY_PREVIEW"){
                        let path=std::path::PathBuf::from(dir).join("tray-search.png");
                        assert!(crate::gfx::save_png(&path.to_string_lossy(),frame.width(),frame.height(),frame.data()));
                    }
                }
            }
        }
        panel.escape();assert!(panel.tray_search());
    }
    panel.char('文');
    let id=slots(&mut panel)[0];
    panel.press(id,0.5);panel.right_press(Some(id));
    with_icons(|icons|icons.unwrap()[2].generation=next_generation());
    assert!(matches!(panel.key(13),Cmd::None));
    assert!(matches!(panel.right_click(id),Cmd::None));
    assert!(matches!(panel.click(id,0.5),Cmd::None));
    assert!(EVENTS.with_borrow(Vec::is_empty));
    slots(&mut panel);
    assert!(matches!(panel.key(13),Cmd::None));
    panel.key(0x28);
    assert!(matches!(panel.key(13),Cmd::Close));
    assert_eq!(EVENTS.take(),[(2,WM_LBUTTONDOWN),(2,WM_LBUTTONUP)]);
    panel.escape();panel.escape();
    assert!(!panel.tray_search());assert_eq!(before,slots(&mut panel));
    panel.click(94,0.5);
    assert_eq!(slots(&mut panel).len(),6);
    HOST.with_borrow_mut(|s|*s=None);
    unsafe{DestroyWindow(target).unwrap();}
}

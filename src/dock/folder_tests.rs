//! Folder pins are Dock actions. Tests use synthetic items on a private desktop.
use super::*;

use crate::apps::folders;
use crate::flyout::{Cmd, FlyEv, Flyout};
use windows::Win32::Foundation::RECT;
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};

fn layout(hwnd: HWND, mut cfg: Config, edge: &str, dpi: f64, area: RECT) -> Dock {
    cfg.dock_position = edge.into();
    cfg.auto_hide = true;
    cfg.hide_taskbar = false;
    cfg.live_glass = false;
    cfg.badges = false;
    cfg.snow = false;
    cfg.precipitation = "off".into();
    cfg.window_fan = false;
    cfg.secondary_docks = false;
    cfg.dock_batteries = false;
    let mut d = Dock::new(
        hwnd,
        cfg,
        Display {
            id: Default::default(),
            rect: area,
            scale: dpi,
            primary: false,
        },
    );
    d.profile = Profile::default();
    d.look_pending = true;
    d.frost = Pixmap::new(128, 72);
    let link = folders::spec("工具");
    let folder = d.pinned_item(&link);
    assert_eq!(folder.name, "工具");
    assert!(folder.icon.is_some() && folder.exe.is_none() && folder.aumid.is_none());
    let mut run = Item::new("run:member".to_owned(), "member".to_owned(), None, 1.);
    run.launch = Some("member.exe".to_owned());
    d.items = vec![
        Item::new("pin:a.exe".to_owned(), "A".to_owned(), None, 1.),
        run,
        folder,
    ];
    d.fit_icons();
    d.fit_window();
    render_regression::POINTER.set(Some((-500., -500.)));
    d.wake();
    d.last_t -= 1. / 60.;
    d.frame();
    d
}

#[test]
#[ignore = "private desktop only, with test-owned Dock, panel and preferences"]
fn folder_drag_and_rename() {
    crate::desktop_tests::resource_test("dock::folder_tests::folder_drag_and_rename", || {
        let _desktop = crate::desktop_tests::Desktop::isolated();
        let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() };
        crate::gfx::load_fonts();
        crate::flyout::set_motion(false);
        let hwnd = super::create_window();
        let area = RECT {
            left: -1920,
            top: -84,
            right: 0,
            bottom: 1116,
        };
        let dir = std::path::PathBuf::from(crate::config::dir());
        let write = |name: &str, v: serde_json::Value| {
            crate::config::write_file(&dir.join(name), &serde_json::to_vec(&v).unwrap()).unwrap()
        };
        write(
            "config.json",
            serde_json::json!({"AppsInDock":true,"Pinned":["a.exe"],"Unrelated":"keep"}),
        );
        write(
            "app-categories.json",
            serde_json::json!({"other.exe":"folder:工具","member.exe":"folder:工具","offline.exe":"folder:工具"}),
        );
        let ranks = serde_json::json!({"member.exe":0,"offline.exe":1,"other.exe":2});
        write("app-order.json", ranks.clone());
        let mut cfg = Config::load();
        let open = |folder| {
            let (a, id) = folders::test_panel(&["other.exe", "member.exe"], area, 1.5, folder);
            (
                Flyout::open(crate::menubar::Extra::Launchpad, Box::new(a), 0, 120, 1.5),
                id,
            )
        };
        let (mut f, id) = open(None);
        let (x, y) = f.test_spot_center(id).unwrap();
        let Some(Cmd::Manage(link, _)) = f.handle(FlyEv::RightUp(x, y)) else {
            panic!("folder menu")
        };
        assert_eq!(link, folders::spec("工具"));
        assert!(order::pin(&mut cfg, &[], &link));
        assert!(!order::pin(&mut cfg, &[], &link));
        let rank = |s: &str| order::id(&crate::icon_adjustments::key(s));
        cfg.dock_order = vec![
            rank("a.exe"),
            order::id("run:member"),
            rank(&link),
            order::id("run:offline"),
        ];
        cfg.icon_overrides.insert(
            crate::icon_adjustments::key(&link),
            serde_json::json!({"Size":85}),
        );
        let mut d = layout(hwnd, cfg, "bottom", 1.5, area);
        assert!(matches!(d.click(2),Some(Act::OpenAppFolder(s)) if s=="工具"));
        f.rename_folder(&link);
        f.handle(FlyEv::Composition(Some("新工具".into())));
        let Some(Cmd::RenameFolder(old, new)) = f.handle(FlyEv::Char('\r')) else {
            panic!("rename")
        };
        assert_eq!((&old, &new), (&link, &folders::spec("新工具")));
        assert!(order::rename_folder(&mut d.cfg, &old, &new));
        assert_eq!(d.cfg.dock_order[2], rank(&new));
        assert_eq!(
            d.cfg.icon_overrides[&crate::icon_adjustments::key(&new)]["Size"],
            85
        );
        let (x, y) = f.test_spot_center(id).unwrap();
        assert!(matches!(f.handle(FlyEv::RightUp(x,y)),Some(Cmd::Manage(ref s,_)) if s==&new));
        f.close();
        d.items[2] = d.pinned_item(&new);
        let Some(Act::OpenAppFolder(name)) = d.click(2) else {
            panic!("folder action")
        };
        let (mut f, id) = open(Some(name));
        let (x, y) = f.test_spot_center(id).unwrap();
        assert!(f.test_spot_center(id + 1).is_some());
        let mut panel = RECT::default();
        unsafe { GetWindowRect(f.hwnd, &mut panel).unwrap() };
        let tx = (area.left + area.right) / 2;
        let ty = area.bottom - 1;
        let (dx, dy) = (tx - panel.left, ty - panel.top);
        assert!(d.accepts_pin(tx, ty));
        for cancel in [FlyEv::CancelPress, FlyEv::Key(0x1b)] {
            f.handle(FlyEv::Down(x, y));
            f.handle(cancel);
            assert!(f.handle(FlyEv::Up(dx, dy)).is_none());
        }
        f.handle(FlyEv::Down(x, y));
        assert!(matches!(f.handle(FlyEv::Move(dx,dy)),Some(Cmd::PreviewPin(a,b)) if (a,b)==(tx,ty)));
        let Some(Cmd::PinAt(spec, px, py)) = f.handle(FlyEv::Up(dx, dy)) else {
            panic!("drag")
        };
        assert!(d.accepts_pin(px, py));
        assert_eq!(spec, "member.exe");
        assert!(order::pin(&mut d.cfg, &d.items, &spec));
        assert!(!order::pin(&mut d.cfg, &d.items, "MEMBER.EXE"));
        f.close();
        d.cfg.save();
        let saved = Config::load();
        assert_eq!(saved.extra_str("Unrelated").as_deref(), Some("keep"));
        assert_eq!(saved.pinned, vec!["a.exe", &new, &spec]);
        assert_eq!(
            saved.dock_order,
            [rank("a.exe"), rank(&spec), rank(&new), order::id("run:offline")]
        );
        let read = |name: &str| {
            serde_json::from_slice::<serde_json::Value>(&std::fs::read(dir.join(name)).unwrap()).unwrap()
        };
        assert_eq!(read("app-order.json"), ranks);
        assert_eq!(
            read("app-categories.json"),
            serde_json::json!({"other.exe":"folder:新工具","member.exe":"folder:新工具","offline.exe":"folder:新工具"})
        );
        drop(d);
        for edge in ["bottom", "left", "right"] {
            for dpi in [1., 1.25, 1.5, 2., 3.] {
                let mut d = layout(hwnd, Config::default(), edge, dpi, area);
                let (l, t, w, h) = d.plate_box();
                let center = (
                    ((d.win_x() + l + w * 0.5) * dpi).round() as i32,
                    ((d.win_y() + t + h * 0.5) * dpi).round() as i32,
                );
                let (x, y) = match edge {
                    "left" => (area.left, center.1),
                    "right" => (area.right - 1, center.1),
                    _ => (center.0, area.bottom - 1),
                };
                assert!(
                    d.accepts_pin(center.0, center.1) && d.accepts_pin(x, y),
                    "{edge}@{dpi}"
                );
                assert!(!d.accepts_pin(area.left + 1, area.top + 1));
                d.cfg.folder_pins = false;
                assert!(!d.accepts_pin(x, y));
                d.cfg.folder_pins = true;
                d.set_fullscreen(true);
                assert!(!d.accepts_pin(x, y));
            }
        }
        render_regression::POINTER.set(None);
        unsafe {
            DestroyWindow(hwnd).unwrap();
            if com {
                CoUninitialize();
            }
        }
    });
}

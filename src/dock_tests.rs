//! Compare the actual layered-window pixels with the animation anchor.
//! Public documentation screenshots use only synthetic wallpaper and names.
use super::*;
use windows::Win32::Foundation::RECT;
use windows::Win32::System::Com::*;

thread_local! {
    pub(super) static POINTER:std::cell::Cell<Option<(f64,f64)>>=const{std::cell::Cell::new(None)};
}
fn draw(d: &mut Dock, at: (f64, f64)) {
    POINTER.set(Some(at));
    d.last_t = d.clock.elapsed().as_secs_f64() - 1. / 60.;
    d.wake();
    d.last_t -= 1. / 60.;
    d.frame();
}
fn wallpaper() -> Pixmap {
    let mut pm = Pixmap::new(256, 144).unwrap();
    for (i, c) in pm.data_mut().chunks_exact_mut(4).enumerate() {
        let x = (i % 256) as f32 / 256.;
        let y = (i / 256) as f32 / 144.;
        let wave = (x * 5. + y * 2.).cos() * 0.5 + 0.5;
        c.copy_from_slice(&[
            (214. + 30. * x) as u8,
            (135. + 56. * wave) as u8,
            (79. + 90. * x + 44. * wave) as u8,
            255,
        ]);
    }
    pm
}
fn setup(hwnd: HWND, edge: &str, dpi: f64, size: f64) -> Dock {
    let mut cfg = Config::default();
    cfg.dock_position = edge.into();
    cfg.icon_size = size;
    cfg.live_glass = false;
    cfg.badges = false;
    cfg.snow = false;
    cfg.precipitation = "off".into();
    cfg.window_fan = false;
    cfg.secondary_docks = false;
    cfg.dock_batteries = false;
    cfg.auto_hide = false;
    cfg.hide_taskbar = false;
    let display = Display {
        id: Default::default(),
        rect: RECT {
            left: -3072,
            top: -84,
            right: 0,
            bottom: 1836,
        },
        scale: dpi,
        primary: true,
    };
    let mut d = Dock::new(hwnd, cfg, display);
    d.profile = Profile::default();
    d.look_pending = true; // layout in isolation, never register an AppBar
    d.frost = Some(wallpaper());
    d
}
fn marker_window(hwnd: HWND) -> AppWindow {
    AppWindow {
        hwnd,
        pid: std::process::id(),
        exe: None,
        aumid: None,
        window_aumid: None,
        profile_directory: None,
        relaunch: None,
        title: "Test Window".into(),
    }
}
fn compare(d: &mut Dock, hwnd: HWND) -> f64 {
    let t = d.live_target(hwnd).expect("animation target");
    let x = (d.win_x() * d.dpi).round();
    let y = (d.win_y() * d.dpi).round();
    let surface = d.surface.as_mut().unwrap();
    let w = surface.w as usize;
    let (mut left, mut right, mut top, mut bottom) = (w, 0, surface.h as usize, 0);
    for (i, px) in surface.bytes().chunks_exact(4).enumerate() {
        if px[0] > 249 && px[1] < 6 && px[2] > 249 && px[3] > 249 {
            let (x, y) = (i % w, i / w);
            left = left.min(x);
            right = right.max(x);
            top = top.min(y);
            bottom = bottom.max(y);
        }
    }
    assert!(right > left && bottom > top, "no marker");
    let delta = (x + 0.5 * (left + right + 1) as f64 - t.x - t.w / 2.)
        .hypot(y + 0.5 * (top + bottom + 1) as f64 - t.y - t.h / 2.);
    if delta > 1.0 {
        let _ = crate::gfx::save_png(
            "target/dock-error.png",
            surface.w,
            surface.h,
            surface.bytes(),
        );
        println!(
            "marker pixels=({left},{top})..({right},{bottom}) expected origin=({},{}), width={}px",
            t.x - x,
            t.y - y,
            t.w
        );
    }
    assert!(
        delta <= 1.0,
        "center delta {delta}, edge {}, dpi {}, base {}, {}x{}",
        d.cfg.dock_position,
        d.dpi,
        d.b(),
        t.w,
        t.h
    );
    delta
}
#[test]
#[ignore = "runs the real Dock renderer on a private non-input desktop"]
fn rendered_icon_and_genie_target_match() {
    let _desktop = crate::desktop_tests::Desktop::isolated();
    let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() };
    crate::gfx::load_fonts();
    let hwnd = super::create_window();
    let mut marker = Pixmap::new(96, 96).unwrap();
    marker.fill(tiny_skia::Color::from_rgba8(255, 0, 255, 255));
    let marker = Rc::new(marker);
    let mut worst = 0_f64;
    let mut samples = 0;
    for edge in ["bottom", "left", "right"] {
        for dpi in [1., 1.25, 1.5, 1.75, 2., 3.] {
            for size in [16., 38., 64., 128.] {
                let mut d = setup(hwnd, edge, dpi, size);
                for k in 0..3 {
                    let mut it = Item::new(format!("pin:{k}"), "Test".into(), None, 1.);
                    if k == 1 {
                        it.icon = Some(marker.clone());
                        it.wins.push(marker_window(hwnd));
                    }
                    d.items.push(it);
                }
                d.fit_icons();
                d.fit_window();
                draw(&mut d, (-100., -100.));
                worst = worst.max(compare(&mut d, hwnd));
                samples += 1;
                let it = &d.items[1];
                let (x, y) = d.icon_xy(it.x, it.size, 0.);
                let p = (x + it.size * 0.5, y + it.size * 0.5);
                d.items[1].bounce_t = 0.08;
                for _ in 0..4 {
                    draw(&mut d, p);
                    worst = worst.max(compare(&mut d, hwnd));
                    samples += 1;
                }
                d.set_fullscreen(true);
                assert!(d.hidden && d.surface.is_none() && d.controls().is_none());
                assert!(!d.cfg.fullscreen_reveal && !d.cfg.auto_hide);
            }
        }
    }
    println!(
        "Real rendered icon probes={samples}, largest center error {worst:.3} physical pixels."
    );
    unsafe {
        let _ = DestroyWindow(hwnd);
        if com {
            CoUninitialize();
        }
    }
    POINTER.set(None);
}

#[test]
#[ignore = "renders only a list of Windows demo tools and synthetic wallpaper"]
fn dock_demo() {
    let _desktop = crate::desktop_tests::Desktop::isolated();
    let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() };
    crate::gfx::load_fonts();
    let hwnd = super::create_window();
    let mut d = setup(hwnd, "bottom", 1.5, 54.);
    d.cfg.quick_actions = true;
    d.cfg.magnify = 1.7;
    let demo = crate::apps::tests::demo_items(true);
    for (i, index) in [0, 1, 2, 9, 7, 5, 11, 8, 13].into_iter().enumerate() {
        let (name, spec) = &demo[index];
        let icon = crate::shell::icon(spec, 128)
            .map(|p| crate::tile::native(p, 128))
            .or_else(|| crate::gfx::monogram(name, 128));
        let mut it = Item::new(format!("pin:{i}"), name.clone(), icon.map(Rc::new), 1.);
        it.sep_before = i == 7;
        if matches!(i, 0 | 1 | 4 | 6) {
            it.wins.push(marker_window(hwnd));
            it.dot = 1.;
        }
        if i == 1 {
            it.badge = 3;
        }
        if i == 2 {
            it.icon = super::apps_icon().map(Rc::new);
            it.name = "启动台".into();
        }
        d.items.push(it);
    }
    d.fit_icons();
    d.fit_window();
    draw(&mut d, (-100., -100.));
    let it = &d.items[4];
    let (x, y) = d.icon_xy(it.x, it.size, 0.);
    let p = (x + it.size * 0.5, y + it.size * 0.5);
    for _ in 0..36 {
        draw(&mut d, p);
    }
    let sf = d.surface.as_mut().unwrap();
    assert!(crate::gfx::save_png(
        "target/dock-demo.png",
        sf.w,
        sf.h,
        sf.bytes()
    ));
    unsafe {
        let _ = DestroyWindow(hwnd);
        if com {
            CoUninitialize();
        }
    }
    POINTER.set(None);
}

#[test]
#[ignore = "removal, reflection and material changes on a private non-input desktop"]
fn empty_dock_and_materials() {
    let _desktop = crate::desktop_tests::Desktop::isolated();
    let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() };
    let hwnd = super::create_window();
    for edge in ["bottom", "left", "right"] {
        for scale in [1., 1.25, 2.] {
            let mut d = setup(hwnd, edge, scale, 38.);
            d.cfg.quick_actions = false;
            d.cfg.show_trash = false;
            d.cfg.downloads_stack = false;
            d.cfg.reflections = true;
            d.cfg.reduce_motion = true;
            let mut trash = Item::new(
                "trash".into(),
                "Trash".into(),
                crate::gfx::monogram("T", 48).map(Rc::new),
                1.,
            );
            trash.trash = true;
            d.items.push(trash);
            d.fit_icons();
            d.fit_window();
            draw(&mut d, (-120., -120.));
            d.hovered = Some(0);
            d.items[0].leaving = true;
            d.items[0].presence = 0.;
            draw(&mut d, (-120., -120.));
            assert!(d.items.is_empty() && d.hovered.is_none());
            assert_eq!(d.width(|_| 1.), 0.);
            d.fit_icons();
            d.fit_window();
            draw(&mut d, (-120., -120.));
            let mut marker = Pixmap::new(96, 96).unwrap();
            marker.fill(tiny_skia::Color::from_rgba8(255, 0, 255, 255));
            let mut sample = Item::new("pin:test".into(), "Test".into(), Some(Rc::new(marker)), 1.);
            sample.wins.push(marker_window(hwnd));
            d.items.push(sample);
            d.fit_icons();
            d.fit_window();
            draw(&mut d, (-120., -120.));
            let it = &d.items[0];
            let (x, y) = d.icon_xy(it.x, it.size, 0.);
            let over = (x + it.size / 2., y + it.size / 2.);
            for mode in crate::config::MATERIALS {
                for opacity in [0., 0.43, 1.] {
                    d.cfg.dock_material = mode.into();
                    d.cfg.dock_opacity = opacity;
                    d.drawn.clear();
                    d.glass_layer = None;
                    // An idle Dock intentionally releases its staging buffer.
                    // Hold the test pointer over the tile to inspect its active frame.
                    draw(&mut d, over);
                    let sf = d.surface.as_mut().expect("hover keeps staging available");
                    let count = sf
                        .bytes()
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .filter(|p| p[0] > 247 && p[1] < 8 && p[2] > 247 && p[3] > 247)
                        .count();
                    assert!(
                        count > 100,
                        "icon should remain visible {edge} {scale} {mode} {opacity}"
                    );
                }
            }
        }
    }
    POINTER.set(None);
    unsafe {
        let _ = DestroyWindow(hwnd);
        if com {
            CoUninitialize();
        }
    }
}

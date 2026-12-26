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

#[test]
#[ignore = "real layered Dock on an isolated desktop with a synthetic pointer"]
fn mixed_order_on_private_desktop() {
    fn point(d: &Dock, i: usize) -> (f64, f64) {
        let item = &d.items[i];
        let (x, y) = d.icon_xy(item.slot_x, item.size, 0.);
        (x + item.size * 0.5, y + item.size * 0.5)
    }
    fn button(d: &mut Dock, p: (f64, f64), down: bool) {
        let (x, y) = ((p.0 * d.dpi).round() as i32, (p.1 * d.dpi).round() as i32);
        let event = if down {
            DockEv::Down(x, y)
        } else {
            DockEv::Up(x, y)
        };
        assert!(
            d.handle(event).is_none(),
            "a drag dispatched a window action"
        );
    }
    let _desktop = crate::desktop_tests::Desktop::isolated();
    let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() };
    crate::gfx::load_fonts();
    let hwnd = super::create_window();
    let mut samples = 0;
    for edge in ["bottom", "left", "right"] {
        for dpi in [1., 1.25, 1.5, 1.75, 2., 3.] {
            for reduce in [false, true] {
                let mut d = setup(hwnd, edge, dpi, 48.);
                d.cfg.reduce_motion = reduce;
                d.cfg.magnify = 1.;
                d.cfg.pinned = vec!["A".into(), "B".into()];
                for key in [
                    "pin:a",
                    "pin:b",
                    "run:chat",
                    "run:music",
                    "run:browser",
                    "trash",
                ] {
                    let mut it = Item::new(
                        key.into(),
                        "Demo".into(),
                        crate::gfx::monogram(key, 80).map(Rc::new),
                        1.,
                    );
                    it.trash = key == "trash";
                    if key.starts_with("run:") {
                        it.wins.push(marker_window(hwnd));
                        it.dot = 1.;
                    }
                    d.items.push(it);
                }
                order::divider(&mut d.items);
                d.fit_icons();
                d.fit_window();
                draw(&mut d, (-10., -10.));
                let music = point(&d, 3);
                let dest = point(&d, 1);
                button(&mut d, music, true);
                assert_eq!(d.pressed.as_deref(), Some("run:music"));
                // Down and up may both be delivered before the next paint.
                button(&mut d, dest, false);
                assert_eq!(d.items[1].key, "run:music");
                assert_eq!(d.cfg.pinned, ["A", "B"]);
                assert_eq!(
                    crate::config::read_disk().unwrap()["DockOrder"],
                    serde_json::json!(order::visible(&d.items))
                );
                assert!(d.config_dirty);
                let _ = std::mem::take(&mut d.config_dirty);
                samples += 1;
                draw(&mut d, (-10., -10.));
                let chat = point(&d, 3);
                let start = point(&d, 0);
                let before = order::visible(&d.items);
                button(&mut d, chat, true);
                draw(&mut d, start);
                assert!(d.dragging && !d.drag_out, "edge={edge}, dpi={dpi}, reduce={reduce}, press={:?} chat={chat:?} start={start:?} items={:?}", d.pressed, d.items.iter().map(|it| (&it.key,it.x,it.slot_x,it.size)).collect::<Vec<_>>());
                assert_eq!(d.items[0].key, "run:chat");
                assert_eq!(
                    crate::config::read_disk().unwrap()["DockOrder"],
                    serde_json::json!(before)
                );
                d.release_pointer();
                d.handle(DockEv::CancelPress);
                assert_eq!(order::visible(&d.items), before);
                assert!(!d.dragging && d.pressed.is_none() && !d.config_dirty);
                samples += 1;
                draw(&mut d, (-10., -10.));
                let music = point(&d, 1);
                let out = match edge {
                    "left" => (d.win_w + 200., music.1),
                    "right" => (-200., music.1),
                    _ => (music.0, -200.),
                };
                button(&mut d, music, true);
                draw(&mut d, out);
                button(&mut d, out, false);
                assert_eq!(order::visible(&d.items), before);
                assert!(!d.dragging && !d.config_dirty);
                samples += 1;
                draw(&mut d, (-10., -10.));
                let a = point(&d, 0);
                let last_app = point(&d, 4);
                button(&mut d, a, true);
                draw(&mut d, last_app);
                button(&mut d, last_app, false);
                assert_eq!(d.items[4].key, "pin:a");
                assert_eq!(
                    crate::config::read_disk().unwrap()["Pinned"],
                    serde_json::json!(["B", "A"])
                );
                assert_eq!(d.items.iter().filter(|it| it.running()).count(), 3);
                samples += 1;

                // Move a background group after it has fully magnified, then
                // release above the first slot without removing either pin.
                d.cfg.magnify = 1.7;
                d.fit_window();
                for _ in 0..4 {
                    draw(&mut d, (-100., -100.));
                }
                let browser_idx = d.index_of("run:browser").unwrap();
                let from = point(&d, browser_idx);
                let dest = point(&d, 0);
                for _ in 0..10 {
                    draw(&mut d, from);
                }
                assert!(d.items[browser_idx].size > 1.3 * d.b());
                let press = point(&d, browser_idx);
                button(&mut d, press, true);
                assert_eq!(d.pressed.as_deref(), Some("run:browser"));
                for n in 1..=8 {
                    let t = f64::from(n) / 8.;
                    draw(
                        &mut d,
                        (
                            press.0 + (dest.0 - press.0) * t,
                            press.1 + (dest.1 - press.1) * t,
                        ),
                    );
                }
                button(&mut d, dest, false);
                assert_eq!(
                    d.items[0].key, "run:browser",
                    "edge={edge}, dpi={dpi}, reduce={reduce}"
                );
                assert_eq!(d.cfg.pinned, ["B", "A"]);
                assert_eq!(
                    crate::config::read_disk().unwrap()["DockOrder"],
                    serde_json::json!(order::visible(&d.items))
                );
                samples += 1;
            }
        }
    }
    println!("Isolated desktop button/drag/cancel cases passed={samples}");
    unsafe {
        let _ = DestroyWindow(hwnd);
        if com {
            CoUninitialize();
        }
    }
    POINTER.set(None);
}

/// Synthetic wallpaper, demo names and a local test HWND only.
/// For a documentation video set MACDOCK_DEMO_DIR to an empty folder.
#[test]
#[ignore]
fn mixed_drag_demo() {
    use std::io::Write;

    let _desktop = crate::desktop_tests::Desktop::isolated();
    let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() };
    crate::gfx::load_fonts();
    let hwnd = super::create_window();
    let mut d = setup(hwnd, "bottom", 1.75, 59.);
    d.cfg.quick_actions = false;
    d.cfg.music_controls = false;
    d.cfg.magnify = 1.48;
    d.cfg.pinned.clear();
    let demo = crate::apps::tests::demo_items(true);
    for (i, index) in [0, 1, 3, 7, 4, 8, 2, 5, 9].into_iter().enumerate() {
        let (name, spec) = &demo[index];
        let icon = crate::shell::icon(spec, 160)
            .map(|p| crate::tile::native(p, 160))
            .or_else(|| crate::gfx::monogram(name, 160));
        let key = if i < 5 {
            d.cfg.pinned.push(i.to_string());
            format!("pin:{i}")
        } else {
            format!("run:{index}")
        };
        let mut it = Item::new(key, name.clone(), icon.map(Rc::new), 1.);
        if i >= 5 || i == 1 {
            it.wins.push(marker_window(hwnd));
            it.dot = 1.;
        }
        if i == 2 {
            it.icon = super::apps_icon().map(Rc::new);
            it.name = "启动台".into();
        }
        d.items.push(it);
    }
    let out = std::env::var_os("MACDOCK_DEMO_DIR").map(std::path::PathBuf::from);
    let mut writer = out.as_ref().map(|path| {
        std::io::BufWriter::new(std::fs::File::create_new(path.join("drag.bgra")).unwrap())
    });
    let mut records = Vec::new();
    d.fit_icons();
    d.fit_window();
    draw(&mut d, (-100., -100.));
    let point = |i: usize| {
        let it = &d.items[i];
        let (x, y) = d.icon_xy(it.slot_x, it.size, 0.);
        (x + it.size * 0.5, y + it.size * 0.5)
    };
    let (ax, ay) = point(6);
    let (bx, _) = point(1);
    let curve = |x: f64| {
        let x = x.clamp(0., 1.);
        x * x * (3. - 2. * x)
    };
    let mut dims = (0, 0);
    for frame in 0..=269 {
        let f = f64::from(frame);
        let x = ax + 68. * (1. - curve((f - 7.) / 37.)) + (bx - ax) * curve((f - 83.) / 112.);
        let y = ay
            - 165. * (1. - curve((f - 7.) / 37.))
            - 15. * ((curve((f - 83.) / 112.) * std::f64::consts::PI).sin())
            - 160. * curve((f - 222.) / 34.);
        let (px, py) = ((x * d.dpi).round() as i32, (y * d.dpi).round() as i32);
        if frame == 68 {
            assert!(d.handle(DockEv::Down(px, py)).is_none());
            assert_eq!(d.pressed.as_deref(), Some("run:2"));
        } else if frame == 204 {
            assert!(d.handle(DockEv::Up(px, py)).is_none());
            assert_eq!(d.items[1].key, "run:2");
            assert_eq!(d.cfg.pinned, ["0", "1", "2", "3", "4"]);
        }
        draw(&mut d, (x, y));
        if let Some(w) = writer.as_mut() {
            // The idle Dock hands the last frame to DWM and frees its DIB.
            // Repaint for export without changing that production policy.
            if d.surface.is_none() {
                let bottom = d.win_h - d.bottom_gap();
                d.drawn.clear();
                d.render(bottom - d.plate_h(), bottom);
            }
            let sf = d.surface.as_mut().unwrap();
            if frame == 0 {
                dims = (sf.w, sf.h);
            }
            assert_eq!(dims, (sf.w, sf.h));
            records.push((px, py, d.dragging));
            w.write_all(sf.bytes()).unwrap();
        }
    }
    if let Some(path) = out {
        let value = serde_json::json!({"dimensions":dims, "points":records});
        std::fs::write(path.join("drag.json"), value.to_string()).unwrap();
    }
    unsafe {
        let _ = DestroyWindow(hwnd);
        if com {
            CoUninitialize();
        }
    }
    POINTER.set(None);
}

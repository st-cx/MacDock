//! Compare the actual layered-window pixels with the animation anchor.
//! Public documentation screenshots use only synthetic wallpaper and names.
use super::*;
use windows::Win32::Foundation::RECT;
use windows::Win32::System::Com::*;

thread_local! {
    pub(super) static DRAG_KEYS:std::cell::Cell<(bool,bool)>=const{std::cell::Cell::new((false,false))};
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
                    draw(&mut d, over);
                    // A stationary hover now sleeps and releases its DIB too.
                    // Rebuild that exact settled frame before inspecting pixels.
                    if d.surface.is_none() {
                        assert!(!d.awake && d.hovered==Some(0));
                        let bottom=d.win_h-d.bottom_gap();
                        d.drawn.clear();
                        d.render(bottom-d.plate_h(),bottom);
                    }
                    let sf = d.surface.as_mut().expect("material render allocated a staging buffer");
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
            DockEv::Up(x, y, false)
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
            assert!(d.handle(DockEv::Up(px, py, false)).is_none());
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

#[test]
#[ignore="real layered-window render on an isolated non-input desktop"]
fn stationary_hover_sleeps_after_dwell_and_wakes_on_leave(){
    let _desktop=crate::desktop_tests::Desktop::isolated();
    let com=unsafe{CoInitializeEx(None,COINIT_APARTMENTTHREADED).is_ok()};
    crate::gfx::load_fonts();
    let h=super::create_window();
    for edge in ["bottom","left","right"]{
        let mut d=setup(h,edge,1.25,44.);
        d.cfg.hide_delay_ms=0.;
        d.cfg.music_controls=false;
        d.cfg.quick_actions=false;
        for n in 0..5{
            let mut it=Item::new(format!("run:{n}"),format!("Test app {n}"),crate::gfx::monogram("R",72).map(Rc::new),1.);
            it.wins.push(marker_window(h));
            it.dot=1.;
            d.items.push(it);
        }
        d.fit_icons();
        d.fit_window();
        draw(&mut d,(-100.,-100.));
        let it=&d.items[2];
        let (x,y)=d.icon_xy(it.x,it.size,0.);
        let hover=(x+it.size*0.5,y+it.size*0.5);
        d.cfg.auto_hide=true;
        d.cfg.window_fan=true;
        d.items[2].wins.push(marker_window(h));
        draw(&mut d,hover);
        assert_eq!(d.hovered,Some(2));
        assert_eq!(d.hide,0.,"zero delay should still allow an edge reveal");
        assert!(d.fan_hover.is_some() && d.awake);
        d.cfg.window_fan=false;
        let mut frames=0;
        while d.awake && frames<150 {draw(&mut d,hover);frames+=1;}
        assert!(!d.awake,"{edge} kept rendering an idle hover");
        assert_eq!(d.resting_pointer,Some(hover));
        assert!(d.surface.is_none() && d.over.is_none());
        for _ in 0..120 {d.handle(DockEv::Edge);assert!(!d.awake);}
        POINTER.set(Some((-50.,-50.)));
        d.handle(DockEv::Edge);
        assert!(d.awake);
        assert!(d.resting_pointer.is_none());
        for _ in 0..90{if !d.awake{break;}draw(&mut d,(-50.,-50.));}
        assert!(!d.awake && d.hide==1. && d.surface.is_none());
        println!("{edge} settled at {frames} frames, 120 stationary edge checks, no active frame loop");
    }
    POINTER.set(None);
    unsafe{DestroyWindow(h).unwrap();if com{CoUninitialize();}}
}

/// A repeatable in-process benchmark: real layered window, synthetic scene,
/// fixed input cadence. No operating system input or foreign window access.
#[test]
#[ignore = "release comparison on an isolated non-input desktop"]
fn dock_frame_burst() {
    // GetGuiResources counts every window in this process. A previous
    // fixture can still be retiring its layered windows while we sweep.
    crate::desktop_tests::resource_test(
        "dock::render_regression::dock_frame_burst",
        measure_dock_frames,
    );
}

fn measure_dock_frames() {
    use windows::Win32::Foundation::FILETIME;
    use windows::Win32::System::Threading::{
        GetCurrentProcess, GetCurrentThread, GetGuiResources, GetThreadTimes, GR_GDIOBJECTS,
    };
    fn cpu_ticks() -> u64 {
        let [mut a, mut b, mut k, mut u] = [FILETIME::default(); 4];
        unsafe { GetThreadTimes(GetCurrentThread(), &mut a, &mut b, &mut k, &mut u).unwrap(); }
        let ticks = |v: FILETIME| u64::from(v.dwHighDateTime) << 32 | u64::from(v.dwLowDateTime);
        ticks(k) + ticks(u)
    }
    fn step(d:&mut Dock, p:(f64,f64)) {
        POINTER.set(Some(p));
        d.wake();
        d.last_t=d.clock.elapsed().as_secs_f64()-1./144.;
        d.frame();
    }
    let _desktop=crate::desktop_tests::Desktop::isolated();
    let com=unsafe{CoInitializeEx(None,COINIT_APARTMENTTHREADED).is_ok()};
    crate::gfx::load_fonts();
    let hwnd=super::create_window();
    let mut d=setup(hwnd,"bottom",1.5,44.);
    d.cfg.quick_actions=false;
    d.cfg.music_controls=false;
    d.cfg.magnify=1.65;
    d.cfg.follow_motion=false;
    d.cfg.reduce_motion=false;
    d.cfg.reflections=true;
    d.cfg.dock_opacity=0.88;
    d.glass=Some(wallpaper());
    d.glass_map=(12.,1920./144.,0.,0.);
    for i in 0..15 {
        let name=format!("Demo {i}");
        let icon=gfx::monogram(&name,112).map(Rc::new);
        let mut item=Item::new(format!("pin:{i}"),name,icon,1.);
        item.launch=Some(APPS_ITEM.into()); // returns an action, never launches a program
        if i%3==0 { item.badge=i+1; }
        item.dot=1.;
        item.wins.push(marker_window(hwnd));
        d.items.push(item);
    }
    d.fit_icons();
    d.fit_window();
    step(&mut d,(-100.,-100.));
    let center=(d.win_w/2.,d.win_h-d.bottom_gap()-d.plate_h()/2.);
    let gdi=||unsafe{GetGuiResources(GetCurrentProcess(),GR_GDIOBJECTS)};
    println!("15 items, {}x{} physical, 150%, 144 Hz synthetic input",d.win_w*d.dpi,d.win_h*d.dpi);
    let warm=if cfg!(debug_assertions){3}else{96};
    let n=if cfg!(debug_assertions){8}else{288};
    for _ in 0..warm { step(&mut d,center); }
    for case in ["sweep","click","still"] {
        for _ in 0..warm {step(&mut d,center);}
        let mut samples=Vec::with_capacity(n);
        let before=gdi();
        let cpu=cpu_ticks();
        let mut full=0;
        for i in 0..n {
            let stamp=d.last_paint;
            let start=Instant::now();
            let mut pos=center;
            if case=="sweep" {pos.0+=((i as f64*std::f64::consts::TAU)/96.).sin()*330.;}
            if case=="click" {
                if i%2==0 { d.on_down(pos); } else {
                    assert!(matches!(d.on_up(pos, false),Some(Act::OpenLaunchpad)));
                }
            }
            step(&mut d,pos);
            if d.last_paint!=stamp {full+=1;}
            samples.push(start.elapsed().as_micros());
        }
        let total=cpu_ticks()-cpu;
        samples.sort_unstable();
        let bytes=d.surface.as_ref().map_or(0,|s|s.w*s.h*4) as usize+d.over.as_ref().map_or(0,|s|s.data().len());
        println!("{case} n={n} CPU={:.2}ms p50={}us p95={}us full={full} GDI={before}->{} surfaces={bytes}",
                 total as f64/10000.,samples[n/2],samples[n*95/100],gdi());
        assert!(gdi()<=before+2);
    }
    POINTER.set(None);
    drop(d);
    unsafe{DestroyWindow(hwnd).unwrap();if com{CoUninitialize();}}
}

#[test]
fn guard_pins_undo_only_reinstates_the_last_pin() {
    let mut cfg = Config::default();
    assert!(!cfg.guard_pins && !cfg.dock_overflow);
    cfg.guard_pins = true;
    cfg.pinned = vec!["A".into(),"B".into(),"C".into()];
    let items = ["pin:a","run:chat","pin:b","pin:c","trash"].into_iter()
        .map(|key| {
            let mut it = Item::new(key.into(),key.into(),None,1.);
            it.launch = key.strip_prefix("pin:").map(str::to_owned);
            it
        }).collect::<Vec<_>>();
    cfg.dock_order = order::visible(&items);
    let undo = PinUndo::remember(&cfg,&items,2,Some("run:b")).unwrap();
    assert!(!undo.available(&cfg));
    assert!(PinUndo::remember(&cfg,&items,1,None).is_none());
    cfg.pinned.remove(1);
    order::transfer(&mut cfg,"pin:b",Some("run:b"));
    cfg.pinned.push("D".into());
    cfg.dock_order.insert(0,order::id("pin:d"));
    cfg.dock_order.push(order::id("run:unknown"));
    assert!(undo.restore(&mut cfg));
    assert_eq!(cfg.pinned,["A","B","C","D"]);
    assert_eq!(cfg.dock_order,["pin:d","pin:a","run:chat","pin:b","pin:c","trash","run:unknown"].map(order::id));
    let undo = PinUndo::remember(&cfg,&items,2,None).unwrap();
    cfg.pinned[1] = "b".into();
    assert!(!undo.restore(&mut cfg));
    let undo = PinUndo::remember(&cfg,&items,2,None).unwrap();
    cfg.pinned.clear();
    cfg.dock_order.clear();
    assert!(undo.restore(&mut cfg));
    assert_eq!(cfg.pinned,["b"]);
    assert!(cfg.dock_order.is_empty());
    cfg.guard_pins=false;
    let undo=PinUndo::remember(&cfg,&items,2,None).unwrap();
    cfg.pinned.clear();
    assert!(!undo.restore(&mut cfg));
}

fn with_dock_window(test: impl FnOnce(HWND)) {
    let _desktop = crate::desktop_tests::Desktop::isolated();
    let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() };
    crate::gfx::load_fonts();
    let hwnd = super::create_window();
    test(hwnd);
    DRAG_KEYS.set((false,false));
    POINTER.set(None);
    unsafe {
        let _ = DestroyWindow(hwnd);
        if com { CoUninitialize(); }
    }
}

fn crowded(hwnd: HWND, edge: &str, dpi: f64, size: f64, zoom: f64) -> Dock {
    let mut d = setup(hwnd,edge,dpi,size);
    d.screen_w = 1200./dpi;
    d.screen_h = 1024./dpi;
    d.cfg.magnify = zoom;
    d.cfg.reduce_motion = true;
    d.cfg.dock_overflow = true;
    d.cfg.guard_pins = true;
    d.cfg.drop_shelf = false;
    d.cfg.drag_windows = false;
    d.cfg.badges = true;
    d.cfg.pinned.clear();
    d.cfg.show_trash = false;
    d.cfg.downloads_stack = false;
    d.cfg.show_recents = false;
    let sample = crate::gfx::monogram("D",64).map(Rc::new);
    for i in 0..40 {
        let name = format!("App{i}");
        let key = match i {
            38 => "battery".into(),
            39 => "trash".into(),
            _ if i%3==0 => {
                d.cfg.pinned.push(name.clone());
                format!("pin:app{i}")
            }
            _ => format!("run:app{i}"),
        };
        let mut it = Item::new(key,name.clone(),sample.clone(),1.);
        if i == 38 {
            it.batteries = true;
            if edge=="bottom" { it.wide = 2.75; }
        } else if i == 39 {
            it.trash = true;
            it.badge = 3;
        } else {
            it.launch = Some(name);
            // A title alone is not a valid document target. Give eligible
            // fixtures an ordinary executable path, like a live window.
            it.exe = Some(format!(r"C:\Apps\App{i}.exe"));
            if !it.pinned() { it.wins.push(marker_window(hwnd)); }
        }
        d.items.push(it);
    }
    order::divider(&mut d.items);
    d.cfg.dock_order = order::visible(&d.items);
    d.fit_icons();
    d.fit_window();
    draw(&mut d,(-10.,-10.));
    d
}

fn page_button(d:&Dock,dir:usize)->(f64,f64) {
    let (x,y,w,h)=d.plate_box();
    let p=d.pages.center(dir,d.plate_w);
    if d.edge().vertical(){(x+w/2.,y+p)}else{(x+p,y+h/2.)}
}

fn tile_center(d:&Dock,i:usize)->(f64,f64) {
    let it=&d.items[i];
    let (x,y)=d.icon_xy(it.slot_x,it.size,0.);
    (x+it.size*it.wide*0.5,y+it.size*0.5)
}

fn dwell(d:&mut Dock,dir:usize){
    let button=page_button(d,dir);
    draw(d,button);
    assert_eq!(d.pages.dwell.map(|v|v.0),Some(dir));
    assert!(d.awake);
    d.pages.dwell=Some((dir,Instant::now()-Duration::from_millis(500)));
    draw(d,button);
    assert!(d.pages.dwell.is_none() && d.hovered.is_none());
}

#[test]
#[ignore="real Dock and synthetic file-drag positions on an isolated desktop"]
fn overflow_all_edges_drop_hitboxes_and_scaling() {
    with_dock_window(|hwnd|{
        for edge in ["bottom","left","right"] {
            for dpi in [1.,1.25,1.5,2.,3.] {
                let mut d=crowded(hwnd,edge,dpi,48.,1.7);
                let before=d.cfg.dock_order.clone();
                assert!(d.pages.active(),"{edge} dpi={dpi}");
                assert_eq!(d.b(),32.);
                let cap=d.pages.cap;
                assert!(cap>=2);
                let right=page_button(&d,1);
                let left=page_button(&d,0);
                assert_eq!(d.page_hit(right),Some(1));
                assert_eq!(d.page_hit(left),None);
                assert_eq!(d.page_slot(left),Some(0));
                d.on_down(right);
                assert!(d.on_up(left,false).is_none());
                assert_eq!(d.pages.index,0);
                d.on_down(right);
                assert!(d.on_up(right,false).is_none());
                assert_eq!(d.pages.index,1);
                assert!(d.item_at(0.).is_none());
                draw(&mut d,(-10.,-10.));
                assert_eq!(d.pages.counts[0],cap);
                d.on_down(left);
                assert!(d.on_up(left,false).is_none());
                assert_eq!(d.pages.index,0);
                d.handle(DockEv::DragFiles(true));
                let mut seen=vec![];
                loop {
                    draw(&mut d,(-10.,-10.));
                    let idx=d.pages.index;
                    let start=idx*cap;
                    let end=(start+cap).min(40);
                    let zones=d.file_zones();
                    assert_eq!(zones.len(),(start..end).filter(|&i|i!=38).count());
                    for (i,it) in d.items.iter().enumerate(){
                        if it.page!=idx{
                            assert_eq!(it.size,0.);
                            continue;
                        }
                        seen.push(i);
                        let center=tile_center(&d,i);
                        assert_eq!(d.item_at(d.along(center.0,center.1)),Some(i));
                        let x=((center.0+d.win_x())*d.dpi).round() as i32;
                        let y=((center.1+d.win_y())*d.dpi).round() as i32;
                        let zone=zones.iter().find(|z|x>=z.0 && y>=z.1 && x<z.2 && y<z.3).map(|z|z.4.clone());
                        assert_eq!(zone,match i {
                            38=>None,
                            39=>Some(crate::dropfiles::Zone::Trash),
                            _=>Some(crate::dropfiles::Zone::Open(Some(format!(r"C:\Apps\App{i}.exe")),None)),
                        });
                    }
                    // Magnifying the first/last tile may never overlap a button.
                    for i in [start,end-1]{
                        let p=tile_center(&d,i);
                        draw(&mut d,p);
                        for it in d.items.iter().filter(|it|it.page==idx) {
                            assert!(it.x>=d.plate_left+d.pages.margin());
                            assert!(it.x+it.size*it.wide<=d.plate_left+d.plate_w-d.pages.margin());
                        }
                    }
                    if end==40 { break; }
                    dwell(&mut d,1);
                    assert_eq!(d.pages.index,idx+1);
                }
                assert_eq!(seen,(0..40).collect::<Vec<_>>());
                let old = d.items[37].exe.replace(r"C:\Windows\explorer.exe".into());
                let zones = d.file_zones();
                assert!(!zones.iter().any(|z|matches!(&z.4,crate::dropfiles::Zone::Open(Some(path),_) if path.ends_with("explorer.exe"))));
                d.items[37].exe = old;
                assert_eq!(d.pages.turn_to(1),None);
                let here=d.pages.index;
                dwell(&mut d,0);
                assert_eq!(d.pages.index+1,here);
                d.handle(DockEv::DragFiles(false));
                assert!(d.pages.dwell.is_none() && !d.drag_files);
                assert_eq!(order::visible(&d.items),before);
                assert_eq!(d.cfg.dock_order,before);
                d.cfg.dock_overflow=false;
                d.fit_icons();
                assert!(!d.pages.active() && d.b()<32.);
                assert!(d.items.iter().all(|it|it.page==0));
                d.cfg.dock_overflow=true;
                d.cfg.icon_size=16.;
                d.fit_icons();
                assert_eq!(d.b(),16.);
                d.screen_h=4000.;
                d.screen_w=4000.;
                d.fit_icons();
                assert!(!d.pages.active() && d.b()==16.);
            }
        }
    });
}

#[test]
#[ignore="real Dock drag and test-only configuration on a private desktop"]
fn overflow_guard_pins_drag_undo_cross_page_and_cancel() {
    with_dock_window(|hwnd|{
        for edge in ["bottom","left","right"] {
            let mut d=crowded(hwnd,edge,1.5,48.,1.);
            let before=order::visible(&d.items);
            let pins=d.cfg.pinned.clone();
            let first=tile_center(&d,0);
            let out=match edge {
                "left"=>(d.win_w+200.,first.1),
                "right"=>(-200.,first.1),
                _=>(first.0,-200.),
            };
            let cap=d.pages.cap;
            assert!(cap>=4);
            for mode in ["escape","capture","release_on_button"] {
                draw(&mut d,(-10.,-10.));
                d.on_down(first);
                dwell(&mut d,1);
                assert_eq!(d.pages.index,1);
                assert_eq!(d.items[cap].key,"pin:app0");
                assert_ne!(order::visible(&d.items),before);
                match mode{
                    "escape"=>{
                        DRAG_KEYS.set((true,true));
                        draw(&mut d,first);
                        DRAG_KEYS.set((false,false));
                    }
                    "capture"=>{
                        d.release_pointer();
                        d.handle(DockEv::CancelPress);
                    }
                    _=>{
                        let button=page_button(&d,1);
                        assert!(d.on_up(button,false).is_none());
                    }
                }
                assert_eq!(d.pages.index,0);
                assert_eq!(order::visible(&d.items),before);
                assert!(!d.config_dirty && d.pressed.is_none() && !d.dragging);
            }
            draw(&mut d,(-10.,-10.));
            d.on_down(first);
            draw(&mut d,out);
            assert_eq!(d.guard_hint,Some(false));
            assert_eq!(d.label.as_ref().map(|v|v.0.as_str()),Some(crate::i18n::t("Hold Shift to unpin")));
            DRAG_KEYS.set((true,false));
            draw(&mut d,out);
            assert_eq!(d.guard_hint,Some(true));
            assert_eq!(d.label.as_ref().map(|v|v.0.as_str()),Some(crate::i18n::t("Release to unpin")));
            // An async key sample arriving after button-up cannot remove a pin.
            assert!(d.on_up(out,false).is_none());
            DRAG_KEYS.set((false,false));
            assert_eq!(d.cfg.pinned,pins);
            assert!(d.undo.is_none() && !d.config_dirty);
            draw(&mut d,(-10.,-10.));
            let running=tile_center(&d,1);
            d.on_down(running);
            assert!(d.on_up(out,true).is_none());
            assert_eq!(d.cfg.pinned,pins);
            assert_eq!(order::visible(&d.items),before);
            assert!(!d.config_dirty);
            // Drag a background group across the page boundary and back.
            d.on_down(running);
            dwell(&mut d,1);
            let dest=tile_center(&d,cap+2);
            assert!(d.on_up(dest,false).is_none());
            assert_eq!(d.items[cap+2].key,"run:app1");
            assert_eq!(d.cfg.pinned,pins);
            assert_eq!(d.cfg.dock_order,order::visible(&d.items));
            assert_eq!(crate::config::read_disk().unwrap()["DockOrder"],serde_json::json!(d.cfg.dock_order));
            draw(&mut d,(-10.,-10.));
            d.on_down(tile_center(&d,cap+2));
            dwell(&mut d,0);
            assert_eq!(d.pages.index,0);
            assert!(d.on_up(running,false).is_none());
            assert_eq!(d.cfg.dock_order,before);
            draw(&mut d,(-10.,-10.));
            d.on_down(first);
            // Grab and release within one frame, holding Shift on release.
            assert!(d.on_up(out,true).is_none());
            assert_eq!(d.cfg.pinned,pins[1..]);
            assert!(d.undo.as_ref().is_some_and(|u|u.available(&d.cfg)));
            assert_eq!(crate::config::read_disk().unwrap()["Pinned"],serde_json::json!(pins[1..]));
            d.undo_unpin();
            assert_eq!(d.cfg.pinned,pins);
            assert_eq!(d.cfg.dock_order,before);
            assert!(d.undo.is_none());
            assert_eq!(crate::config::read_disk().unwrap()["Pinned"],serde_json::json!(pins));
        }
    });
}

#[test]
#[ignore="validate live HWND/PID pairs and the 12-window menu limit on a private desktop"]
fn overflow_picker_menu_filters_stale_windows() {
    with_dock_window(|hwnd| {
        let mut d=setup(hwnd,"bottom",1.5,48.);
        let mut it=Item::new("run:sample".into(),"Sample".into(),None,1.);
        let windows=(0..16).map(|_|super::create_window()).collect::<Vec<_>>();
        it.wins=windows.iter().map(|&h|marker_window(h)).collect();
        unsafe{DestroyWindow(windows[15]).unwrap();}
        it.wins[14].pid=std::process::id()+1;
        it.wins[13].pid=0;
        let (visible,all)=it.menu_windows(true);
        assert_eq!(visible.len(),12);
        assert_eq!(all,Some(13));
        assert_eq!(it.menu_windows(false).0.len(),13);
        it.wins[12].pid=0;
        assert_eq!(it.menu_windows(true).1,None);
        d.items.push(it);
        assert!(d.preview_target(windows[0],std::process::id()));
        assert!(!d.preview_target(windows[0],0));
        assert!(!d.preview_target(windows[0],std::process::id()+1));
        assert!(!d.preview_target(hwnd,0));
        for &h in &windows[12..] {
            assert!(!d.preview_target(h,0));
            assert!(d.handle(DockEv::FanPick(h.0 as isize,std::process::id())).is_none());
        }
        d.items[0].leaving=true;
        assert!(!d.preview_target(windows[0],0));
        for &h in &windows[..15] { unsafe{DestroyWindow(h).unwrap();} }
    });
}

#[test]
#[ignore="test-only Dock, app and pointer on a private desktop"]
fn overflow_rotation_focus_and_hidden_badge_cache() {
    fn key(d:&mut Dock)->(Vec<u64>,[bool;2]){
        d.frame_key(0.,1.,0.,0.,0.,(100,100))
    }
    with_dock_window(|hwnd|{
        let mut d=crowded(hwnd,"bottom",1.5,48.,1.7);
        let other=super::create_window();
        d.items[37].wins=vec![marker_window(other)];
        let anchor=d.live_target(other).unwrap();
        let button=page_button(&d,1);
        let x=(d.win_x()*d.dpi).round()+button.0*d.dpi;
        let y=(d.win_y()*d.dpi).round()+button.1*d.dpi;
        assert!((anchor.x+anchor.w*0.5-x).abs()<0.01);
        assert!((anchor.y+anchor.h*0.5-y).abs()<0.01);
        let first=key(&mut d);
        assert_eq!(first.1,[false,true]);
        d.items[39].badge=7;
        assert_eq!(first,key(&mut d));
        d.items[39].badge=0;
        let cleared=key(&mut d);
        assert_ne!(first,cleared);
        d.items[37].attention_pending=true;
        assert_eq!(first,key(&mut d));
        d.on_foreground(other);
        assert_eq!(cleared,key(&mut d));
        d.turn_page(1);
        let old_anchor=d.pages.counts[0];
        let before=order::visible(&d.items);
        d.cfg.dock_position="left".into();
        d.items[38].wide=1.;
        d.screen_h=465.;
        d.fit_icons();
        d.fit_window();
        draw(&mut d,(-10.,-10.));
        assert_eq!(d.items[old_anchor].page,d.pages.index);
        assert_eq!(order::visible(&d.items),before);
        d.items[1].leaving=true;
        d.fit_icons();
        draw(&mut d,(-10.,-10.));
        assert_eq!(order::visible(&d.items),before.iter().copied().filter(|&id|id!=order::id("run:app1")).collect::<Vec<_>>());
        assert_eq!(d.cfg.dock_order,before);
        assert!(!d.config_dirty);
        unsafe{DestroyWindow(other).unwrap();}
    });
}

#[test]
#[ignore="verify original unpin behavior on an isolated desktop"]
fn overflow_legacy_drag_out_without_guard() {
    with_dock_window(|hwnd| {
        let mut d=crowded(hwnd,"bottom",1.,48.,1.);
        d.cfg.guard_pins=false;
        let first=tile_center(&d,0);
        d.on_down(first);
        assert!(d.on_up((first.0,-200.),false).is_none());
        assert!(d.undo.is_none() && d.guard_hint.is_none());
        assert!(!d.cfg.pinned.iter().any(|s|s=="App0"));
        assert!(d.config_dirty);
    });
}

#[test]
#[ignore="real layered Dock, private desktop, synthetic input and capture strips only"]
fn reveal_from_edge_begins_immediately_and_glass_tracks_the_plate() {
    fn count_wakes(h: HWND) -> usize {
        let mut msg=MSG::default();
        let mut count=0;
        while unsafe {PeekMessageW(&mut msg,h,WM_DOCK_EDGE,WM_DOCK_EDGE,PM_REMOVE)}.as_bool() {
            count+=1;
        }
        count
    }
    fn step(d:&mut Dock) {
        d.wake();
        d.last_t=d.clock.elapsed().as_secs_f64()-1./120.;
        d.frame();
    }
    fn center(d:&Dock)->u8 {
        let p=&d.glass_layer.as_ref().unwrap().1;
        p.data()[((p.height()/2*p.width()+p.width()/2)*4) as usize]
    }
    with_dock_window(|hwnd| {
        for edge in ["bottom","left","right"] {
            let mut d=setup(hwnd,edge,1.25,36.);
            d.display.rect=RECT{left:-720,top:-520,right:0,bottom:0};
            (d.screen_w,d.screen_h,d.dpi)=d.display.dimensions();
            d.cfg.follow_motion=false;
            d.cfg.reduce_motion=false;
            d.cfg.magnify=1.;
            d.cfg.auto_hide=true;
            d.cfg.hide_delay_ms=0.;
            d.cfg.hide_speed=1.;
            d.cfg.music_controls=false;
            d.cfg.quick_actions=false;
            d.cfg.dock_material="glass".into();
            d.cfg.live_glass=true;
            d.backdrop=Some(crate::backdrop::Backdrop::test_source());
            d.backdrop.as_mut().unwrap().test_open_color(Color::from_rgba8(12,12,12,255));
            let mut strip=Pixmap::new(720,520).unwrap();
            for (i,p) in strip.data_mut().as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let v=if edge=="bottom" {i/720}else{i%720};
                let c=(v%160+86) as u8;
                *p=[c,c,c,255];
            }
            d.glass=Some(strip);
            for i in 0..4 {
                d.items.push(Item::new(format!("run:{i}"),format!("Test {i}"),None,1.));
            }
            d.fit_icons();
            d.fit_window();
            d.hide=1.;
            d.bitmap_clear=true;
            d.last_near=Instant::now()-Duration::from_secs(3);
            d.arm_hidden_edge();
            let p=match edge {
                "bottom"=>POINT{x:-10,y:-1},
                "left"=>POINT{x:-720,y:-10},
                _=>POINT{x:-1,y:-10},
            };
            let wait=match edge {
                "bottom"=>POINT{x:p.x,y:p.y-2},
                "left"=>POINT{x:p.x+2,y:p.y},
                _=>POINT{x:p.x-2,y:p.y},
            };
            edge_motion(wait);
            assert_eq!(count_wakes(hwnd),0);
            for _ in 0..2000 {edge_motion(p);}
            assert_eq!(count_wakes(hwnd),1);
            POINTER.set(Some((p.x as f64/d.dpi-d.win_x(),p.y as f64/d.dpi-d.win_y())));
            d.awake=false;
            d.handle(DockEv::EdgeArrival);
            assert!(d.awake && d.edge_pending && d.revealing());
            d.frame();
            let started=d.reveal_since.unwrap();
            d.reveal_since=Some(started-Duration::from_millis(121));
            assert!(!d.revealing());
            d.reveal_since=Some(Instant::now());
            d.cfg.reduce_motion=true;
            assert!(!d.revealing());
            d.cfg.reduce_motion=false;
            assert!(d.hide<0.95 && d.hide>0.5,"edge={edge}, hide={}",d.hide);
            assert!(d.surface.as_mut().unwrap().bytes().as_chunks::<4>().0.iter().any(|px|px[3]>150));
            assert_eq!(d.stage_inset().is_some(),edge=="left");
            if let Some((screen,inset))=d.stage_inset() {
                assert_eq!(screen,d.display.rect);
                assert_eq!(inset,((d.plate_h()+2.*d.bottom_gap())*d.dpi).ceil() as i32);
            }
            let stamp=d.glass_layer.as_ref().unwrap().0;
            let before=center(&d);
            let enter=d.hide;
            for _ in 0..5 {
                let prev=d.hide;
                step(&mut d);
                assert!(d.hide<prev);
                assert_eq!(d.glass_layer.as_ref().unwrap().0,stamp,"slide regenerated the lens");
                assert_eq!(center(&d),before);
            }
            // The very first visible pixel already represents the dark app.
            // A delayed live frame of that same content must not cause a fade.
            assert!(before<30, "{edge} wallpaper leaked through opening frame: {before}");
            d.backdrop.as_ref().unwrap().publish_test_strip(Color::from_rgba8(12,12,12,255));
            d.handle(DockEv::BackdropReady);
            for _ in 0..18 {
                step(&mut d);
                assert_eq!(center(&d),before);
            }
            assert!(!d.reveal_glass.active());
            d.backdrop.as_ref().unwrap().publish_test_strip(Color::from_rgba8(140,140,140,255));
            d.handle(DockEv::BackdropReady);
            for _ in 0..20 {step(&mut d);}
            assert!(center(&d)>100,"{edge} dynamic glass stopped updating");
            println!("{edge}: 2000 samples, 1 wake, first step={:.2}%, initial channel {before}, stable across 18 frames, live {}",(1.-enter)*100.,center(&d));
            d.cfg.reduce_motion=true;
            draw(&mut d,(-200.,-200.));
            assert!(d.bitmap_clear && d.hide==1. && d.surface.is_none() && d.behind.is_none());
            assert!(!d.backdrop.as_ref().unwrap().has_pixels());
            d.fullscreen=true;
            d.arm_hidden_edge();
            edge_motion(p);
            assert_eq!(count_wakes(hwnd),0);
            d.handle(DockEv::EdgeArrival);
            assert!(!d.edge_pending && !d.revealing());
        }
    });
}

// The top of an editor's light status bar sits directly in the path of a
// dark, translucent Dock. Compare the pixels a compositor emits, not just
// the centre of the internal glass texture (which never saw this boundary).
fn status_row(y: i32) -> u8 {
    if y >= 1418 { 250 } else { 10 }
}

fn opening_dock(hwnd: HWND, scale: f64) -> Dock {
    let mut d = setup(hwnd, "bottom", scale, 38.);
    d.display.rect = RECT { left: 0, top: 0, right: 2560, bottom: 1440 };
    (d.screen_w, d.screen_h, d.dpi) = d.display.dimensions();
    d.cfg.dock_gap = 5.;
    d.cfg.magnify = 1.55;
    d.cfg.magnify_speed = 1.;
    d.cfg.reduce_motion = false;
    d.cfg.follow_motion = false;
    d.cfg.auto_hide = true;
    d.cfg.hide_delay_ms = 0.;
    d.cfg.hide_speed = 1.;
    d.cfg.dock_material = "glass".into();
    d.cfg.dock_opacity = 1.;
    d.cfg.dock_tint = "none".into();
    d.cfg.reflections = false;
    d.cfg.quick_actions = true;
    d.cfg.music_controls = true;
    d.cfg.window_fan = true;
    d.cfg.snow = true;
    d.cfg.seasonal = "auto".into();
    d.cfg.live_glass = true;
    d.backdrop = Some(crate::backdrop::Backdrop::test_source());
    d.backdrop.as_mut().unwrap().test_open_rows(status_row);
    d.glass = Some(wallpaper());
    d.glass_map = (10., 10., 0., 0.);
    for i in 0..15 {
        let label = format!("App {i}");
        let mut icon = Pixmap::new(64, 64).unwrap();
        icon.fill(Color::from_rgba8(15 + i * 11, 45, 173, 255));
        let mut it = Item::new(format!("run:{i}"), label, Some(Rc::new(icon)), 1.);
        it.dot = 1.;
        it.wins.push(marker_window(hwnd));
        d.items.push(it);
    }
    d.fit_icons();
    d.fit_window();
    d.hide = 1.;
    d.bitmap_clear = true;
    d.last_near = Instant::now() - Duration::from_secs(2);
    d
}

fn opening_step(d: &mut Dock, at: (f64, f64)) {
    POINTER.set(Some(at));
    d.wake();
    d.last_t = d.clock.elapsed().as_secs_f64() - 1. / 120.;
    d.frame();
}

#[path = "dock/pacing.rs"] mod pacing;

#[test]
#[ignore = "private desktop, injected pre-show colours and synthetic pointer"]
fn fullscreen_exit_samples_only_a_hidden_window_before_its_first_visible_frame() {
    with_dock_window(|hwnd| {
        for (auto, at_edge, reduced) in [
            (false, false, false), (true, true, false), (false, false, true), (true, false, false),
        ] {
            let mut d = opening_dock(hwnd, 1.25);
            d.cfg.auto_hide = auto;
            d.cfg.reduce_motion = reduced;
            d.cfg.snow = false;
            d.hide = 0.;
            d.bitmap_clear = false;
            unsafe { let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE); }
            d.set_fullscreen(true);
            assert!(!unsafe { IsWindowVisible(hwnd) }.as_bool() && d.hidden && !d.bitmap_clear);
            d.backdrop.as_mut().unwrap().test_open_rows(|_| 27);
            // Supply the already-refreshed synthetic inventory. Mirror
            // set_fullscreen(false) without enumerating any real windows.
            d.fullscreen = false;
            d.hidden = false;
            if !auto { d.hide = 0.; }
            let at = if at_edge { (d.win_w * 0.5, d.win_h - 1. / d.dpi) } else { (-200., -200.) };
            POINTER.set(Some(at));
            d.wake();
            d.draw_frame(true);
            if auto && !at_edge {
                assert!(d.bitmap_clear && d.behind.is_none());
                assert!(d.surface.is_none());
                continue;
            }
            assert!(d.hide < 1. && !d.bitmap_clear);
            let first = &d.behind.as_ref().unwrap().3;
            assert_eq!(first.data()[0], 27, "wallpaper appeared on exit: auto={auto}, reduced={reduced}");
            assert!(!d.reveal_glass.active());
            let addr = first.data().as_ptr();
            unsafe { let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE); }
            opening_step(&mut d, at);
            assert_eq!(d.behind.as_ref().unwrap().3.data().as_ptr(), addr);
        }
    });
}

#[test]
#[ignore = "private desktop, injected strip must not be consumed"]
fn fullscreen_exit_never_probes_a_visible_or_protected_frame() {
    with_dock_window(|hwnd| {
        for (visible, fullscreen, sliding) in [
            (true, false, false), (false, true, false), (false, false, true),
        ] {
            let mut d = opening_dock(hwnd, 1.25);
            d.cfg.snow = false;
            d.cfg.auto_hide = false;
            d.cfg.fullscreen_reveal = true;
            d.fullscreen = fullscreen;
            d.hide = 0.;
            d.bitmap_clear = false;
            if sliding { d.desktop_transition(true); }
            d.backdrop.as_mut().unwrap().test_open_rows(|_| 27);
            unsafe { let _ = ShowWindow(hwnd, if visible { SW_SHOWNOACTIVATE } else { SW_HIDE }); }
            POINTER.set(Some((d.win_w * 0.5, d.win_h - 1. / d.dpi)));
            d.wake();
            d.draw_frame(true);
            assert_ne!(d.behind.as_ref().unwrap().3.data()[0], 27);
            assert!(!d.reveal_glass.needs_scene());
        }
    });
}

#[test]
#[ignore = "isolated desktop and synthetic idle Dock, no user input or display capture"]
fn desktop_return_keeps_only_control_geometry_after_releasing_the_dib() {
    with_dock_window(|hwnd| {
        let mut d = opening_dock(hwnd, 1.25);
        d.cfg.live_glass=false;
        d.cfg.snow=false;
        d.cfg.auto_hide=false;
        d.cfg.magnify=1.;
        d.hide=0.;
        d.backdrop=None;
        d.desktop_transition(true);
        unsafe { let _=ShowWindow(hwnd,SW_SHOWNOACTIVATE); }
        opening_step(&mut d, (-200.,-200.));
        d.drawn.clear();
        let bottom=d.win_h-d.bottom_gap();
        d.render(bottom-d.plate_h(),bottom);
        let before=footprint::Mask::read(&mut d).expect("visible alpha");
        assert!(!before.holes.is_empty());
        let (w,h)=((before.bounds.right-before.bounds.left)as usize,(before.bounds.bottom-before.bounds.top)as usize);
        let data=d.surface.as_mut().unwrap().bytes();
        let mut old_mask=vec![false;w*h];
        let mut seen=vec![false;w.div_ceil(12)*h.div_ceil(12)];
        for (i,_) in data.as_chunks::<4>().0.iter().enumerate().filter(|(_,p)|p[3]!=0) {
            let (x,y)=((i%w)/12*12,(i/w)/12*12);
            if !std::mem::replace(&mut seen[(y/12)*w.div_ceil(12)+x/12],true) {
                for j in y.saturating_sub(3)..(y+15).min(h) {
                    old_mask[j*w+x.saturating_sub(3)..j*w+(x+15).min(w)].fill(true);
                }
            }
        }
        let redundant=data.as_chunks::<4>().0.iter().zip(old_mask).filter(|(p,b)|p[3]==0 && *b).count();
        let ink=before.holes.iter().map(|r|r.right-r.left).sum::<i32>();
        let shade=before.shadows.iter().map(|s|s.rect.right-s.rect.left).sum::<i32>();
        assert_eq!(ink as usize,data.as_chunks::<4>().0.iter().filter(|p|p[3]!=0).count());
        assert!(redundant>0 && shade>0);
        let mut timings=[0u128;25];
        for time in &mut timings {
            let start=std::time::Instant::now();
            std::hint::black_box(footprint::Mask::scan(hwnd,before.bounds,data).unwrap());
            *time=start.elapsed().as_micros();
        }
        timings.sort_unstable();
        eprintln!("outline ink={ink} shadow={shade} former_transparent={redundant} extra_transparent=0 scan_p50_us={} scan_p95_us={}",timings[12],timings[23]);
        d.panels.beat_timer=false;
        d.awake=false;
        d.handle(DockEv::DiscardPress);
        assert!(d.surface.is_none());
        let retired=footprint::Mask::read(&mut d).expect("mask after DIB retirement");
        assert_eq!(before,retired);
        let bytes=std::mem::size_of_val(&*retired.holes)+std::mem::size_of_val(&*retired.shadows);
        assert!(!retired.shadows.is_empty());
        assert!(bytes<=148*1024);
        eprintln!("retired mask {}x{} runs={} shadow_runs={} bytes={bytes}",retired.bounds.right-retired.bounds.left,retired.bounds.bottom-retired.bounds.top,retired.holes.len(),retired.shadows.len());
        d.handle(DockEv::DiscardPress);
        assert_eq!(footprint::Mask::read(&mut d).unwrap(),before);
        // A changed size or monitor origin must invalidate stale geometry.
        d.retired_mask.as_mut().unwrap().bounds.left-=1;
        assert!(footprint::Mask::read(&mut d).is_none());
        d.retired_mask=Some(before);
        d.clear_offscreen_surfaces();
        assert!(footprint::Mask::read(&mut d).is_none());
    });
}

#[test]
#[ignore = "private desktop, synthetic glass and Dock controls"]
fn desktop_slide_holds_one_plate_then_resumes_live_glass_without_a_stale_frame() {
    with_dock_window(|hwnd| {
        let mut d = opening_dock(hwnd, 1.25);
        d.cfg.snow = false;
        d.cfg.magnify = 1.;
        d.cfg.auto_hide = false;
        d.desktop_transition(true);
        opening_step(&mut d, (-200., -200.));
        let bottom = d.win_h - d.bottom_gap();
        let paint = |d: &mut Dock| d.render(bottom - d.plate_h(), bottom);
        let region = d.behind.as_ref().unwrap().0;
        let scene = d.behind.as_ref().unwrap().3.data().as_ptr();
        assert_ne!(region, RECT::default());
        for hide in [0.75, 0.6, 0.5, 0.25, 0.4, 0.1, 0.] {
            d.hide = hide;
            d.handle(DockEv::BackdropRecheck);
            paint(&mut d);
            assert_eq!(d.behind.as_ref().unwrap().3.data().as_ptr(), scene, "re-blurred while paused");
            assert_eq!(d.backdrop.as_ref().unwrap().region(), RECT::default());
        }
        d.desktop_transition(false);
        assert_eq!(d.backdrop.as_ref().unwrap().region(), region);
        d.backdrop.as_ref().unwrap().publish_test_rows(|_| 16);
        d.handle(DockEv::BackdropReady);
        paint(&mut d);
        for _ in 0..24 { d.reveal_glass.advance(1./120., d.behind.as_ref().map(|s| &s.3)); }
        paint(&mut d);
        assert!(!d.reveal_glass.active());
        assert_eq!(d.behind.as_ref().unwrap().3.data()[0], 16);
        let before = d.surface.as_mut().unwrap().bytes().to_vec();
        let version = d.backdrop_gen;
        d.bd_due = (true, true);
        d.bd_timer = true;
        d.desktop_transition(true);
        d.backdrop.as_ref().unwrap().publish_test_rows(|_| 250);
        for _ in 0..100 {
            d.desktop_transition(true);
            for ev in [DockEv::BackdropFirst, DockEv::Backdrop(false), DockEv::Backdrop(true),
                DockEv::BackdropTick, DockEv::BackdropReady, DockEv::BackdropRecheck] {
                d.handle(ev);
            }
        }
        assert_eq!(d.bd_due, (false, false));
        assert!(!d.bd_timer);
        assert_eq!(d.backdrop_gen, version);
        d.desktop_transition(false);
        d.desktop_transition(false);
        d.handle(DockEv::BackdropReady);
        assert_eq!(d.backdrop_gen, version);
        assert_eq!(d.backdrop.as_ref().unwrap().covering(region).unwrap().data()[0], 16);
        d.drawn.clear();
        paint(&mut d);
        assert!(d.surface.as_mut().unwrap().bytes() == before, "the whole Dock must keep its colours");
        d.reveal_glass.foreground(Instant::now());
        d.backdrop.as_ref().unwrap().publish_test_rows(|_| 228);
        d.handle(DockEv::BackdropReady);
        paint(&mut d);
        assert!(d.reveal_glass.active());
        assert_eq!(d.behind.as_ref().unwrap().3.data()[0], 228);
        d.desktop_transition(true);
        d.hide = 1.;
        d.clear_offscreen_surfaces();
        d.desktop_transition(false);
        assert_eq!(d.backdrop.as_ref().unwrap().region(), RECT::default());
        assert!(!d.reveal_glass.needs_scene());
        d.fullscreen = true;
        d.cfg.fullscreen_reveal = true;
        d.hide = 0.;
        d.desktop_transition(true);
        paint(&mut d);
        d.desktop_transition(false);
        assert_eq!(d.backdrop.as_ref().unwrap().region(), region, "visible full-screen reveal");
    });
}

#[test]
#[ignore = "private desktop and synthetic strips, no screen sampling"]
fn desktop_slide_reversal_keeps_the_displayed_material_even_with_queued_pixels() {
    with_dock_window(|hwnd| {
        let mut d = opening_dock(hwnd, 1.25);
        d.cfg.snow = false;
        d.cfg.auto_hide = false;
        d.desktop_transition(true);
        opening_step(&mut d, (-200., -200.));
        d.hide = 0.;
        d.desktop_transition(false);
        let bottom = d.win_h - d.bottom_gap();
        let paint = |d: &mut Dock| d.render(bottom - d.plate_h(), bottom);
        let advance = |d: &mut Dock| d.reveal_glass.advance(1. / 120., d.behind.as_ref().map(|s| &s.3));
        let publish = |d: &mut Dock, row: fn(i32) -> u8| {
            d.backdrop.as_ref().unwrap().publish_test_rows(row);
            d.handle(DockEv::BackdropReady);
        };
        publish(&mut d, |_| 228);
        paint(&mut d);
        for _ in 0..20 { advance(&mut d); }
        paint(&mut d);
        assert_eq!(d.behind.as_ref().unwrap().3.data()[0], 228);

        // A late first trip starts fading to a dark wallpaper. The second
        // click lands mid-fade, after another delivery but before its paint.
        d.desktop_transition(true);
        let region = d.backdrop.as_ref().unwrap().region();
        d.desktop_covered();
        assert_eq!(d.backdrop.as_ref().unwrap().region(), region);
        assert!(d.backdrop.as_ref().unwrap().has_pixels());
        assert_eq!(d.behind.as_ref().unwrap().3.data()[0], 228);
        d.desktop_transition(false);
        publish(&mut d, |_| 12);
        paint(&mut d);
        for _ in 0..4 { advance(&mut d); }
        paint(&mut d);
        let shown = d.reveal_glass.scene(&d.behind.as_ref().unwrap().3);
        let addr = shown.data().as_ptr();
        let level = shown.data()[0];
        assert!((120..194).contains(&level));
        publish(&mut d, |_| 3);
        d.desktop_transition(true);
        for hide in [0., 0.22, 0.68, 0.44, 0.12, 0.] {
            d.hide = hide;
            advance(&mut d);
            paint(&mut d);
            let shown = d.reveal_glass.scene(&d.behind.as_ref().unwrap().3);
            assert_eq!(shown.data()[0], level, "old target advanced during reversal");
            assert_eq!(shown.data().as_ptr(), addr, "the visible allocation should move, not be copied");
            assert!(!d.reveal_glass.active(), "a frozen plate must not keep the frame loop alive");
        }
        assert!(!d.bd_timer);

        // Restart the worker before the end of the return cover. A frame
        // queued between repeated foreground events must survive the latter.
        d.desktop_restoring();
        d.backdrop.as_ref().unwrap().publish_test_rows(|_| 229);
        d.desktop_restoring();
        d.desktop_transition(false);
        d.handle(DockEv::BackdropReady);
        paint(&mut d);
        assert_eq!(d.behind.as_ref().unwrap().3.data()[0], 229);
        assert_eq!(d.reveal_glass.scene(&d.behind.as_ref().unwrap().3).data()[0], level);
        for _ in 0..12 { advance(&mut d); }
        assert!(!d.reveal_glass.active());
        assert!(!d.bd_timer);
    });
}

#[test]
#[ignore = "private desktop, synthetic window and old surface only"]
fn desktop_slide_first_covered_frame_can_also_be_the_return_endpoint() {
    with_dock_window(|hwnd| {
        let mut d = opening_dock(hwnd, 1.25);
        d.cfg.snow = false;
        d.cfg.auto_hide = false;
        d.hide = 0.;
        d.desktop_transition(true);
        unsafe { let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE); }
        opening_step(&mut d, (-200., -200.));
        let bottom = d.win_h - d.bottom_gap();
        d.render(bottom - d.plate_h(), bottom);
        let visible = footprint::Mask::read(&mut d).expect("visible controls");
        d.retire_surface();
        let mut pending = true;
        let mut result = Vec::new();
        // Reversal between sending the shortcut and Explorer covering
        // the foreground. The first confirmed frame is already at pos 0.
        crate::desktop_slide::moving_docks(std::iter::once(&mut d), &mut pending, true, |m| result.push(m));
        assert!(!pending);
        assert_eq!(result.len(), 1, "retiring capture lost the return mask");
        assert!(result[0] == visible);
        crate::desktop_slide::moving_docks(std::iter::once(&mut d), &mut pending, false, |_| panic!("extra mask"));
        d.desktop_transition(false);
    });
}

#[test]
#[ignore = "private desktop and two synthetic return bands only"]
fn desktop_slide_queued_trip_accepts_a_new_underlay_without_an_idle_tick() {
    with_dock_window(|hwnd| {
        let mut d = opening_dock(hwnd, 1.25);
        d.cfg.auto_hide = false;
        d.cfg.snow = false;
        d.desktop_transition(true);
        opening_step(&mut d, (-200., -200.));
        d.hide = 0.;
        let region = d.behind.as_ref().unwrap().0;
        let mut image = Pixmap::new((region.right - region.left) as u32, (region.bottom - region.top) as u32).unwrap();
        image.fill(Color::from_rgba8(215, 66, 31, 255));
        d.desktop_underlay(region, &image, &[]);
        assert!(d.bd_slide.as_ref().unwrap().seeded);
        let first = d.behind.as_ref().unwrap().3.clone();
        for _ in 0..4 { d.reveal_glass.advance(1. / 120., Some(&first)); }
        let shown = d.reveal_glass.scene(&first).data().as_ptr();
        // Repeated notices in the same trip stay idempotent.
        d.desktop_transition(true);
        assert!(d.bd_slide.as_ref().unwrap().seeded);
        // A queued trip starts before Explorer can deliver a normal end.
        d.desktop_restart();
        assert_eq!(d.bd_slide.as_ref().unwrap().region, region, "lost the visible strip");
        assert!(!d.bd_slide.as_ref().unwrap().seeded, "reused the last trip's seed");
        assert_eq!(d.behind.as_ref().unwrap().3.data().as_ptr(), shown);
        image.fill(Color::from_rgba8(31, 66, 215, 255));
        d.desktop_underlay(region, &image, &[]);
        assert!(d.bd_slide.as_ref().unwrap().seeded);
        let second = &d.behind.as_ref().unwrap().3;
        assert!(first.data() != second.data(), "ignored a different cover");
        assert_eq!(d.reveal_glass.scene(second).data().as_ptr(), shown);
        d.desktop_restoring();
        d.desktop_restart();
        assert!(!d.bd_slide.as_ref().unwrap().seeded);
        d.desktop_transition(false);
    });
}

#[test]
#[ignore = "private desktop and synthetic colour bands, no live captures"]
fn desktop_slide_verified_cover_matches_live_colour_and_hands_off_once() {
    with_dock_window(|hwnd| {
        for (scale, style, dark) in [(1.25, "glass", false), (1.5, "frost", true)] {
            let mut d = opening_dock(hwnd, scale);
            d.cfg.auto_hide = false;
            d.cfg.snow = false;
            d.cfg.dock_material = style.into();
            d.system_dark = dark;
            d.desktop_transition(true);
            opening_step(&mut d, (-200., -200.));
            d.hide = 0.;
            let region = d.behind.as_ref().unwrap().0;
            let band = RECT { left: region.left - 4, top: region.top - 6, right: region.right, bottom: region.bottom };
            let mut image = Pixmap::new((band.right - band.left) as u32, (band.bottom - band.top) as u32).unwrap();
            let tint = Color::from_rgba8(221, 132, 27, 255);
            image.fill(tint);
            let ptr = d.behind.as_ref().unwrap().3.data().as_ptr();
            let hole = RECT { left: 1, top: 0, right: 5, bottom: 7 };
            d.desktop_underlay(band, &image, &[hole]);
            assert!(!d.reveal_glass.active(), "a single missing pixel vetoes an underlay");
            d.desktop_underlay(band, &image, &[RECT { right: 4, ..hole }]);
            assert!(d.reveal_glass.active());
            let seed = d.behind.as_ref().unwrap().3.clone();
            assert_eq!(d.reveal_glass.scene(&seed).data().as_ptr(), ptr);
            assert!(seed.data()[0] > seed.data()[1] && seed.data()[1] > seed.data()[2]);
            image.fill(Color::BLACK);
            d.desktop_underlay(band, &image, &[]);
            assert!(seed.data() == d.behind.as_ref().unwrap().3.data());
            for _ in 0..6 { d.reveal_glass.advance(1. / 120., Some(&seed)); }
            d.desktop_restoring();
            d.backdrop.as_ref().unwrap().publish_test_strip(tint);
            d.desktop_restoring();
            d.handle(DockEv::BackdropReady);
            let bottom = d.win_h - d.bottom_gap();
            d.render(bottom - d.plate_h(), bottom);
            assert!(seed.data() == d.behind.as_ref().unwrap().3.data(), "return cover and WGC differ");
            for _ in 0..6 { d.reveal_glass.advance(1. / 120., Some(&seed)); }
            assert!(!d.reveal_glass.active(), "WGC restarted the cover fade");
            d.desktop_transition(false);
            assert!(!d.bd_timer);
        }
    });
}

#[test]
#[ignore="synthetic WGC input and private desktop"]
fn opening_keeps_scene_while_idle_and_honours_only_the_requested_opacity() {
    with_dock_window(|hwnd| {
        let mut d = opening_dock(hwnd, 1.25);
        let at = (d.win_w * 0.5, d.win_h - 1. / d.dpi);
        d.handle(DockEv::EdgeArrival);
        opening_step(&mut d, at);
        assert!(d.reveal_glass.needs_scene());
        let reference = d.behind.as_ref().unwrap().3.clone();
        d.release_idle_surfaces();
        assert!(d.surface.is_none() && d.over.is_none());
        assert_eq!(d.behind.as_ref().unwrap().3.data(), reference.data());
        // The delayed window has different colour conversion from the
        // desktop. Idle eviction cannot make the Dock forget its real image.
        d.backdrop.as_ref().unwrap().publish_test_rows(|y| {
            if y >= 1418 { 224 } else { 108 }
        });
        d.handle(DockEv::BackdropReady);
        opening_step(&mut d, at);
        assert_eq!(d.behind.as_ref().unwrap().3.data(), reference.data());
        assert!(d.reveal_glass.needs_scene() && !d.reveal_glass.active());
        for _ in 0..8 { opening_step(&mut d, at); }
        for (opacity, alpha) in [(1., 255_u8), (0.55, 140), (0.25, 64)] {
            d.cfg.dock_opacity = opacity;
            d.drawn.clear();
            opening_step(&mut d, at);
            let (left, top, width, height) = d.plate_box();
            let y = ((top + d.slide_offset().1 + height * 0.46) * d.dpi).round() as usize;
            let icons = d.over.as_ref().unwrap().data();
            let surface = d.surface.as_mut().unwrap();
            let row = y * surface.w as usize;
            let pixels = surface.bytes();
            let mut checked = 0;
            for x in ((left + height) * d.dpi) as usize..((left + width - height) * d.dpi) as usize {
                let offset = (row + x) * 4;
                if icons[offset + 3] != 0 { continue; }
                assert!(pixels[offset + 3].abs_diff(alpha) <= 1);
                checked += 1;
            }
            assert!(checked > 20);
        }
        d.cfg.dock_opacity = 1.;
        d.backdrop.as_ref().unwrap().publish_test_rows(|_| 180);
        d.handle(DockEv::BackdropReady);
        opening_step(&mut d, at);
        let live = &d.behind.as_ref().unwrap().3;
        assert_eq!(live.data()[0], 180, "a real app change must still update");
        d.cfg.reduce_motion = true;
        opening_step(&mut d, (-100., -100.));
        assert!(d.bitmap_clear && d.behind.is_none() && !d.reveal_glass.needs_scene());
    });
}

#[test]
#[ignore="private desktop and delayed synthetic maximized window"]
fn opening_visible_plate_crossfades_after_a_late_maximize_without_repainting_icons() {
    with_dock_window(|hwnd| {
        for scale in [1.1, 1.25, 1.5] {
            let mut d = opening_dock(hwnd, scale);
            d.cfg.snow = false;
            d.cfg.music_controls = false;
            d.cfg.quick_actions = false;
            d.cfg.auto_hide = false;
            d.backdrop.as_mut().unwrap().test_open_color(Color::from_rgba8(16,16,16,255));
            let at = (-200., -200.);
            for _ in 0..120 {
                opening_step(&mut d, at);
                if d.hide == 0. && !d.awake { break; }
            }
            d.backdrop.as_ref().unwrap().publish_test_rows(|_| 16);
            d.handle(DockEv::BackdropReady);
            opening_step(&mut d, at);
            assert_eq!(d.hide, 0.);
            let (left, top, width, height) = d.plate_box();
            let y = ((top + height * 0.48) * scale).round() as usize;
            let start = ((left + height) * scale).ceil() as usize;
            let end = ((left + width - height) * scale).floor() as usize;
            let sf = d.surface.as_mut().unwrap();
            let row = y * sf.w as usize;
            let over = d.over.as_ref().unwrap().data();
            let pixels = sf.bytes();
            let loc = (start..end).map(|x| 4 * (row + x))
                .find(|&j| over[j + 3] == 0 && pixels[j + 3] == 255 && pixels[j] < 50).unwrap();
            let base = pixels[loc];
            let overlay = d.over.as_ref().unwrap().clone();
            d.last_paint = Instant::now() - Duration::from_secs(3);
            d.reveal_glass.foreground(Instant::now() - Duration::from_millis(740));
            d.backdrop.as_ref().unwrap().publish_test_rows(|_| 241);
            d.handle(DockEv::BackdropReady);
            let mut values = vec![base];
            for _ in 0..18 {
                opening_step(&mut d, at);
                values.push(d.surface.as_mut().unwrap().bytes()[loc]);
                assert!(overlay.data() == d.over.as_ref().unwrap().data(), "static icons changed");
            }
            println!("late maximize, scale={scale} visible={values:?}");
            assert_eq!(values[0], values[1]);
            assert!(values[2] > values[1] && values[17] > 185);
            assert!(values.windows(2).all(|p| p[1] >= p[0] && p[1] - p[0] < 30));
            assert!(!d.reveal_glass.active());
        }
    });
}

#[test]
#[ignore="real Dock, synthetic desktop compositor and pointer on a private desktop"]
fn opening_composite_is_stable_across_a_bright_status_bar_and_real_hover() {
    with_dock_window(|hwnd| {
        for dpi in [1.25, 1.1, 1.5] {
            let mut d = opening_dock(hwnd, dpi);
            // A restarted Explorer can temporarily have no wallpaper image.
            if dpi == 1.1 { d.glass = None; }
            let pointer = (d.win_w / 2., d.win_h - 1. / dpi);
            d.handle(DockEv::EdgeArrival);
            let mut extrema = [(255_u8, 0_u8, 0_usize); 2];
            let mut max_scale = 1_f64;
            let mut changed_width = false;
            let mut initial_width = 0.;
            for i in 0..38 {
                if i == 5 {
                    d.backdrop.as_ref().unwrap().publish_test_rows(status_row);
                    d.handle(DockEv::BackdropReady);
                }
                let at = if i < 14 { pointer } else {
                    (pointer.0, d.win_h - d.bottom_gap() - 18.)
                };
                opening_step(&mut d, at);
                let (left, top, width, height) = d.plate_box();
                if i == 0 { initial_width = width; }
                changed_width |= width > initial_width + 12.;
                max_scale = d.items.iter().map(|it| it.scale).fold(max_scale, f64::max);
                let sy = (d.win_y() * dpi).round() as i32;
                let dy = (d.slide_offset().1 * dpi).round() as i32;
                assert!(d.surface.is_some(), "frame {i} hidden={} awake={}", d.hide, d.awake);
                let surface = d.surface.as_mut().unwrap();
                let stride = surface.w as usize * 4;
                let pixels = surface.bytes();
                let icons = d.over.as_ref().unwrap().data();
                for level in [0.35, 0.50, 0.61] {
                    let y = ((top + height * level) * dpi).round() as i32 + dy;
                    if !(0..1440).contains(&(sy + y)) { continue; }
                    let under = status_row(sy + y);
                    let slot = &mut extrema[usize::from(under == 250)];
                    let start = ((left + height) * dpi).ceil() as usize;
                    let end = ((left + width - height) * dpi).floor() as usize;
                    for x in start..end {
                        if (x as f64 / dpi - pointer.0).abs() < 123. { continue; }
                        let j = y as usize * stride + x * 4;
                        if icons[j + 3] != 0 { continue; }
                        let a = pixels[j + 3];
                        let visible = pixels[j].saturating_add(
                            ((u16::from(255 - a) * u16::from(under) + 127) / 255) as u8
                        );
                        slot.0 = slot.0.min(visible);
                        slot.1 = slot.1.max(visible);
                        slot.2 += 1;
                    }
                }
            }
            assert!(d.hovered.is_some() && max_scale > 1.35 && changed_width);
            assert!(d.controls().is_some());
            assert!(d.wall_strip.is_none(), "the desktop would be completely overwritten");
            println!("scale {dpi}, hover {max_scale:.3}, visible dark/light {extrema:?}");
            assert!(extrema.iter().all(|e| e.2 > 40));
            assert!(extrema[0].1.abs_diff(extrema[1].1) <= 2, "visible flash at {dpi}: {extrema:?}");
        }
    });
}

#[test]
#[ignore="spacing, paging and drag anchors on a private desktop"]
fn overflow_spacing_preserves_click_targets_and_pins() {
    with_dock_window(|hwnd| {
        for edge in ["bottom","left","right"] {
            for dpi in [1.,1.5,3.] {
                let mut d = crowded(hwnd,edge,dpi,48.,1.7);
                let order = d.cfg.dock_order.clone();
                let mut cap = usize::MAX;
                let mut gap = 0.;
                let inset = d.bottom_gap();
                for spacing in [50.,100.,150.,200.] {
                    d.cfg.icon_spacing=spacing;
                    d.fit_icons();
                    d.fit_window();
                    draw(&mut d,(-10.,-10.));
                    assert!(d.pages.active() && d.pages.cap <= cap && d.gap() >= gap);
                    cap = d.pages.cap;
                    gap = d.gap();
                    assert_eq!(d.bottom_gap(),inset);
                    assert_eq!(d.cfg.dock_order,order);
                    for (n,it) in d.items.iter().enumerate().filter(|(_,it)| it.page==d.pages.index) {
                        let (x,y)=tile_center(&d,n);
                        assert_eq!(d.item_at(d.along(x,y)),Some(n));
                        assert!(it.size >= 31.99);
                    }
                }
            }
        }
    });
}

#[test]
fn dock_cycles_use_exact_window_and_preserve_parked_group_ownership() {
    let h=|i:usize| HWND(i as *mut _);
    let choose=|wins:Vec<HWND>,current:HWND,cycle,active_window:HWND| {
        let Some(Act::DockClick{front,wins,active})=dock_selection(
            wins, &[1,9,2,3], current,cycle,|w|w!=active_window,|w|w==h(2)
        ) else {panic!("missing selection")};
        (front,wins,active)
    };
    let all=||vec![h(1),h(2),h(3)];
    assert_eq!(choose(all(),h(1),true,h(1)), (h(2),vec![h(2)],false));
    assert_eq!(choose(all(),h(1),false,h(1)), (h(1),all(),true));
    assert_eq!(choose(all(),h(8),true,h(3)), (h(3),all(),false));
    assert_eq!(choose(all(),h(8),true,h(0)), (h(2),all(),false));
    assert_eq!(choose(vec![h(1)],h(1),true,h(0)), (h(1),vec![h(1)],false));
    assert!(dock_selection(vec![],&[],h(0),true,|_|false,|_|false).is_none());
}

#[test]
#[ignore="isolated desktop, synthetic app icons and glass"]
fn opening_perimeter_replay_preserves_all_pixels_at_every_edge() {
    with_dock_window(|hwnd| {
        for side in ["bottom","left","right"] {
            for dpi in [1.,1.1,1.25,1.5,2.] {
                let mut d=setup(hwnd,side,dpi,38.);
                d.cfg.music_controls=false;
                d.cfg.quick_actions=false;
                d.cfg.reduce_motion=true;
                for i in 0..9 {
                    d.items.push(Item::new(format!("pin:{i}"),"Demo".into(),None,1.));
                }
                d.fit_icons();
                d.fit_window();
                draw(&mut d,(-100.,-100.));
                for opacity in [1.,0.52,0.] {
                    d.cfg.dock_opacity=opacity;
                    let bottom=d.win_h-d.bottom_gap();
                    let top=bottom-d.plate_h();
                    d.drawn.clear();
                    d.render(top,bottom);
                    let expected=d.surface.as_mut().unwrap().bytes().to_vec();
                    d.drawn.clear();
                    d.render(top,bottom);
                    let warm=d.surface.as_mut().unwrap().bytes();
                    let differences=warm.iter().zip(&expected).filter(|(a,b)|a!=b).count();
                    assert_eq!(differences,0,"cached {side} {dpi} {opacity}");
                    d.outlines=Default::default();
                    d.drawn.clear();
                    d.render(top,bottom);
                    let cold=d.surface.as_mut().unwrap().bytes();
                    let differences=cold.iter().zip(&expected).filter(|(a,b)|a!=b).count();
                    assert_eq!(differences,0,"cold {side} {dpi} {opacity}");
                }
            }
        }
    });
}

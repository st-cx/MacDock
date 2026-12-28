use super::super::{AppMenu, Item, Net, H};
use super::*;
use windows::Win32::Foundation::HWND;

fn bar(width: f64, scale: f64) -> MenuBar {
    let mut b = MenuBar::with_status(
        HWND::default(),
        true,
        false,
        true,
        (width, 720., scale),
        Some((82, false, false)),
        Net::Wifi(3),
    );
    b.profile = AppMenu::Files;
    b.clock = "10:42".into();
    b.input_text = "中".into();
    b
}

#[test]
fn menu_material_respects_hit_alpha_contrast_and_priority() {
    let mut b = bar(760., 1.25);
    let mut src = Pixmap::new(128, 72).unwrap();
    let mut pm = Pixmap::new(950, 38).unwrap();
    for light in [false, true] {
        // Include a local black or white patch opposite to the dominant tone.
        for (i, p) in src.data_mut().as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let v = if light ^ (i % 128 < 16) { 255 } else { 0 };
            p.copy_from_slice(&[v, v, v, 255]);
        }
        b.sample_frost(&src, 6);
        assert_eq!(b.dark_text, light);
        assert!(b.frost.as_ref().unwrap().data().len() <= 4096);
        b.solid_dark = !light;
        for style in MenuMaterial::OPTIONS {
            b.material = style;
            b.over_app = false;
            b.solid_mix = 0.;
            assert_eq!(b.text_dark(), light);
            pm.fill(Color::TRANSPARENT);
            b.paint_background(&mut pm);
            for p in pm.data().as_chunks::<4>().0.iter().take(950 * 37) {
                assert!(p[3] > 0);
                if style == MenuMaterial::Original {
                    assert_eq!(*p, [0, 0, 0, 1]);
                } else if light {
                    // Against pure black, in the least favourable channel.
                    assert!(p[..3].iter().all(|v| *v >= 120), "{style:?} {p:?}");
                } else {
                    // White is the least favourable background for white text.
                    assert!(
                        p[..3].iter().all(|v| *v + (255 - p[3]) <= 116),
                        "{style:?} {p:?}"
                    );
                }
            }
            b.solid_mix = 1.;
            b.paint_background(&mut pm);
            let v = if light { 246 } else { 30 };
            assert!(pm
                .data()
                .as_chunks::<4>()
                .0
                .iter()
                .all(|p| *p == [v, v, v, 255]));
            b.over_app = true;
            b.paint_background(&mut pm);
            assert!(!b.text_dark());
            assert!(pm.pixels().iter().all(|p| p.alpha() == 235));
        }
    }
}

#[test]
fn menu_material_changes_replace_the_hover_base_and_preserve_clicks() {
    let mut b = bar(768., 1.25);
    b.light.base = Pixmap::new(960, 38);
    b.dirty = false;
    b.set_material(MenuMaterial::Frosted);
    assert!(b.light.base.is_none() && b.dirty);
    // The settings change works before the first wallpaper arrives.
    let mut pm = Pixmap::new(960, 38).unwrap();
    b.paint_background(&mut pm);
    assert!(pm.pixels().iter().all(|p| p.alpha() >= 158));
    b.dirty = false;
    b.set_material(MenuMaterial::Frosted);
    assert!(!b.dirty);
    b.set_material(MenuMaterial::Original);
    assert!(b.dirty);
    b.solid_mix = 0.4;
    b.paint_background(&mut pm);
    assert!(pm.pixels().iter().all(|p| p.alpha() == 102));
}

// Stand-in for both the visible synthetic desktop and its existing 128px sample.
fn wallpaper(w: u32, h: u32, light: bool) -> Pixmap {
    let mut image = Pixmap::new(w, h).unwrap();
    for (i, p) in image
        .data_mut()
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .enumerate()
    {
        let x = (i as u32 % w) as f32 / w as f32;
        let y = (i as u32 / w) as f32 / h as f32;
        let wave = (x * 20. + 0.9 * y).sin();
        let arc = (x * 6. - 0.6 * y).cos();
        let band = if (x * 55. + 2. * y).sin() > 0.65 {
            1.
        } else {
            0.
        };
        let value = if light { 193. } else { 53. };
        let l = value + wave * 18. + band * 21.;
        p.copy_from_slice(&[
            (l + 32. + arc * 13.) as u8,
            (l + arc * 21.) as u8,
            (l - 3. - arc * 45.) as u8,
            255,
        ]);
    }
    image
}

#[test]
#[ignore = "synthetic status items, no desktop or application windows"]
fn menu_material_preview_and_narrow_layout() {
    let _apt = crate::fly_wifi::mta();
    crate::i18n::set("zh-CN");
    for (width, dpi) in [
        (520., 1.),
        (640., 1.25),
        (740., 1.5),
        (1024., 1.25),
        (1920., 2.),
    ] {
        let mut b = bar(width, dpi);
        let (w, h) = (b.px(width) as u32, b.px(H) as u32);
        let row = h + 42;
        let mut output = Pixmap::new(w, row * 8).unwrap();
        let mut y = 0;
        let mut layout = Vec::new();
        for light in [true, false] {
            b.sample_frost(&wallpaper(128, 4, light), 4);
            b.solid_dark = !light;
            let wall = wallpaper(w, h, light);
            for (style, name) in
                MenuMaterial::OPTIONS
                    .into_iter()
                    .zip(["原样", "磨砂玻璃", "轻透", "纯色"])
            {
                b.material = style;
                b.layout();
                assert!(b.slots.iter().any(|s| s.item == Item::Clock));
                let mut now = Vec::new();
                for (i, slot) in b.slots.iter().enumerate() {
                    assert!(slot.x >= 0. && slot.x + slot.w <= width);
                    assert_eq!(b.slot_at(b.px(slot.x + slot.w / 2.)), Some(i));
                    assert!(b.slots[i + 1..]
                        .iter()
                        .all(|s| s.x + s.w <= slot.x || slot.x + slot.w <= s.x));
                    now.push((slot.item, slot.x, slot.w));
                }
                if layout.is_empty() {
                    layout = now;
                } else {
                    assert!(layout == now);
                }
                let strip = b.draw_strip(w, h);
                assert!(strip.pixels().iter().all(|p| p.alpha() > 0));
                if width != 1024. {
                    continue;
                }
                let mut backing = Pixmap::new(w, row).unwrap();
                backing.fill(Color::from_rgba8(41, 32, 28, 255));
                let opts = PixmapPaint::default();
                let identity = Transform::identity();
                backing.draw_pixmap(0, 0, wall.as_ref(), &opts, identity, None);
                backing.draw_pixmap(0, 0, strip.as_ref(), &opts, identity, None);
                b.draw_text(&mut backing, name, b.font(500), 22., h as f32 + 20.);
                output.draw_pixmap(0, y, backing.as_ref(), &opts, identity, None);
                y += row as i32;
            }
        }
        if width == 1024. {
            let path = format!("{}/target/menu-materials.png", env!("CARGO_MANIFEST_DIR"));
            assert!(gfx::save_png(
                &path,
                output.width(),
                output.height(),
                output.data()
            ));
        }
    }
    crate::i18n::set("en");
}

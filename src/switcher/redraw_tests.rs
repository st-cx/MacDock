//! Synthetic input only. The real pointer, clipboard, and input desktop are never changed.
use super::tests::demo;
use super::*;
fn fixture(n: usize, scale: f32, cell: f32) -> Switcher {
    let mut s = demo();
    s.vis = n;
    s.s = scale;
    s.cell = cell * scale;
    s.search = true;
    let w = (2. * (MARGIN + PAD) * scale + s.cell * n as f32).ceil() as u32;
    let h = ((2. * MARGIN + PAD * 1.5 + NAME_H) * scale + s.cell).ceil() as u32;
    s.size = (w, h);
    s.icon_px = (s.cell * ICON / (ICON + 2. * CELL_PAD)).round() as u32;
    for i in 0..n {
        let name = match i % 3 {
            0 => format!("文件资源管理器 · {i}"),
            1 => format!("Terminal {i}"),
            _ => format!("A long window title for a text editor with project name {i}"),
        };
        let key = i.to_string();
        s.apps.push(App {
            key: key.clone(),
            name,
            icon: key,
            wins: vec![],
            pids: vec![],
        });
    }
    s
}

fn center(s: &Switcher, i: usize) -> (i32, i32) {
    let (x, y) = s.cell_origin(i);
    ((x + s.cell / 2.).round() as i32, (y + s.cell / 2.).round() as i32)
}
#[test]
fn hover_responds_immediately_and_glides_continuously_on_reversal() {
    let mut s = fixture(19, 1.25, 74.25);
    let mut now = Instant::now();
    s.pointer = Some(center(&s, 1));
    s.sel = 3;
    s.shown_at = Some(now);
    s.slide = Some(Glide::key(s.cell_origin(0).0, now));
    assert!(!s.point_at(center(&s, 1), now, true));
    assert_eq!(s.sel, 3);
    assert!(s.animating(now));
    for i in [8, 2, 18, 0, 2, 1, 0, 8, 2, 13] {
        now += Duration::from_millis(9);
        let p = center(&s, i);
        let before = s.highlight_x(now);
        assert!(s.point_at(p, now, true));
        assert_eq!(s.sel, i);
        assert_eq!(s.highlight_x(now), before);
        assert!(s.animating(now));
        let next = now + Duration::from_millis(4);
        let to = s.cell_origin(i).0;
        let v = (s.highlight_x(next)-before)/(to-before);
        assert!((0.1..0.45).contains(&v),"{v}");
        let start = s.slide.unwrap().at;
        assert!(!s.point_at((p.0+1,p.1), next, true));
        assert_eq!(s.slide.unwrap().at, start);
        assert_eq!(s.highlight_x(now + Duration::from_millis(80)),to);
    }
    assert!(s.shown_at.is_some()); // no flash to full alpha during entrance
    assert!(!s.animating(now + Duration::from_millis(100)));
    assert!(!s.point_at((-10, -10), now, true));
    s.shown = false;
    assert!(!s.point_at(center(&s, 0), now, true));
    assert_eq!(s.sel, 13);
}

#[test]
fn adjacent_glide_has_intermediate_frames_and_honors_reduce_motion() {
    let mut s = fixture(5, 2., 68.);
    let now = Instant::now();
    let a = s.cell_origin(0).0;
    let b = s.cell_origin(1).0;
    assert!(s.point_at(center(&s, 1), now, true));
    let mut last = a;
    for t in [4,8,16,24,40,50,60,70] {
        let x = s.highlight_x(now+Duration::from_millis(t));
        assert!(last < x && x < b);
        last = x;
    }
    assert_eq!(s.highlight_x(now+Duration::from_millis(78)), b);
    assert!(s.point_at(center(&s, 3), now, false));
    assert!(!s.animating(now));
    assert_eq!(s.highlight_x(now),s.cell_origin(3).0);
}

fn build(n: usize, scale: f32, cell: f32) -> Switcher {
    let mut s = fixture(n, scale, cell);
    let panel = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_LAYERED | WS_EX_NOACTIVATE,
            w!("STATIC"),
            w!("switcher-test"),
            WS_POPUP,
            0,
            0,
            1,
            1,
            HWND::default(),
            HMENU::default(),
            GetModuleHandleW(None).unwrap(),
            None,
        )
        .unwrap()
    };
    s.hwnd = panel;
    for (i, a) in s.apps.iter().enumerate() {
        let mut img = Pixmap::new(s.icon_px, s.icon_px).unwrap();
        for (j, p) in img.data_mut().as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let k = (i * 27 + j / s.icon_px as usize + j) as u8;
            p.copy_from_slice(&[k, 255 - k, k / 2, 255]);
        }
        s.icons.insert(
            a.icon.clone(),
            Icon {
                name: a.name.clone(),
                src: String::new(),
                exe: None,
                pm: Some(img),
                px: s.icon_px,
                asked: s.icon_px,
            },
        );
    }
    let mut bg = Pixmap::new(s.size.0, s.size.1).unwrap();
    bg.fill(Color::from_rgba8(41, 53, 67, 241));
    s.glass = Some(bg);
    s.render();
    unsafe {
        let _ = ShowWindow(panel, SW_SHOWNOACTIVATE);
    }
    s
}

fn verify(s: &mut Switcher, now: Instant) {
    let mut pm = s.glass.as_ref().unwrap().clone();
    s.draw(&mut pm.as_mut(), now, &redraw::Damage::default());
    let data = s.surface.as_mut().unwrap().bytes();
    if let Some(i) = data.iter().zip(pm.data()).position(|(a, b)| a != b) {
        panic!(
            "cell {} at scale {} differs at ({}, {}) {} vs {}",
            s.sel,
            s.s,
            i / 4 % s.size.0 as usize,
            i / 4 / s.size.0 as usize,
            data[i],
            pm.data()[i]
        );
    }
}

fn done(mut s: Switcher) {
    s.end();
    assert!(s.labels.is_empty() && s.surface.is_none() && s.frame.is_none());
    unsafe {
        DestroyWindow(s.hwnd).unwrap();
    }
}

#[test]
#[ignore = "private desktop, real layered window and pixel checks"]
fn switcher_partial_paint_matches_full_at_mixed_dpi() {
    let _desktop = crate::desktop_tests::Desktop::isolated();
    for (scale, cell) in [(1., 106.), (1.25, 77.3), (1.5, 61.7), (2., 40.)] {
        let mut s = build(8, scale, cell);
        let mut now = Instant::now();
        for i in [6, 1, 7, 2, 1, 0] {
            assert!(s.point_at(center(&s, i),now,true));
            s.ensure_label();
            for delay in [0,4,10,16,29] {
                let frame = now + Duration::from_millis(delay);
                let mut sf = s.surface.take().unwrap();
                s.paint_frame(&mut sf, frame);
                s.surface = Some(sf);
                verify(&mut s, frame);
            }
            now += Duration::from_millis(31);
        }
        s.sel = 7;
        s.slide = Some(Glide::key(s.cell_origin(0).0, now));
        let halfway = now + Duration::from_millis(22);
        s.ensure_label();
        let mut sf = s.surface.take().unwrap();
        s.paint_frame(&mut sf, halfway);
        s.surface = Some(sf);
        verify(&mut s, halfway);
        s.point_at(center(&s, 1),halfway,false);
        s.render();
        verify(&mut s, halfway);
        done(s);
    }
}

#[test]
#[ignore = "private desktop. Use release mode for meaningful timing"]
fn switcher_pointer_latency() {
    let _desktop = crate::desktop_tests::Desktop::isolated();
    for (n, scale, cell) in [(16, 1.5, 90.), (24, 2., 73.25)] {
        let mut s = build(n, scale, cell);
        let count = if cfg!(debug_assertions) { 6 } else { 400 };
        for partial in [false, true] {
            let mut samples = Vec::new();
            for j in 1..=count + n {
                let i = (j * 7) % n;
                let p = center(&s, i);
                if !partial {
                    s.frame = None;
                }
                ANIMATING.store(true, Ordering::Relaxed);
                let start = Instant::now();
                assert!(s.point_at(p,start,true));
                s.render();
                if j > n {
                    samples.push(start.elapsed().as_micros());
                }
                assert_eq!(s.sel, i);
                assert_eq!(s.highlight_x(start+Duration::from_millis(80)),s.cell_origin(i).0);
            }
            samples.sort_unstable();
            println!(
                "switcher n={n} scale={scale} partial={partial} samples={count} us p50={} p95={} p99={} max={}",
                samples[count / 2],
                samples[count * 95 / 100],
                samples[count * 99 / 100],
                samples[count - 1]
            );
            let end = Instant::now()+Duration::from_millis(100);
            let mut sf = s.surface.take().unwrap();
            s.paint_frame(&mut sf, end);
            s.surface = Some(sf);
            verify(&mut s, end);
            ANIMATING.store(false, Ordering::Relaxed);
        }
        done(s);
    }
}

#[test]
#[ignore = "synthetic hover comparison, isolated desktop"]
fn compare_switcher_native_motion() {
    let _desktop = crate::desktop_tests::Desktop::isolated();
    crate::flyout::set_motion(true);
    for (n, scale, cell) in [(16usize, 1.5, 90.), (24, 2., 73.25)] {
        let mut s = build(n, scale, cell);
        let count = 400;
        // Keep animation timing local: no pacer or messages to Explorer.
        let mut samples = Vec::with_capacity(count);
        let mut immediate = 0;
        for j in 1..=count + n {
            let i = (j * 7) % n;
            let p = center(&s, i);
            ANIMATING.store(true, Ordering::Relaxed);
            let start = Instant::now();
            assert!(s.point_to(p));
            s.render();
            let spent = start.elapsed().as_micros();
            if j > n {
                samples.push(spent);
                if (s.highlight_x(Instant::now()) - s.cell_origin(i).0).abs() <= 0.5 {
                    immediate += 1;
                }
            }
            assert_eq!(s.sel, i);
            ANIMATING.store(false, Ordering::Relaxed);
        }
        samples.sort_unstable();
        println!(
            "MDHOVER {n} {scale} {count} {} {} {} {} {immediate}",
            samples[count / 2],
            samples[count * 95 / 100],
            samples[count * 99 / 100],
            samples[count - 1]
        );
        unsafe {
            DestroyWindow(s.hwnd).unwrap();
        }
    }
}

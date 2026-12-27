//! Real fan renderer and synthetic windows only. No screen capture.
use super::*;
use windows::Win32::Graphics::{
    Dwm::DwmFlush,
    Gdi::{MonitorFromRect, MONITOR_DEFAULTTONULL},
};

struct Fixture(HWND);
impl Drop for Fixture {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.0);
        }
    }
}

unsafe fn fixture(x: i32, y: i32, w: i32, h: i32) -> Fixture {
    let raw = Fixture(
        CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_LAYERED | WS_EX_NOACTIVATE,
            w!("STATIC"),
            w!("Fan fixture"),
            WS_POPUP,
            x,
            y,
            w,
            h,
            None,
            None,
            None,
            None,
        )
        .unwrap(),
    );
    let mut rect = RECT::default();
    GetWindowRect(raw.0, &mut rect).unwrap();
    assert!(MonitorFromRect(&rect, MONITOR_DEFAULTTONULL).0.is_null());
    raw
}

fn panel(
    canvas: &mut tiny_skia::PixmapMut,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    r: f32,
    rgb: (u8, u8, u8),
) {
    let path = gfx::rrect(x, y, w, h, r).unwrap();
    canvas.fill_path(
        &path,
        &paint_rgba(rgb.0, rgb.1, rgb.2, 255),
        FillRule::Winding,
        Transform::identity(),
        None,
    );
}

fn sample(canvas: &mut tiny_skia::PixmapMut, a: bool) {
    let width = canvas.width() as f32;
    let height = canvas.height() as f32;
    canvas.fill(Color::from_rgba8(255, 253, 250, 255));
    panel(canvas, 0., 0., width, 43., 0.5, (225, 230, 239));
    for (i, v) in [(248, 112, 100), (241, 181, 63), (46, 190, 121)]
        .iter()
        .enumerate()
    {
        panel(canvas, 17. + i as f32 * 23., 15., 13., 13., 6.5, *v);
    }
    if a {
        panel(canvas, 0., 43., 162., height - 43., 1., (229, 236, 245));
        for i in 0..8 {
            let y = 65. + i as f32 * 42.;
            if i == 2 {
                panel(canvas, 8., y - 8., 146., 36., 9., (71, 131, 232));
            }
            panel(canvas, 18., y, 18., 18., 5., (133, 174, 234));
            panel(
                canvas,
                46.,
                y + 5.,
                94.,
                8.,
                4.,
                if i == 2 {
                    (255, 255, 255)
                } else {
                    (120, 137, 156)
                },
            );
        }
        panel(canvas, 195., 69., 170., 17., 8., (44, 57, 79));
        for i in 0..5 {
            let y = 117. + i as f32 * 55.;
            panel(canvas, 195., y, width - 225., 41., 9., (232, 237, 245));
            panel(
                canvas,
                208.,
                y + 14.,
                130. + 10. * i as f32,
                10.,
                5.,
                (103, 119, 143),
            );
            panel(
                canvas,
                width - 83.,
                y + 8.,
                41.,
                24.,
                12.,
                if i % 2 == 0 {
                    (40, 142, 251)
                } else {
                    (181, 192, 204)
                },
            );
            panel(
                canvas,
                width - if i % 2 == 0 { 64. } else { 80. },
                y + 11.,
                18.,
                18.,
                9.,
                (255, 255, 255),
            );
        }
    } else {
        panel(canvas, 0., 43., width, height - 43., 1., (26, 40, 69));
        panel(canvas, 20., 62., width - 40., 191., 9., (46, 100, 162));
        panel(canvas, 20., 194., width - 40., 59., 1., (26, 110, 126));
        panel(canvas, 425., 101., 68., 68., 34., (250, 218, 135));
        for i in 0..8 {
            let x = 22. + i as f32 * 86.;
            panel(canvas, x, 272., 81., 40., 6., (93, 115, 231));
            panel(canvas, x, 320., 81., 21., 5., (51, 185, 155));
        }
        panel(canvas, 182., 135., 344., 158., 15., (251, 252, 255));
        panel(canvas, 253., 165., 202., 13., 6., (64, 80, 109));
        panel(canvas, 232., 198., 244., 11., 5., (218, 227, 240));
        panel(canvas, 232., 198., 158., 11., 5., (64, 132, 234));
        panel(canvas, 294., 239., 120., 32., 10., (37, 117, 241));
    }
}

#[test]
#[ignore = "opt-in off-screen fixture using two synthetic minimized windows"]
fn offscreen_rotated_and_framed_cards() {
    assert_eq!(
        std::env::var("MACDOCK_TEST_OFFSCREEN_FAN").as_deref(),
        Ok("1")
    );
    let _apt = crate::fly_wifi::mta();
    gfx::load_fonts();
    unsafe {
        let _ = windows::Win32::UI::HiDpi::SetThreadDpiAwarenessContext(
            windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        );
        let x = GetSystemMetrics(SM_XVIRTUALSCREEN) - 6000;
        let y = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let screen = RECT {
            left: x,
            top: y,
            right: x + 1900,
            bottom: y + 1100,
        };
        let anchor = RECT {
            left: x + 900,
            top: y + 950,
            right: x + 980,
            bottom: y + 1030,
        };
        let mut clients = Vec::new();
        for (i, (w, h)) in [(600, 440), (720, 440)].into_iter().enumerate() {
            let xx = x + 2000 + i as i32 * 800;
            let window = fixture(xx, y, w, h);
            let mut surf = Surface::new(w as u32, h as u32).unwrap();
            sample(&mut surf.pixmap(), i == 0);
            surf.present(window.0, xx, y);
            SetWindowPos(
                window.0,
                HWND_BOTTOM,
                0,
                0,
                0,
                0,
                SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_NOMOVE | SWP_NOSIZE,
            )
            .unwrap();
            clients.push(window);
        }
        for _ in 0..3 {
            DwmFlush().unwrap();
        }
        for c in &clients {
            let _ = ShowWindow(c.0, SW_SHOWMINNOACTIVE);
        }
        for _ in 0..3 {
            DwmFlush().unwrap();
        }
        let host = fixture(x, y, 1, 1);
        let mut fan = Fan {
            hwnd: host.0,
            cards: Vec::new(),
            s: 1.25,
            pos: (0, 0),
            size: (1, 1),
            pivot: (0., 0.),
            anchor,
            low: 0.,
            open: 1.,
            closing: false,
            motion: true,
            pressed_close: None,
            hovered: None,
            top: None,
            off_since: None,
            last: Instant::now(),
            dock: 0,
            side: 0,
            surface: None,
            pitch: 0.,
            drawn: false,
        };
        let mut times = Vec::new();
        for i in 0..6 {
            let framed = i % 2 == 1;
            if !framed {
                // Exactly the same device hint and remaining dwell as fan_tick.
                crate::backdrop::card_sheet::prepare();
                std::thread::sleep(std::time::Duration::from_millis(240));
            }
            let begin = Instant::now();
            fan.start(
                Request {
                    key: "test".into(),
                    icon: None,
                    anchor,
                    monitor: screen,
                    scale: 1.25,
                    motion: true,
                    side: 0,
                    dock: 0,
                    wins: vec![
                        (
                            clients[1].0 .0 as isize,
                            std::process::id(),
                            "视频导出".into(),
                        ),
                        (
                            clients[0].0 .0 as isize,
                            std::process::id(),
                            "偏好设置".into(),
                        ),
                    ],
                },
                REVISION.load(Ordering::Acquire),
                framed,
            );
            let elapsed = begin.elapsed().as_secs_f32() * 1000.;
            times.push(elapsed);
            assert_eq!(fan.cards.len(), 2);
            assert_eq!(
                fan.pitch > 0.,
                framed,
                "unexpected inset fallback at iteration {i} in {elapsed}ms"
            );
            assert!(fan.cards.iter().all(|c| c.live.is_some() == framed));
            fan.open = 1.;
            fan.render();
            assert_eq!(fan.pose(0).angle == 0., framed);
            let mut bounds = RECT::default();
            GetWindowRect(host.0, &mut bounds).unwrap();
            assert!(MonitorFromRect(&bounds, MONITOR_DEFAULTTONULL).0.is_null());
            assert!(clients.iter().all(|c| IsIconic(c.0).as_bool()));
            if i < 2 {
                let rendered = crate::backdrop::card_sheet::inspect_fixture(
                    host.0,
                    fan.size.0 as i32,
                    fan.size.1 as i32,
                )
                .expect("only own fixture");
                for j in 0..2 {
                    let pose = fan.pose(j);
                    let (w, h) = fan.card_size(j);
                    for f in [0.09, 0.25, 0.44] {
                        let mut pt = Point::from_xy(w * f, h * 0.32);
                        transform(&pose, w, h).map_points(std::slice::from_mut(&mut pt));
                        let rgb = rendered.pixel(pt.x as u32, pt.y as u32).unwrap();
                        assert!(
                            rgb.alpha() > 240 && rgb.red().max(rgb.blue()).max(rgb.green()) > 95,
                            "empty card {j} sample {f}: {rgb:?}"
                        );
                    }
                }
                let mut out = Pixmap::new(fan.size.0, fan.size.1).unwrap();
                out.fill(Color::from_rgba8(245, 241, 235, 255));
                out.draw_pixmap(
                    0,
                    0,
                    rendered.as_ref(),
                    &PixmapPaint::default(),
                    Transform::identity(),
                    None,
                );
                let file = if framed { "framed" } else { "tilted" };
                let path = format!("{}/target/fan-{file}.png", env!("CARGO_MANIFEST_DIR"));
                assert!(gfx::save_png(&path, out.width(), out.height(), out.data()));
            }
            fan.hovered = Some(0);
            fan.top = Some(0);
            fan.cards[0].lift = 1.;
            fan.render();
            assert!(fan.pose(0).y < fan.rest_pose(0).y);
            fan.finish();
            assert!(fan.cards.is_empty() && fan.surface.is_none());
            for _ in 0..4 {
                DwmFlush().unwrap();
            }
        }
        println!("six alternating opens ms {times:?}");
    }
}

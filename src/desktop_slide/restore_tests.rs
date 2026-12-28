//! Exercise the actual restore bridge on a non-input desktop. The readback
//! callback draws synthetic pixels and never opens the screen DC or sends Win+D.
use super::*;
use crate::overlay::{
    set_docks,
    tests::{above, layer},
};
use windows::Win32::{Foundation::COLORREF, Graphics::Gdi::*};

fn intersects(a: RECT, b: RECT) -> bool {
    a.left < b.right && a.right > b.left && a.top < b.bottom && a.bottom > b.top
}

fn fill_at(dc: HDC, x: i32, y: i32, bounds: RECT) -> bool {
    unsafe {
        let brush = CreateSolidBrush(COLORREF(0x00974a2a));
        let ok = FillRect(
            dc,
            &RECT {
                left: x,
                top: y,
                right: x + width(bounds),
                bottom: y + height(bounds),
            },
            brush,
        ) != 0;
        let _ = DeleteObject(brush);
        ok
    }
}
fn fill(bounds: RECT) -> Option<Hold> {
    Hold::paint(bounds, |dc, _, _| fill_at(dc, 0, 0, bounds))
}

unsafe fn show(h: HWND, r: RECT) {
    SetWindowPos(
        h,
        HWND_TOPMOST,
        r.left,
        r.top,
        width(r),
        height(r),
        SWP_NOACTIVATE | SWP_SHOWWINDOW,
    )
    .unwrap();
}

const SCREEN: RECT = RECT {
    left: 0,
    top: 0,
    right: 800,
    bottom: 560,
};
const DOCK: RECT = RECT {
    left: 45,
    top: 438,
    right: 755,
    bottom: 560,
};

fn route(h: HWND) -> Route {
    Route {
        hwnd: h,
        pid: std::process::id(),
        bounds: SCREEN,
        screen: SCREEN,
        dx: 805,
        dy: 0,
    }
}

fn flight(h: HWND) -> Plane {
    let plane = Plane::new(SCREEN, &[route(h)]).expect("synthetic DWM source");
    plane.paint(0.);
    crate::overlay::show_below_dock(plane.hwnd);
    plane
}

#[test]
#[ignore = "private desktop, synthetic dock and client, no screen capture or keyboard input"]
fn second_press_excludes_the_entire_moving_dock() {
    let _desk = crate::desktop_tests::Desktop::isolated();
    unsafe {
        let (source, dock) = (layer(), layer());
        show(source, SCREEN);
        set_docks([dock].into_iter());
        for edge in [
            DOCK,
            RECT {
                left: 0,
                top: 21,
                right: 108,
                bottom: 536,
            },
            RECT {
                left: 687,
                top: 14,
                right: 800,
                bottom: 553,
            },
        ] {
            show(dock, edge);
            let mut plane = flight(source);
            let mut sampled = None;
            plane.bridge_with(&[], |dc, x, y, r| {
                sampled = Some(r);
                fill_at(dc, x, y, r)
            });
            let r = sampled.expect("use a stable patch for the application");
            assert!(
                !intersects(r, edge),
                "baked the Dock into the return layer: {r:?} {edge:?}"
            );
            assert!(width(r) * height(r) > width(SCREEN) * height(SCREEN) / 2);
            plane.retire_live();
            assert!(plane.hold.is_some() && above(dock, plane.hwnd));
            assert_eq!(
                plane.images.len(),
                1,
                "the excluded strip needs a live source"
            );
            assert!(IsWindowVisible(plane.hwnd).as_bool());
            // The Dock may hide or change magnification while the still fades.
            let _ = ShowWindow(dock, SW_HIDE);
            for alpha in [255, 206, 104, 31, 0] {
                plane.fade(alpha);
            }
        }
        set_docks(std::iter::empty());
        DestroyWindow(dock).unwrap();
        DestroyWindow(source).unwrap();
    }
}

#[test]
#[ignore = "private desktop, synthetic clients, no screen capture or keyboard input"]
fn a_complete_cover_retires_live_images_and_a_failed_cover_does_not() {
    let _desk = crate::desktop_tests::Desktop::isolated();
    unsafe {
        let source = layer();
        show(source, SCREEN);
        for failed in [true, false] {
            let mut plane = flight(source);
            plane.bridge_with(&[], |dc, x, y, r| !failed && fill_at(dc, x, y, r));
            plane.retire_live();
            assert_eq!(plane.images.is_empty(), !failed);
            assert_eq!(plane.hold.is_some(), !failed);
            assert_eq!(IsWindowVisible(plane.hwnd).as_bool(), failed);
            plane.fade(120);
        }
        DestroyWindow(source).unwrap();
    }
}

#[test]
#[ignore = "private desktop, synthetic click reversals, no desktop capture"]
fn reversal_reuses_only_the_correct_patch_at_the_endpoint() {
    let _desk = crate::desktop_tests::Desktop::isolated();
    unsafe {
        let (source, dock) = (layer(), layer());
        show(source, SCREEN);
        show(dock, DOCK);
        set_docks([dock].into_iter());
        let bounds = RECT {
            bottom: DOCK.top,
            ..SCREEN
        };
        let mark = COLORREF(0x00974a2a);
        for round in 0..24 {
            let mut plane = flight(source);
            let mut client = route(source);
            if round % 3 == 1 {
                client.pid += 1;
            }
            let layer = fill(bounds).unwrap();
            let first = layer.hwnd;
            plane.departing = Some(Departing {
                layer,
                route: client,
            });
            plane.paint(0.48);
            if round % 3 != 2 {
                plane.paint(0.);
            }
            let mut copies = 0;
            plane.bridge_with(&[], |dc, x, y, r| {
                copies += 1;
                assert_eq!(r, bounds);
                fill_at(dc, x, y, r)
            });
            let reused = round % 3 == 0;
            assert_eq!(copies, usize::from(!reused));
            plane.retire_live();
            let held = plane.hold.as_ref().unwrap().hwnd;
            assert_eq!(held == first, reused);
            assert_eq!(IsWindow(first).as_bool(), reused);
            assert!(above(dock, held) && above(held, plane.hwnd));
            let dc = GetDC(held);
            assert_eq!(GetPixel(dc, 17, 48), mark);
            ReleaseDC(held, dc);
            drop(plane);
            assert!(!IsWindow(held).as_bool());
        }
        set_docks(std::iter::empty());
        DestroyWindow(dock).unwrap();
        DestroyWindow(source).unwrap();
    }
}

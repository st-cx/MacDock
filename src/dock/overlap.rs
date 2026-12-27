//! Intelligent hiding uses the resting footprint, independent of animation,
//! hover magnification, hidden offset and transient labels.
use super::*;
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS};

fn intersects(a: RECT, b: RECT) -> bool {
    a.left.max(b.left) < a.right.min(b.right) && a.top.max(b.top) < a.bottom.min(b.bottom)
}

fn covers(h: HWND, plate: RECT) -> bool {
    unsafe {
        if h.0.is_null() || !IsWindowVisible(h).as_bool() || IsIconic(h).as_bool() {
            return false;
        }
        let mut r = RECT::default();
        if GetWindowRect(h, &mut r).is_err() || !intersects(r, plate) {
            return false;
        }
        let mut cloaked = 0u32;
        if DwmGetWindowAttribute(h, DWMWA_CLOAKED, (&mut cloaked as *mut u32).cast(), 4).is_ok() && cloaked != 0
        {
            return false;
        }
        let _ = DwmGetWindowAttribute(
            h,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&mut r as *mut RECT).cast(),
            std::mem::size_of::<RECT>() as u32,
        );
        intersects(r, plate)
    }
}

fn footprint(
    edge: DockEdge,
    origin: (f64, f64),
    span: f64,
    plate: (f64, f64, f64, f64),
    length: f64,
    dpi: f64,
) -> RECT {
    let (x, y, w, h) = plate;
    let margin = (span - length) * 0.5;
    let (x, y, w, h) = if edge.vertical() {
        (x, margin, w, length)
    } else {
        (margin, y, length, h)
    };
    let (x, y) = (origin.0 + x, origin.1 + y);
    let px = |v: f64| (v * dpi).round() as i32;
    RECT {
        left: px(x),
        top: px(y),
        right: px(x + w),
        bottom: px(y + h),
    }
}

pub(super) fn slides(auto: bool, intelligent: bool, covered: bool, fullscreen: bool) -> bool {
    fullscreen || if intelligent { covered } else { auto }
}

impl Dock {
    // Reuse the current window catalog. Only called on a geometry change, a
    // settings change or a regular refresh, never during drawing or dragging.
    pub(crate) fn check_overlap(&mut self) {
        if !self.cfg.overlap_hide || self.fullscreen {
            self.covered = false;
            return;
        }
        let span = if self.edge().vertical() {
            self.win_h
        } else {
            self.win_w
        };
        let length = self
            .pages
            .length(span, self.width(|_| 1.) + self.along_pad() * 2.);
        let plate = footprint(
            self.edge(),
            (self.win_x(), self.win_y()),
            span,
            self.plate_box(),
            length,
            self.dpi,
        );
        let covered = self
            .items
            .iter()
            .filter(|it| !it.leaving)
            .flat_map(|it| &it.wins)
            .any(|w| covers(w.hwnd, plate) && shell::window_pid(w.hwnd) == w.pid);
        if self.covered != covered {
            self.covered = covered;
            self.sync_edge_timer();
            self.wake();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stays_put_until_overlap_in_either_legacy_mode() {
        for auto in [false, true] {
            for hit in [false, true] {
                assert_eq!(slides(auto, false, hit, false), auto);
                assert_eq!(slides(auto, true, hit, false), hit);
                assert!(slides(auto, true, hit, true));
            }
        }
    }
    #[test]
    fn overflow_footprint_includes_both_buttons_on_all_edges() {
        let mut pages = super::super::paging::Pages::default();
        pages.cap = 8;
        let len = pages.length(800., 50.); // last page with one item
        for edge in [DockEdge::Bottom, DockEdge::Left, DockEdge::Right] {
            let plate = footprint(edge, (-800., -400.), 800., (16., 20., 64., 64.), len, 1.5);
            if edge.vertical() {
                assert_eq!((plate.top, plate.bottom), (-588, 588));
            } else {
                assert_eq!((plate.left, plate.right), (-1188, -12));
            }
        }
    }
    #[test]
    fn rest_bounds_resist_hover_and_hiding_on_negative_dpi_origins() {
        let base = |left, width| {
            footprint(
                DockEdge::Bottom,
                (-1200., 600.),
                1000.,
                (left, 60., width, 50.),
                600.,
                1.5,
            )
        };
        let p = base(200., 600.);
        assert_eq!(p, base(125., 760.));
        assert_eq!(
            p,
            RECT {
                left: -1500,
                top: 990,
                right: -600,
                bottom: 1065
            }
        );
        assert!(!intersects(
            p,
            RECT {
                left: -1200,
                top: 0,
                right: -800,
                bottom: 990
            }
        ));
        assert!(intersects(
            p,
            RECT {
                left: -1200,
                top: 0,
                right: -800,
                bottom: 991
            }
        ));
        for side in [DockEdge::Left, DockEdge::Right] {
            assert_eq!(
                footprint(side, (100., -600.), 600., (5., 0., 50., 500.), 400., 2.),
                RECT {
                    left: 210,
                    top: -1000,
                    right: 310,
                    bottom: -200
                }
            );
        }
    }
}

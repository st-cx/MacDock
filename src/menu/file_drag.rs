//! Start a real file drag only after the left button crosses the threshold.
use super::*;
pub(super) struct Gesture {
    rows: std::ops::Range<usize>,
    down: Option<(usize, POINT)>,
    pub(super) drag: Option<usize>,
}

impl Gesture {
    pub(super) fn new(rows: std::ops::Range<usize>) -> Self {
        Self {
            rows,
            down: None,
            drag: None,
        }
    }

    pub(super) fn end_menu(
        &mut self,
        msg: u32,
        buttons: usize,
        p: POINT,
        row: Option<usize>,
        dpi: f64,
    ) -> bool {
        if msg == WM_LBUTTONDOWN {
            self.down = row.filter(|i| self.rows.contains(i)).map(|i| (i, p));
            return false;
        }
        if matches!(
            msg,
            WM_CANCELMODE | WM_CAPTURECHANGED | WM_RBUTTONDOWN | WM_KEYDOWN
        ) {
            return self.down.take().is_some();
        }
        let Some((i, start)) = self.down else { return false };
        let limit = (5. * dpi).round().max(4.) as u32;
        let moved = start.x.abs_diff(p.x).max(start.y.abs_diff(p.y)) >= limit;
        if msg == WM_LBUTTONUP {
            self.down = None;
            // Never open the release row if Windows coalesced every mouse move.
            return moved || row != Some(i);
        }
        if msg == WM_MOUSEMOVE && moved {
            if buttons & 1 != 0 {
                self.drag = Some(i);
            }
            self.down = None;
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_a_deliberate_drag_exports_the_pressed_item() {
        let mut g = Gesture::new(1..5);
        let p = POINT { x: 24, y: 79 };
        let end = POINT { x: -12, y: 150 };
        for i in [0, 5, 6] {
            assert!(!g.end_menu(WM_LBUTTONDOWN, 1, p, Some(i), 1.));
            assert!(!g.end_menu(WM_MOUSEMOVE, 1, end, None, 1.));
        }
        for (msg, keys) in [
            (WM_LBUTTONUP, 0),
            (WM_MOUSEMOVE, 0),
            (WM_CANCELMODE, 0),
            (WM_KEYDOWN, 0),
        ] {
            assert!(!g.end_menu(WM_LBUTTONDOWN, 1, p, Some(1), 2.));
            assert!(g.end_menu(msg, keys, end, Some(2), 2.));
            assert!(g.drag.is_none());
        }
        assert!(!g.end_menu(WM_LBUTTONDOWN, 1, p, Some(3), 2.));
        assert!(!g.end_menu(WM_MOUSEMOVE, 1, POINT { x: 32, ..p }, Some(3), 2.));
        assert!(!g.end_menu(WM_LBUTTONUP, 0, p, Some(3), 2.));
        assert!(g.drag.is_none());
        assert!(!g.end_menu(WM_LBUTTONDOWN, 1, p, Some(2), 1.5));
        assert!(g.end_menu(WM_MOUSEMOVE, 1, end, Some(4), 1.5));
        assert_eq!(g.drag, Some(2));
    }
}

//! Keep identities for the whole list, DWM surfaces only for the visible page.
//! A page change invalidates both pointer and drag timers.
use super::*;
use std::collections::HashSet;
use std::time::Duration;

const FOOTER: f32 = 34.;
const LIMIT: usize = 8;

pub(super) struct Choice {
    pub(super) key: isize,
    pub(super) pid: u32,
    pub(super) title: String,
}

impl Choice {
    pub(super) fn live(&self) -> bool {
        let h = hwnd_of(self.key);
        self.pid != 0 && crate::shell::window_pid(h) == self.pid && unsafe { IsWindowVisible(h).as_bool() }
    }
    fn cell(&self) -> Cell {
        Cell {
            hwnd: self.key,
            pid: self.pid,
            title: self.title.clone(),
            iconic: false,
            grouped: false,
            text: None,
            thumb: None,
            src: (0, 0),
            still: None,
            closing: None,
        }
    }
}

#[derive(Default)]
pub(super) struct Pages {
    pub(super) all: Vec<Choice>,
    pub(super) cap: usize,
    index: usize,
    label: Option<Pixmap>,
    wheel: i32,
    arrow: Option<(bool, Instant)>,
    lock: Option<POINT>,
    pub(super) pressed: Option<(Hit, bool, isize, u32)>,
}

pub(super) fn choices(wins: Vec<(isize, u32, String)>) -> Vec<Choice> {
    let mut seen = HashSet::with_capacity(wins.len());
    wins.into_iter()
        .filter_map(|(key, pid, title)| {
            if key == 0 || !seen.insert(key) {
                return None;
            }
            let c = Choice {
                key,
                pid,
                title,
            };
            c.live().then_some(c)
        })
        .collect()
}

pub(super) fn plan(
    n: usize,
    s: f32,
    anchor: RECT,
    monitor: RECT,
    side: i8,
) -> (usize, (i32, i32), (u32, u32), Layout) {
    // Leave a corridor from a side Dock to its own previews.
    let mut work = monitor;
    if side > 0 {
        work.left = work.left.max(anchor.right);
    }
    if side < 0 {
        work.right = work.right.min(anchor.left);
    }
    let initial = layout(n, s, anchor, work, side);
    if initial.0 >= n {
        return initial;
    }
    let (cap, _, _, mut lay) = layout(initial.0.min(LIMIT), s, anchor, work, side);
    lay.panel.3 += FOOTER * s;
    let m = (MARGIN * s).ceil();
    let (pos, corner) = place(lay.panel.2, lay.panel.3, m, s, anchor, work, side);
    lay.panel.0 = corner.0;
    lay.panel.1 = corner.1;
    (
        cap,
        pos,
        (
            (lay.panel.2 + 2. * m).ceil() as u32,
            (lay.panel.3 + 2. * m).ceil() as u32,
        ),
        lay,
    )
}

impl Pages {
    fn total(&self) -> usize {
        self.all.len().div_ceil(self.cap.max(1))
    }
    pub(super) fn active(&self) -> bool {
        self.cap != 0
    }
    fn enabled(&self, next: bool) -> bool {
        self.active()
            && if next {
                self.index + 1 < self.total()
            } else {
                self.index > 0
            }
    }
    fn hover(&mut self, next: Option<bool>, now: Instant) -> Option<bool> {
        let Some(next) = next.filter(|&dir| self.enabled(dir)) else {
            self.arrow = None;
            return None;
        };
        if let Some((old, at)) = self.arrow {
            if old == next {
                return (now.saturating_duration_since(at) >= Duration::from_millis(440)).then_some(next);
            }
        }
        self.arrow = Some((next, now));
        None
    }
    fn scroll(&mut self, delta: i32) -> Option<bool> {
        self.wheel = self.wheel.saturating_add(delta);
        if self.wheel.unsigned_abs() < 120 {
            return None;
        }
        let next = self.wheel.is_negative();
        self.wheel %= 120;
        self.enabled(next).then_some(next)
    }
    fn visible(&mut self, s: f32) -> Vec<Cell> {
        self.pressed = None;
        self.arrow = None;
        self.index = self.index.min(self.total().saturating_sub(1));
        if self.active() {
            let page = format!("{}  /  {}", self.index + 1, self.total());
            self.label = gfx::smooth_text(
                &page,
                Font {
                    face: gfx::ui_face(),
                    px: (12. * s).round() as i32,
                    weight: 600,
                },
            );
            self.all
                .iter()
                .skip(self.index * self.cap)
                .take(self.cap)
                .map(Choice::cell)
                .collect()
        } else {
            let cells = self.all.iter().map(Choice::cell).collect();
            self.all.clear();
            cells
        }
    }
}
impl Picker {
    pub(super) fn setup_page(&mut self, all: Vec<Choice>, capacity: usize) {
        let cap = if all.len() > capacity { capacity } else { 0 };
        self.pages = Pages {
            all,
            cap,
            ..Default::default()
        };
        self.cells = self.pages.visible(self.s);
        self.reset_gesture(false);
    }

    pub(super) fn reset_gesture(&mut self, block_stationary: bool) {
        self.hover = None;
        self.pages.pressed = None;
        self.pages.arrow = None;
        if self.drag.is_some() {
            self.drag = Some(drag::Dwell::default());
            self.pages.lock = None;
            if block_stationary {
                let mut p = POINT::default();
                if unsafe { GetCursorPos(&mut p) }.is_ok() {
                    self.pages.lock = Some(p);
                }
            }
        }
    }
    pub(super) fn unlocked(&mut self, p: POINT) -> bool {
        if self
            .pages
            .lock
            .is_some_and(|q| p.x.abs_diff(q.x) < 3 && p.y.abs_diff(q.y) < 3)
        {
            return false;
        }
        self.pages.lock = None;
        true
    }
    pub(super) fn turn(&mut self, next: Option<bool>) {
        if !self.pages.active() || self.closing {
            return;
        }
        if let Some(dir) = next {
            if !self.pages.enabled(dir) {
                return;
            }
            if dir {
                self.pages.index += 1;
            } else {
                self.pages.index -= 1;
            }
        }
        self.pages.all.retain(Choice::live);
        if self.pages.all.is_empty() {
            self.finish();
            return;
        }
        self.drop_thumbs();
        self.cells = self.pages.visible(self.s);
        self.reset_gesture(next.is_none());
        for i in 0..self.cells.len() {
            self.picture(i);
        }
        self.off_since = None;
        self.drawn = false;
        self.render();
        self.sync_thumbs();
    }

    pub(super) fn scroll_page(&mut self, delta: i32) {
        if let Some(dir) = self.pages.scroll(delta) {
            self.turn(Some(dir));
        }
    }
    pub(super) fn dwell_page(&mut self, hit: Option<Hit>, now: Instant) -> bool {
        let arrow = match hit {
            Some(Hit::Page(next)) => Some(next),
            _ => None,
        };
        if let Some(next) = self.pages.hover(arrow, now) {
            self.turn(Some(next));
            return true;
        }
        false
    }

    fn footer(&self) -> (f32, f32, f32) {
        let (x, y, w, h) = self.lay.panel;
        (
            x + w / 2.,
            y + h - (FOOTER / 2. + 3.) * self.s,
            (w / 2. - 17. * self.s).min(67. * self.s).max(0.),
        )
    }

    pub(super) fn page_hit(&self, x: f32, y: f32) -> Option<Hit> {
        if !self.pages.active() {
            return None;
        }
        let (cx, cy, d) = self.footer();
        let next = x >= cx;
        let ax = if next { cx + d } else { cx - d };
        (self.pages.enabled(next) && (x - ax).abs() <= 17. * self.s && (y - cy).abs() <= 14. * self.s)
            .then_some(Hit::Page(next))
    }

    pub(super) fn draw_pages(&self, pm: &mut PixmapMut) {
        if !self.pages.active() {
            return;
        }
        let s = self.s;
        let (cx, cy, d) = self.footer();
        let id = Transform::identity();
        if let Some(t) = &self.pages.label {
            if (t.width() as f32) < 2. * (d - 14. * s) {
                pm.draw_pixmap(
                    (cx - t.width() as f32 / 2.).round() as i32,
                    (cy - t.height() as f32 / 2.).round() as i32,
                    t.as_ref(),
                    &PixmapPaint::default(),
                    id,
                    None,
                );
            }
        }
        for next in [false, true] {
            let dir = if next { 1. } else { -1. };
            let x = cx + dir * d;
            let active = self.pages.enabled(next);
            let hot = active && self.hover == Some(Hit::Page(next));
            if let Some(path) = gfx::rrect(x - 15. * s, cy - 12. * s, 30. * s, 24. * s, 10. * s) {
                let brush = if hot {
                    paint_rgba(72, 157, 255, 215)
                } else {
                    paint_rgba(255, 255, 255, if active { 36 } else { 12 })
                };
                pm.fill_path(&path, &brush, FillRule::Winding, id, None);
            }
            let mut b = tiny_skia::PathBuilder::new();
            b.move_to(x - dir * 2. * s, cy - 4. * s);
            b.line_to(x + dir * 2. * s, cy);
            b.line_to(x - dir * 2. * s, cy + 4. * s);
            if let Some(p) = b.finish() {
                let pen = Stroke {
                    width: 1.85 * s,
                    line_cap: tiny_skia::LineCap::Round,
                    line_join: tiny_skia::LineJoin::Round,
                    ..Default::default()
                };
                pm.stroke_path(
                    &p,
                    &paint_rgba(255, 255, 255, if active { 246 } else { 84 }),
                    &pen,
                    id,
                    None,
                );
            }
        }
    }

    fn press_identity(&self, x: f32, y: f32, middle: bool) -> Option<(Hit, bool, isize, u32)> {
        if self.closing || self.drag.is_some() {
            return None;
        }
        let hit = self.hit(x, y)?;
        match hit {
            Hit::Page(_) if middle => None,
            Hit::Page(_) => Some((hit, false, 0, 0)),
            Hit::Cell(i) | Hit::Close(i) => {
                let c = self.cells.get(i)?;
                let h = hwnd_of(c.hwnd);
                if c.pid == 0
                    || c.closing.is_some()
                    || crate::shell::window_pid(h) != c.pid
                    || !unsafe { IsWindowVisible(h).as_bool() }
                {
                    return None;
                }
                Some((hit, middle, c.hwnd, c.pid))
            }
        }
    }
    pub(super) fn button(&mut self, down: bool, x: f32, y: f32, middle: bool) -> Option<crate::close::Target> {
        let id = self.press_identity(x, y, middle);
        if down {
            self.pages.pressed = id;
        } else if self.pages.pressed.take().is_some_and(|v| Some(v) == id) {
            return self.click(x, y, middle);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // Use real HWNDs, but never use a window on the interactive desktop.
    #[test]
    #[ignore = "private desktop, 15 synthetic windows and non-activating picker"]
    fn fifteenth_preview_survives_removal_and_rejects_stale_release() {
        let _desktop = crate::desktop_tests::Desktop::isolated();
        let create = |style: WINDOW_EX_STYLE| unsafe {
            CreateWindowExW(
                WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | style,
                w!("STATIC"),
                w!("Preview fixture"),
                WS_POPUP,
                50,
                60,
                180,
                110,
                HWND::default(),
                HMENU::default(),
                None,
                None,
            )
            .unwrap()
        };
        let dock = create(WINDOW_EX_STYLE(0));
        let overlay = create(WS_EX_LAYERED);
        let list: Vec<_> = (0..15)
            .map(|_| {
                let h = create(WINDOW_EX_STYLE(0));
                unsafe {
                    let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
                }
                h
            })
            .collect();
        let mut p = super::super::tests::picker(1, 1.5);
        p.hwnd = overlay;
        p.cells.clear();
        p.drag = Some(drag::Dwell::default());
        let mut r = Request {
            key: "test".into(),
            icon: None,
            dock: dock.0 as isize,
            wins: list
                .iter()
                .enumerate()
                .map(|(i, h)| (h.0 as isize, std::process::id(), format!("Preview {}", i + 1)))
                .collect(),
            scale: 1.5,
            anchor: p.anchor,
            monitor: p.monitor,
            side: 0,
            motion: false,
        };
        let wins = choices(std::mem::take(&mut r.wins));
        p.start(r, wins);
        assert_eq!(p.pages.cap, 8);
        assert_eq!(p.cells.len(), 8);
        let (x, y, d) = p.footer();
        let hit = p.hit(x + d, y);
        assert_eq!(hit, Some(Hit::Page(true)));
        let at = Instant::now();
        let later = |n| at + Duration::from_millis(n);
        assert!(!p.dwell_page(hit, at));
        assert!(!p.dwell_page(hit, later(439)));
        assert!(p.dwell_page(hit, later(441)));
        assert_eq!(p.cells.len(), 7);
        let last = (list[14].0 as isize, std::process::id());
        assert_eq!((p.cells[6].hwnd, p.cells[6].pid), last);
        assert!(p.drag.as_mut().unwrap().poll(later(450), Some(last)).is_none());
        unsafe {
            DestroyWindow(list[12]).unwrap();
        }
        p.check_windows();
        assert_eq!((p.cells[5].hwnd, p.cells[5].pid), last);
        assert!(p.drag.as_mut().unwrap().poll(later(800), Some(last)).is_none());
        assert_eq!(p.drag.as_mut().unwrap().poll(later(1096), Some(last)), Some(last));
        let picked = || unsafe {
            let mut msg = MSG::default();
            let id = crate::fan::WM_FAN_PICK;
            PeekMessageW(&mut msg, dock, id, id, PM_REMOVE)
                .as_bool()
                .then_some((msg.wParam.0 as isize, msg.lParam.0 as u32))
        };
        let (cx, cy) = p.cell_origin(4);
        let (x, y) = (cx + p.lay.cell_w / 2., cy + p.lay.cell_h / 2.);
        p.drag = None;
        assert!(p.press_identity(x, y, false).is_some());
        p.button(true, x, y, false);
        unsafe {
            DestroyWindow(list[13]).unwrap();
        }
        p.check_windows();
        p.button(false, x, y, false);
        assert_eq!(picked(), None);
        assert_eq!(p.cells[4].hwnd, last.0);
        p.button(true, x, y, false);
        p.button(false, x, y, false);
        assert_eq!(picked(), Some(last));
        assert!(p.cells.is_empty() && p.glass.is_none() && p.surface.is_none());
        for h in list.into_iter().chain([overlay, dock]) {
            unsafe {
                if IsWindow(h).as_bool() {
                    DestroyWindow(h).unwrap();
                }
            }
        }
    }

    #[test]
    fn every_window_is_reachable_at_common_dpi_and_dock_edges() {
        for width in [1366, 1920, 2560, 3840] {
            for scale in [1., 1.25, 1.5, 1.75, 2.] {
                let screen = RECT {
                    left: -width,
                    top: -100,
                    right: 0,
                    bottom: 1080,
                };
                for side in [-1, 0, 1] {
                    let x = match side {
                        1 => -width + 4,
                        -1 => -64,
                        _ => -width / 2,
                    };
                    let anchor = RECT {
                        left: x,
                        top: 950,
                        right: x + 60,
                        bottom: 1010,
                    };
                    for n in 1..=40 {
                        let (cap, pos, _, lay) = plan(n, scale, anchor, screen, side);
                        assert!(cap > 0 && cap <= n && (cap == n || cap <= LIMIT));
                        assert!(pos.0 as f32 + lay.panel.0 >= screen.left as f32);
                        assert!(pos.0 as f32 + lay.panel.0 + lay.panel.2 <= screen.right as f32 + 0.5);
                        assert!(pos.1 as f32 + lay.panel.1 + lay.panel.3 <= screen.bottom as f32 + 0.5);
                        let got: Vec<_> = (0..n.div_ceil(cap))
                            .flat_map(|p| p * cap..((p + 1) * cap).min(n))
                            .collect();
                        assert_eq!(got, (0..n).collect::<Vec<_>>());
                    }
                }
            }
        }
    }
}

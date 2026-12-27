//! Overflow only changes the current display's viewport. The actual Item list,
//! rank keys and pins stay intact; the same icons are used for clicks and OLE.
use super::{
    gfx, Color, Duration, FillRule, Font, Instant, Item, Paint, PathBuilder, Pixmap, PixmapPaint, Point,
    Stroke, Transform,
};

const SLOT: f64 = 50.;
const EDGE: f64 = 8.;
const TURN_DELAY: Duration = Duration::from_millis(460);

#[derive(Default)]
pub(super) struct Pages {
    pub index: usize,
    pub cap: usize,
    pub counts: [usize; 2],
    pub hot: Option<usize>,
    pub pressed: Option<usize>,
    pub dwell: Option<(usize, Instant)>,
    labels: [Option<(usize, i32, Pixmap)>; 2],
}

pub(super) fn capacity(span: f64, base: f64, gap: f64, zoom: f64, extra: f64) -> usize {
    // span already excludes both end pads. The wave expands by 2.25
    // pitches at rest. Allow a little extra for spring transients, a wide
    // battery chip, and the single group divider. On a tiny monitor only
    // one item may fit, so budget the larger of that chip and a zoomed icon.
    let available = span - 2. * (SLOT + EDGE) - 1.;
    let normal = available - base * (extra + 2.5 * (zoom - 1.).max(0.));
    if normal < base + gap {
        return usize::from(available >= base * zoom.max(1. + extra) + gap);
    }
    (normal / (base + gap)).floor() as usize
}

impl Pages {
    pub fn active(&self) -> bool {
        self.cap != 0
    }

    pub fn length(&self, span: f64, natural: f64) -> f64 {
        if self.active() {
            (span - EDGE * 2.).max(1.)
        } else {
            natural
        }
    }

    pub fn lights(&self, items: &[Item], badges: bool) -> [bool; 2] {
        let mut lights = [false; 2];
        if badges && self.active() {
            for item in items {
                if !item.leaving && item.page != self.index && (item.badge > 0 || item.attention_pending) {
                    lights[usize::from(item.page > self.index)] = true;
                }
            }
        }
        lights
    }

    pub fn arrange(&mut self, items: &mut [Item], cap: usize, count: usize) {
        if cap == 0 || count <= cap {
            if self.active() {
                for it in items {
                    // Don't animate every off-screen tile back into view
                    // when a whole group disappears during a refresh.
                    if it.leaving && it.page != self.index {
                        it.presence = 0.;
                        it.presence_velocity = 0.;
                    }
                    it.page = 0;
                }
                *self = Self::default();
            }
            return;
        }
        self.cap = cap;
        self.index = self.index.min((count - 1) / cap);
        self.counts = [self.index * cap, count.saturating_sub((self.index + 1) * cap)];
        let mut idx = 0;
        for it in items {
            if !it.leaving {
                it.page = idx / cap;
                idx += 1;
            }
            if it.page != self.index || it.leaving {
                // A stale target must not remain clickable after a page turn.
                it.x = 0.;
                it.size = 0.;
                it.scale = 1.;
                it.scale_velocity = 0.;
                it.shift_velocity = 0.;
                it.displaced = false;
                it.sample = None;
                it.badge_text = None;
                it.bounce_t = 0.;
                it.attention_bounce = false;
                it.presence = if it.leaving { 0. } else { 1. };
                it.presence_velocity = 0.;
            }
        }
    }

    pub fn turn_to(&self, direction: usize) -> Option<usize> {
        if self.counts.get(direction).copied().unwrap_or(0) == 0 {
            return None;
        }
        Some(if direction == 0 {
            self.index.saturating_sub(1)
        } else {
            self.index + 1
        })
    }

    pub fn advance(&mut self, hot: Option<usize>, drag: bool, now: Instant) -> Option<usize> {
        self.hot = hot;
        if let Some(dir) = hot.filter(|_| drag) {
            if let Some((prev, start)) = self.dwell {
                if dir == prev {
                    if now.saturating_duration_since(start) >= TURN_DELAY {
                        self.dwell = None;
                        return Some(dir);
                    }
                    return None;
                }
            }
            self.dwell = Some((dir, now));
        } else {
            self.dwell = None;
        }
        None
    }

    pub fn key(&self) -> u64 {
        self.hot.map_or(0, |n| n as u64 + 1) | (self.pressed.map_or(0, |n| n as u64 + 1) << 2)
    }

    pub fn margin(&self) -> f64 {
        if self.active() {
            SLOT
        } else {
            0.
        }
    }

    /// Disabled arrows are still no-drop zones. Never treat a release
    /// there as a move to the first or last application.
    pub fn slot(&self, p: f64, len: f64) -> Option<usize> {
        if !self.active() {
            return None;
        }
        let dir = if (0.0..SLOT).contains(&p) {
            0
        } else if p >= len - SLOT && p < len {
            1
        } else {
            return None;
        };
        Some(dir)
    }

    pub fn center(&self, dir: usize, len: f64) -> f64 {
        if dir == 0 {
            SLOT / 2.
        } else {
            len - SLOT / 2.
        }
    }

    pub fn draw(
        &mut self,
        pm: &mut tiny_skia::PixmapMut,
        tf: Transform,
        dpi: f32,
        vertical: bool,
        bounds: (f32, f32, f32, f32),
        lights: [bool; 2],
    ) {
        let (x, y, w, h) = bounds;
        let len = if vertical { h } else { w };
        for (dir, alert) in lights.into_iter().enumerate() {
            let count = self.counts[dir];
            let enabled = count > 0;
            let p = self.center(dir, len as f64) as f32;
            let (cx, cy, bw, bh) = if vertical {
                (x + w * 0.5, y + p, 30., 44.)
            } else {
                (x + p, y + h * 0.5, 44., 30.)
            };
            let mut paint = Paint {
                anti_alias: true,
                ..Default::default()
            };
            let hot = enabled && self.hot == Some(dir);
            let mut color = if hot {
                Color::from_rgba8(222, 122, 24, 212)
            } else {
                Color::from_rgba8(50, 42, 36, if enabled { 145 } else { 65 })
            };
            if hot && self.pressed == Some(dir) {
                color = Color::from_rgba8(205, 84, 15, 245);
            }
            paint.set_color(color);
            if let Some(path) = gfx::rrect(cx - bw / 2., cy - bh / 2., bw, bh, 11.) {
                pm.fill_path(&path, &paint, FillRule::Winding, tf, None);
            }
            // Vector chevrons, independent of the system font's arrow glyphs.
            let sign = if dir == 0 { -1. } else { 1. };
            let offset = if enabled { 12. } else { 0. };
            let mut path = PathBuilder::new();
            for (i, (a, b)) in [(-1.8, -3.6), (1.8, 0.), (-1.8, 3.6)].into_iter().enumerate() {
                let along = sign * (offset + a);
                let (u, v) = if vertical {
                    (cx + b, cy + along)
                } else {
                    (cx + along, cy + b)
                };
                if i == 0 {
                    path.move_to(u, v);
                } else {
                    path.line_to(u, v);
                }
            }
            paint.set_color(Color::from_rgba8(255, 255, 255, if enabled { 245 } else { 100 }));
            if let Some(path) = path.finish() {
                pm.stroke_path(
                    &path,
                    &paint,
                    &Stroke {
                        width: 1.8,
                        line_cap: tiny_skia::LineCap::Round,
                        line_join: tiny_skia::LineJoin::Round,
                        ..Default::default()
                    },
                    tf,
                    None,
                );
            }
            if enabled {
                let px = ((if count >= 100 { 10. } else { 12. }) * dpi).round() as i32;
                let label = &mut self.labels[dir];
                if !label.as_ref().is_some_and(|v| v.0 == count && v.1 == px) {
                    *label = gfx::smooth_text(
                        &count.to_string(),
                        Font {
                            face: gfx::ui_face(),
                            px,
                            weight: 500,
                        },
                    )
                    .map(|text| (count, px, text));
                }
                if let Some((_, _, text)) = label {
                    let mut at = if vertical {
                        Point::from_xy(cx, cy - 6. * sign)
                    } else {
                        Point::from_xy(cx - 5. * sign, cy)
                    };
                    tf.map_point(&mut at);
                    pm.draw_pixmap(
                        (at.x - text.width() as f32 * 0.5).round() as i32,
                        (at.y - text.height() as f32 * 0.5).round() as i32,
                        text.as_ref(),
                        &PixmapPaint::default(),
                        Transform::identity(),
                        None,
                    );
                }
                if alert {
                    if let Some(dot) = PathBuilder::from_circle(cx + bw * 0.5 - 3., cy - bh * 0.5 + 3., 3.8) {
                        paint.set_color(Color::from_rgba8(48, 59, 255, 255));
                        pm.fill_path(&dot, &paint, FillRule::Winding, tf, None);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overflow_capacity_respects_dpi_gap_wave_and_wide_chips() {
        for span in [80., 190., 320., 512., 720., 1080., 1440., 1920.] {
            for base in [16.0_f64, 24., 32.] {
                for gap in [(base * 0.175).floor(), (base * 0.24).floor()] {
                    for zoom in [1., 1.2, 1.7, 2.5, 3.] {
                        for extra in [0., 1.5, 3.] {
                            let n = capacity(span, base, gap, zoom, extra);
                            if n == 0 {
                                assert!(span < 2. * (SLOT + EDGE) + 1. + base * zoom.max(1. + extra) + gap);
                                continue;
                            }
                            let items = if n == 1 {
                                base * zoom.max(1. + extra) + gap
                            } else {
                                n as f64 * (base + gap) + base * (extra + 2.25 * (zoom - 1.))
                            };
                            assert!(items + 2. * (SLOT + EDGE) + 1. <= span + 1e-8);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn overflow_dwell_resets_on_leave_direction_or_cancel() {
        let now = Instant::now();
        let mut p = Pages {
            cap: 6,
            counts: [6, 8],
            index: 1,
            ..Pages::default()
        };
        let after = now + TURN_DELAY;
        assert_eq!(p.advance(Some(1), false, now), None);
        assert_eq!(p.advance(Some(1), true, now), None);
        assert_eq!(p.advance(Some(1), true, after - Duration::from_millis(1)), None);
        assert_eq!(p.advance(None, true, after), None);
        assert_eq!(p.advance(Some(1), true, after), None);
        assert_eq!(p.advance(Some(0), true, after + TURN_DELAY), None);
        assert_eq!(p.advance(Some(0), false, after + TURN_DELAY * 2), None);
        assert_eq!(p.advance(Some(0), true, after + TURN_DELAY * 2), None);
        assert_eq!(p.advance(Some(0), true, after + TURN_DELAY * 3), Some(0));
        assert_eq!(p.advance(Some(0), true, after + TURN_DELAY * 3), None);
        assert_eq!(p.turn_to(0), Some(0));
        assert_eq!(p.turn_to(1), Some(2));
        assert_eq!(p.turn_to(2), None);
        assert_eq!(p.slot(-0.1, 300.), None);
        assert_eq!(p.slot(SLOT, 300.), None);
        assert_eq!(p.slot(300. - SLOT, 300.), Some(1));
        assert_eq!(p.slot(300., 300.), None);
    }

    #[test]
    fn overflow_reflow_skips_leaving_and_preserves_all_keys() {
        let mut items = (0..40)
            .map(|i| Item::new(format!("run:{i}"), String::new(), None, 1.))
            .collect::<Vec<_>>();
        let keys = super::super::order::visible(&items);
        let mut pages = Pages::default();
        pages.arrange(&mut items, 13, 40);
        assert_eq!(pages.counts, [0, 27]);
        assert_eq!(pages.turn_to(0), None);
        items[0].attention_pending = true;
        items[39].badge = 2;
        assert_eq!(pages.lights(&items, true), [false, true]);
        pages.index = 1;
        pages.arrange(&mut items, 13, 40);
        assert_eq!(pages.lights(&items, true), [true, true]);
        assert_eq!(pages.lights(&items, false), [false, false]);
        pages.index = 3;
        pages.arrange(&mut items, 13, 40);
        assert_eq!(pages.lights(&items, true), [true, false]);
        assert_eq!(pages.counts, [39, 0]);
        assert_eq!(pages.turn_to(1), None);
        assert_eq!(super::super::order::visible(&items), keys);
        items[39].leaving = true;
        pages.arrange(&mut items, 13, 39);
        assert_eq!(pages.index, 2);
        assert_eq!(pages.counts, [26, 0]);
        assert_eq!(pages.lights(&items, true), [true, false]);
        assert_eq!(items[39].presence, 0.);
        pages.arrange(&mut items, 0, 39);
        assert!(!pages.active());
        assert!(items.iter().all(|it| it.page == 0));
        assert_eq!(pages.length(1000., 800.), 800.);
    }
}

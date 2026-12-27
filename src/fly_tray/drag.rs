//! A drag previews a stable insertion. Only a completed drop mutates the grid.
use std::time::{Duration, Instant};

pub(super) const COLS: usize = 5;
pub(super) const CELL: f32 = 44.;
pub(super) const ROW: f32 = 38.;
pub(super) const TOP: f32 = 22.;
const THRESHOLD: f32 = 5.;
const SLIDE: Duration = Duration::from_millis(115);
type Point = (f32, f32);

pub(super) fn origin(i: usize) -> Point {
    ((i % COLS) as f32 * CELL, TOP + (i / COLS) as f32 * ROW)
}

// Trailing whitespace in the last row is a natural way to move to the end.
// Reservations and the native notification-area shortcut are never drop targets.
fn target((x, y): Point, live: &[Option<super::Target>]) -> Option<usize> {
    if !(0. ..CELL * COLS as f32).contains(&x)
        || !(TOP..TOP + live.len().div_ceil(COLS) as f32 * ROW).contains(&y)
    {
        return None;
    }
    let i = ((y - TOP) / ROW) as usize * COLS + (x / CELL) as usize;
    if i >= live.len() {
        return live.iter().rposition(Option::is_some);
    }
    live[i].map(|_| i)
}

fn shifted(i: usize, from: usize, to: usize) -> usize {
    if i > from && i <= to {
        i - 1
    } else if i < from && i >= to {
        i + 1
    } else {
        i
    }
}

pub(super) struct Drag {
    pub from: usize,
    pub at: Point,
    pub to: Option<usize>,
    pub active: bool,
    start: Point,
    since: Instant,
    before: Vec<Point>,
}

impl Drag {
    pub fn new(from: usize, p: Point) -> Self {
        Self {
            from,
            at: p,
            to: None,
            active: false,
            start: p,
            since: Instant::now(),
            before: Vec::new(),
        }
    }

    pub fn update(&mut self, p: Point, live: &[Option<super::Target>]) {
        self.at = p;
        self.active |=
            (self.start.0 - p.0).powi(2) + (self.start.1 - p.1).powi(2) >= THRESHOLD * THRESHOLD;
        if !self.active {
            return;
        }
        let next = target(p, live);
        if next == self.to {
            return;
        }
        if crate::flyout::motion() {
            let now = Instant::now();
            self.before = (0..live.len()).map(|i| self.position(i, now)).collect();
            self.since = now;
        }
        self.to = next;
    }

    pub fn moving(&self) -> bool {
        !self.before.is_empty() && self.since.elapsed() < SLIDE
    }

    pub fn position(&self, i: usize, now: Instant) -> Point {
        let end = origin(shifted(i, self.from, self.to.unwrap_or(self.from)));
        let Some(&(x, y)) = self.before.get(i) else {
            return end;
        };
        let elapsed = now.saturating_duration_since(self.since);
        if !crate::flyout::motion() || elapsed >= SLIDE {
            return end;
        }
        let remain = (1. - elapsed.as_secs_f32() / SLIDE.as_secs_f32()).powi(3);
        (end.0 + (x - end.0) * remain, end.1 + (y - end.1) * remain)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_matches_insertion_in_both_directions_and_across_rows() {
        for n in [2, 5, 7, 33, 87] {
            for from in 0..n {
                for to in 0..n {
                    let mut v: Vec<_> = (0..n).collect();
                    v.remove(from);
                    v.insert(to, from);
                    for i in 0..n {
                        if i != from {
                            assert_eq!(v[shifted(i, from, to)], i);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn fast_drop_empty_tail_and_cancellation_are_distinct_from_clicks() {
        let icon = super::super::Target {
            hwnd: 88,
            pid: 5,
            generation: 1,
            preference: [1, 0, 1],
            uid: 1,
            guid: None,
            callback: 0x400,
            version: 3,
        };
        let mut cells = vec![Some(icon); 33];
        cells[6] = None;
        let mut drag = Drag::new(0, (22., 41.));
        drag.update((24., 43.), &cells);
        assert!(!drag.active);
        drag.update((212., TOP + 6.5 * ROW), &cells);
        assert!(drag.active);
        assert_eq!(drag.to, Some(32));
        for p in [
            (-0.1, 41.),
            (220., 41.),
            (30., 21.),
            (66., TOP + 1.5 * ROW),
            (20., TOP + 7. * ROW + 8.),
        ] {
            drag.update(p, &cells);
            assert!(drag.active && drag.to.is_none());
        }
        drag.update((22., 41.), &cells);
        assert!(drag.active && drag.to == Some(0));
    }
}

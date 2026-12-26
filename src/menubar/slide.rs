//! Auto-hide is a clipped overlay. Slide progress never translates pixels to a screen above us.
use crate::gfx::Surface;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::HWND;

const OPEN_MS: u64 = 65;
const CLOSE_MS: u64 = 240;
const TRAVEL_MS: f32 = 155.;

pub(super) struct Slide {
    pub enabled: bool,
    pos: f32,
    target: bool,
    pending: Option<Instant>,
    last: Option<Instant>,
}
impl Slide {
    pub fn new(enabled: bool) -> Self {
        Self {
            enabled,
            pos: if enabled { 0. } else { 1. },
            target: !enabled,
            pending: None,
            last: None,
        }
    }
    pub fn visible(&self) -> bool {
        self.pos > 0.
    }
    pub fn moving(&self) -> bool {
        self.pos > 0. && self.pos < 1.
    }
    pub fn period(&self) -> u32 {
        if self.moving() {
            16
        } else if self.pending.is_some() {
            24
        } else {
            64
        }
    }
    pub fn step(
        &mut self,
        now: Instant,
        edge: bool,
        inside: bool,
        hold: bool,
        reduced: bool,
    ) -> bool {
        if !self.enabled {
            return false;
        }
        let request = hold
            || if self.target || self.visible() {
                inside || edge
            } else {
                edge
            };
        if request == self.target {
            self.pending = None;
        } else {
            let since = *self.pending.get_or_insert(now);
            if hold
                || now.saturating_duration_since(since)
                    >= Duration::from_millis(if request { OPEN_MS } else { CLOSE_MS })
            {
                self.target = request;
                self.pending = None;
                self.last = None;
            }
        }
        let before = self.pos;
        let dt = self.last.map_or(16., |last| {
            now.saturating_duration_since(last).as_secs_f32() * 1000.
        });
        self.last = Some(now);
        let delta = if reduced { 1. } else { dt / TRAVEL_MS };
        self.pos = if self.target {
            (self.pos + delta).min(1.)
        } else {
            (self.pos - delta).max(0.)
        };
        self.pos != before
    }
    fn crop(&self, h: i32) -> (i32, i32) {
        let f = self.pos * self.pos * (3. - 2. * self.pos);
        let shown = ((h as f32 * f).round() as i32).clamp(i32::from(self.visible()), h);
        (h - shown, shown)
    }
    pub fn present(&self, sf: &Surface, hwnd: HWND) {
        if !self.visible() {
            return;
        }
        if self.pos >= 1. {
            sf.present(hwnd, 0, 0);
            return;
        }
        let (top, h) = self.crop(sf.h as i32);
        sf.present_part_alpha(hwnd, (0, 0), (0, top), sf.w as i32, h, 255);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn brief_touch_never_slides_and_open_flyout_holds() {
        let mut slide = Slide::new(true);
        let base = Instant::now();
        let t = |ms| base + Duration::from_millis(ms);
        assert!(!slide.step(t(0), true, true, false, false));
        assert!(!slide.step(t(55), false, false, false, false));
        assert!(!slide.visible());
        assert!(!slide.step(t(100), true, true, false, false));
        assert!(slide.step(t(170), true, true, false, false));
        assert!(slide.moving());
        assert!(slide.step(t(400), false, true, false, false));
        assert_eq!(slide.pos, 1.);
        assert!(!slide.step(t(800), false, false, false, false));
        assert!(!slide.step(t(1010), false, false, true, false));
        assert!(!slide.step(t(1500), false, false, false, false));
        assert!(slide.step(t(1740), false, false, false, false));
        assert!(slide.step(t(1770), false, true, false, false));
        assert!(slide.step(t(1870), false, true, false, false));
        assert!(slide.target);
        assert!(slide.visible());
    }
    #[test]
    fn clipped_strip_is_monotonic_and_respects_reduced_motion() {
        let mut s = Slide::new(true);
        let start = Instant::now();
        let mut prev = 0;
        for n in 0..20 {
            s.step(
                start + Duration::from_millis(n * 16),
                true,
                true,
                false,
                false,
            );
            for h in [1, 27, 36, 40, 63, 125] {
                let (top, height) = s.crop(h);
                assert!(top >= 0 && height >= 0 && top + height == h);
                assert_eq!(height > 0, s.visible());
            }
            let y = s.crop(36).1;
            assert!(y >= prev);
            prev = y;
        }
        assert_eq!(prev, 36);
        s.step(start + Duration::from_secs(1), false, false, false, true);
        assert!(s.step(start + Duration::from_secs(2), false, false, false, true));
        assert!(!s.visible());
        assert!(Slide::new(false).visible());
    }
}

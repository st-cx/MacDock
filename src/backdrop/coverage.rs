//! Maintain the uncovered parts of the narrow sampling region while
//! walking windows in Z order. Split only on an opaque occluder. At most
//! MAX_WINDOWS visible sources contribute, independently of desktop size.
use super::{intersect, RECT};

pub(super) struct Coverage {
    gaps: Vec<RECT>,
}

impl Coverage {
    pub fn new(region: RECT) -> Self {
        Self { gaps: vec![region] }
    }
    pub fn complete(&self) -> bool {
        self.gaps.is_empty()
    }

    pub fn overlaps(&self, bounds: RECT) -> bool {
        self.gaps.iter().any(|g| intersect(g, &bounds).is_some())
    }

    /// A layered window needs the pixels under it for alpha composition.
    pub fn admit(&mut self, bounds: RECT, opaque: bool) -> bool {
        if !opaque {
            return self.overlaps(bounds);
        }
        let mut visible = false;
        for i in (0..self.gaps.len()).rev() {
            let r = self.gaps[i];
            let Some(v) = intersect(&r, &bounds) else {
                continue;
            };
            self.gaps.swap_remove(i);
            visible = true;
            if r.top < v.top {
                self.gaps.push(RECT { bottom: v.top, ..r });
            }
            if r.bottom > v.bottom {
                self.gaps.push(RECT { top: v.bottom, ..r });
            }
            if r.left < v.left {
                self.gaps.push(RECT {
                    left: r.left,
                    right: v.left,
                    ..v
                });
            }
            if r.right > v.right {
                self.gaps.push(RECT {
                    right: r.right,
                    left: v.right,
                    ..v
                });
            }
        }
        visible
    }
}

/// Map a window/plate overlap to the immutable source frame. Clip to
/// the physical image, which can lag a resize by a frame. No stretching.
pub(super) fn crop(bounds: RECT, region: RECT, size: (u32, u32)) -> Option<(RECT, RECT)> {
    let v = intersect(&bounds, &region)?;
    let source = RECT {
        left: v.left.checked_sub(bounds.left)?,
        top: v.top.checked_sub(bounds.top)?,
        right: v
            .right
            .checked_sub(bounds.left)?
            .min(i32::try_from(size.0).ok()?),
        bottom: v
            .bottom
            .checked_sub(bounds.top)?
            .min(i32::try_from(size.1).ok()?),
    };
    if source.right <= source.left || source.bottom <= source.top {
        return None;
    }
    let screen = RECT {
        right: bounds.left.checked_add(source.right)?,
        bottom: bounds.top.checked_add(source.bottom)?,
        ..v
    };
    Some((screen, source))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn r(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
        RECT {
            left,
            top,
            right,
            bottom,
        }
    }

    #[test]
    fn snap_groups_occlude_rear_windows_but_layered_glass_does_not() {
        let all = r(-2560, -75, 0, 0);
        let mut c = Coverage::new(all);
        assert!(c.admit(r(-2560, -1440, -1280, 0), true));
        assert!(!c.admit(r(-2400, -600, -1280, 0), true));
        assert!(!c.admit(r(-2200, -180, -1680, 0), false));
        assert!(c.admit(r(-1280, -1400, 0, 0), false));
        assert!(!c.complete());
        assert!(c.admit(r(-1280, -1400, 0, 0), true));
        assert!(c.complete());
        assert!(!c.admit(all, true));
    }

    #[test]
    fn coverage_agrees_with_per_pixel_visibility_for_holes_and_overlaps() {
        let mut seed = 3u32;
        let mut next = || {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed >> 16) as i32
        };
        for _ in 0..1024 {
            let mut c = Coverage::new(r(0, 0, 23, 12));
            let mut visible = [true; 23 * 12];
            for _ in 0..8 {
                let (x, y) = (next() % 32 - 8, next() % 20 - 5);
                let rect = r(x, y, x + 1 + next() % 28, y + 1 + next() % 14);
                let solid = next() % 4 != 0;
                let mut expected = false;
                for (i, v) in visible.iter_mut().enumerate() {
                    let (a, b) = ((i % 23) as i32, (i / 23) as i32);
                    if *v && (x..rect.right).contains(&a) && (y..rect.bottom).contains(&b) {
                        expected = true;
                        if solid {
                            *v = false;
                        }
                    }
                }
                assert_eq!(c.admit(rect, solid), expected);
                assert_eq!(c.complete(), visible.iter().all(|v| !*v));
            }
        }
    }

    #[test]
    fn static_frames_follow_moves_and_clamp_to_actual_dimensions() {
        let dock = r(-2200, 650, -300, 728);
        let old = r(-2530, -660, 30, 780);
        assert_eq!(
            crop(old, dock, (2560, 1440)),
            Some((dock, r(330, 1310, 2230, 1388)))
        );
        let moved = r(-2100, -100, 460, 1340);
        assert_eq!(
            crop(moved, dock, (2560, 1440)),
            Some((r(-2100, 650, -300, 728), r(0, 750, 1800, 828)))
        );
        assert_eq!(
            crop(moved, dock, (1536, 800)),
            Some((r(-2100, 650, -564, 700), r(0, 750, 1536, 800)))
        );
        assert_eq!(crop(moved, dock, (1536, 749)), None);
        assert_eq!(crop(moved, dock, (0, 0)), None);
        assert_eq!(crop(r(i32::MIN, 0, 0, 1200), r(1, 0, 5, 10), (8, 8)), None);
    }
}

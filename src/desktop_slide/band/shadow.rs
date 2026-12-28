//! A still of a black shadow would darken the same edge a second time.
//! Reconstruct its underlay only where two submitted masks agree exactly.
//! Unknown colours, changed outlines and invalid samples stay on the live layer.
use super::*;
use crate::dock::footprint::Shadow;
use crate::gfx::Surface;

fn stable(r: RECT, old: &[Shadow], now: &[Shadow]) -> Vec<Shadow> {
    let mut out = Vec::new();
    let (mut i, mut j) = (0, 0);
    while let (Some(a), Some(b)) = (old.get(i), now.get(j)) {
        let (x, y) = (a.rect, b.rect);
        if a.alpha == b.alpha && x.top == y.top && x.top >= r.top && x.top < r.bottom {
            let left = x.left.max(y.left).max(r.left);
            let right = x.right.min(y.right).min(r.right);
            if left < right {
                out.push(Shadow {
                    rect: RECT { left, right, ..x },
                    alpha: a.alpha,
                });
            }
        }
        let cmp = (x.top, x.right).cmp(&(y.top, y.right));
        if !cmp.is_gt() {
            i += 1;
        }
        if !cmp.is_lt() {
            j += 1;
        }
    }
    out
}

#[inline]
fn uncover(p: &mut [u8; 4], alpha: u8) -> bool {
    // Black over B gives B * (255 - alpha) / 255, rounded at the output.
    // A larger observed channel means a different compositor transform.
    let scale = 255 - alpha;
    if p[0].max(p[1]).max(p[2]) > scale {
        return false;
    }
    let d = u16::from(scale);
    for c in &mut p[..3] {
        *c = ((u16::from(*c) * 255 + d / 2) / d) as u8;
    }
    true
}

pub(super) struct Shadows {
    spans: Vec<Shadow>,
    clip: Region,
}

impl Shadows {
    pub(super) fn prepare(
        target: RECT,
        old: &Mask,
        now: &Mask,
        live: &Region,
        read: &mut Region,
    ) -> Option<Self> {
        let spans = stable(target, &old.shadows, &now.shadows);
        if spans.is_empty() {
            return None;
        }
        let mut clip = Region::runs(target, spans.iter().map(|s| s.rect))?;
        clip.combine(live, RGN_AND)?;
        if clip.empty()? {
            return None;
        }
        read.combine(&clip, RGN_OR)?;
        Some(Self { spans, clip })
    }

    // Read from the hidden, already populated destination. There is no
    // second screen sample, no per-frame work, and no retained DIB.
    pub(super) fn repair(mut self, dc: HDC, target: RECT) -> Option<Region> {
        let mut r = RECT::default();
        if matches!(
            unsafe { GetRgnBox(self.clip.0, &mut r) },
            RGN_ERROR | NULLREGION
        ) {
            return None;
        }
        let (w, h) = (width(r), height(r));
        if w <= 0 || h <= 0 || i64::from(w) * i64::from(h) > 1_310_720 {
            return None;
        }
        let mut temp = Surface::new(w as u32, h as u32)?;
        unsafe {
            BitBlt(temp.dc(), 0, 0, w, h, dc, r.left, r.top, SRCCOPY).ok()?;
            if !GdiFlush().as_bool() {
                return None;
            }
        }
        let (left, top) = (r.left + target.left, r.top + target.top);
        let px = temp.bytes().as_chunks_mut::<4>().0;
        let mut valid = Vec::new();
        let mut rejected = false;
        for s in self.spans {
            let y = s.rect.top - top;
            if !(0..h).contains(&y) {
                continue;
            }
            let l = (s.rect.left - left).max(0);
            let end = (s.rect.right - left).min(w);
            if l >= end {
                continue;
            }
            let row = (y * w) as usize;
            let mut start = l;
            for x in l..end {
                if !uncover(&mut px[row + x as usize], s.alpha) {
                    rejected = true;
                    if start < x {
                        valid.push(RECT {
                            left: left + start,
                            right: left + x,
                            ..s.rect
                        });
                    }
                    if valid.len() > 8192 {
                        return None;
                    }
                    start = x + 1;
                }
            }
            if start < end {
                valid.push(RECT {
                    left: left + start,
                    right: left + end,
                    ..s.rect
                });
            }
        }
        if rejected {
            self.clip
                .combine(&Region::runs(target, valid.into_iter())?, RGN_AND)?;
        }
        if !self.clip.select(dc) {
            return None;
        }
        unsafe {
            BitBlt(dc, r.left, r.top, w, h, temp.dc(), 0, 0, SRCCOPY).ok()?;
            if !GdiFlush().as_bool() {
                return None;
            }
        }
        Some(self.clip)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn black_shadow_round_trip_is_exact_after_compositing() {
        let over = |b: u8, a: u8| ((u16::from(b) * u16::from(255 - a) + 127) / 255) as u8;
        for a in 1..=48 {
            for b in 0..=255 {
                let seen = over(b, a);
                let mut p = [seen, seen, seen, 0];
                assert!(uncover(&mut p, a));
                assert_eq!(over(p[0], a), seen);
                assert!(p[0].abs_diff(b) <= 1);
            }
            let mut invalid = [255, 0, 0, 255];
            assert!(!uncover(&mut invalid, a));
            assert_eq!(invalid, [255, 0, 0, 255]);
        }
    }
    #[test]
    fn only_a_matching_shadow_over_the_same_pixel_is_repaired() {
        let span = |left, right, top, alpha| Shadow {
            rect: RECT {
                left,
                right,
                top,
                bottom: top + 1,
            },
            alpha,
        };
        let a = [
            span(-12, 15, 2, 9),
            span(16, 19, 2, 40),
            span(16, 28, 3, 32),
        ];
        let b = [
            span(-9, 6, 2, 9),
            span(6, 11, 2, 8),
            span(12, 18, 2, 9),
            span(20, 27, 3, 32),
        ];
        let clip = RECT {
            left: -8,
            top: 0,
            right: 26,
            bottom: 4,
        };
        let expected = [span(-8, 6, 2, 9), span(12, 15, 2, 9), span(20, 26, 3, 32)];
        assert_eq!(stable(clip, &a, &b), expected);
        assert_eq!(stable(clip, &b, &a), expected);
    }
}

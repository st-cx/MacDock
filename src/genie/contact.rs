//! The last stretch into the actual Dock icon. Both backends use the same
//! screen coordinates, even if the Dock is moving or the display is on the left.
use super::{smooth, R};

const MAX_RADIUS: usize = 144;
const WIDTH: usize = MAX_RADIUS * 2 + 2;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Contact {
    x: f64,
    y: f64,
    radius: f32,
    strength: f32,
}

impl Contact {
    pub(crate) fn new(icon: R, p: f64) -> Self {
        // No time-based state. Reversing a gesture retraces the same blur.
        // In particular the first frame of an overlapping window stays sharp.
        if p <= 0.20
            || !p.is_finite()
            || ![icon.x, icon.y, icon.w, icon.h]
                .into_iter()
                .all(f64::is_finite)
            || icon.w <= 0.
            || icon.h <= 0.
        {
            return Self::default();
        }
        Self {
            x: icon.x + icon.w * 0.5,
            y: icon.y + icon.h * 0.5,
            radius: (icon.w.min(icon.h) * 1.45).clamp(26., MAX_RADIUS as f64) as f32,
            strength: smooth((p - 0.20) / 0.40) as f32,
        }
    }

    pub(crate) fn constants(self, origin: (f64, f64)) -> [f32; 4] {
        if self.strength <= 0. {
            return [0.; 4];
        }
        [
            (self.x - origin.0) as f32,
            (self.y - origin.1) as f32,
            self.radius.recip(),
            self.strength,
        ]
    }

    // CPU fallback. Blur premultiplied channels directly in screen space.
    // Five filtered rows on the stack, no allocation or second frame copy.
    pub(crate) fn apply(
        self,
        dst: &mut [u8],
        stride: usize,
        origin: (f64, f64),
        w: usize,
        h: usize,
    ) {
        if self.strength <= 0. || w == 0 || h == 0 || w > stride {
            return;
        }
        let Some(required) = (h - 1).checked_mul(stride).and_then(|i| i.checked_add(w)) else {
            return;
        };
        if required > dst.len() / 4 {
            return;
        }
        let [cx, cy, inv, strength] = self.constants(origin);
        let x0 = ((cx - self.radius).floor() as usize).min(w);
        let x1 = ((cx + self.radius).ceil() as usize).min(w);
        let y0 = ((cy - self.radius).floor() as usize).min(h);
        let y1 = ((cy + self.radius).ceil() as usize).min(h);
        if x0 >= x1 || y0 >= y1 || x1 - x0 > WIDTH {
            return;
        }
        let px = &mut dst.as_chunks_mut::<4>().0[..required];
        let mut ring = [[[0u16; 4]; WIDTH]; 5];
        let mut xs = [0f32; WIDTH];
        for (i, v) in xs[..x1 - x0].iter_mut().enumerate() {
            let dx = ((i + x0) as f32 + 0.5 - cx) * inv;
            *v = 1. - dx * dx;
        }
        // A separable [1,4,6,4,1] filter. Preserve the unmodified rows until
        // their last use. Coordinates outside the submitted rectangle are clear.
        let mut next = y0.saturating_sub(2);
        for y in y0..y1 {
            while next <= y + 2 {
                let line = &mut ring[next % 5][..x1 - x0];
                if next < h {
                    let src = &px[next * stride..][..w];
                    for (j, out) in line.iter_mut().enumerate() {
                        let x = x0 + j;
                        let a = src.get(x.wrapping_sub(2)).copied().unwrap_or_default();
                        let b = src.get(x.wrapping_sub(1)).copied().unwrap_or_default();
                        let c = src[x];
                        let d = src.get(x + 1).copied().unwrap_or_default();
                        let e = src.get(x + 2).copied().unwrap_or_default();
                        for i in 0..4 {
                            out[i] = (a[i] as u16 + e[i] as u16)
                                + 4 * (b[i] as u16 + d[i] as u16)
                                + 6 * c[i] as u16;
                        }
                    }
                } else {
                    line.fill([0; 4]);
                }
                next += 1;
            }
            let [a, b, c, d, e] = std::array::from_fn(|index| &ring[(y + index + 3) % 5]);
            let dy = (y as f32 + 0.5 - cy) * inv;
            let row = &mut px[y * stride + x0..y * stride + x1];
            for (i, pixel) in row.iter_mut().enumerate() {
                if pixel[3] == 0 {
                    continue;
                }
                let q = xs[i] - dy * dy;
                if q <= 0. {
                    continue;
                }
                let soft = strength * q * q * (3. - 2. * q);
                let mix = (soft * 256. + 0.5) as u32;
                let alpha = ((1. - 0.4 * soft * soft) * 256. + 0.5) as u32;
                for (j, ch) in pixel.iter_mut().enumerate() {
                    let sum = a[i][j] + 4 * b[i][j] + 6 * c[i][j] + 4 * d[i][j] + e[i][j];
                    let blurred = (u32::from(sum) + 128) >> 8;
                    let color = u32::from(*ch) * (256 - mix) + blurred * mix;
                    *ch = ((color * alpha + 32768) >> 16) as u8;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn icon() -> R {
        R {
            x: 20.,
            y: 20.,
            w: 40.,
            h: 40.,
        }
    }

    #[test]
    fn follows_live_dpi_target_and_reverses_without_history() {
        let a = icon();
        for p in [0., 0.20, f64::NAN] {
            assert_eq!(Contact::new(a, p).constants((5., 0.)), [0.; 4]);
        }
        let before = Contact::new(a, 0.39);
        let _ = Contact::new(a, 0.92);
        let after = Contact::new(a, 0.39);
        assert_eq!(before, after);
        assert!(before.strength > 0. && before.strength < 1.);
        let moved = R {
            x: -1320.,
            y: 47.,
            w: 68.,
            h: 68.,
        };
        let [x, y, inv, amount] = Contact::new(moved, 0.8).constants((-1500., 20.));
        assert_eq!((x, y, amount), (214., 61., 1.));
        assert!(inv < before.radius.recip());
        assert_eq!(Contact::new(R { w: 0., ..a }, 0.88).strength, 0.);
    }

    #[test]
    fn only_the_icon_end_loses_contrast_and_opacity() {
        let w = 231;
        let mut original = vec![0u8; 4 * w * w];
        for (i, px) in original.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let v = if (i % w + i / w) % 2 == 0 { 255 } else { 0 };
            *px = [v, v, v, 255];
        }
        let mut pixels = original.clone();
        let contact = Contact::new(icon(), 0.76);
        contact.apply(&mut pixels, w, (-75.5, -75.5), w, w);
        let at = |x: usize, y: usize| pixels.as_chunks::<4>().0[y * w + x];
        let center = at(115, 115);
        assert!(
            center[0].abs_diff(77) <= 1 && center[3].abs_diff(153) <= 1,
            "{center:?}"
        );
        assert!(at(116, 115)[0].abs_diff(center[0]) <= 2);
        for (x, y) in [(145, 115), (85, 115), (115, 145), (115, 85)] {
            let rim = at(x, y);
            assert!(rim[3] > center[3] && rim[3] < 255);
        }
        for (i, (a, b)) in pixels
            .as_chunks::<4>()
            .0
            .iter()
            .zip(original.as_chunks::<4>().0)
            .enumerate()
        {
            if (i % w).abs_diff(115).pow(2) + (i / w).abs_diff(115).pow(2) >= 58 * 58 {
                assert_eq!(a, b);
            }
            assert!(a[..3].iter().all(|v| *v <= a[3]));
        }
    }

    #[test]
    fn clipped_rows_and_padding_are_not_reused_as_pixels() {
        for (w, h) in [(1, 1), (1, 9), (3, 47), (87, 2), (96, 120), (406, 322)] {
            let stride = w + 5;
            let mut data = vec![199; stride * h * 4];
            for line in data.chunks_exact_mut(stride * 4) {
                line[..4 * w].fill(0);
            }
            let reference = data.clone();
            for (x, y) in [(40., 40.), (-45., -10.), (1000., -340.)] {
                let c = Contact::new(icon(), 0.93);
                c.apply(&mut data, stride, (x, y), w, h);
                c.apply(&mut data[..4], stride, (x, y), w + 2, h);
                assert_eq!(data, reference);
            }
        }
    }
}

//! Pixel arithmetic shared by the layered windows. Keep the same
//! premultiplication and rounding on every supported architecture.
type Pixel = [u8; 4];

/// Premultiplied source over destination. Empty and opaque spans are common
/// on the icon plane and on the straight spans of the Dock respectively.
pub fn over_sparse(dst: &mut [u8], src: &[u8]) {
    let count = dst.len().min(src.len());
    #[cfg(target_arch = "x86_64")]
    let offset = {
        use core::arch::x86_64::*;
        // Every x86-64 CPU has SSE2. Each load/store covers exactly one
        // complete 16-byte chunk, regardless of the DIB's row alignment.
        let (d, _) = dst[..count].as_chunks_mut::<16>();
        let (s, _) = src[..count].as_chunks::<16>();
        unsafe {
            let z = _mm_setzero_si128();
            let full = _mm_set1_epi32(255);
            for (to, from) in d.iter_mut().zip(s) {
                let fg = _mm_loadu_si128(from.as_ptr().cast());
                let a = _mm_srli_epi32::<24>(fg);
                let clear = _mm_cmpeq_epi32(a, z);
                if _mm_movemask_epi8(clear) == 0xffff {
                    continue;
                }
                if _mm_movemask_epi8(_mm_cmpeq_epi32(a, full)) == 0xffff {
                    _mm_storeu_si128(to.as_mut_ptr().cast(), fg);
                    continue;
                }
                let bg = _mm_loadu_si128(to.as_ptr().cast());
                // Replicate inverse alpha for all four channels. For a
                // product p in 0..65025, round(p / 255) is exactly
                // ((p + 128) + ((p + 128) >> 8)) >> 8.
                let scale = |c, alpha| {
                    let k = _mm_shufflehi_epi16::<0x00>(_mm_shufflelo_epi16::<0x00>(alpha));
                    let n = _mm_add_epi16(_mm_mullo_epi16(c, k), _mm_set1_epi16(128));
                    _mm_srli_epi16::<8>(_mm_add_epi16(n, _mm_srli_epi16::<8>(n)))
                };
                let k = _mm_sub_epi32(full, a);
                let low = scale(_mm_unpacklo_epi8(bg, z), _mm_unpacklo_epi32(k, k));
                let high = scale(_mm_unpackhi_epi8(bg, z), _mm_unpackhi_epi32(k, k));
                let mixed = _mm_add_epi8(_mm_andnot_si128(clear, fg), _mm_packus_epi16(low, high));
                _mm_storeu_si128(to.as_mut_ptr().cast(), mixed);
            }
        }
        d.len() * 16
    };
    #[cfg(not(target_arch = "x86_64"))]
    let offset = 0;
    over_tail(&mut dst[offset..count], &src[offset..count]);
}

fn over_tail(dst: &mut [u8], src: &[u8]) {
    for (d, s) in dst.chunks_exact_mut(4).zip(src.chunks_exact(4)) {
        let a = s[3] as u32;
        if a == 0 {
            continue;
        }
        if a == 255 {
            d.copy_from_slice(s);
            continue;
        }
        let k = 255 - a;
        for i in 0..4 {
            d[i] = (s[i] as u32 + (d[i] as u32 * k + 127) / 255) as u8;
        }
    }
}

/// Blend a displaced bilinear sample into the existing glass. Only colour
/// channels change; the antialiased coverage of the plate stays intact.
#[inline]
pub(super) fn bend(
    p: &mut Pixel,
    sample: [Pixel; 4],
    uv: (f32, f32),
    fall: f32,
    ends: f32,
    shade: f32,
    gleam: f32,
) {
    #[cfg(target_arch = "x86_64")]
    // SAFETY: x86-64 guarantees SSE2. All operands here are values, with
    // no SIMD pointer access, alignment or padding requirements.
    unsafe {
        let [a, b, c, d] = sample;
        let (j, k) = ([a, b], [c, d]);
        let (fx, fy) = uv;
        let alpha = p[3] as f32;
        use core::arch::x86_64::*;
        let rgba = |a: [u8; 4]| {
            let v = _mm_cvtsi32_si128(i32::from_le_bytes(a));
            let z = _mm_setzero_si128();
            _mm_cvtepi32_ps(_mm_unpacklo_epi16(_mm_unpacklo_epi8(v, z), z))
        };
        let mix = |[l, r]: [Pixel; 2]| {
            _mm_add_ps(
                _mm_mul_ps(rgba(l), _mm_set1_ps(1. - fx)),
                _mm_mul_ps(rgba(r), _mm_set1_ps(fx)),
            )
        };
        let sample = _mm_add_ps(
            _mm_mul_ps(mix(j), _mm_set1_ps(1. - fy)),
            _mm_mul_ps(mix(k), _mm_set1_ps(fy)),
        );
        let base = rgba(*p);
        let bent = _mm_add_ps(
            base,
            _mm_mul_ps(
                _mm_mul_ps(_mm_sub_ps(sample, base), _mm_set1_ps(fall)),
                _mm_set1_ps(ends),
            ),
        );
        let bent = _mm_mul_ps(bent, _mm_set1_ps(1. - shade));
        let a = _mm_set1_ps(alpha);
        let light = _mm_mul_ps(_mm_sub_ps(a, bent), _mm_set1_ps(gleam));
        let v = _mm_min_ps(
            a,
            _mm_add_ps(bent, _mm_mul_ps(light, _mm_set_ps(0., 0.81, 0.93, 1.))),
        );
        let half = _mm_set1_ps(0.5);
        let round = _mm_cvttps_epi32(_mm_and_ps(_mm_cmpge_ps(v, half), _mm_add_ps(v, half)));
        let short = _mm_packs_epi32(round, round);
        let color = _mm_cvtsi128_si32(_mm_packus_epi16(short, short)).to_le_bytes();
        p[..3].copy_from_slice(&color[..3]);
    }
    #[cfg(not(target_arch = "x86_64"))]
    bend_one(p, sample, uv, fall, ends, shade, gleam);
}

#[cfg(any(test, not(target_arch = "x86_64")))]
#[inline]
fn bend_one(
    p: &mut Pixel,
    sample: [Pixel; 4],
    (fx, fy): (f32, f32),
    fall: f32,
    ends: f32,
    shade: f32,
    gleam: f32,
) {
    let alpha = p[3] as f32;
    for c in 0..3 {
        let mix = |i: usize| sample[i][c] as f32 * (1. - fx) + sample[i + 1][c] as f32 * fx;
        let v = mix(0) * (1. - fy) + mix(2) * fy;
        let base = p[c] as f32;
        let bent = (base + (v - base) * fall * ends) * (1. - shade);
        p[c] = (bent + (alpha - bent) * gleam * [1., 0.93, 0.81][c])
            .min(alpha)
            .round() as u8;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn over_matches_scalar_for_all_alpha_and_channel_products() {
        let mut bg = vec![0; 256 * 256 * 4 + 19];
        let mut fg = bg.clone();
        for (i, (d, s)) in bg[1..]
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(fg[2..].as_chunks_mut::<4>().0)
            .enumerate()
        {
            let (v, a) = ((i >> 8) as u8, i as u8);
            *d = [v, 255 - v, v.rotate_left(2), v];
            *s = [0, a, a / 3, a];
        }
        for (n, m) in [
            (0, 0),
            (7, 11),
            (15, 12),
            (16, 33),
            (33, 31),
            (bg.len() - 1, fg.len() - 3),
        ] {
            let mut actual = bg.clone();
            let mut expected = bg.clone();
            over_sparse(&mut actual[1..=n], &fg[2..m + 2]);
            over_tail(&mut expected[1..=n], &fg[2..m + 2]);
            assert_eq!(actual, expected);
        }
        for alpha in [0, 255] {
            for p in fg.as_chunks_mut::<4>().0 {
                *p = [29, 12, 127, alpha];
            }
            let mut actual = bg.clone();
            let mut expected = bg.clone();
            over_sparse(&mut actual, &fg);
            over_tail(&mut expected, &fg);
            assert_eq!(actual, expected);
        }
    }

    #[test]
    fn displaced_colour_matches_scalar_even_near_rounding_boundaries() {
        let mut state = 0xfaceb00cu32;
        let mut next = || {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            state
        };
        for i in 0..32768 {
            let mut actual = next().to_le_bytes();
            let mut expected = actual;
            let src = std::array::from_fn(|_| next().to_le_bytes());
            let mut unit = || (next() >> 8) as f32 / 16777216.;
            let uv = (unit(), unit());
            let fall = unit();
            let ends = if i % 4 == 0 { 1. } else { unit() };
            let shade = unit() * 0.055;
            let gleam = unit() * 0.31;
            bend(&mut actual, src, uv, fall, ends, shade, gleam);
            bend_one(&mut expected, src, uv, fall, ends, shade, gleam);
            assert_eq!(actual, expected);
        }
    }
}

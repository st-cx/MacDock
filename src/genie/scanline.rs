//! Fixed-point bilinear interpolation on fully covered runs of the CPU
//! renderer. Fractional edges, clipped texels and the tail use the scalar
//! path. No extra frame, staging pixels or pre-scaled texture.
type Pixel = [u8; 4];

/// Return the number of leading pixels that are complete. Announce the
/// write only after validating every index used by the two-texel loads.
#[inline]
pub(super) fn interior(
    out: &mut [Pixel],
    upper: &[Pixel],
    lower: &[Pixel],
    x: i64,
    step: i64,
    fy: u32,
) -> usize {
    let n = out.len() / 4 * 4;
    if n == 0 || x < 0 || step < 0 || fy > 255 {
        return 0;
    }
    let Some(end) = step.checked_mul(n as i64 - 1).and_then(|v| x.checked_add(v)) else {
        return 0;
    };
    if (end >> 16) as usize >= upper.len().min(lower.len()).saturating_sub(1) {
        return 0;
    }
    // SAFETY: x increases monotonically, both source rows contain the
    // inclusive range [floor(x), floor(end)+1]. Each store is exactly one
    // 16-byte output chunk. Windows x64 guarantees SSE2.
    unsafe { filter(&mut out[..n], upper, lower, x, step, fy as i16) }
    n
}

use std::arch::x86_64::*;

#[inline(always)]
unsafe fn mix(a: __m128i, b: __m128i, amount: __m128i) -> __m128i {
    // All lanes are 0..255. a*256 + (b-a)*f lies in 0..65280.
    // Wrapping add/multiply followed by a logical shift exactly matches
    // the two individual round-down operations in lerp2.
    _mm_srli_epi16::<8>(_mm_add_epi16(
        _mm_slli_epi16::<8>(a),
        _mm_mullo_epi16(_mm_sub_epi16(b, a), amount),
    ))
}

#[inline(always)]
unsafe fn horizontal(row: *const Pixel, a: usize, b: usize, fx: __m128i) -> __m128i {
    // Two adjacent pixels per (possibly unaligned) 64-bit load.
    let pair = _mm_unpacklo_epi32(
        _mm_loadl_epi64(row.add(a).cast()),
        _mm_loadl_epi64(row.add(b).cast()),
    );
    let zero = _mm_setzero_si128();
    mix(_mm_unpacklo_epi8(pair, zero), _mm_unpackhi_epi8(pair, zero), fx)
}

#[inline(always)]
unsafe fn filter(
    out: &mut [Pixel],
    upper: &[Pixel],
    lower: &[Pixel],
    mut x: i64,
    step: i64,
    fy: i16,
) {
    let vertical = _mm_set1_epi16(fy);
    let alpha = _mm_set1_epi32(0xff00_0000u32 as i32);
    let pair = |p: i64, q: i64| {
        let (a, b) = ((p >> 16) as usize, (q >> 16) as usize);
        let weight = |s: i64| (((s >> 8) & 255) as i32) * 0x0001_0001;
        let (u, v) = (weight(p), weight(q));
        let fx = _mm_set_epi32(v, v, u, u);
        mix(
            horizontal(upper.as_ptr(), a, b, fx),
            horizontal(lower.as_ptr(), a, b, fx),
            vertical,
        )
    };
    for chunk in out.as_chunks_mut::<4>().0 {
        let lo = pair(x, x + step);
        let hi = pair(x + 2 * step, x + 3 * step);
        _mm_storeu_si128(chunk.as_mut_ptr().cast(), _mm_or_si128(_mm_packus_epi16(lo, hi), alpha));
        x = x.wrapping_add(step.wrapping_mul(4));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::lerp2;

    #[test]
    fn interior_matches_scalar_with_nonuniform_opacity_and_unaligned_rows() {
        let input = (0..600u32)
            .map(|x| (x.wrapping_mul(0x9e37_79b9)).to_ne_bytes())
            .collect::<Vec<_>>();
        for fy in 0..256 {
            for step in [0i64, 1, 255, 19968, 49111, 65536, 88989, 270000] {
                let x = 155i64 * i64::from(fy);
                let mut out = [[139; 4]; 59];
                let top = &input[1..269];
                let bottom = &input[301..560];
                assert_eq!(interior(&mut out[1..], top, bottom, x, step, fy), 56);
                assert_eq!(out[0], [139; 4]);
                assert_eq!(out[57..], [[139; 4]; 2]);
                for (i, got) in out[1..57].iter().enumerate() {
                    let sx = x + i as i64 * step;
                    let j = (sx >> 16) as usize;
                    let f = (sx as u32 >> 8) & 255;
                    let sample = |r: &[Pixel]| lerp2(u32::from_ne_bytes(r[j]), u32::from_ne_bytes(r[j+1]), f);
                    let expected = lerp2(sample(top), sample(bottom), fy) | 0xff00_0000;
                    assert_eq!(*got, expected.to_ne_bytes());
                }
            }
        }
    }

    #[test]
    fn rejects_short_and_overflowing_rows_before_writing() {
        let input = [[45; 4]; 8];
        for (x, step) in [(-1, 0), (0, -1), (0, i64::MAX), (0, 65536), (7 << 16, 0)] {
            let mut out = [[84; 4]; 8];
            assert_eq!(interior(&mut out, &input, &input, x, step, 0), 0);
            assert_eq!(out, [[84; 4]; 8]);
        }
    }
}

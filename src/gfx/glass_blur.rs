//! Three separable box passes. Keep just the rows in the vertical window:
//! by the time a row of the source is overwritten, it is already in the ring.
use tiny_skia::Pixmap;

pub fn blur(pm: &mut Pixmap, radius: f32) {
    filter::<false>(pm, radius);
}

/// A cropped screen strip does not become transparent beyond its bounds.
/// Replicate the nearest physical pixel, including in the two intermediate
/// passes. Shadow masks and other transparent artwork still use `blur`.
pub fn blur_background(pm: &mut Pixmap, radius: f32) {
    filter::<true>(pm, radius);
}

fn filter<const EXTEND: bool>(pm: &mut Pixmap, radius: f32) {
    let radius = ((radius / 2.0) * 0.9).round().max(1.) as usize;
    let (w, h) = (pm.width() as usize, pm.height() as usize);
    passes::<EXTEND>(pm.data_mut(), w, h, radius);
}

// Every sum is at most 255 * div. For div < 256 the reciprocal rounded
// upwards is exact after truncation because 255 * div^2 < 2^24.
fn reciprocal(div: usize) -> Option<u32> {
    (div < 256).then(|| (1u32 << 24).div_ceil(div as u32))
}

// Little-endian pixel order is enough here. The first and third bytes
// share a 32-bit half and the second and fourth share the other half.
#[inline]
fn pack(p: &[u8; 4]) -> u64 {
    let x = u32::from_le_bytes(*p) as u64;
    (x & 0x00ff_00ff) | ((x & 0xff00_ff00) << 24)
}

#[inline]
fn horizontal<const EXTEND: bool>(src: &[u8], dst: &mut [u8], r: usize, inv: Option<u32>) {
    let input = src.as_chunks::<4>().0;
    let output = dst.as_chunks_mut::<4>().0;
    if let Some(k) = inv {
        // At most 255 pixels, so each channel fits in 16 bits without
        // carrying into its neighbour. Each scaled channel fits in 32.
        const PAIR: u64 = 0x0000_ffff_0000_ffff;
        let mut acc: u64 = input.iter().take(r + 1).map(pack).sum();
        if EXTEND {
            acc += pack(&input[0]) * r as u64;
            acc += pack(&input[input.len() - 1]) * (r + 1).saturating_sub(input.len()) as u64;
        }
        let average = |acc:u64| {
            let first = (acc & PAIR) * u64::from(k);
            let last = ((acc >> 16) & PAIR) * u64::from(k);
            [
                (first >> 24) as u8,
                (first >> 56) as u8,
                (last >> 24) as u8,
                (last >> 56) as u8,
            ]
        };
        // Keep the long interior branch-free. At the boundary the
        // outgoing/incoming pixel is either replicated or transparent.
        let width = input.len();
        let div = r*2 + 1;
        if width >= div {
            let left = if EXTEND { pack(&input[0]) } else { 0 };
            let right = if EXTEND { pack(&input[width-1]) } else { 0 };
            for (px, new) in output[..r].iter_mut().zip(&input[r + 1..]) {
                *px = average(acc);
                acc = acc - left + pack(new);
            }
            for ((px, old), new) in output[r..].iter_mut().zip(input).zip(&input[div..]) {
                *px = average(acc);
                acc = acc - pack(old) + pack(new);
            }
            for (px, old) in output[width - r - 1..].iter_mut().zip(&input[width - div..]) {
                *px = average(acc);
                acc = acc - pack(old) + right;
            }
        } else {
            for (i, px) in output.iter_mut().enumerate() {
                *px = average(acc);
                if EXTEND || i >= r {
                    acc -= pack(&input[i.saturating_sub(r)]);
                }
                if let Some(p) = input.get(i + r + 1) {
                    acc += pack(p);
                } else if EXTEND {
                    acc += pack(&input[input.len() - 1]);
                }
            }
        }
    } else {
        // Wide kernels need individual sums. Keep the same integer
        // truncation at every pass.
        let div = (2 * r + 1) as u32;
        let mut acc = [0u32; 4];
        for p in input.iter().take(r + 1) {
            for c in 0..4 {
                acc[c] += u32::from(p[c]);
            }
        }
        if EXTEND {
            let tail = (r + 1).saturating_sub(input.len()) as u32;
            for c in 0..4 {
                acc[c] += u32::from(input[0][c]) * r as u32
                    + u32::from(input[input.len() - 1][c]) * tail;
            }
        }
        for (i, px) in output.iter_mut().enumerate() {
            *px = acc.map(|a| (a / div) as u8);
            if EXTEND || i >= r {
                for c in 0..4 {
                    acc[c] -= u32::from(input[i.saturating_sub(r)][c]);
                }
            }
            if let Some(p) = input.get(i + r + 1) {
                for c in 0..4 {
                    acc[c] += u32::from(p[c]);
                }
            } else if EXTEND {
                for c in 0..4 {
                    acc[c] += u32::from(input[input.len() - 1][c]);
                }
            }
        }
    }
}

fn window_rows(height: usize, div: usize) -> usize {
    height.min(div)
}

fn passes<const EXTEND: bool>(data: &mut [u8], w: usize, h: usize, r: usize) {
    let stride = w * 4;
    let div = r.saturating_mul(2).saturating_add(1);
    // Tiny source and extreme radii: one axis will necessarily truncate
    // to zero. Avoid any scratch allocation or oversized index arithmetic.
    if (!EXTEND && div > w.min(h).saturating_mul(255)) || div > u32::MAX as usize / 255 {
        data.fill(0);
        return;
    }
    let inv = reciprocal(div);
    let count = window_rows(h, div);
    let mut ring = Vec::<u8>::new();
    let mut sum = Vec::<u32>::new();
    // A failed paint should not take down the entire desktop app. In
    // particular, never return an unblurred copy of the captured backdrop.
    if ring.try_reserve_exact(stride * count).is_err() || sum.try_reserve_exact(stride).is_err() {
        data.fill(0);
        return;
    }
    ring.resize(stride * count, 0);
    sum.resize(stride, 0);
    for _ in 0..3 {
        sum.fill(0);
        for (src, row) in data
            .chunks_exact(stride)
            .zip(ring.chunks_exact_mut(stride))
            .take(r + 1)
        {
            horizontal::<EXTEND>(src, row, r, inv);
            for (a, &v) in sum.iter_mut().zip(row.iter()) {
                *a += u32::from(v);
            }
        }
        if EXTEND {
            for (a, &v) in sum.iter_mut().zip(&ring[..stride]) {
                *a += u32::from(v) * r as u32;
            }
            if r + 1 > h {
                let tail = (r + 1 - h) as u32;
                for (a, &v) in sum.iter_mut().zip(&ring[(h - 1) * stride..]) {
                    *a += u32::from(v) * tail;
                }
            }
        }
        for y in 0..h {
            let out = &mut data[y * stride..][..stride];
            match inv {
                Some(k) => {
                    for (o, &a) in out.iter_mut().zip(&sum) {
                        *o = ((a * k) >> 24) as u8;
                    }
                }
                None => {
                    for (o, &a) in out.iter_mut().zip(&sum) {
                        *o = (a / div as u32) as u8;
                    }
                }
            }
            // Subtract the evicted row before reusing its slot. The incoming
            // row is always below the output so its source is still intact.
            if EXTEND || y >= r {
                let row = &ring[(y.saturating_sub(r) % count) * stride..][..stride];
                for (a, &v) in sum.iter_mut().zip(row) {
                    *a -= u32::from(v);
                }
            }
            let next = y + r + 1;
            if next < h {
                let row = &mut ring[(next % count) * stride..][..stride];
                horizontal::<EXTEND>(&data[next * stride..][..stride], row, r, inv);
                for (a, &v) in sum.iter_mut().zip(row.iter()) {
                    *a += u32::from(v);
                }
            } else if EXTEND {
                let row = &ring[((h - 1) % count) * stride..][..stride];
                for (a, &v) in sum.iter_mut().zip(row) {
                    *a += u32::from(v);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opaque_screen_strip_preserves_colour_at_every_boundary() {
        for (w, h, radius) in [(1, 1, 600.), (7, 3, 56.), (2560, 77, 6.25), (72, 1440, 8.)] {
            let mut image = Pixmap::new(w, h).unwrap();
            let value = [180, 24, 211, 255];
            image.data_mut().as_chunks_mut::<4>().0.fill(value);
            blur_background(&mut image, radius);
            assert!(image.data().as_chunks::<4>().0.iter().all(|p| *p == value), "{w}x{h}");
            blur(&mut image, radius);
            assert!(image.data()[3] < 255, "shadow still needs transparent padding");
        }
    }

    #[test]
    fn screen_strip_matches_a_clamped_box_filter_including_ring_wraps() {
        for (w, h, r) in [(1, 8, 2), (2, 3, 7), (4, 1, 1), (6, 7, 3), (7, 7, 3), (8, 7, 3), (75, 49, 3), (21, 44, 17), (7, 31, 128)] {
            let mut src = vec![0u8; w * h * 4];
            for (n, p) in src.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                *p = [(n * 89) as u8, (n / 3) as u8, (n * 17 + 31) as u8, 255];
            }
            let mut actual = src.clone();
            passes::<true>(&mut actual, w, h, r);
            let mut tmp = vec![0; src.len()];
            for _ in 0..3 {
                for horizontal in [true, false] {
                    for y in 0..h {
                        for x in 0..w {
                            let mut sums = [0_u32; 4];
                            for tap in 0..=2 * r {
                                let bound = |n: usize, size| (n + tap).saturating_sub(r).min(size - 1);
                                let i = if horizontal { y * w + bound(x, w) } else { bound(y, h) * w + x };
                                for c in 0..4 { sums[c] += u32::from(src[i * 4 + c]); }
                            }
                            let start = (y * w + x) * 4;
                            tmp[start..start + 4].copy_from_slice(&sums.map(|v| (v / (2 * r + 1) as u32) as u8));
                        }
                    }
                    std::mem::swap(&mut src, &mut tmp);
                }
            }
            assert!(actual == src, "{w}x{h} radius={r}");
        }
    }

    #[test]
    #[ignore="synthetic CPU timing, no screens or capture sessions"]
    fn measure_background_and_shadow_filters() {
        use std::{hint::black_box, time::Instant};
        for (w, h, radius) in [(1610, 77, 6.25), (2560, 77, 6.25), (1610, 77, 36.25)] {
            let mut input = Pixmap::new(w, h).unwrap();
            for (i, p) in input.data_mut().as_chunks_mut::<4>().0.iter_mut().enumerate() {
                *p = [(i * 21) as u8, (i / 7) as u8, (i * 13 + 47) as u8, 255];
            }
            let mut tmp = input.clone();
            let mut samples = [Vec::new(), Vec::new()];
            for n in 0..if cfg!(debug_assertions) { 7 } else { 49 } {
                for i in [n % 2, 1 - n % 2] {
                    tmp.data_mut().copy_from_slice(input.data());
                    let start = Instant::now();
                    if i == 0 { blur(&mut tmp, radius); } else { blur_background(&mut tmp, radius); }
                    black_box(tmp.data());
                    if n > 0 { samples[i].push(start.elapsed().as_micros()); }
                }
            }
            let [shadow, screen] = samples.map(|mut v| {v.sort_unstable(); v[v.len() / 2]});
            println!("{w}x{h} radius={radius} median shadow={shadow}us screen={screen}us");
        }
    }

    #[test]
    fn packed_bytes_do_not_carry_across_colour_channels() {
        for r in 1..=127 {
            let mult = reciprocal(2 * r + 1).unwrap();
            let width = 2 * r + 5;
            let mut row = vec![0u8; width * 4];
            for (i, p) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                p.copy_from_slice(&[255, (i * 31) as u8, if i % 3 == 0 { 1 } else { 0 }, 255]);
            }
            let mut fast = vec![0; row.len()];
            let mut reference = fast.clone();
            horizontal::<false>(&row, &mut fast, r, Some(mult));
            horizontal::<false>(&row, &mut reference, r, None);
            assert_eq!(fast, reference, "{r}");
            horizontal::<true>(&row, &mut fast, r, Some(mult));
            horizontal::<true>(&row, &mut reference, r, None);
            assert_eq!(fast, reference, "{r}");
        }
    }
    #[test]
    fn four_k_scratch_depends_on_the_filter_not_the_frame_height() {
        let bytes = |w: usize, h: usize, r: usize| {
            4usize * w * (window_rows(h, 2 * r + 1) + std::mem::size_of::<u32>())
        };
        assert_eq!(bytes(3840, 2160, 22), 752640);
        assert_eq!(bytes(3840, 4320, 22), 752640);
        assert_eq!(bytes(2560, 1440, 17), 399360);
        assert_eq!(bytes(1370, 180, 3), 60280);
        assert_eq!(window_rows(5, 511), 5);
    }
    #[test]
    fn extreme_kernel_needs_no_enormous_ring() {
        let mut px = [255u8; 16];
        passes::<false>(&mut px, 2, 2, usize::MAX);
        assert_eq!(px, [0; 16]);
    }
}

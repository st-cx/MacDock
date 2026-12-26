//! Three separable box passes. Keep just the rows in the vertical window:
//! by the time a row of the source is overwritten, it is already in the ring.
use tiny_skia::Pixmap;

pub fn blur(pm: &mut Pixmap, radius: f32) {
    let radius = ((radius / 2.0) * 0.9).round().max(1.) as usize;
    let (w, h) = (pm.width() as usize, pm.height() as usize);
    passes(pm.data_mut(), w, h, radius);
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
fn horizontal(src: &[u8], dst: &mut [u8], r: usize, inv: Option<u32>) {
    let input = src.as_chunks::<4>().0;
    let output = dst.as_chunks_mut::<4>().0;
    if let Some(k) = inv {
        // At most 255 pixels, so each channel fits in 16 bits without
        // carrying into its neighbour. Each scaled channel fits in 32.
        const PAIR: u64 = 0x0000_ffff_0000_ffff;
        let mut acc: u64 = input.iter().take(r + 1).map(pack).sum();
        for (i, px) in output.iter_mut().enumerate() {
            let first = (acc & PAIR) * u64::from(k);
            let last = ((acc >> 16) & PAIR) * u64::from(k);
            *px = [
                (first >> 24) as u8,
                (first >> 56) as u8,
                (last >> 24) as u8,
                (last >> 56) as u8,
            ];
            if i >= r {
                acc -= pack(&input[i - r]);
            }
            if let Some(p) = input.get(i + r + 1) {
                acc += pack(p);
            }
        }
    } else {
        // Wide kernels need individual sums. Keep transparent padding
        // and the original integer truncation at every pass.
        let div = (2 * r + 1) as u32;
        let mut acc = [0u32; 4];
        for p in input.iter().take(r + 1) {
            for c in 0..4 {
                acc[c] += u32::from(p[c]);
            }
        }
        for (i, px) in output.iter_mut().enumerate() {
            *px = acc.map(|a| (a / div) as u8);
            if i >= r {
                for c in 0..4 {
                    acc[c] -= u32::from(input[i - r][c]);
                }
            }
            if let Some(p) = input.get(i + r + 1) {
                for c in 0..4 {
                    acc[c] += u32::from(p[c]);
                }
            }
        }
    }
}

fn window_rows(height: usize, div: usize) -> usize {
    height.min(div)
}

fn passes(data: &mut [u8], w: usize, h: usize, r: usize) {
    let stride = w * 4;
    let div = r.saturating_mul(2).saturating_add(1);
    // Tiny source and extreme radii: one axis will necessarily truncate
    // to zero. Avoid any scratch allocation or oversized index arithmetic.
    if div > w.min(h).saturating_mul(255) || div > u32::MAX as usize / 255 {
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
            horizontal(src, row, r, inv);
            for (a, &v) in sum.iter_mut().zip(row.iter()) {
                *a += u32::from(v);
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
            if y >= r {
                let row = &ring[((y - r) % count) * stride..][..stride];
                for (a, &v) in sum.iter_mut().zip(row) {
                    *a -= u32::from(v);
                }
            }
            let next = y + r + 1;
            if next < h {
                let row = &mut ring[(next % count) * stride..][..stride];
                horizontal(&data[next * stride..][..stride], row, r, inv);
                for (a, &v) in sum.iter_mut().zip(row.iter()) {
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
            horizontal(&row, &mut fast, r, Some(mult));
            horizontal(&row, &mut reference, r, None);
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
        passes(&mut px, 2, 2, usize::MAX);
        assert_eq!(px, [0; 16]);
    }
}

//! Compact restore previews. Preserve the original pixel box boundaries
//! and single rounding step, including for odd client widths and alpha.
use tiny_skia::{Pixmap, PixmapRef};

// Only used after the exact PNG is durable. Box average directly into the
// fallback so a 4K image needs no half-size or floating-point scratch frame.
pub(super) fn cold_frame(src: PixmapRef<'_>) -> Option<Pixmap> {
    const WIDTH: usize = 384;
    let (w, h) = (src.width() as usize, src.height() as usize);
    let scale = (WIDTH as f64 / w as f64)
        .min((110000. / (w * h) as f64).sqrt())
        .min(1.);
    let dw = ((w as f64 * scale).floor() as usize).max(1);
    let dh = ((h as f64 * scale).floor() as usize).max(1);
    let mut out = Pixmap::new(dw as u32, dh as u32)?;

    // One scanline of partial channel sums (20 KiB for QHD, 32 KiB
    // maximum). Unusual aspect ratios and oversized inputs retain the
    // direct path. Every sum in the fast path fits in 16 bits.
    if w > 4096 || h < 3 || w.div_ceil(dw) * h.div_ceil(dh) > 256 {
        cold_boxes(src, &mut out);
        return Some(out);
    }
    let stride = w * 4;
    let mut line = vec![0u16; stride];
    let mut splits = [0usize; WIDTH + 1];
    for (i, x) in splits[..=dw].iter_mut().enumerate() {
        *x = i * w / dw;
    }
    // Floor partitioning yields at most two different widths and heights.
    // For n <= 256 and s <= 255*n + floor(n/2), rounding 2^24/n up
    // adds strictly less than 1/n to s/n. The floor is exact and the
    // product fits u32. Keep the original single rounding, including alpha.
    let (dx, dy) = (w / dw, h / dh);
    let factors = [dy, dy + 1]
        .map(|rows| [dx, dx + 1].map(|cols| (1u32 << 24).div_ceil((rows * cols) as u32)));
    for (y, row) in out.data_mut().chunks_exact_mut(dw * 4).enumerate() {
        let (top, bottom) = (y * h / dh, (y + 1) * h / dh);
        let mut pairs = src.data()[top * stride..bottom * stride].chunks_exact(stride * 2);
        line.fill(0);
        for pair in &mut pairs {
            let (a, b) = pair.split_at(stride);
            for ((sum, &u), &v) in line.iter_mut().zip(a).zip(b) {
                *sum += u16::from(u) + u16::from(v);
            }
        }
        for (sum, &v) in line.iter_mut().zip(pairs.remainder()) {
            *sum += u16::from(v);
        }
        let cols = line.as_chunks::<4>().0;
        let [short, long] = factors[usize::from(bottom - top != dy)];
        for (x, px) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let (l, r) = (splits[x], splits[x + 1]);
            let n = ((bottom - top) * (r - l)) as u32;
            let mut sums = [n / 2; 4];
            for p in &cols[l..r] {
                for c in 0..4 {
                    sums[c] += u32::from(p[c]);
                }
            }
            let factor = if r - l == dx { short } else { long };
            for c in 0..4 {
                px[c] = ((sums[c] * factor) >> 24) as u8;
            }
        }
    }
    Some(out)
}

fn cold_boxes(src: PixmapRef<'_>, out: &mut Pixmap) {
    let (w, h) = (src.width() as usize, src.height() as usize);
    let (dw, dh) = (out.width() as usize, out.height() as usize);
    for (y, row) in out.data_mut().chunks_exact_mut(dw * 4).enumerate() {
        let (top, bottom) = (y * h / dh, (y + 1) * h / dh);
        for (x, px) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let (l, r) = (x * w / dw, (x + 1) * w / dw);
            let n = ((bottom - top) * (r - l)) as u32;
            let mut sum = [n / 2; 4];
            for j in top..bottom {
                for p in src.data()[(j * w + l) * 4..(j * w + r) * 4].as_chunks::<4>().0 {
                    for c in 0..4 {
                        sum[c] += p[c] as u32;
                    }
                }
            }
            for c in 0..4 {
                px[c] = (sum[c] / n) as u8;
            }
        }
    }
}

#[test]
fn cold_box_division_matches_all_channel_sums() {
    for n in 1..=256u32 {
        let factor = (1u32 << 24).div_ceil(n);
        for sum in n / 2..=255 * n + n / 2 {
            assert_eq!((sum * factor) >> 24, sum / n);
        }
    }
}

#[test]
fn cold_frame_matches_direct_boxes_with_alpha_and_odd_edges() {
    for (w, h) in [
        (1, 1),
        (93, 2),
        (4097, 6),
        (383, 311),
        (385, 311),
        (843, 481),
        (721, 1613),
        (2560, 1440),
        (4096, 107),
    ] {
        let mut src = Pixmap::new(w, h).unwrap();
        let mut seed = 101u32;
        for px in src.data_mut().as_chunks_mut::<4>().0 {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let [r, g, b, a] = seed.to_le_bytes();
            *px = [r.min(a), g.min(a), b.min(a), a];
        }
        let got = cold_frame(src.as_ref()).unwrap();
        let mut expected = Pixmap::new(got.width(), got.height()).unwrap();
        cold_boxes(src.as_ref(), &mut expected);
        assert!(got.data() == expected.data(), "{w}x{h}");
    }
}

#[test]
fn cold_fallback_bounds_landscape_and_portrait() {
    for (w, h) in [(1921, 1081), (703, 1601), (770, 443)] {
        let mut frame = Pixmap::new(w, h).unwrap();
        frame.fill(tiny_skia::Color::WHITE);
        let small = cold_frame(frame.as_ref()).unwrap();
        assert!(small.width() <= 384 && small.data().len() <= 440000);
        assert!(small.data().iter().all(|&v| v == 255));
    }
}

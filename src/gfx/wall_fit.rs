//! Crop *after* WIC computes the complete monitor transform. A Dock edge
//! must have the same pixels as a cutout of the old full fitted image.
use super::*;
use tiny_skia::IntRect;

#[derive(Clone, Copy)]
pub(super) struct Output {
    size: (u32, u32),
    pub(super) rect: IntRect,
}

impl Output {
    pub(super) fn full(w: u32, h: u32) -> Option<Self> {
        Self::part((w, h), IntRect::from_xywh(0, 0, w, h)?)
    }
    pub(super) fn part(size: (u32, u32), rect: IntRect) -> Option<Self> {
        let (w, h) = size;
        (rect.x() >= 0
            && rect.y() >= 0
            && rect.right() as u32 <= w
            && rect.bottom() as u32 <= h
            && w <= i32::MAX as u32
            && h <= i32::MAX as u32)
            .then_some(Self { size, rect })
    }

    /// Source and destination for a widget that can straddle displays.
    /// Subtract in i64 before clipping so a far monitor cannot overflow.
    pub(super) fn widget(
        mon: RECT,
        (x, y): (i32, i32),
        (w, h): (u32, u32),
    ) -> Option<(Self, (i32, i32))> {
        let axis = |lo: i32, hi: i32, at: i32, len: u32| {
            let start = i64::from(lo.max(at));
            let end = i64::from(hi).min(i64::from(at) + i64::from(len));
            if start >= end {
                return None;
            }
            Some((
                i32::try_from(start - i64::from(lo)).ok()?,
                (end - start) as u32,
                i32::try_from(start - i64::from(at)).ok()?,
            ))
        };
        let (left, width, dx) = axis(mon.left, mon.right, x, w)?;
        let (top, height, dy) = axis(mon.top, mon.bottom, y, h)?;
        let r = IntRect::from_xywh(left, top, width, height)?;
        let size = (mon.right.abs_diff(mon.left), mon.bottom.abs_diff(mon.top));
        Some((Self::part(size, r)?, (dx, dy)))
    }

    pub(super) fn read(
        self,
        src: &IWICBitmapSource,
        crop: Option<RECT>,
        check_desktop: bool,
    ) -> Option<Pixmap> {
        let (fw, fh) = self.size;
        unsafe {
            let f: IWICImagingFactory =
                CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
            let src: IWICBitmapSource = match crop {
                Some(c) => {
                    let (mut sw, mut sh) = (0u32, 0u32);
                    src.GetSize(&mut sw, &mut sh).ok()?;
                    let x = c.left.clamp(0, sw as i32);
                    let y = c.top.clamp(0, sh as i32);
                    let r = WICRect {
                        X: x,
                        Y: y,
                        Width: c.right.clamp(x, sw as i32) - x,
                        Height: c.bottom.clamp(y, sh as i32) - y,
                    };
                    if r.Width < 1 || r.Height < 1 {
                        return None;
                    }
                    let cl = f.CreateBitmapClipper().ok()?;
                    cl.Initialize(src, &r).ok()?;
                    cl.cast().ok()?
                }
                None => src.clone(),
            };
            let (mut w, mut h) = (0u32, 0u32);
            src.GetSize(&mut w, &mut h).ok()?;
            if w == 0 || h == 0 {
                return None;
            }
            let s = (fw as f64 / w as f64).max(fh as f64 / h as f64);
            let dw = ((w as f64 * s).ceil() as u32).max(fw);
            let dh = ((h as f64 * s).ceil() as u32).max(fh);
            let sc = f.CreateBitmapScaler().ok()?;
            sc.Initialize(&src, dw, dh, WICBitmapInterpolationModeFant)
                .ok()?;
            let cv = f.CreateFormatConverter().ok()?;
            cv.Initialize(
                &sc,
                &GUID_WICPixelFormat32bppPBGRA,
                WICBitmapDitherTypeNone,
                None,
                0.0,
                WICBitmapPaletteTypeCustom,
            )
            .ok()?;

            let (x, y) = (
                i32::try_from((dw - fw) / 2).ok()?,
                i32::try_from((dh - fh) / 2).ok()?,
            );
            x.checked_add(fw as i32)?;
            y.checked_add(fh as i32)?;
            let (rw, rh) = (self.rect.width(), self.rect.height());
            let rc = WICRect {
                X: x + self.rect.x(),
                Y: y + self.rect.y(),
                Width: rw as i32,
                Height: rh as i32,
            };
            let stride = rw.checked_mul(4)?;
            let mut v = vec![0; stride.checked_mul(rh)? as usize];
            cv.CopyPixels(&rc, stride, &mut v).ok()?;
            if check_desktop && !has_rgb(&v) {
                // A real black edge on a non-black wallpaper is valid. Check
                // the rest in small batches, preserving the blank-monitor
                // fallback without recreating a monitor-sized scratch image.
                if (rw, rh) == (fw, fh) {
                    return None;
                }
                let stride = fw.checked_mul(4)?;
                let batch = (65536 / stride).clamp(1, fh);
                let mut row = vec![0; (stride * batch) as usize];
                let mut found = false;
                for offset in (0..fh).step_by(batch as usize) {
                    let count = (fh - offset).min(batch);
                    let bytes = &mut row[..(stride * count) as usize];
                    cv.CopyPixels(
                        &WICRect {
                            X: x,
                            Y: y + offset as i32,
                            Width: fw as i32,
                            Height: count as i32,
                        },
                        stride,
                        bytes,
                    )
                    .ok()?;
                    if has_rgb(bytes) {
                        found = true;
                        break;
                    }
                }
                if !found {
                    return None;
                }
            }
            Pixmap::from_vec(v, IntSize::from_wh(rw, rh)?)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn make(w: u32, h: u32, data: &[u8]) -> IWICBitmapSource {
        unsafe {
            let f: IWICImagingFactory =
                CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).unwrap();
            f.CreateBitmapFromMemory(w, h, &GUID_WICPixelFormat32bppBGRA, w * 4, data)
                .unwrap()
                .cast()
                .unwrap()
        }
    }

    #[test]
    fn partial_widgets_keep_monitor_coordinates_and_uncovered_margins() {
        let mon = RECT {
            left: -2560,
            top: -120,
            right: 0,
            bottom: 1320,
        };
        for (origin, expected, offset) in [
            ((-2420, 62), (140, 182, 416, 312), (0, 0)),
            ((-2670, -198), (0, 0, 306, 234), (110, 78)),
            ((-150, 1234), (2410, 1354, 150, 86), (0, 0)),
        ] {
            let (out, dst) = Output::widget(mon, origin, (416, 312)).unwrap();
            let q = out.rect;
            assert_eq!((q.x(), q.y(), q.width(), q.height()), expected);
            assert_eq!(out.size, (2560, 1440));
            assert_eq!(dst, offset);
        }
        for origin in [(0, 0), (-2560, 1320), (i32::MIN, i32::MAX)] {
            assert!(Output::widget(mon, origin, (416, 312)).is_none());
        }
    }

    #[test]
    fn fitted_edges_match_full_wallpaper_on_odd_and_offset_monitors() {
        let _com = ImagingApartment::enter();
        let (sw, sh) = (671, 394);
        let data = (0..sw * sh)
            .flat_map(|n| [(n * 17) as u8, (n / 7) as u8, (n * 13 + 29) as u8, 255])
            .collect::<Vec<_>>();
        let src = make(sw, sh, &data);
        for crop in [
            None,
            Some(RECT {
                left: 123,
                top: 81,
                right: 660,
                bottom: 377,
            }),
        ] {
            for (w, h) in [(671, 394), (387, 203), (1024, 623), (200, 477), (1280, 720)] {
                let full = Output::full(w, h).unwrap().read(&src, crop, true).unwrap();
                for (x, y, rw, rh) in [
                    (0, h - 99, w, 99),
                    (0, 0, 99, h),
                    (w - 99, 0, 99, h),
                    (5, 23, w - 69, 31),
                ] {
                    let r = IntRect::from_xywh(x as i32, y as i32, rw, rh).unwrap();
                    let band = Output::part((w, h), r)
                        .unwrap()
                        .read(&src, crop, true)
                        .unwrap();
                    let expected = full.clone_rect(r).unwrap();
                    assert!(
                        expected.data() == band.data(),
                        "crop={crop:?}, {w}x{h}, {r:?}"
                    );
                    assert_eq!(band.data().len(), (rw * rh * 4) as usize);
                }
            }
        }
    }
    #[test]
    #[ignore = "WIC on generated wallpaper only, no desktop sampling"]
    fn edge_only_transfer_cost() {
        let _com = ImagingApartment::enter();
        for (w, h, band) in [(1280, 720, 150), (1920, 1080, 180), (720, 1280, 150)] {
            let data = (0..w * h)
                .flat_map(|n| [(n % 241) as u8, (n / 11) as u8, (n * 11) as u8, 255])
                .collect::<Vec<_>>();
            let src = make(w, h, &data);
            let crop = Some(RECT {
                left: 0,
                top: 0,
                right: w as i32,
                bottom: h as i32,
            });
            drop(data);
            for (x, y, rw, rh) in [
                (0, h - band, w, band),
                (0, 0, band, h),
                (w - band, 0, band, h),
            ] {
                let r = IntRect::from_xywh(x as i32, y as i32, rw, rh).unwrap();
                let mut samples = [Vec::new(), Vec::new()];
                for trial in 0..35 {
                    let mut reference = None;
                    for j in 0..2 {
                        let direct = (trial + j) % 2;
                        let t = std::time::Instant::now();
                        let out = if direct == 1 {
                            Output::part((w, h), r)
                                .unwrap()
                                .read(&src, crop, true)
                                .unwrap()
                        } else {
                            Output::full(w, h)
                                .unwrap()
                                .read(&src, crop, true)
                                .unwrap()
                                .clone_rect(r)
                                .unwrap()
                        };
                        if trial >= 4 {
                            samples[direct].push(t.elapsed().as_nanos());
                        }
                        if let Some(ref expected) = reference {
                            let expected: &Pixmap = expected;
                            assert!(expected.data() == out.data());
                        }
                        reference = Some(out);
                    }
                }
                for s in &mut samples {
                    s.sort_unstable();
                }
                let [a, b] = samples;
                eprintln!("wall_fit {w} {h} {x} {y} {rw} {rh} old_bytes={} new_bytes={} old_ns={} {} new_ns={} {}", (w*h+rw*rh)*4, rw*rh*4, a[15],a[29],b[15],b[29]);
            }
        }
    }

    #[test]
    fn black_band_is_valid_but_an_empty_monitor_is_not() {
        let _com = ImagingApartment::enter();
        let mut data = vec![0u8; 144 * 64 * 4];
        for p in data.as_chunks_mut::<4>().0 {
            p[3] = 255;
        }
        let r = IntRect::from_xywh(0, 50, 144, 14).unwrap();
        let target = Output::part((144, 64), r).unwrap();
        assert!(target.read(&make(144, 64, &data), None, true).is_none());
        assert!(target.read(&make(144, 64, &data), None, false).is_some());
        data[0] = 1;
        let p = target.read(&make(144, 64, &data), None, true).unwrap();
        assert!(p
            .data()
            .as_chunks::<4>()
            .0
            .iter()
            .all(|c| c == &[0, 0, 0, 255]));
        assert!(Output::part((143, 64), r).is_none());
        assert!(Output::part((144, 63), r).is_none());
        assert!(Output::part((144, 64), IntRect::from_xywh(-1, 0, 4, 4).unwrap()).is_none());
    }
}

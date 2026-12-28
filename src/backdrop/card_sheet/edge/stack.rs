//! Capture intersecting clients in disjoint tiles of one narrow sheet.
//! Layer order is explicit and independent of DWM's thumbnail stacking.
//! The first row of tiles doubles as the output. No second bitmap is kept.
use super::*;

pub(crate) const MAX_CLIENTS: usize = 6;
const MAX_HOLES: usize = 96;

pub(crate) struct Patch {
    pub(crate) image: Pixmap,
    /// Relative to the requested strip. The caller must clip these out.
    pub(crate) holes: Vec<RECT>,
}

#[derive(Clone, Copy)]
pub(super) struct Part {
    pub(super) source: Source,
    pub(super) crop: Crop,
    pub(super) dest: RECT,
    row: i32,
}

pub(super) struct Plan {
    pub(super) parts: Vec<Part>,
    pub(super) keyed: bool,
    pub(super) size: (i32, i32),
    height: i32,
}

fn overlaps(a: RECT, b: RECT) -> bool {
    a.left < b.right && a.right > b.left && a.top < b.bottom && a.bottom > b.top
}

impl Plan {
    pub(super) fn single(hwnd: HWND, pid: u32, bounds: RECT, band: RECT) -> Option<Self> {
        let crop = Crop::new(bounds, band)?;
        let source = (hwnd.0 as isize, pid);
        let keyed = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32 }
            & WS_EX_NOREDIRECTIONBITMAP.0
            != 0;
        let (w, h) = crop.size;
        let dest = RECT {
            left: 0,
            top: 0,
            right: w,
            bottom: h,
        };
        Self::new(
            vec![Part {
                source,
                crop,
                dest,
                row: 0,
            }],
            w,
            h,
            keyed,
        )
    }

    pub(super) fn stack(windows: &[(HWND, u32, RECT)], band: RECT) -> Option<Self> {
        let w = band.right.checked_sub(band.left)?;
        let h = band.bottom.checked_sub(band.top)?;
        if !(1..=16384).contains(&w) || !(1..=16384).contains(&h) || w.min(h) > 512 {
            return None;
        }
        let mut parts: Vec<Part> = Vec::new();
        for &(hwnd, pid, bounds) in windows {
            if !overlaps(bounds, band) {
                continue;
            }
            if parts.len() == MAX_CLIENTS {
                break;
            }
            let region = RECT {
                left: band.left.max(bounds.left),
                top: band.top.max(bounds.top),
                right: band.right.min(bounds.right),
                bottom: band.bottom.min(bounds.bottom),
            };
            // Never skip a missing or protected source to expose one below.
            let crop = Crop::new(bounds, region)?;
            let row = parts
                .iter()
                .filter(|p| overlaps(p.crop.band, region))
                .map(|p| p.row + 1)
                .max()
                .unwrap_or(0);
            let height = h * (row + 1) + 1;
            // Drop the remaining suffix, not a layer in the middle.
            if height > 16384 || w * height > MAX_PIXELS {
                break;
            }
            let dest = RECT {
                left: region.left - band.left,
                right: region.right - band.left,
                top: region.top - band.top + row * h,
                bottom: region.bottom - band.top + row * h,
            };
            let source = (hwnd.0 as isize, pid);
            parts.push(Part {
                source,
                crop,
                dest,
                row,
            });
            if region == band
                && unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32 }
                    & WS_EX_NOREDIRECTIONBITMAP.0
                    == 0
            {
                break;
            }
        }
        if let [part] = parts.as_slice() {
            if part.crop.band == band {
                return Self::single(
                    HWND(part.source.0 as *mut _),
                    part.source.1,
                    part.crop.bounds,
                    band,
                );
            }
        }
        Self::new(parts, w, h, true)
    }

    fn new(parts: Vec<Part>, w: i32, h: i32, keyed: bool) -> Option<Self> {
        let rows = parts.iter().map(|p| p.row + 1).max()?;
        let height = h * rows + i32::from(keyed);
        if height > 16384 || w * height > MAX_PIXELS {
            return None;
        }
        Some(Self {
            parts,
            keyed,
            size: (w, height),
            height: h,
        })
    }

    pub(super) fn current(&self) -> bool {
        self.parts.iter().all(|p| eligible(p.source, p.crop.bounds))
    }

    pub(super) fn finish(&self, sheet: Pixmap) -> Option<Patch> {
        let image = if self.keyed { strip_key(sheet)? } else { sheet };
        let (w, h) = (self.size.0 as usize, self.height as usize);
        if image.width() as usize != w
            || image.height() as i32 != self.size.1 - i32::from(self.keyed)
        {
            return None;
        }
        if self.parts.len() == 1 && opaque(&image) {
            return Some(Patch {
                image,
                holes: vec![],
            });
        }
        if !self.keyed {
            return None;
        }
        let mut data = image.take();
        let pixels = data.as_chunks_mut::<4>().0;
        // A blank or black top tile can also mean a protected surface.
        // Reject the whole result instead of trusting the lower layer.
        for part in &self.parts {
            let r = part.dest;
            let painted = (r.top..r.bottom).any(|y| {
                let i = y as usize * w;
                pixels[i + r.left as usize..i + r.right as usize]
                    .iter()
                    .any(|c| {
                        c[3] == 255
                            && c[..3].iter().any(|v| *v > 10)
                            && *c != (BACKGROUND << 8 | 255).to_be_bytes()
                    })
            });
            if !painted {
                return None;
            }
        }
        let (front, rest) = pixels.split_at_mut(w * h);
        // A lower layer is visible only through fully transparent pixels.
        // Partial alpha needs DWM's colour-space blend. Leave that exact
        // region to the caller, never approximate it with an opaque colour.
        for behind in rest.chunks_exact(w * h) {
            for (a, b) in front.iter_mut().zip(behind) {
                if a[3] == 0 {
                    *a = *b;
                }
            }
        }
        let holes = holes(front, w)?;
        data.truncate(w * h * 4);
        let image = Pixmap::from_vec(data, tiny_skia::IntSize::from_wh(w as u32, h as u32)?)?;
        Some(Patch { image, holes })
    }
}

fn holes(pixels: &mut [[u8; 4]], width: usize) -> Option<Vec<RECT>> {
    let key = (BACKGROUND << 8 | 255).to_be_bytes();
    let mut out: Vec<RECT> = Vec::new();
    let mut any = false;
    for (row, line) in pixels.chunks_exact_mut(width).enumerate() {
        let mut start = None;
        // An opaque sentinel closes a final gap on the right.
        let mut end = [255; 4];
        for (x, pixel) in line.iter_mut().chain(std::iter::once(&mut end)).enumerate() {
            if pixel[3] != 255 || *pixel == key {
                *pixel = [0; 4];
                start.get_or_insert(x as i32);
            } else {
                any |= x < width;
                if let Some(left) = start.take() {
                    let (y, right) = (row as i32, x as i32);
                    if let Some(r) = out
                        .iter_mut()
                        .rev()
                        .find(|r| r.bottom == y && r.left == left && r.right == right)
                    {
                        r.bottom += 1;
                    } else {
                        if out.len() == MAX_HOLES {
                            return None;
                        }
                        out.push(RECT {
                            left,
                            right,
                            top: y,
                            bottom: y + 1,
                        });
                    }
                }
            }
        }
    }
    any.then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan(rows: i32) -> Plan {
        let band = RECT {
            left: 0,
            top: 0,
            right: 8,
            bottom: 3,
        };
        let crop = Crop::new(
            RECT {
                right: 192,
                bottom: 80,
                ..band
            },
            band,
        )
        .unwrap();
        let parts = (0..rows)
            .map(|row| Part {
                source: (1, 1),
                crop,
                dest: RECT {
                    top: row * 3,
                    bottom: row * 3 + 3,
                    ..band
                },
                row,
            })
            .collect();
        Plan::new(parts, 8, 3, true).unwrap()
    }
    fn sheet() -> Pixmap {
        let mut p = Pixmap::new(8, 7).unwrap();
        let px = p.data_mut().as_chunks_mut::<4>().0;
        px[..24].fill([201, 46, 70, 255]);
        px[24..48].fill([31, 102, 125, 255]);
        p
    }

    #[test]
    fn layered_strip_only_fills_fully_transparent_pixels_and_respects_occlusion() {
        let mut p = sheet();
        let px = p.data_mut().as_chunks_mut::<4>().0;
        for row in 0..3 {
            px[row * 8] = [0; 4];
            px[row * 8 + 1] = [32, 32, 32, 48];
            px[row * 8 + 2] = [1, 1, 1, 254];
            px[row * 8 + 6] = (BACKGROUND << 8 | 255).to_be_bytes();
        }
        let ptr = p.data().as_ptr();
        let patch = plan(2).finish(p).unwrap();
        assert_eq!(patch.image.data().as_ptr(), ptr);
        assert_eq!(
            patch.holes,
            [
                RECT {
                    left: 1,
                    top: 0,
                    right: 3,
                    bottom: 3
                },
                RECT {
                    left: 6,
                    top: 0,
                    right: 7,
                    bottom: 3
                }
            ]
        );
        for row in patch.image.data().as_chunks::<4>().0.as_chunks::<8>().0 {
            assert_eq!(row[0], [31, 102, 125, 255]);
            assert_eq!(row[1], [0; 4]);
            assert_eq!(row[2], [0; 4]);
            assert_eq!(row[3], [201, 46, 70, 255]);
            assert_eq!(row[6], [0; 4]);
        }
    }
    #[test]
    fn invalid_top_or_guard_blocks_the_entire_stack() {
        for colour in [
            [0; 4],
            [0, 0, 0, 255],
            [4, 4, 4, 128],
            (BACKGROUND << 8 | 255).to_be_bytes(),
        ] {
            let mut p = sheet();
            p.data_mut().as_chunks_mut::<4>().0[..24].fill(colour);
            assert!(plan(2).finish(p).is_none());
        }
        let mut p = sheet();
        *p.data_mut().last_mut().unwrap() = 255;
        assert!(plan(2).finish(p).is_none());
        let mut fragmented = vec![[0; 4]; 194];
        for p in fragmented.iter_mut().step_by(2) {
            *p = [157, 54, 31, 255];
        }
        assert!(holes(&mut fragmented, 194).is_none());
    }

    #[test]
    fn a_small_window_cannot_be_skipped_to_expose_a_rear_source() {
        let band = RECT {
            left: -500,
            top: 100,
            right: 200,
            bottom: 220,
        };
        let tiny = RECT {
            left: 20,
            top: 120,
            right: 75,
            bottom: 200,
        };
        let h = HWND::default();
        assert!(Plan::stack(
            &[
                (h, 4, tiny),
                (
                    h,
                    6,
                    RECT {
                        bottom: 400,
                        ..band
                    }
                )
            ],
            band
        )
        .is_none());
        assert!(Plan::stack(&[], band).is_none());
        assert!(Plan::stack(
            &[(h, 1, tiny)],
            RECT {
                right: i32::MAX,
                ..band
            }
        )
        .is_none());
    }
}

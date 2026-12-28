//! Keep the content right above and beside a Dock stable while Explorer
//! replaces minimized thumbnails. A Dock HWND also includes wide, completely
//! transparent margins for magnification, shadows, tooltips and controls.
use super::{covers, height, width, Hold, Image, Route};
use crate::backdrop::card_sheet::edge::Request;
use tiny_skia::Pixmap;
use windows::Win32::{
    Foundation::{HWND, RECT},
    Graphics::Gdi::*,
    UI::WindowsAndMessaging::{GetWindowRect, IsWindowVisible},
};

fn overlap(a: RECT, b: RECT) -> bool {
    a.left < b.right && a.right > b.left && a.top < b.bottom && a.bottom > b.top
}

/// An ordinary single edge has one rectangular complement. Two different
/// cut edges on the same display need the original live-thumbnail fallback.
fn missing(r: RECT, c: RECT) -> Option<RECT> {
    if r == c
        || c.left < r.left
        || c.right > r.right
        || c.top < r.top
        || c.bottom > r.bottom
        || c.left >= c.right
        || c.top >= c.bottom
    {
        return None;
    }
    match (
        c.left != r.left,
        c.top != r.top,
        c.right != r.right,
        c.bottom != r.bottom,
    ) {
        (true, false, false, false) => Some(RECT { right: c.left, ..r }),
        (false, true, false, false) => Some(RECT { bottom: c.top, ..r }),
        (false, false, true, false) => Some(RECT { left: c.right, ..r }),
        (false, false, false, true) => Some(RECT { top: c.bottom, ..r }),
        _ => None,
    }
}

/// Only geometry survives this scan. No icon bytes, screen DC, device or
/// full-size image are retained by a hidden desktop.
pub(super) struct Mask {
    hwnd: HWND,
    bounds: RECT,
    holes: Vec<RECT>,
}

impl Mask {
    pub(super) fn read(dock: &mut crate::dock::Dock) -> Option<Self> {
        let hwnd = dock.hwnd;
        if !unsafe { IsWindowVisible(hwnd) }.as_bool() {
            return None;
        }
        let mut bounds = RECT::default();
        unsafe {
            GetWindowRect(hwnd, &mut bounds).ok()?;
        }
        let surface = dock.desktop_pixels()?;
        if (surface.w as i32, surface.h as i32) != (width(bounds), height(bounds)) {
            return None;
        }
        Self::scan(hwnd, bounds, surface.bytes())
    }

    fn scan(hwnd: HWND, bounds: RECT, data: &[u8]) -> Option<Self> {
        // Bound both total work and region complexity, including snow.
        const TILE: usize = 12;
        let w = usize::try_from(bounds.right.checked_sub(bounds.left)?).ok()?;
        let h = usize::try_from(bounds.bottom.checked_sub(bounds.top)?).ok()?;
        let pixels = w.checked_mul(h)?;
        if pixels == 0 || pixels > 2_000_000 || data.len() != pixels * 4 {
            return None;
        }
        let stride = w * 4;
        let mut holes = Vec::new();
        for (n, rows) in data.chunks(TILE * stride).enumerate() {
            let y = n * TILE;
            let mut start = None;
            for x in (0..w).step_by(TILE).chain(std::iter::once(w)) {
                let occupied = x < w
                    && rows.chunks_exact(stride).any(|row| {
                        row[4 * x..4 * (x + TILE).min(w)]
                            .as_chunks::<4>()
                            .0
                            .iter()
                            .any(|p| p[3] != 0)
                    });
                if occupied {
                    start.get_or_insert(x);
                } else if let Some(left) = start.take() {
                    if holes.len() >= 192 {
                        return None;
                    }
                    // Cover antialiasing and a few pixels of compositor drift.
                    holes.push(RECT {
                        left: bounds.left + left.saturating_sub(3) as i32,
                        right: bounds.left + (x + 3).min(w) as i32,
                        top: bounds.top + y.saturating_sub(3) as i32,
                        bottom: bounds.top + (y + TILE + 3).min(h) as i32,
                    });
                }
            }
        }
        Some(Self {
            hwnd,
            bounds,
            holes,
        })
    }
}

struct Region(HRGN);
impl Drop for Region {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(self.0);
        }
    }
}

impl Region {
    fn new(r: RECT, old: &Mask, now: &Mask) -> Option<Self> {
        if old.hwnd != now.hwnd || old.bounds != now.bounds || !overlap(now.bounds, r) {
            return None;
        }
        unsafe {
            let result = Self(CreateRectRgn(0, 0, width(r), height(r)));
            let hole = Self(CreateRectRgn(0, 0, 1, 1));
            if result.0.is_invalid() || hole.0.is_invalid() {
                return None;
            }
            // Protect both the last submitted and current Dock frames.
            for q in old
                .holes
                .iter()
                .chain(&now.holes)
                .filter(|q| overlap(r, **q))
            {
                if !SetRectRgn(
                    hole.0,
                    q.left.max(r.left) - r.left,
                    q.top.max(r.top) - r.top,
                    q.right.min(r.right) - r.left,
                    q.bottom.min(r.bottom) - r.top,
                )
                .as_bool()
                {
                    return None;
                }
                if matches!(
                    CombineRgn(result.0, result.0, hole.0, RGN_DIFF),
                    RGN_ERROR | NULLREGION
                ) {
                    return None;
                }
            }
            Some(result)
        }
    }

    fn install(self, hwnd: HWND) -> bool {
        if unsafe { SetWindowRgn(hwnd, self.0, false) } == 0 {
            return false;
        }
        std::mem::forget(self); // Windows now owns the HRGN.
        true
    }
}

// Paint the verified edge and read only the space outside the Dock. Both
// operations finish before the single destination gets nonzero opacity.
fn present_pixels(
    target: RECT,
    clean: RECT,
    r: RECT,
    image: &Pixmap,
    copy: &mut impl FnMut(HDC, i32, i32, RECT) -> bool,
) -> Option<Hold> {
    let (w, h) = (width(r), height(r));
    if w <= 0 || h <= 0 || (image.width(), image.height()) != (w as u32, h as u32) {
        return None;
    }
    Hold::paint(target, |dc, _, _| unsafe {
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        SetDIBitsToDevice(
            dc,
            r.left - target.left,
            r.top - target.top,
            w as u32,
            h as u32,
            0,
            0,
            0,
            h as u32,
            image.data().as_ptr().cast(),
            &info,
            DIB_RGB_COLORS,
        ) == h
            && (target == r || copy(dc, clean.left - target.left, clean.top - target.top, clean))
    })
}

fn present_clipped(
    r: RECT,
    region: Region,
    draw: impl FnOnce(HDC, i32, i32) -> bool,
) -> Option<Hold> {
    Hold::paint_window(r, |hwnd, dc, w, h| {
        // Clip both the copy and the visible layer. The protected pixels
        // stay transparent even if the pointer moves while the window lands.
        let clip = unsafe { SelectClipRgn(dc, region.0) };
        !matches!(clip, RGN_ERROR | NULLREGION)
            && draw(dc, w, h)
            && unsafe { GdiFlush() }.as_bool()
            && region.install(hwnd)
    })
}

fn top_source(images: &[Image], r: RECT) -> Option<Route> {
    let route = images
        .iter()
        .rev()
        .map(|i| i.route)
        .find(|i| overlap(i.bounds, r))?;
    covers(route.bounds, r, route.screen).then_some(route)
}

#[derive(Default)]
pub(super) struct Edge {
    pending: Option<(RECT, Route, Request)>,
    area: Option<RECT>,
    old: Option<Mask>,
    layer: Option<Hold>,
    coverage: Option<RECT>,
}

impl Edge {
    pub(super) fn prepare(&mut self, area: RECT, images: &[Image]) {
        self.area = Some(area);
        self.pending = missing(area, crate::overlay::above_docks(area)).and_then(|band| {
            let route = top_source(images, band)?;
            let job = Request::start(route.hwnd, route.pid, route.bounds, band)?;
            Some((band, route, job))
        });
    }

    pub(super) fn matches(&self, m: &Mask) -> bool {
        self.area.is_some_and(|area| overlap(area, m.bounds))
    }

    pub(super) fn remember(&mut self, mask: Mask) {
        self.old = Some(mask);
    }

    pub(super) fn compose(
        &mut self,
        area: RECT,
        clean: RECT,
        images: &[Image],
        now: &[Mask],
        reuse: bool,
        copy: &mut impl FnMut(HDC, i32, i32, RECT) -> bool,
    ) -> Option<Hold> {
        let pending = self.pending.take();
        let old = self.old.take();
        let r = missing(area, clean)?;
        if crate::game::protected(area) {
            return None;
        }
        let target = if reuse { r } else { area };
        if let Some((requested, source, mut job)) = pending {
            let same = requested == r
                && top_source(images, r).is_some_and(|current| {
                    (current.hwnd, current.pid, current.bounds)
                        == (source.hwnd, source.pid, source.bounds)
                });
            if same {
                if let Some(img) = job.take() {
                    if let Some(layer) = present_pixels(target, clean, r, &img, copy) {
                        self.coverage = Some(area);
                        return Some(layer);
                    }
                }
            }
        }
        // No matching pixels yet, or a mixed stack. Exclude the opaque
        // and translucent control footprints from both the copy and HWND.
        // Live thumbnails remain underneath only where still needed.
        let old = old?;
        let mut hits = now.iter().filter(|m| overlap(m.bounds, r));
        let current = hits.next()?;
        if hits.next().is_some() || !crate::overlay::only_dock(r, current.hwnd, current.bounds) {
            return None;
        }
        let region = Region::new(target, &old, current)?;
        let layer = present_clipped(target, region, |dc, _, _| copy(dc, 0, 0, target))?;
        self.coverage = Some(clean);
        Some(layer)
    }

    pub(super) fn attach(&mut self, patch: Option<Hold>) {
        self.layer = patch;
    }

    pub(super) fn coverage(&self) -> Option<RECT> {
        self.coverage
    }

    pub(super) fn fade(&self, opacity: u8) {
        if let Some(layer) = &self.layer {
            layer.fade(opacity);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::COLORREF;
    use windows::Win32::UI::WindowsAndMessaging::*;

    #[test]
    fn edge_partition_preserves_every_row_on_all_sides() {
        let area = RECT {
            left: -2560,
            top: -25,
            right: 0,
            bottom: 1415,
        };
        for c in [
            RECT {
                left: -2400,
                ..area
            },
            RECT { right: -83, ..area },
            RECT { top: 113, ..area },
            RECT {
                bottom: 1211,
                ..area
            },
        ] {
            let band = missing(area, c).unwrap();
            assert!(!overlap(band, c));
            let pixels = |r| width(r) * height(r);
            assert_eq!(pixels(area), pixels(c) + pixels(band));
        }
        assert!(missing(area, area).is_none());
        assert!(missing(
            area,
            RECT {
                left: -2500,
                bottom: 1118,
                ..area
            }
        )
        .is_none());
        assert!(missing(
            area,
            RECT {
                left: -2561,
                ..area
            }
        )
        .is_none());
        assert!(missing(area, RECT::default()).is_none());
    }

    #[test]
    fn alpha_runs_cover_every_occupied_pixel_even_in_partial_tiles() {
        for (w, h) in [(1, 1), (29, 44), (245, 53), (1601, 197), (187, 1263)] {
            let area = RECT {
                left: -900,
                top: 170,
                right: -900 + w,
                bottom: 170 + h,
            };
            let mut pixels = vec![0; (w * h * 4) as usize];
            let last = pixels.len() - 1;
            pixels[last] = 1;
            for (i, p) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                if i % 2311 == 0 {
                    p[3] = 255;
                }
            }
            let m = Mask::scan(HWND::default(), area, &pixels).unwrap();
            for (i, p) in pixels
                .as_chunks::<4>()
                .0
                .iter()
                .enumerate()
                .filter(|(_, p)| p[3] != 0)
            {
                let x = i as i32 % w + area.left;
                let y = i as i32 / w + area.top;
                assert!(
                    m.holes
                        .iter()
                        .any(|r| x >= r.left && x < r.right && y >= r.top && y < r.bottom),
                    "{x} {y} {p:?}"
                );
            }
            assert!(Mask::scan(HWND::default(), area, &pixels[..last]).is_none());
        }
    }

    #[test]
    fn pathological_alpha_patterns_fall_back_without_growing_the_region() {
        let bounds = RECT {
            left: 0,
            top: 0,
            right: 1200,
            bottom: 180,
        };
        let mut data = vec![0; 1200 * 180 * 4];
        for p in data.as_chunks_mut::<96>().0 {
            p[3] = 255;
        }
        assert!(Mask::scan(HWND::default(), bounds, &data).is_none());
    }

    unsafe fn fill(dc: HDC, x: i32, y: i32, r: RECT) -> bool {
        let brush = CreateSolidBrush(COLORREF(0x00710494));
        let ok = FillRect(
            dc,
            &RECT {
                left: x,
                top: y,
                right: x + width(r),
                bottom: y + height(r),
            },
            brush,
        ) != 0;
        let _ = DeleteObject(brush);
        ok
    }

    #[test]
    #[ignore = "isolated desktop, uniform and patterned test data only"]
    fn one_surface_joins_all_four_edges_without_a_gap_or_a_screen_copy_of_controls() {
        let _desk = crate::desktop_tests::Desktop::isolated();
        let area = RECT {
            left: -47,
            top: 27,
            right: 753,
            bottom: 587,
        };
        for clean in [
            RECT {
                bottom: 463,
                ..area
            },
            RECT { left: 109, ..area },
            RECT { right: 670, ..area },
            RECT { top: 111, ..area },
        ] {
            let band = missing(area, clean).unwrap();
            let mut image = Pixmap::new(width(band) as u32, height(band) as u32).unwrap();
            for (i, p) in image
                .data_mut()
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .enumerate()
            {
                p.copy_from_slice(&[
                    (i / width(band) as usize) as u8,
                    110,
                    (i % width(band) as usize) as u8,
                    255,
                ]);
            }
            let mut count = 0;
            let layer = present_pixels(area, clean, band, &image, &mut |dc, x, y, s| {
                assert_eq!(s, clean);
                assert_eq!((x, y), (s.left - area.left, s.top - area.top));
                assert!(!overlap(s, band));
                count += 1;
                unsafe { fill(dc, x, y, s) }
            })
            .unwrap();
            assert_eq!(count, 1);
            assert_eq!(layer.bounds, area);
            unsafe {
                let dc = GetDC(layer.hwnd);
                let at = |x, y| GetPixel(dc, x - area.left, y - area.top);
                for y in [clean.top, clean.bottom - 1] {
                    for x in [clean.left, clean.right - 1] {
                        assert_eq!(at(x, y), COLORREF(0x00710494));
                    }
                }
                for y in [band.top, band.bottom - 1] {
                    for x in [band.left, band.right - 1] {
                        assert_eq!(
                            at(x, y),
                            COLORREF(
                                (((y - band.top) as u32 & 255) << 16)
                                    | (110 << 8)
                                    | ((x - band.left) as u32 & 255)
                            )
                        );
                    }
                }
                ReleaseDC(layer.hwnd, dc);
            }
            assert!(present_pixels(area, clean, band, &image, &mut |_, _, _, _| false).is_none());
        }
    }

    #[test]
    #[ignore = "synthetic private desktop, no desktop or application capture"]
    fn restore_band_is_continuous_and_never_includes_the_moving_dock() {
        crate::desktop_tests::resource_test("desktop_slide::band::tests::restore_band_is_continuous_and_never_includes_the_moving_dock", || unsafe {
            use crate::overlay::{set_docks,tests::{above,layer}};
            use windows::Win32::System::Threading::{GetCurrentProcess, GetGuiResources, GR_GDIOBJECTS};
            let _desk=crate::desktop_tests::Desktop::isolated();
            let dock=layer();
            let band=RECT {left:0,top:438,right:800,bottom:560};
            let bounds=RECT {left:45,right:755,..band};
            SetWindowPos(dock,HWND_TOPMOST,45,438,710,122,SWP_NOACTIVATE|SWP_SHOWWINDOW).unwrap();
            set_docks(std::iter::once(dock));
            let marks=|offset:usize| {
                let mut pixels=vec![0;710*122*4];
                for y in 0..122usize {
                    for x in 0..710usize {
                        if y>=67 && ((45..113).contains(&x)||(163..531).contains(&x)||(602..675).contains(&x))
                            || y>=39 && (256+offset..301+offset).contains(&x) {
                            pixels[(y*710+x)*4+3]=220;
                        }
                    }
                }
                Mask::scan(dock,bounds,&pixels).unwrap()
            };
            let (a,b)=(marks(0),marks(85));
            let area=RECT {top:0,..band};
            let clean=RECT {bottom:438,..area};
            let mut edge=Edge::default();
            edge.remember(marks(0));
            let mut copies=0;
            let result=edge.compose(area,clean,&[],&[marks(85)],false,&mut |dc,x,y,r|{
                assert_eq!(r,area);
                copies+=1;
                assert!(!PtVisible(dc,318,489).as_bool());
                assert!(!PtVisible(dc,407,489).as_bool());
                assert!(PtVisible(dc,170,438).as_bool());
                fill(dc,x,y,r)
            }).unwrap();
            assert_eq!(copies,1);
            assert_eq!(edge.coverage(),Some(clean));
            assert_eq!(result.bounds,area);
            let dc=GetDC(result.hwnd);
            for y in [437,438,439] { assert_eq!(GetPixel(dc,170,y),COLORREF(0x00710494)); }
            ReleaseDC(result.hwnd,dc);
            drop(result);
            let test=|| {
                let mask=Region::new(band,&a,&b).unwrap();
                let ink=COLORREF(0x0038479a);
                let patch=present_clipped(band,mask,|dc,w,h|{
                    let brush=CreateSolidBrush(ink);
                    let ok=FillRect(dc,&RECT {left:0,top:0,right:w,bottom:h},brush)!=0;
                    let _=DeleteObject(brush);
                    ok
                }).unwrap();
                let shape=Region(CreateRectRgn(0,0,0,0));
                assert_ne!(GetWindowRgn(patch.hwnd,shape.0),RGN_ERROR);
                for (x,y) in [(0,0),(170,5),(2,121),(780,119),(185,95),(625,95),(450,2)] {
                    assert!(PtInRegion(shape.0,x,y).as_bool(),"missing at {x},{y}");
                }
                for (x,y) in [(108,90),(344,101),(682,115),(318,51),(407,51)] {
                    assert!(!PtInRegion(shape.0,x,y).as_bool(),"ghost at {x},{y}");
                }
                let dc=GetDC(patch.hwnd);
                assert_eq!(GetPixel(dc,170,5),ink);
                ReleaseDC(patch.hwnd,dc);
                assert!(above(dock,patch.hwnd));
                patch.fade(133);
                drop(patch);
            };
            test();
            let objects=||GetGuiResources(GetCurrentProcess(),GR_GDIOBJECTS);
            let before=objects();
            for _ in 0..30 { test(); }
            assert!(objects()<=before+1);
            let mut image=Pixmap::new(800,122).unwrap();
            for (n,p) in image.data_mut().as_chunks_mut::<4>().0.iter_mut().enumerate() {
                p.copy_from_slice(&[(n/800) as u8,110,(n%800) as u8,255]);
            }
            let exact=present_pixels(band,RECT::default(),band,&image,&mut |_,_,_,_|panic!("no readback on reversal")).unwrap();
            let dc=GetDC(exact.hwnd);
            for (x,y) in [(5,0),(390,36),(236,105),(799,121)] {
                assert_eq!(GetPixel(dc,x,y),COLORREF(((y as u32)<<16)|(110<<8)|(x as u32&255)));
            }
            ReleaseDC(exact.hwnd,dc);
            assert!(above(dock,exact.hwnd));
            assert!(present_pixels(band,RECT::default(),RECT {top:439,..band},&image,&mut |_,_,_,_|false).is_none());
            drop(exact);
            set_docks(std::iter::empty());
            DestroyWindow(dock).unwrap();
        });
    }
}

//! Keep the content right above and beside a Dock stable while Explorer
//! replaces minimized thumbnails. A Dock HWND also includes wide, completely
//! transparent margins for magnification, shadows, tooltips and controls.
use super::{covers, height, width, Hold, Image};
use crate::backdrop::card_sheet::edge::{Patch, Request, MAX_CLIENTS};
pub(super) use crate::dock::footprint::Mask;
use tiny_skia::Pixmap;
use windows::Win32::{
    Foundation::{HWND, RECT},
    Graphics::Gdi::*,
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

mod region;
mod shadow;
use region::Region;
use shadow::Shadows;

fn paint_pixels(dc: HDC, target: RECT, r: RECT, image: &Pixmap) -> bool {
    let (w, h) = (width(r), height(r));
    if w <= 0 || h <= 0 || (image.width(), image.height()) != (w as u32, h as u32) {
        return false;
    }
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
    unsafe {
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
    }
}

// One invisible surface for both the full edge and the clean upper part.
fn present_pixels(
    target: RECT,
    clean: RECT,
    r: RECT,
    image: &Pixmap,
    copy: &mut impl FnMut(HDC, i32, i32, RECT) -> bool,
) -> Option<Hold> {
    Hold::paint(target, |dc, _, _| {
        paint_pixels(dc, target, r, image)
            && (target == r || copy(dc, clean.left - target.left, clean.top - target.top, clean))
    })
}

fn verified(target: RECT, r: RECT, patch: &Patch) -> Option<Region> {
    let mut reg = Region::full(r)?;
    for &hole in &patch.holes {
        if hole.left < 0
            || hole.right > width(r)
            || hole.top < 0
            || hole.bottom > height(r)
            || hole.left >= hole.right
            || hole.top >= hole.bottom
        {
            return None;
        }
        reg.combine(&Region::rect(hole)?, RGN_DIFF)?;
    }
    reg.shift(r.left - target.left, r.top - target.top)?;
    Some(reg)
}

// Preserve the exact union of the old and new Dock frames. A trusted
// partial patch can fill some or all of that space without sampling the
// real controls. The live plane gets the complementary region only after
// this still is on the compositor, never during the moving phase.
fn present_mixed(
    target: RECT,
    r: RECT,
    old: &Mask,
    now: &Mask,
    patch: Option<&Patch>,
    copy: &mut impl FnMut(HDC, i32, i32, RECT) -> bool,
) -> Option<(Hold, Option<Region>)> {
    let mut live = Region::ink(target, old, now)?;
    let mut read = live.complement(target)?;
    let trusted = if let Some(patch) = patch {
        let verified = verified(target, r, patch)?;
        live.combine(&verified, RGN_DIFF)?;
        read.combine(&verified, RGN_DIFF)?;
        Some((verified, patch))
    } else {
        None
    };
    let shadows = if live.empty()? {
        None
    } else {
        Shadows::prepare(target, old, now, &live, &mut read)
    };
    let layer = Hold::paint_window(target, |hwnd, dc, _, _| {
        let paint = || -> Option<()> {
            if !read.empty()? && (!read.select(dc) || !copy(dc, 0, 0, target)) {
                return None;
            }
            if let Some(repaired) = shadows.and_then(|s| s.repair(dc, target)) {
                live.combine(&repaired, RGN_DIFF)?;
            }
            if let Some((verified, patch)) = trusted {
                if !verified.select(dc) || !paint_pixels(dc, target, r, &patch.image) {
                    return None;
                }
            }
            if !unsafe { GdiFlush() }.as_bool() {
                return None;
            }
            if !live.empty()? {
                let still = live.complement(target)?;
                if still.empty()? || !still.install(hwnd) {
                    return None;
                }
            }
            Some(())
        };
        paint().is_some()
    })?;
    let remaining = (!live.empty()?).then_some(live);
    Some((layer, remaining))
}

type Client = (HWND, u32, RECT);
fn sources(images: &[Image], r: RECT) -> impl Iterator<Item = Client> + '_ {
    images
        .iter()
        .rev()
        .map(|i| i.route)
        .filter(move |i| overlap(i.bounds, r))
        .take(MAX_CLIENTS)
        .map(|i| (i.hwnd, i.pid, i.bounds))
}

struct Pending {
    band: RECT,
    clients: Vec<Client>,
    request: Request,
}
impl Pending {
    fn begin(band: RECT, images: &[Image]) -> Option<Self> {
        let clients: Vec<_> = sources(images, band).collect();
        let &(hwnd, pid, bounds) = clients.first()?;
        let request = if clients.len() == 1 && covers(bounds, band, band) {
            Request::start(hwnd, pid, bounds, band)?
        } else {
            Request::stack(&clients, band)?
        };
        Some(Self {
            band,
            clients,
            request,
        })
    }

    fn finish(mut self, r: RECT, images: &[Image]) -> Option<Patch> {
        if self.band != r || !sources(images, r).eq(self.clients.iter().copied()) {
            return None;
        }
        self.request.take_patch()
    }
}

#[cfg(test)]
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

#[derive(Default)]
pub(super) struct Edge {
    pending: Option<Pending>,
    remaining: Option<(RECT, Region)>,
    // Borrowed by the Dock in the very same submission, never an idle cache.
    underlay: Option<(RECT, Patch)>,
    area: Option<RECT>,
    old: Option<Mask>,
    layer: Option<Hold>,
    coverage: Option<RECT>,
}

impl Edge {
    pub(super) fn prepare(&mut self, area: RECT, images: &[Image]) {
        self.area = Some(area);
        self.pending = missing(area, crate::overlay::above_docks(area))
            .and_then(|band| Pending::begin(band, images));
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
        let patch = pending.and_then(|job| job.finish(r, images));
        if let Some(full) = patch.as_ref().filter(|p| p.holes.is_empty()) {
            if let Some(layer) = present_pixels(target, clean, r, &full.image, copy) {
                self.coverage = Some(area);
                self.underlay = patch.map(|verified| (r, verified));
                return Some(layer);
            }
        }
        let old = old?;
        let mut hits = now.iter().filter(|m| overlap(m.bounds, r));
        let current = hits.next()?;
        if hits.next().is_some() || !crate::overlay::only_dock(r, current.hwnd, current.bounds) {
            return None;
        }
        let partial = patch.as_ref().filter(|p| !p.holes.is_empty());
        let (layer, remaining) = match present_mixed(target, r, &old, current, partial, copy) {
            Some(result) => {
                if partial.is_some() {
                    self.underlay = patch.map(|verified| (r, verified));
                }
                result
            }
            None => {
                partial?;
                present_mixed(target, r, &old, current, None, copy)?
            }
        };
        self.coverage = Some(if remaining.is_none() { area } else { clean });
        self.remaining = remaining.map(|live| (target, live));
        Some(layer)
    }

    pub(super) fn take_underlay(&mut self) -> Option<(RECT, Patch)> {
        self.underlay.take()
    }

    pub(super) fn clip_live(&mut self, hwnd: HWND, screen: RECT, covered: RECT) {
        let Some((target, mut region)) = self.remaining.take().or_else(|| {
            // The upper-only fallback also has a clean rectangular complement.
            if !overlap(screen, covered) || covered == screen {
                return None;
            }
            let mut outside = Region::full(screen)?;
            let mut cut = Region::full(covered)?;
            cut.shift(covered.left - screen.left, covered.top - screen.top)?;
            outside.combine(&cut, RGN_DIFF)?;
            Some((screen, outside))
        }) else {
            return;
        };
        if region
            .shift(target.left - screen.left, target.top - screen.top)
            .is_some()
        {
            // Failure leaves the original full live plane in place.
            region.install(hwnd);
        }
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
    fn alpha_runs_cover_only_occupied_pixels_including_the_last_column() {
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
            let marked = m.holes.iter().map(|r| width(*r) * height(*r)).sum::<i32>();
            assert_eq!(
                marked as usize,
                pixels
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .filter(|p| p[3] != 0)
                    .count(),
                "transparent neighbours must not be included"
            );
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
                let mask=Region::ink(band,&a,&b).unwrap().complement(band).unwrap();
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
    #[test]
    #[ignore = "isolated desktop, synthetic shadow, DWM client and still only"]
    fn curved_shadow_restores_the_underlay_and_fades_each_pixel_once() {
        let _desk = crate::desktop_tests::Desktop::isolated();
        use super::super::{Plane, Route};
        use crate::overlay::tests::layer;
        let screen = RECT {
            left: -360,
            top: -80,
            right: 440,
            bottom: 480,
        };
        let band = RECT {
            left: -330,
            top: 358,
            right: 410,
            bottom: 480,
        };
        let clean = RECT {
            bottom: band.top,
            ..screen
        };
        let (w, h) = (width(band), height(band));
        let client = layer();
        let route = Route {
            hwnd: client,
            pid: std::process::id(),
            bounds: screen,
            screen,
            dx: 0,
            dy: 0,
        };
        let mut pixels = vec![0; (w * h * 4) as usize];
        // Rounded wings and a magnified centre plus one changed shadow.
        let opacity = |x: i32, y: i32| -> u8 {
            let d = (x - x.clamp(109, w - 109)).pow(2) + (y - 64).pow(2);
            match d {
                0..=1600 => 230,
                1601..=1764 => 42,
                1765..=1936 => 24,
                1937..=2116 => 8,
                _ => 0,
            }
        };
        let over = |a: u8| ((192 * (255 - u32::from(a)) + 127) / 255) as u8;
        for y in 0..h {
            for x in 0..w {
                pixels[((y * w + x) * 4 + 3) as usize] = opacity(x, y);
            }
        }
        let mut invalid = pixels.clone();
        invalid[((20 * w + 150) * 4 + 3) as usize] = 2;
        let a = Mask::scan(client, band, &invalid).unwrap();
        let b = Mask::scan(client, band, &pixels).unwrap();
        let mut image = Pixmap::new(w as u32, h as u32).unwrap();
        image
            .data_mut()
            .as_chunks_mut::<4>()
            .0
            .fill([64, 64, 64, 255]);
        let patch = Patch {
            image,
            holes: vec![RECT {
                left: 0,
                top: 0,
                right: w / 2,
                bottom: h,
            }],
        };
        let mut bg = crate::gfx::Surface::new(w as u32, h as u32).unwrap();
        for (p, ink) in bg
            .bytes()
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(pixels.as_chunks::<4>().0.iter())
        {
            let k = over(ink[3]);
            p.copy_from_slice(&[k, k, k, 255]);
        }
        // This one cannot be the background of a black shadow.
        bg.bytes()[((20 * w + 151) * 4) as usize..][..3].fill(255);
        for (target, verified) in [(screen, None), (band, Some(&patch))] {
            let mut plane = Plane::new(screen, &[route]).unwrap();
            let mut copies = 0;
            let (still, rest) =
                present_mixed(target, band, &a, &b, verified, &mut |dc, x, y, r| unsafe {
                    assert_eq!(r, target);
                    copies += 1;
                    fill(dc, x, y, r)
                        && BitBlt(
                            dc,
                            band.left - target.left,
                            band.top - target.top,
                            w,
                            h,
                            bg.dc(),
                            0,
                            0,
                            SRCCOPY,
                        )
                        .is_ok()
                })
                .unwrap();
            assert_eq!(copies, 1);
            plane.edge.remaining = Some((target, rest.unwrap()));
            plane.edge.clip_live(plane.hwnd, screen, clean);
            let (tl, tt) = (band.left - target.left, band.top - target.top);
            unsafe {
                let front = Region::full(screen).unwrap();
                let rear = Region::full(screen).unwrap();
                assert_eq!(GetWindowRgn(still.hwnd, front.0), COMPLEXREGION);
                assert_eq!(GetWindowRgn(plane.hwnd, rear.0), COMPLEXREGION);
                let dc = GetDC(still.hwnd);
                let mut shadow_px = 0;
                for y in 0..h {
                    for x in 0..w {
                        let stable = PtInRegion(front.0, x + tl, y + tt).as_bool();
                        let live = PtInRegion(
                            rear.0,
                            x + band.left - screen.left,
                            y + band.top - screen.top,
                        )
                        .as_bool();
                        let patch_px = verified.is_some() && x >= w / 2;
                        let a = opacity(x, y);
                        let expect_live =
                            !patch_px && (a > 48 || (y == 20 && (150..=151).contains(&x)));
                        assert_eq!(live, expect_live, "live at {x},{y} (opacity {a})");
                        assert_ne!(live, stable, "gap or duplicate at {x},{y}");
                        if stable && a > 0 && a < 49 {
                            shadow_px += 1;
                            if shadow_px % 29 == 1 {
                                let colour = GetPixel(dc, x + tl, y + tt);
                                assert_ne!(colour.0, u32::MAX);
                                let v = if patch_px { 64 } else { 192 };
                                assert!(
                                    (colour.0 as u8).abs_diff(v) <= 1,
                                    "at {x},{y} got {colour:?}"
                                );
                            }
                        }
                    }
                }
                assert!(shadow_px > 3000);
                assert!(!PtInRegion(rear.0, 270, 97).as_bool());
                ReleaseDC(still.hwnd, dc);
            }
        }
        unsafe {
            DestroyWindow(client).unwrap();
        }
    }
}

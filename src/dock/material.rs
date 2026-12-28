//! Composite just the plate or the narrow reflected strip. No full-size copy.
use super::{Config, DockEdge};
use tiny_skia::{Pixmap, PixmapMut};

pub(super) fn capture(c: &Config) -> bool {
    c.live_glass && c.dock_material != "solid" && c.dock_opacity > 0.
}

/// The six shadow rings and the rim cover narrow, disjoint strips of an
/// otherwise empty plane. Reuse those strips while the glass footprint is
/// stable. Never cache the centre, background, pointer, snow or icons.
#[derive(Default)]
pub(super) struct Outline {
    key: Option<([u32; 6], usize, usize)>,
    bands: [Band; 4],
    pixels: Vec<u8>,
}

#[derive(Default, Clone, Copy)]
struct Band {
    x: usize,
    y: usize,
    end: usize,
    bottom: usize,
}

#[derive(Clone, Copy)]
pub(super) struct Footprint {
    pub bounds: (f32, f32, f32, f32),
    pub radius: f32,
    pub dpi: f32,
    pub vertical: bool,
}

impl Outline {
    // Called only on a cleared plane, before any other drawing.
    pub(super) fn paint(
        &mut self,
        pm: &mut PixmapMut<'_>,
        shape: Option<Footprint>,
        rim: Option<f32>,
        draw: impl FnOnce(&mut PixmapMut<'_>),
    ) {
        let Some(Footprint {bounds, radius, dpi, vertical}) = shape else {
            return draw(pm);
        };
        let (w, h) = (pm.width() as usize, pm.height() as usize);
        let (x, y, width, height) = bounds;
        let px = super::glass_key_px;
        let key = [px(x), px(y), px(width), px(height), radius.to_bits() | (u32::from(vertical) << 31),
            rim.unwrap_or(-dpi).to_bits()];
        let hit = self.key.is_some_and(|(old, a, b)| (a, b) == (w, h)
            && super::glass_matches(&old, &key));
        if !hit {
            draw(pm);
            self.key = None;
            // Six rings grow by 1.18 DIP with a 1.5 DIP vertical offset.
            // The inset rim is a fixed 1.06 device-pixel stroke.
            let pad = if rim.is_some() { 3. } else { 9. * dpi + 2. };
            let (right, bottom) = (x + width, y + height);
            let l = (x - pad).floor() as usize;
            let t = (y - pad).floor() as usize;
            let r = ((right + pad).ceil() as usize).min(w);
            let b = ((bottom + pad).ceil() as usize).min(h);
            if r <= l || b <= t { return; }
            let (cap_x, cap_y) = if width >= height { (radius + 3., 3.) } else { (3., radius + 3.) };
            let x1 = ((x + cap_x).ceil() as usize).clamp(l, r);
            let x2 = ((right - cap_x).floor() as usize).clamp(x1, r);
            let y1 = ((y + cap_y).ceil() as usize).clamp(t, b);
            let y2 = ((bottom - cap_y).floor() as usize).clamp(y1, b);
            self.bands = [
                Band {x:l, y:t, end:r, bottom:y1},
                Band {x:l, y:y2, end:r, bottom:b},
                Band {x:l, y:y1, end:x1, bottom:y2},
                Band {x:x2, y:y1, end:r, bottom:y2},
            ];
            let bytes = ((r-l)*(b-t) - (x2-x1)*(y2-y1))*4;
            self.pixels.clear();
            if bytes > 512 * 1024 || self.pixels.try_reserve_exact(bytes.next_multiple_of(16 * 1024)).is_err() { return; }
            self.key = Some((key,w,h));
        }
        let data = pm.data_mut();
        let mut i = 0;
        for band in self.bands {
            let len = (band.end - band.x)*4;
            for row in band.y..band.bottom {
                let offset = (row*w + band.x)*4;
                let line = &mut data[offset..offset+len];
                if hit {
                    line.copy_from_slice(&self.pixels[i..i+len]);
                } else {
                    self.pixels.extend_from_slice(line);
                }
                i += len;
            }
        }
    }
}

/// At this stage the destination contains only the plate and its shadow.
pub(super) fn opacity(pm: &mut PixmapMut<'_>, amount: f64) {
    if amount >= 1. {
        return;
    }
    if amount <= 0. {
        pm.data_mut().fill(0);
        return;
    }
    let factor = (amount * 256.).round() as u16;
    for channel in pm.data_mut() {
        *channel = ((u16::from(*channel) * factor + 128) >> 8) as u8;
    }
}

pub(super) fn mirror(
    dst: &mut PixmapMut<'_>,
    image: &Pixmap,
    edge: DockEdge,
    pos: (f32, f32),
    edge_px: f32,
    padding: f32,
    opacity: f32,
) {
    if ![pos.0, pos.1, edge_px, padding, opacity]
        .into_iter()
        .all(f32::is_finite)
        || edge_px < 8.
        || opacity <= 0.
        || padding < 2.
    {
        return;
    }
    let width = dst.width() as i32;
    let height = dst.height() as i32;
    let size = (edge_px.round() as i32).min(width.max(height));
    let depth = ((edge_px * 0.19).min(padding * 0.86))
        .round()
        .clamp(1., 48.) as i32;
    let (sx, sy) = (image.width() as usize, image.height() as usize);
    let source = image.data().as_chunks::<4>().0;
    let dest = dst.data_mut().as_chunks_mut::<4>().0;
    let (left, top) = (pos.0.round() as i32, pos.1.round() as i32);
    if left > width || top > height || left < -size || top < -size {
        return;
    }
    for d in 0..depth {
        let fade = (1. - (d as f32 + 0.5) / depth as f32).powi(2);
        let strength = (opacity.min(1.) * 0.38 * fade * 255.).round() as u32;
        if strength == 0 {
            break;
        }
        // Compress the reflection and fade it out before reaching the rim.
        let inset = ((d as f32 + 0.5) * size as f32 * 0.54 / depth as f32) as usize;
        let near = (
            inset.min(size as usize - 1),
            size as usize - 1 - inset.min(size as usize - 1),
        );
        for a in 0..size {
            let (x, y, u, v) = match edge {
                DockEdge::Bottom => (left + a, top + size + d, a as usize, near.1),
                DockEdge::Left => (left - d - 1, top + a, near.0, a as usize),
                DockEdge::Right => (left + size + d, top + a, near.1, a as usize),
            };
            if x < 0 || y < 0 || x >= width || y >= height {
                continue;
            }
            let src = source[(v * sy / size as usize) * sx + u * sx / size as usize];
            if src[3] == 0 {
                continue;
            }
            let pixel = &mut dest[y as usize * width as usize + x as usize];
            let inv = 255 - (src[3] as u32 * strength + 127) / 255;
            for c in 0..4 {
                pixel[c] =
                    ((pixel[c] as u32 * inv + src[c] as u32 * strength + 127) / 255).min(255) as u8;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn outline_reuses_only_stable_geometry_and_never_accumulates_small_shifts() {
        let mut cache=Outline::default();
        let mut image=Pixmap::new(1130,260).unwrap();
        let mut calls=0;
        let shape=Footprint { bounds:(90.,120.,900.,77.), radius:25., dpi:1.25, vertical:false };
        let mut paint=|shape:Option<Footprint>, rim:Option<f32>| {
            image.data_mut().fill(0);
            cache.paint(&mut image.as_mut(),shape,rim,|pm| {
                calls+=1;
                pm.data_mut()[(120*1130+200)*4+3]=193;
            });
            assert_eq!(image.data()[(120*1130+200)*4+3],193);
            calls
        };
        let slide=|offset:f32| Some(Footprint { bounds:(90.+offset,120.,900.,77.), ..shape });
        assert_eq!(paint(slide(0.),None),1);
        assert_eq!(paint(slide(0.125),None),1);
        assert_eq!(paint(slide(0.25),None),2);
        assert_eq!(paint(None,None),3);
        assert_eq!(paint(None,None),4);
        assert_eq!(paint(slide(0.25),Some(0.42)),5);
        assert_eq!(paint(slide(0.25),Some(0.42)),5);
        assert_eq!(paint(slide(0.25),Some(0.2)),6);
        assert!(cache.pixels.len()<100*1024 && cache.pixels.capacity()<256*1024);
    }

    #[test]
    fn only_plate_is_faded_with_premultiplied_colours() {
        let mut p = Pixmap::new(4, 4).unwrap();
        p.data_mut().fill(128);
        opacity(&mut p.as_mut(), 0.5);
        assert!(p.data().iter().all(|c| *c == 64));
        opacity(&mut p.as_mut(), 0.);
        assert!(p.data().iter().all(|c| *c == 0));
        let mut cfg = Config::default();
        cfg.live_glass = true;
        assert!(capture(&cfg));
        cfg.dock_material = "solid".into();
        assert!(!capture(&cfg));
    }
    #[test]
    fn reflections_only_occupy_the_outward_side() {
        let mut ic = Pixmap::new(32, 32).unwrap();
        ic.data_mut().fill(255);
        for edge in [DockEdge::Bottom, DockEdge::Left, DockEdge::Right] {
            let mut out = Pixmap::new(56, 56).unwrap();
            mirror(&mut out.as_mut(), &ic, edge, (12., 12.), 32., 10., 1.);
            let mut touched = 0;
            for (n, px) in out.data().as_chunks::<4>().0.iter().enumerate() {
                if px[3] == 0 {
                    continue;
                }
                touched += 1;
                let (x, y) = (n % 56, n / 56);
                assert!(match edge {
                    DockEdge::Bottom => y >= 44,
                    DockEdge::Left => x < 12,
                    DockEdge::Right => x >= 44,
                });
                assert!(px[3] <= 97 && px.iter().all(|&c| c <= px[3]));
            }
            assert!(touched >= 128);
            mirror(&mut out.as_mut(), &ic, edge, (-30., 49.), 32., 10., 0.5);
        }
    }
}

/// Press and release change only one tile when all other frame inputs are
/// identical. Retain one narrow strip, exchanging it with the existing DIB.
/// Any movement, backdrop or item change invalidates this reversible pair.
pub(super) struct PressPatch {
    pub index: usize,
    pub rect: windows::Win32::Foundation::RECT,
    pixels: Vec<u8>,
}

impl PressPatch {
    pub fn capture(
        surface: &mut crate::gfx::Surface,
        index: usize,
        vertical: bool,
        center: f64,
        extent: f64,
    ) -> Option<Self> {
        use windows::Win32::Foundation::RECT;
        let (w, h) = (surface.w as i32, surface.h as i32);
        let limit = if vertical { h } else { w };
        let low = ((center - extent).floor() as i32).clamp(0, limit);
        let high = ((center + extent).ceil() as i32).clamp(0, limit);
        if low >= high { return None; }
        let rect = if vertical {
            RECT { left: 0, top: low, right: w, bottom: high }
        } else {
            RECT { left: low, top: 0, right: high, bottom: h }
        };
        let span = (rect.right - rect.left) as usize * 4;
        let len = span * (rect.bottom - rect.top) as usize;
        if len > 1 << 20 { return None; }
        let mut pixels = Vec::with_capacity(len);
        let data = surface.bytes();
        for y in rect.top..rect.bottom {
            let start = (y as usize * w as usize + rect.left as usize) * 4;
            pixels.extend_from_slice(&data[start..start + span]);
        }
        Some(Self { index, rect, pixels })
    }

    pub fn swap(&mut self, surface: &mut crate::gfx::Surface) {
        let r = self.rect;
        let stride = surface.w as usize * 4;
        let span = (r.right - r.left) as usize * 4;
        let data = surface.bytes();
        for (y, row) in (r.top..r.bottom).zip(self.pixels.chunks_exact_mut(span)) {
            let start = y as usize * stride + r.left as usize * 4;
            row.swap_with_slice(&mut data[start..start + span]);
        }
    }
}

/// The icon plane is mostly clear. Skip entire empty blocks without changing
/// the premultiplied blend or the rounding of any partially covered pixel.
pub(super) fn composite(dst:&mut [u8], src:&[u8]) {
    debug_assert_eq!(dst.len(), src.len());
    let (d, tail) = dst.as_chunks_mut::<64>();
    let (s, rest) = src.as_chunks::<64>();
    for (d, s) in d.iter_mut().zip(s) {
        if *s != [0;64] { crate::gfx::over_sparse(d,s); }
    }
    crate::gfx::over_sparse(tail,rest);
}

#[test]
fn sparse_composite_matches_full_blend_including_partial_blocks() {
    for w in [1,15,16,17,129,320] {
        let mut bg = vec![87;w*4];
        let mut actual = bg.clone();
        let mut fg = vec![0;w*4];
        for (i, p) in fg.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            if i%49 < 9 { p.copy_from_slice(&[17,16,8,19]); }
            if i%49 == 19 { p.copy_from_slice(&[118,16,8,255]); }
        }
        crate::gfx::over_sparse(&mut bg,&fg);
        composite(&mut actual,&fg);
        assert_eq!(actual,bg);
    }
}

// Auto-hide tears down all WGC sessions. The first frame now uses the actual
// desktop composite from *before* the Dock appeared, through the same blur
// and refraction as subsequent live frames. A small blurred swatch and the
// old transition are reserved for capture failure, never the normal path.
use super::{Duration, Instant, RECT};
use tiny_skia::{FilterQuality, PixmapPaint, Transform};

type Scene = (RECT, u64, usize, Pixmap);
type Owner = (isize, u32);
const SEED_TTL: Duration = Duration::from_millis(1200);
const FIRST_FRAME: Duration = Duration::from_millis(400);
const FADE_SECONDS: f64 = 0.120;
// Run alongside the desktop cover, including the leading verified strip.
const RESTORE_SECONDS: f64 = 0.092;
const HOLD_SECONDS: f64 = 0.070;
const MAX_FADE_BYTES: usize = 4 * 1024 * 1024;

#[derive(Default)]
pub(super) struct Slide {
    pub region: RECT,
    pub interrupted: bool,
    pub seeded: bool,
}

// The return cover uses physical BGRA pixels, with holes in band-local
// coordinates. Crop only the exact strip. An incomplete image must never
// substitute a scaled, partially black or wallpaper-backed approximation.
pub(super) fn verified_strip(region: RECT, band: RECT, image: &Pixmap, holes: &[RECT]) -> Option<Pixmap> {
    let (w, h) = (band.right.checked_sub(band.left)?, band.bottom.checked_sub(band.top)?);
    if (w, h) != (image.width() as i32, image.height() as i32)
        || region.left < band.left || region.top < band.top
        || region.right > band.right || region.bottom > band.bottom {
        return None;
    }
    let r = tiny_skia::IntRect::from_ltrb(
        region.left.checked_sub(band.left)?, region.top.checked_sub(band.top)?,
        region.right.checked_sub(band.left)?, region.bottom.checked_sub(band.top)?,
    )?;
    if u64::from(r.width()) * u64::from(r.height()) > (MAX_FADE_BYTES / 4) as u64
        || holes.iter().any(|q| q.left < 0 || q.top < 0 || q.right > w || q.bottom > h
            || q.left >= q.right || q.top >= q.bottom
            || (q.left < r.right() && q.right > r.left() && q.top < r.bottom() && q.bottom > r.top())) {
        return None;
    }
    let strip = image.clone_rect(r)?;
    strip.data().as_chunks::<4>().0.iter().all(|p| p[3] == 255).then_some(strip)
}

/// All glass inputs (opening, wallpaper, WGC and the return cover) share
/// one colour transform. The input is already premultiplied BGRA.
pub(super) fn filter_strip(comp: &mut Pixmap, dpi: f32, frost: bool, dark: bool) {
    if frost {
        crate::gfx::blur_background(comp, (29. * dpi).clamp(18., 58.));
        let veil = if dark { [48, 41, 40] } else { [251, 248, 246] };
        for p in comp.data_mut().as_chunks_mut::<4>().0 {
            for c in 0..3 { p[c] = ((u16::from(p[c]) * 5 + veil[c] * 3 + 4) / 8) as u8; }
            p[3] = 255;
        }
    } else {
        crate::gfx::blur_background(comp, (5.0 * dpi).clamp(4., 10.));
    }
}

struct Swatch {
    owner: Owner,
    region: RECT,
    wallpaper: usize,
    when: Instant,
    sample: Pixmap,
}

// Window capture can differ from the displayed image (HDR conversion, a
// window shadow, a transparent title bar or a desktop widget). A late WGC
// frame is a *reference*, not evidence the actual scene changed. Preserve
// the already-blurred on-screen material in unchanged spans. For the few
// spans that disagree, keep two local channel means, never a second image.
// Compare to the last applied WGC values (not the previous frame) so one
// or two levels of conversion noise cannot release a span, but a slow
// change still accumulates. Small changes use their real colour deltas.
const SPAN: usize = 32 * 4;
const NOISE: u8 = 2;
const SCENE_CUT: u8 = 24;
struct Reference {
    start: u32,
    end: u32,
    means: [u8; 8],
}

struct Continuity {
    owner: Owner,
    spans: Vec<Reference>,
}

fn levels(bytes: &[u8]) -> [u8; 8] {
    let mut means = [0; 8];
    for (part, mean) in bytes.chunks(SPAN / 2).zip(means.chunks_exact_mut(4)) {
        let mut sum = [0u16; 4];
        let pixels = part.as_chunks::<4>().0;
        for p in pixels {
            for c in 0..4 { sum[c] += u16::from(p[c]); }
        }
        let n = pixels.len() as u16;
        for c in 0..4 { mean[c] = ((sum[c] + n / 2) / n) as u8; }
    }
    means
}

impl Continuity {
    fn between(owner: Owner, screen: &Pixmap, live: &Pixmap) -> Option<Self> {
        if !same_size(screen, live) || live.data().len() > MAX_FADE_BYTES
            || screen.data() == live.data()
        {
            return None;
        }
        let mut spans = Vec::new();
        let stride = live.width() as usize * 4;
        let rows = screen.data().chunks_exact(stride).zip(live.data().chunks_exact(stride));
        for (y, (left, right)) in rows.enumerate() {
            if left == right { continue; }
            for (x, (a, b)) in left.chunks(SPAN).zip(right.chunks(SPAN)).enumerate() {
                if a == b || a.iter().zip(b).all(|(x, y)| x.abs_diff(*y) <= NOISE) { continue; }
                let start = y * stride + x * SPAN;
                spans.push(Reference {
                    start: start as u32,
                    end: (start + b.len()) as u32,
                    means: levels(b),
                });
            }
        }
        (!spans.is_empty()).then_some(Self { owner, spans })
    }

    fn follow(&mut self, shown: &Pixmap, live: &mut Pixmap) -> bool {
        if !same_size(shown, live) { return false; }
        let bytes = live.data_mut();
        self.spans.retain_mut(|first| {
            let (start, end) = (first.start as usize, first.end as usize);
            let Some(span) = bytes.get_mut(start..end) else { return false };
            let current = levels(span);
            let change = current.into_iter().zip(first.means)
                .map(|(v, base)| v.abs_diff(base)).max().unwrap_or(0);
            // A different object has replaced the old source. From now on
            // this span can pass through directly, with no per-frame work.
            if change >= SCENE_CUT { return false; }
            span.copy_from_slice(&shown.data()[start..end]);
            if change > NOISE {
                // A three-level source change must not turn into a huge jump
                // just because DWM and WGC use different transfer functions.
                for (i, half) in span.chunks_mut(SPAN / 2).enumerate() {
                    let delta: [i16; 3] = std::array::from_fn(|c| {
                        let j = 4 * i + c;
                        i16::from(current[j]) - i16::from(first.means[j])
                    });
                    for pixel in half.as_chunks_mut::<4>().0 {
                        for c in 0..3 {
                            pixel[c] = (i16::from(pixel[c]) + delta[c]).clamp(0, i16::from(pixel[3])) as u8;
                        }
                    }
                }
                first.means = current;
            }
            true
        });
        !self.spans.is_empty()
    }
}

// The foreground notification and its final WGC pixels can be many refreshes
// apart. Arm a sensitive comparison, but do not animate until the plate really
// changes. A large scene cut also covers an in-place maximize / restore.
#[derive(Default)]
struct Handoff {
    foreground: Option<Instant>,
    last_cut: Option<Instant>,
    live: Option<bool>,
    extended: bool,
    desktop_pending: bool,
    restoring: bool,
}

impl Handoff {
    fn begin(&mut self, now: Instant, old: &Pixmap, new: &Pixmap, live: bool, active: bool) -> bool {
        let changed_source = self.live.replace(live).is_some_and(|prev| prev != live);
        let foreground = self.foreground.is_some_and(|t| now.saturating_duration_since(t) < SEED_TTL);
        if self.restoring && !self.desktop_pending {
            // Already blending to the verified cover or to the first WGC
            // frame. Retarget in place without stretching the deadline on
            // every subsequent activation / live frame in the same burst.
            if active { return false; }
            self.restoring = false;
        }
        if self.desktop_pending {
            // A resumed capture can first republish the identical cached
            // image. Keep the permit for the real handoff, even if only a
            // one-pixel rim changed. No extra image or render pass is needed.
            if foreground && old.data() == new.data() { return false; }
            self.desktop_pending = false;
            if foreground {
                self.foreground = None;
                self.last_cut = Some(now);
                self.extended = false;
                return true;
            }
            self.restoring = false;
        }
        // Both images are already blurred. Compare at most 96 distributed
        // pixels. Ignore alpha, conversion noise, cursors and small updates.
        let a = old.data().as_chunks::<4>().0;
        let b = new.data().as_chunks::<4>().0;
        let n = a.len().min(96);
        let (w, h) = (old.width() as usize, old.height() as usize);
        let mut delta = 0;
        for i in 0..n {
            // A 96-pixel-high strip used to test only its centre column.
            // Spread activation samples over both axes (37 and 96 are
            // coprime). Leave the steady-state video detector unchanged.
            let j = if (foreground || changed_source) && n < a.len() {
                let x = (2 * i + 1) * w / (2 * n);
                let y = (2 * (i * 37 % n) + 1) * h / (2 * n);
                y * w + x
            } else {
                (2 * i + 1) * a.len() / (2 * n)
            };
            delta += usize::from(a[j][0].abs_diff(b[j][0])
                .max(a[j][1].abs_diff(b[j][1])).max(a[j][2].abs_diff(b[j][2])));
        }
        if delta < n * (if foreground || changed_source { 5 } else { 16 }) { return false; }
        let quiet = self.last_cut.is_none_or(|t| now.saturating_duration_since(t) >= Duration::from_millis(180));
        self.last_cut = Some(now);
        self.foreground = None;
        if foreground || changed_source || quiet {
            self.extended = false;
            return true;
        }
        // A splash can be replaced just before the fade ends. Allow a
        // single extension. Ordinary video cannot indefinitely defer settle.
        active && !std::mem::replace(&mut self.extended, true)
    }
}

#[derive(Default)]
pub(super) struct Reveal {
    swatch: Option<Swatch>,
    started: Option<Instant>,
    from: Option<Pixmap>,
    remaining: f64,
    hold: f64,
    revision: u32,
    armed: Option<Owner>,
    open: Option<Pixmap>,
    waiting: Option<Owner>,
    continuity: Option<Continuity>,
    handoff: Option<Handoff>,
}

fn same_size(a:&Pixmap,b:&Pixmap)->bool {
    (a.width(),a.height())==(b.width(),b.height())
}

fn resize(src:&Pixmap, w:u32, h:u32)->Option<Pixmap> {
    let mut out=Pixmap::new(w,h)?;
    out.draw_pixmap(0,0,src.as_ref(),&PixmapPaint {
        quality: FilterQuality::Bilinear,
        ..Default::default()
    },Transform::from_scale(w as f32/src.width() as f32,h as f32/src.height() as f32),None);
    Some(out)
}

impl Reveal {
    pub fn remember(&mut self, now: Instant, owner: Owner, scene:&Scene) {
        let sample = if owner.0 == 0 || owner.1 == 0 { None } else {
            let src = self.scene(&scene.3);
            let (w,h) = if src.width() > src.height() { (32,6) } else { (6,32) };
            resize(src,w,h)
        };
        *self = Self::default();
        self.swatch = sample.map(|sample| Swatch {
            owner, region: scene.0, wallpaper: scene.2, when: now, sample,
        });
    }

    pub fn start(&mut self, now: Instant, owner: Owner) {
        self.handoff = None;
        self.swatch=self.swatch.take().filter(|s|s.owner==owner && now.saturating_duration_since(s.when)<=SEED_TTL);
        self.armed=Some(owner);
        self.open=None;
        self.waiting=None;
        self.continuity=None;
        self.started=Some(now);
        self.from=None;
        self.hold=0.;
        self.remaining=0.;
    }

    pub fn start_immediate(&mut self, now: Instant, owner: Owner) {
        self.start(now, owner);
        // Still use the real opening strip. If no DC is available, honour
        // reduced motion even for the emergency recovery path.
        self.started = None;
        self.swatch = None;
    }

    /// Only called while the presented layered bitmap is still transparent.
    /// Consume the permit even on failure: a retry could sample the Dock.
    pub fn prime(&mut self, backdrop: &mut crate::backdrop::Backdrop, region: RECT) {
        let Some(owner) = self.armed.take() else { return };
        let Some(image) = backdrop.open_strip(region, owner) else { return };
        self.open = Some(image);
        self.waiting = Some(owner);
        self.swatch = None;
        self.started = None;
    }

    pub fn take_open(&mut self) -> Option<Pixmap> {
        self.open.take()
    }

    pub fn foreground(&mut self, now: Instant) {
        let h = self.handoff.get_or_insert_with(Handoff::default);
        // Explorer may announce several members of the restored group.
        // Do not extend the exact-comparison window on every announcement.
        if h.desktop_pending && h.foreground.is_some_and(|t| now.saturating_duration_since(t) < SEED_TTL) {
            return;
        }
        if h.restoring && self.from.is_some() { return; }
        h.desktop_pending = false;
        h.foreground = Some(now);
    }

    /// A rapid second click must stop the *destination* of the previous
    /// fade, not just the capture worker. Move the exact displayed strip to
    /// the resting scene. Its revision, refraction and control lenses remain
    /// valid. A queued but unpainted delivery belongs to the old epoch too.
    pub fn freeze_for_slide(&mut self, scene: Option<&mut Scene>, generation: u64) -> bool {
        let interrupted = scene.is_some_and(|s| {
            let pending = s.1 != generation || self.waiting.is_some();
            s.1 = generation;
            if let Some(shown) = self.from.take().filter(|p| same_size(p, &s.3)) {
                s.3 = shown;
                return true;
            }
            pending
        });
        *self = Self { revision: self.revision, ..Self::default() };
        interrupted
    }

    pub fn desktop_unsettled(&self) -> bool {
        self.handoff.as_ref().is_some_and(|h| (h.restoring && self.active())
            || (h.desktop_pending && h.foreground.is_some_and(|t| t.elapsed() < SEED_TTL)))
    }

    /// The Dock remained visible while Explorer replaced the background.
    /// Discard opening-only colour calibration but keep a fade in progress:
    /// its current pixels are exactly what the user is looking at.
    pub fn resume_after_slide(&mut self, now: Instant) {
        self.waiting = None;
        self.continuity = None;
        self.started = None;
        self.swatch = None;
        let h = self.handoff.get_or_insert_with(Handoff::default);
        h.foreground = Some(now);
        h.desktop_pending = true;
        h.restoring = false;
    }

    pub fn resume_restoring(&mut self, now: Instant) {
        self.resume_after_slide(now);
        if let Some(h) = &mut self.handoff { h.restoring = true; }
    }

    pub fn seed_restoring(&mut self, now: Instant, scene: &mut Scene, target: Pixmap) {
        self.resume_restoring(now);
        let prior = std::mem::replace(&mut scene.3, target);
        self.accept(now, Some((scene.0, scene.1, scene.2, prior)), scene, true);
    }

    pub fn retains_strip(&self, scene: Option<&Scene>, motion: bool) -> bool {
        self.needs_scene() || (motion && scene.is_some_and(|s| s.3.data().len() <= MAX_FADE_BYTES))
    }

    // A launch can also add an icon. Preserve the old material at the
    // same screen coordinates while the plate grows or shrinks. Never
    // stretch it across monitors, across edges, or through a DPI change.
    fn align_strip(&mut self, old: &mut Scene, new: &Scene) {
        let (a, b) = (old.0, new.0);
        if a == b || old.2 != new.2 || new.3.data().len() > MAX_FADE_BYTES { return; }
        let horizontal = a.top == b.top && a.bottom == b.bottom && a.left < b.right && a.right > b.left;
        let vertical = a.left == b.left && a.right == b.right && a.top < b.bottom && a.bottom > b.top;
        if !horizontal && !vertical { return; }
        if [(a, &old.3), (b, &new.3)].into_iter().any(|(r, p)| {
            r.right.checked_sub(r.left) != Some(p.width() as i32)
                || r.bottom.checked_sub(r.top) != Some(p.height() as i32)
        }) { return; }
        let align = |src: &Pixmap| {
            let mut pm = new.3.clone();
            pm.draw_pixmap(a.left - b.left, a.top - b.top, src.as_ref(),
                &PixmapPaint { blend_mode: tiny_skia::BlendMode::Source, ..Default::default() },
                Transform::identity(), None);
            pm
        };
        self.from = self.from.take().filter(|p| same_size(p, &old.3)).map(|p| align(&p));
        self.continuity = None;
        self.waiting = None;
        old.3 = align(&old.3);
        old.0 = b;
    }

    pub fn replace(&mut self, now: Instant, mut old: Option<Scene>, new: &mut Scene,
        source: Option<&crate::backdrop::Backdrop>, motion: bool)
    {
        if motion {
            self.handoff.get_or_insert_with(Handoff::default);
            if let Some(prior) = &mut old { self.align_strip(prior, new); }
        } else {
            self.handoff = None;
            self.from = None;
            self.started = None;
        }
        let live = source.is_some_and(|b| b.has_pixels());
        if live && self.waiting.is_some() && source.is_some_and(|b| b.saw_desktop()) {
            // The worker confirmed an empty desktop before this app arrived.
            // Its first visible frame is a genuine change, even if the same
            // foreground HWND was simply dragged over this monitor.
            self.waiting = None;
        }
        self.replace_for(now, old, new, live, super::glass_owner);
    }

    fn replace_for(&mut self, now: Instant, old: Option<Scene>, new: &mut Scene, live: bool, owner: impl FnOnce() -> Owner) {
        self.armed = None;
        // Match the pre-open sample only to its own foreground. If focus
        // moved before the worker replied, use a normal material handoff.
        if let Some(source) = self.waiting.take() {
            let Some(old) = old else {
                // First rendering of the real pre-open sample. If WGC won
                // the race too, the next delivered frame is a real update.
                if !live { self.waiting = Some(source); }
                return;
            };
            // The initial WGC frame may arrive after the entire slide (cold
            // GPU, monitor resume). Hand off by scene identity, not a timeout.
            if old.0 != new.0 || old.2 != new.2 || !same_size(&old.3, &new.3) {
                return;
            }
            if source == owner() {
                if live {
                    self.continuity = Continuity::between(source, &old.3, &new.3);
                } else {
                    self.waiting = Some(source);
                }
                if let Some(h) = self.handoff.as_mut() { h.live = Some(live); }
                new.3 = old.3;
                return;
            }
            self.accept(now, Some(old), new, live);
            return;
        }
        if let Some(mut continuity) = self.continuity.take() {
            if let Some(old) = old.as_ref().filter(|s| live && s.0 == new.0 && s.2 == new.2) {
                if continuity.owner == owner() && continuity.follow(&old.3, &mut new.3) {
                    self.continuity = Some(continuity);
                }
            }
        }
        self.accept(now, old, new, live);
    }

    fn accept(&mut self, now: Instant, old: Option<Scene>, new: &Scene, live: bool) {
        let aligned = old.as_ref().is_some_and(|s| s.0 == new.0 && same_size(&s.3, &new.3));
        if !aligned || new.3.data().len() > MAX_FADE_BYTES {
            self.from = None;
            if let Some(h) = self.handoff.as_mut() {
                h.live = Some(live);
                h.desktop_pending = false;
                h.restoring = false;
            }
        } else if let (Some(h), Some(previous)) = (self.handoff.as_mut(), old.as_ref()) {
            // Compare after HDR correction. Reuse the strip already on screen
            // (including a partially blended frame), never queue old targets.
            if h.begin(now, &previous.3, &new.3, live, self.from.is_some()) {
                if self.from.is_none() { self.from = old.map(|s| s.3); }
                self.remaining = if h.restoring { RESTORE_SECONDS } else { FADE_SECONDS };
                self.hold = 0.;
                self.started = None;
                self.revision = self.revision.wrapping_add(1);
                return;
            }
        }
        // Both preview and on-demand sampling failed. Keep the bounded
        // recovery path for old drivers rather than retrying a visible DC.
        if live { self.hold=0.; if self.from.is_some() {self.started=None;} }
        if self.from.is_some() || self.started.is_none_or(|t|now.saturating_duration_since(t)>FIRST_FRAME)
            || new.3.data().len()>MAX_FADE_BYTES {return;}
        if let Some(s)=self.swatch.take().filter(|s|s.region==new.0 && s.wallpaper==new.2) {
            self.from=resize(&s.sample,new.3.width(),new.3.height());
            if !live {self.hold=HOLD_SECONDS;}
        } else if live {
            self.from=old.filter(|s|s.0==new.0 && s.2==new.2 && same_size(&s.3,&new.3)).map(|s|s.3);
        }
        if live { self.started=None; }
        if self.from.is_some() {
            self.remaining=FADE_SECONDS;
            self.revision=self.revision.wrapping_add(1);
        }
    }

    pub fn active(&self)->bool {self.from.is_some()}

    /// A screen composite can include desktop widgets or the real wallpaper,
    /// which the window-only feed cannot reconstruct. Until the live source
    /// matches or genuinely changes, this narrow blurred strip is the reference.
    pub fn needs_scene(&self) -> bool {
        self.waiting.is_some() || self.continuity.is_some() || self.active()
    }

    pub fn generation(&self, backdrop:u64)->u64 {
        backdrop.wrapping_add(u64::from(self.revision).wrapping_mul(0x9e3779b9))
    }

    pub fn scene<'a>(&'a self, target:&'a Pixmap)->&'a Pixmap {
        self.from.as_ref().filter(|p|same_size(p,target)).unwrap_or(target)
    }

    pub fn advance(&mut self, dt:f64, target:Option<&Pixmap>) {
        let Some(from)=self.from.as_mut() else {return;};
        let Some(target)=target.filter(|t|same_size(t,from)) else {
            self.from=None;
            self.revision=self.revision.wrapping_add(1);
            return;
        };
        let dt=dt.clamp(0.,1./45.);
        if self.hold>0. {self.hold=(self.hold-dt).max(0.);return;}
        if dt<=0. {return;}
        self.revision=self.revision.wrapping_add(1);
        if self.remaining<=dt+1e-6 {
            self.from=None;
            return;
        }
        // Monotonic interpolation in premultiplied BGRA. The remaining
        // time, rather than a fixed opacity per frame, sets the duration.
        let q=(dt/self.remaining*256.).round().clamp(1.,255.) as u16;
        self.remaining-=dt;
        for (a,&b) in from.data_mut().iter_mut().zip(target.data()) {
            *a=((u16::from(*a)*(256-q)+u16::from(b)*q+128)>>8) as u8;
        }
    }
}

#[cfg(test)]
mod reveal_tests {
    use super::*;

    fn scene(color:u8)->Scene {
        let mut pm=Pixmap::new(125,35).unwrap();
        pm.fill(tiny_skia::Color::from_rgba8(color,color,color,255));
        (RECT{left:-125,top:-35,right:0,bottom:0},0,99,pm)
    }

    fn dark_strip(w: u32, h: u32) -> Scene {
        let mut pm = Pixmap::new(w, h).unwrap();
        pm.fill(tiny_skia::Color::from_rgba8(20, 20, 20, 255));
        (RECT { left: -(w as i32), top: 40, right: 0, bottom: 40 + h as i32 }, 1, 99, pm)
    }

    #[test]
    fn verified_return_strip_uses_physical_pixels_and_band_local_holes() {
        let band = RECT { left: -1603, top: -87, right: -1403, bottom: 73 };
        let region = RECT { left: -1584, top: -72, right: -1422, bottom: 24 };
        let mut image = Pixmap::new(200, 160).unwrap();
        for (i, p) in image.data_mut().as_chunks_mut::<4>().0.iter_mut().enumerate() {
            *p = [(i % 200) as u8, (i / 200) as u8, 211, 255];
        }
        let above = RECT { left: 19, top: 0, right: 181, bottom: 15 };
        let strip = verified_strip(region, band, &image, &[above]).unwrap();
        assert_eq!((strip.width(), strip.height()), (162, 96));
        for (i, p) in strip.data().as_chunks::<4>().0.iter().enumerate() {
            assert_eq!(*p, [(19 + i % 162) as u8, (15 + i / 162) as u8, 211, 255]);
        }
        let invalid = [
            RECT { bottom: 16, ..above },
            RECT { left: 180, top: 110, right: 181, bottom: 111 },
            RECT { left: -1, ..above },
            RECT { top: 15, ..above },
        ];
        for hole in invalid { assert!(verified_strip(region, band, &image, &[hole]).is_none()); }
        for outside in [
            RECT { left: band.left - 1, ..region },
            RECT { bottom: band.bottom + 1, ..region },
            RECT { right: region.left, ..region },
            RECT { top: i32::MIN, ..region },
        ] { assert!(verified_strip(outside, band, &image, &[]).is_none()); }
        for wrong in [RECT { left: band.left - 1, ..band }, RECT { bottom: i32::MAX, ..band }] {
            assert!(verified_strip(region, wrong, &image, &[]).is_none());
        }
        image.data_mut()[(110 * 200 + 180) * 4 + 3] = 254;
        assert!(verified_strip(region, band, &image, &[]).is_none());
    }

    #[test]
    fn desktop_restore_has_one_deadline_through_repeated_activation_and_capture() {
        let start = Instant::now();
        for hz in [60., 90., 120., 144., 165., 240.] {
            for seeded in [false, true] {
                let mut state = Reveal::default();
                let mut shown = scene(16);
                let addr = shown.3.data().as_ptr();
                if seeded {
                    state.seed_restoring(start, &mut shown, scene(214).3);
                } else {
                    state.resume_restoring(start);
                    let mut next = scene(214);
                    state.replace_for(start, Some(shown), &mut next, true, || (5, 11));
                    shown = next;
                }
                assert_eq!(state.scene(&shown.3).data().as_ptr(), addr);
                let mut level = 16u8;
                let mut frames = 0;
                while state.active() {
                    let now = start + Duration::from_secs_f64(frames as f64 / hz);
                    state.foreground(now);
                    let mut next = scene(if frames % 2 == 0 { 243 } else { 219 });
                    state.replace_for(now, Some(shown), &mut next, true, || (5, 11));
                    shown = next;
                    assert_eq!(state.scene(&shown.3).data().as_ptr(), addr);
                    state.advance(1. / hz, Some(&shown.3));
                    let current = state.scene(&shown.3).data()[0];
                    let goal = shown.3.data()[0];
                    // The incoming video alternates between two tones.
                    // Always advance towards the latest one, never overshoot.
                    assert!((level.min(goal)..=level.max(goal)).contains(&current));
                    assert!(current.abs_diff(level) <= 58);
                    level = current;
                    frames += 1;
                    assert!(frames <= 24, "a stream of frames must never keep a restore alive");
                }
                assert_eq!(level, shown.3.data()[0]);
                assert!((frames as f64 / hz - RESTORE_SECONDS).abs() < 1. / hz + 1e-6);
                assert!(!state.desktop_unsettled());
            }
        }
    }

    #[test]
    fn desktop_restore_freezes_each_reversal_and_releases_the_old_target() {
        let start = Instant::now();
        let mut state = Reveal::default();
        let mut shown = scene(222);
        let addr = shown.3.data().as_ptr();
        for cycle in 1..=32 {
            let now = start + Duration::from_millis(cycle * 10);
            state.seed_restoring(now, &mut shown, scene(if cycle % 2 == 0 { 240 } else { 18 }).3);
            for _ in 0..cycle % 10 { state.advance(1. / 120., Some(&shown.3)); }
            let level = state.scene(&shown.3).data()[0];
            let key = state.generation(cycle);
            assert!(state.freeze_for_slide(Some(&mut shown), cycle));
            assert_eq!(shown.1, cycle);
            assert_eq!(shown.3.data().as_ptr(), addr);
            for _ in 0..20 { state.advance(1. / 120., Some(&shown.3)); }
            assert_eq!(shown.3.data()[0], level);
            assert_eq!(state.generation(cycle), key);
            assert!(!state.needs_scene() && !state.desktop_unsettled());
        }
    }

    #[test]
    fn activation_samples_both_axes_on_96_pixel_strips() {
        for (w, h) in [(1920, 96), (96, 1920)] {
            let now = Instant::now();
            let mut state = Reveal::default();
            let old = dark_strip(w, h);
            let mut new = old.clone();
            // The original linear sampling grid missed both of these changes.
            for row in new.3.data_mut().chunks_exact_mut(w as usize * 4) {
                for pixel in row.as_chunks_mut::<4>().0.iter_mut().rev().take(w as usize / 8) {
                    *pixel = [235, 235, 235, 255];
                }
            }
            state.foreground(now);
            state.replace(now, Some(old), &mut new, None, true);
            assert!(state.active(), "{w} x {h}");
            assert_eq!(state.scene(&new.3).data()[w as usize * 4 - 4], 20);
        }
    }

    #[test]
    fn desktop_resume_blends_a_single_rim_pixel_after_an_identical_replay() {
        let now = Instant::now();
        for (w, h) in [(1920, 96), (96, 1920), (757, 76), (91, 907), (621, 61)] {
            let mut state = Reveal::default();
            let old = dark_strip(w, h);
            let mut replay = old.clone();
            state.resume_after_slide(now);
            state.replace(now, Some(old), &mut replay, None, true);
            assert!(!state.active());
            let original = replay.3.data().as_ptr();
            let mut next = replay.clone();
            let last = next.3.data().len() - 4;
            next.3.data_mut()[last] = 235;
            state.replace(now + Duration::from_millis(240), Some(replay), &mut next, None, true);
            assert!(state.active());
            assert_eq!(state.scene(&next.3).data().as_ptr(), original);
            let mut previous = 20;
            for _ in 0..8 {
                state.advance(1. / 60., Some(&next.3));
                let pixel = state.scene(&next.3).data()[last];
                assert!(pixel >= previous && pixel - previous <= 33);
                previous = pixel;
            }
            assert_eq!(previous, 235);
            assert!(!state.active());
            let mut video = dark_strip(w, h);
            state.replace(now + Duration::from_millis(390), Some(next), &mut video, None, true);
            assert!(!state.active(), "the one-shot fade must not restart for video");
        }
    }

    #[test]
    fn desktop_resume_preserves_an_interrupted_fade_and_resets_opening_calibration() {
        let owner = (13, 7);
        let (mut state, shown) = open_screen(owner, 20);
        let now = Instant::now();
        let mut first = scene(235);
        state.resume_after_slide(now);
        state.replace_for(now, Some(shown), &mut first, true, || owner);
        assert_eq!(first.3.data()[0], 235);
        assert!(state.active() && state.continuity.is_none());
        for _ in 0..6 { state.advance(1. / 120., Some(&first.3)); }
        let pixel = state.scene(&first.3).data()[0];
        let ptr = state.scene(&first.3).data().as_ptr();
        assert!((90..135).contains(&pixel));
        let again = now + Duration::from_millis(50);
        let mut next = scene(235);
        next.3.data_mut()[0] = 20;
        state.resume_after_slide(again);
        state.replace_for(again, Some(first), &mut next, true, || owner);
        assert_eq!(state.scene(&next.3).data().as_ptr(), ptr);
        assert_eq!(state.scene(&next.3).data()[0], pixel);
        state.advance(1. / 120., Some(&next.3));
        assert!(state.scene(&next.3).data()[0] < pixel);
    }

    #[test]
    fn desktop_resume_honours_expiry_reduced_motion_and_display_scale_changes() {
        let now = Instant::now();
        let mut state = Reveal::default();
        state.resume_after_slide(now);
        state.foreground(now + Duration::from_millis(400));
        let mut small = scene(20);
        small.3.data_mut()[0] = 235;
        state.replace(now + SEED_TTL, Some(scene(20)), &mut small, None, true);
        assert!(!state.active());
        state.resume_after_slide(now);
        state.replace(now, Some(scene(20)), &mut scene(235), None, false);
        assert!(!state.active() && state.handoff.is_none());
        state.resume_after_slide(now);
        state.replace(now, Some(dark_strip(640, 64)), &mut dark_strip(800, 80), None, true);
        assert!(!state.active(), "no stretching the old strip after a DPI change");
    }

    #[test]
    fn when_screen_sampling_fails_late_live_texture_is_a_bounded_fallback() {
        let now=Instant::now();
        for hz in [60.,90.,120.,144.,165.,240.] {
            let mut state=Reveal::default();
            state.start(now,(101,2));
            let mut dark=scene(12);
            state.replace_for(now,Some(scene(248)),&mut dark,true,||(101,2));
            let mut prev=state.scene(&dark.3).data()[0];
            assert_eq!(prev,248);
            let mut frames=0;
            while state.active(){
                state.advance(1./hz,Some(&dark.3));
                let pixel=state.scene(&dark.3).data();
                assert!(pixel[0]<=prev && prev-pixel[0]<=35);
                assert_eq!(pixel[3],255);
                prev=pixel[0];
                frames+=1;
                assert!(frames<=40);
            }
            assert_eq!(prev,12);
            assert!((frames as f64/hz-FADE_SECONDS).abs()<1./hz+1e-6);
            // Steady-state video frames never restart the fade.
            state.replace_for(now,Some(scene(12)),&mut scene(40),true,||(101,2));
            assert!(!state.active());
        }
    }

    #[test]
    fn delayed_foreground_and_maximize_blend_on_arrival_without_a_visible_step() {
        let start = Instant::now();
        for hz in [60., 90., 120., 144., 165., 240.] {
            for (announced, end) in [(true, 29u8), (false, 243u8)] {
                let mut state = Reveal::default();
                if announced { state.foreground(start); }
                let mut previous = scene(19);
                let ptr = previous.3.data().as_ptr();
                let now = start + Duration::from_millis(860);
                let mut target = scene(end);
                state.replace(now, Some(previous), &mut target, None, true);
                assert!(state.active());
                assert_eq!(state.scene(&target.3).data().as_ptr(), ptr);
                let mut prior = 19;
                let mut frames = 0;
                while state.active() {
                    state.advance(1. / hz, Some(&target.3));
                    let level = state.scene(&target.3).data()[0];
                    assert!(level >= prior && level - prior <= 34);
                    prior = level;
                    frames += 1;
                    assert!(frames <= 31);
                }
                assert_eq!(prior, end);
                assert!((frames as f64 / hz - FADE_SECONDS).abs() < 1. / hz + 1e-6);
                previous = target;
                let mut small = scene(end - 2);
                state.replace(now, Some(previous), &mut small, None, true);
                assert!(!state.active());
            }
        }
    }

    #[test]
    fn rapid_foreground_reversal_reuses_the_displayed_strip_and_video_can_settle() {
        let now = Instant::now();
        let mut state = Reveal::default();
        let mut light = scene(248);
        state.replace(now, Some(scene(18)), &mut light, None, true);
        for _ in 0..6 { state.advance(1. / 120., Some(&light.3)); }
        let mid = state.scene(&light.3).data()[0];
        assert!((90..135).contains(&mid));
        let addr = state.scene(&light.3).data().as_ptr();
        let mut dark = scene(27);
        state.foreground(now + Duration::from_millis(47));
        state.replace(now + Duration::from_millis(50), Some(light), &mut dark, None, true);
        assert_eq!(state.scene(&dark.3).data().as_ptr(), addr);
        assert_eq!(state.scene(&dark.3).data()[0], mid);
        state.advance(1. / 120., Some(&dark.3));
        assert!(state.scene(&dark.3).data()[0] < mid);
        for i in 1..=60 {
            let mut next = scene(if i % 2 == 0 { 230 } else { 64 });
            state.replace(now + Duration::from_millis(50 + i * 8), Some(dark), &mut next, None, true);
            state.advance(0.008, Some(&next.3));
            if i >= 20 { assert!(!state.active()); }
            dark = next;
        }
        assert_eq!(state.scene(&dark.3).data()[0], 230);
    }

    #[test]
    fn adding_or_removing_an_icon_keeps_absolute_colour_in_a_midflight_handoff() {
        let mut state = Reveal::default();
        let start = Instant::now();
        let mut before = scene(12);
        for p in before.3.data_mut().as_chunks_mut::<4>().0.iter_mut().skip(45).step_by(125) {
            p[0] = 63;
        }
        let mut wide = scene(244);
        wide.0.left -= 17;
        wide.0.right += 17;
        wide.3 = Pixmap::new(159, 35).unwrap();
        wide.3.fill(tiny_skia::Color::from_rgba8(244, 244, 244, 255));
        state.replace(start, Some(before), &mut wide, None, true);
        assert_eq!(state.scene(&wide.3).data()[62 * 4], 63);
        assert_eq!(state.scene(&wide.3).data()[16 * 4], 244);
        state.advance(0.02, Some(&wide.3));
        let displayed = state.scene(&wide.3).data()[62 * 4];
        assert!((64..128).contains(&displayed));
        let mut back = scene(5);
        state.foreground(start + Duration::from_millis(20));
        state.replace(start + Duration::from_millis(21), Some(wide), &mut back, None, true);
        assert_eq!(state.scene(&back.3).data()[45 * 4], displayed);
        let mut other = scene(198);
        other.0.top -= 1440;
        other.0.bottom -= 1440;
        state.replace(start + Duration::from_millis(25), Some(back), &mut other, None, true);
        assert!(!state.active());
        assert_eq!(state.scene(&other.3).data()[45 * 4], 198);
    }

    #[test]
    fn reduced_motion_and_hidden_plate_do_not_hold_a_material_transition() {
        let mut state = Reveal::default();
        let now = Instant::now();
        state.foreground(now);
        let mut next = scene(215);
        state.replace(now, Some(scene(18)), &mut next, None, false);
        assert!(!state.active());
        assert!(!state.retains_strip(Some(&next), false));
        assert_eq!(state.scene(&next.3).data()[0], 215);
        let mut dark = scene(27);
        state.replace(now, Some(next), &mut dark, None, true);
        assert!(state.active());
        state.remember(now, (42, 2), &dark);
        assert!(!state.active() && !state.needs_scene());
        assert!(state.handoff.is_none());
    }

    #[test]
    fn rapid_reveal_reuses_only_a_tiny_current_foreground_swatch() {
        let now=Instant::now();
        let owner=(37,2);
        let mut wallpaper=scene(242);
        for (elapsed,other,usable) in [(45,owner,true),(45,(37,3),false),(1500,owner,false)] {
            let mut state=Reveal::default();
            state.remember(now,owner,&scene(20));
            assert_eq!(state.swatch.as_ref().unwrap().sample.data().len(),768);
            let start=now+Duration::from_millis(elapsed);
            state.start(start,other);
            state.replace(start,None,&mut wallpaper,None,true);
            assert_eq!(state.active(),usable);
            let c=state.scene(&wallpaper.3).data()[2000];
            if usable {
                assert!(c<=21);
                for _ in 0..3 {state.advance(0.016,Some(&wallpaper.3));}
                assert_eq!(state.scene(&wallpaper.3).data()[2000],c);
                for _ in 0..20 {state.advance(0.016,Some(&wallpaper.3));}
                assert!(!state.active(),"unavailable live texture must not leave stale pixels");
            }else{assert_eq!(c,242);}
        }
    }

    fn open_screen(owner: Owner, value: u8) -> (Reveal, Scene) {
        let mut state = Reveal::default();
        let mut b = crate::backdrop::Backdrop::test_source();
        let mut rendered = scene(242);
        state.remember(Instant::now(), owner, &scene(80));
        state.start(Instant::now(), owner);
        b.test_open_color(tiny_skia::Color::from_rgba8(value, value, value, 255));
        state.prime(&mut b, rendered.0);
        rendered.3 = state.take_open().unwrap();
        state.replace_for(Instant::now(), None, &mut rendered, false, || owner);
        assert!(!state.active());
        assert_eq!(rendered.3.data()[0], value);
        assert!(state.swatch.is_none() && state.open.is_none());
        // A second draw of this visible Dock has no permission to sample.
        b.test_open_color(tiny_skia::Color::WHITE);
        state.prime(&mut b, rendered.0);
        assert!(state.take_open().is_none());
        (state, rendered)
    }

    #[test]
    fn hidden_real_pixels_stay_identical_across_late_hdr_handoff_and_fresh_updates() {
        let owner = (37, 2);
        for hz in [60., 90., 120., 144., 165., 240.] {
            let (mut state, shown) = open_screen(owner, 12);
            let mut first = scene(98);
            let delay = if hz > 120. { 850 } else { 145 };
            let now = Instant::now() + Duration::from_millis(delay);
            state.replace_for(now, Some(shown), &mut first, true, || owner);
            for _ in 0..(hz as usize / 3) {
                state.advance(1. / hz, Some(&first.3));
                assert_eq!(state.scene(&first.3).data()[0], 12);
                assert!(!state.active());
            }
            // A moving part updates immediately. Static portions keep the
            // actual pre-open colour, including the final short span.
            let mut next = scene(98);
            next.3.data_mut()[..SPAN].fill(255);
            state.replace_for(now, Some(first), &mut next, true, || owner);
            assert_eq!(next.3.data()[0], 255);
            assert_eq!(next.3.data()[SPAN], 12);
            assert_eq!(next.3.data()[next.3.data().len() - 4], 12);
            let mut changed = scene(137);
            state.replace_for(now, Some(next), &mut changed, true, || owner);
            assert_eq!(changed.3.data(), scene(137).3.data());
            assert!(state.continuity.is_none());
        }
    }

    #[test]
    fn two_levels_of_hdr_noise_do_not_reveal_a_colour_cut_or_hide_accumulated_motion() {
        let owner = (17, 53);
        let (mut state, mut shown) = open_screen(owner, 9);
        let now = Instant::now();
        for level in [146, 145, 147, 144, 148, 146, 147, 148] {
            let mut next = scene(level);
            state.replace_for(now, Some(shown), &mut next, true, || owner);
            assert_eq!(next.3.data(), scene(9).3.data());
            shown = next;
        }
        // Even a very large difference in the initial colour calibration
        // cannot amplify small source movements into a flash.
        for (input, expected) in [(149, 12), (152, 15), (162, 25), (210, 210)] {
            let mut next = scene(input);
            state.replace_for(now, Some(shown), &mut next, true, || owner);
            assert_eq!(next.3.data(), scene(expected).3.data());
            shown = next;
        }
        assert!(state.continuity.is_none());
    }

    #[test]
    fn changing_a_short_end_span_never_releases_the_opposite_edge() {
        let owner = (17, 53);
        let (mut state, shown) = open_screen(owner, 9);
        let now = Instant::now();
        let mut first = scene(146);
        state.replace_for(now, Some(shown), &mut first, true, || owner);
        let mut next = scene(146);
        let stride = next.3.width() as usize * 4;
        next.3.data_mut()[stride - 12..stride].fill(255);
        state.replace_for(now, Some(first), &mut next, true, || owner);
        assert_eq!(next.3.data()[stride - 4], 255);
        assert_eq!(next.3.data()[stride], 9);
        assert_eq!(next.3.data()[0], 9);
    }

    #[test]
    fn desktop_without_windows_never_paints_wallpaper_over_the_opening() {
        let owner = (122, 53);
        let (mut state, shown) = open_screen(owner, 36);
        let mut empty = scene(235);
        let now = Instant::now();
        state.replace_for(now, Some(shown), &mut empty, false, || owner);
        assert_eq!(empty.3.data()[0], 36);
        assert!(!state.active());
        // A new window over a confirmed desktop is not a delayed cold frame.
        let mut app = scene(146);
        let mut b = crate::backdrop::Backdrop::test_source();
        b.test_new_window_after_desktop(app.0);
        state.replace(now + Duration::from_millis(20), Some(empty), &mut app, Some(&b), true);
        assert_eq!(app.3.data()[0], 146);
        assert!(state.waiting.is_none() && state.continuity.is_none());
    }

    #[test]
    fn reduced_motion_never_fades_even_if_both_capture_paths_fail() {
        let mut state = Reveal::default();
        let now = Instant::now();
        let owner = (17, 8);
        state.remember(now, owner, &scene(45));
        state.start_immediate(now, owner);
        let mut b = crate::backdrop::Backdrop::test_source();
        let mut wall = scene(244);
        state.prime(&mut b, wall.0);
        assert!(state.take_open().is_none());
        state.replace_for(now, None, &mut wall, false, || owner);
        let mut live = scene(22);
        state.replace_for(now, Some(wall), &mut live, true, || owner);
        assert_eq!(state.scene(&live.3).data()[0], 22);
        assert!(!state.active());
    }

    #[test]
    fn geometry_owner_wallpaper_and_real_desktop_changes_release_opening() {
        let owner = (122, 53);
        for change in 0..4 {
            let (mut state, shown) = open_screen(owner, 36);
            let mut next = scene(210);
            if change == 0 { next.0.left -= 1; next.0.right -= 1; }
            if change == 1 { next.2 += 1; }
            if change == 2 { next.3 = Pixmap::new(11, 3).unwrap(); }
            let target = next.3.data()[0];
            state.replace_for(Instant::now(), Some(shown), &mut next, true,
                || if change == 3 { (owner.0, 54) } else { owner });
            assert_eq!(next.3.data()[0], target);
            assert!(state.waiting.is_none() && state.continuity.is_none());
        }
        let (mut state, shown) = open_screen(owner, 36);
        let mut initial = scene(123);
        state.replace_for(Instant::now(), Some(shown), &mut initial, true, || owner);
        assert!(state.continuity.is_some());
        let mut desktop = scene(244);
        state.replace_for(Instant::now(), Some(initial), &mut desktop, false, || owner);
        assert_eq!(desktop.3.data()[0], 244);
        assert!(state.continuity.is_none());
    }
}

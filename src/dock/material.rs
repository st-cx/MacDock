//! Composite just the plate or the narrow reflected strip. No full-size copy.
use super::{Config, DockEdge};
use tiny_skia::{Pixmap, PixmapMut};

pub(super) fn capture(c: &Config) -> bool {
    c.live_glass && c.dock_material != "solid" && c.dock_opacity > 0.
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

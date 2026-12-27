//! Upright previews keep the complete picture and a separate caption.
use super::*;
const FRAME_EDGE: f32 = 6.;
const CAPTION: f32 = 28.;

pub(super) fn framed_size(src: (i32, i32), s: f32) -> (u32, u32) {
    let aspect = src.0.max(1) as f32 / src.1.max(1) as f32;
    let edge = (FRAME_EDGE * s).round();
    let w = ((CARD_W * s).round() - 2. * edge).max(1.);
    let h = (w / aspect).clamp(94. * s, 180. * s).round();
    let width = (h * aspect).round().clamp((112. * s).round().max(1.), w);
    (
        (width + 2. * edge) as u32,
        (h + edge + (CAPTION * s).round()) as u32,
    )
}

fn inside_frame(w: f32, h: f32, s: f32, src: (i32, i32)) -> (f32, f32, f32, f32) {
    let pad = (FRAME_EDGE * s).round();
    let (aw, ah) = (w - 2. * pad, h - pad - (CAPTION * s).round());
    let (sw, sh) = (src.0.max(1) as f32, src.1.max(1) as f32);
    let scale = (aw / sw).min(ah / sh);
    let (iw, ih) = ((sw * scale).round().min(aw), (sh * scale).round().min(ah));
    (
        pad + ((aw - iw) * 0.5).round(),
        pad + ((ah - ih) * 0.5).round(),
        iw,
        ih,
    )
}

/// Keep the preview at the same scale when another card overlaps it.
/// DWM is above our own layer, so clip the *source* as well as the target
/// instead of rescaling the entire window into the uncovered sliver.
pub(super) fn picture_slot(
    p: Pose,
    w: f32,
    h: f32,
    s: f32,
    src: (i32, i32),
    covers: &[RECT],
) -> Option<(RECT, RECT)> {
    if p.scale <= 0. || src.0 <= 0 || src.1 <= 0 {
        return None;
    }
    let (x, y, iw, ih) = inside_frame(w, h, s, src);
    let mut ends = [Point::from_xy(x, y), Point::from_xy(x + iw, y + ih)];
    transform(&p, w, h).map_points(&mut ends);
    let full = RECT {
        left: ends[0].x.round() as i32,
        top: ends[0].y.round() as i32,
        right: ends[1].x.round() as i32,
        bottom: ends[1].y.round() as i32,
    };
    let mut r = full;
    for &b in covers {
        if b.left >= r.right || b.right <= r.left || b.top >= r.bottom || b.bottom <= r.top {
            continue;
        }
        r = [
            RECT { right: b.left, ..r },
            RECT { left: b.right, ..r },
            RECT { bottom: b.top, ..r },
            RECT { top: b.bottom, ..r },
        ]
        .into_iter()
        .max_by_key(|a| {
            i64::from((a.right - a.left).max(0)) * i64::from((a.bottom - a.top).max(0))
        })?;
    }
    if r.right - r.left < 4 || r.bottom - r.top < 4 {
        return None;
    }
    let x = |v| {
        (i64::from(v - full.left) * i64::from(src.0) / i64::from(full.right - full.left)) as i32
    };
    let y =
        |v| (i64::from(v - full.top) * i64::from(src.1) / i64::from(full.bottom - full.top)) as i32;
    let cut = RECT {
        left: x(r.left),
        right: x(r.right),
        top: y(r.top),
        bottom: y(r.bottom),
    };
    (cut.right > cut.left && cut.bottom > cut.top).then_some((r, cut))
}

pub(super) fn make_framed(
    pic: Option<Pixmap>,
    live: Option<(i32, i32)>,
    icon: Option<&Pixmap>,
    title: &str,
    s: f32,
) -> Option<Pixmap> {
    if pic.is_none() && live.is_none() {
        return make_card(None, icon, title, s);
    }
    let src = live.or_else(|| {
        pic.as_ref()
            .map(|pm| (pm.width() as i32, pm.height() as i32))
    })?;
    let (width, height) = framed_size(src, s);
    let (w, h) = (width as f32, height as f32);
    let mut pm = Pixmap::new(width, height)?;
    let path = gfx::rrect(0., 0., w, h, CORNER * s)?;
    let paint = Paint {
        shader: LinearGradient::new(
            Point::from_xy(0., 0.),
            Point::from_xy(0., h),
            vec![
                GradientStop::new(0., Color::from_rgba8(67, 60, 57, 253)),
                GradientStop::new(1., Color::from_rgba8(36, 32, 31, 251)),
            ],
            SpreadMode::Pad,
            Transform::identity(),
        )?,
        anti_alias: true,
        ..Default::default()
    };
    pm.fill_path(
        &path,
        &paint,
        FillRule::Winding,
        Transform::identity(),
        None,
    );
    let (x, y, iw, ih) = inside_frame(w, h, s, src);
    if let Some(p) = pic {
        let q = PixmapPaint {
            quality: FilterQuality::Bilinear,
            ..Default::default()
        };
        let fit = Transform::from_row(iw / p.width() as f32, 0., 0., ih / p.height() as f32, x, y);
        pm.draw_pixmap(0, 0, p.as_ref(), &q, fit, None);
    }
    let border = Stroke {
        width: 1.,
        ..Default::default()
    };
    if let Some(rim) = gfx::rrect(0.5, 0.5, w - 1., h - 1., CORNER * s - 0.5) {
        pm.stroke_path(
            &rim,
            &paint_rgba(255, 255, 255, 62),
            &border,
            Transform::identity(),
            None,
        );
    }
    let font = Font {
        face: gfx::ui_face(),
        px: (12. * s).round() as i32,
        weight: 500,
    };
    let name = fit(title.trim(), font, w - 22. * s);
    if let Some(label) = gfx::text_ex(&name, font, (249, 249, 252)) {
        let tx = ((w - label.width() as f32) / 2.).round() as i32;
        let ty = (h - (CAPTION * s + label.height() as f32) * 0.5).round() as i32;
        pm.draw_pixmap(
            tx,
            ty,
            label.as_ref(),
            &PixmapPaint::default(),
            Transform::identity(),
            None,
        );
    }
    Some(pm)
}

//! Retain the last DIB only while the switcher is open. No persistent second render target.
use super::*;
use windows::Win32::Foundation::RECT;

#[derive(Clone, Copy)]
pub(super) struct Frame {
    first: usize,
    sel: usize,
    x: f32,
    caption: Option<RECT>,
    alpha: u8,
}

impl Frame {
    fn touches(self, i: usize, left: f32, width: f32) -> bool {
        self.sel == i || (self.x - left).abs() < width
    }
}

#[derive(Default)]
pub(super) struct Damage {
    previous: Option<Frame>,
    current: Option<Frame>,
    rect: Option<RECT>,
}

impl Damage {
    pub(super) fn full(&self) -> bool {
        self.previous.is_none()
    }
    pub(super) fn cell(&self, i: usize, x: f32, w: f32) -> bool {
        self.previous.is_none_or(|p| p.touches(i, x, w)) || self.current.is_some_and(|p| p.touches(i, x, w))
    }

    fn restore(&mut self, sf: &mut Surface, glass: &Pixmap, r: RECT) {
        let left = r.left.clamp(0, sf.w as i32);
        let right = r.right.clamp(left, sf.w as i32);
        let top = r.top.clamp(0, sf.h as i32);
        let bottom = r.bottom.clamp(top, sf.h as i32);
        if left == right || top == bottom {
            return;
        }
        let stride = sf.w as usize * 4;
        let bytes = sf.bytes();
        let src = glass.data();
        for y in top..bottom {
            let row = y as usize * stride;
            let span = row + left as usize * 4..row + right as usize * 4;
            bytes[span.clone()].copy_from_slice(&src[span]);
        }
        self.rect = Some(match self.rect {
            None => RECT {
                left,
                top,
                right,
                bottom,
            },
            Some(p) => RECT {
                left: left.min(p.left),
                top: top.min(p.top),
                right: right.max(p.right),
                bottom: bottom.max(p.bottom),
            },
        });
    }
}

impl Switcher {
    pub(super) fn caption(&self, sx: f32) -> Option<(&Pixmap, RECT)> {
        let (_, _, Some(t)) = self.labels.front()? else {
            return None;
        };
        let (px, _, pw, _) = self.panel();
        let s = self.s;
        // Keep a new label under its owner even on a whole-row jump.
        // Let it drift the last fraction of a cell together with the glass.
        let anchor = if self.slide.is_some_and(|g| g.pointer) {
            let to = self.cell_origin(self.sel).0;
            let limit = 0.14 * self.cell;
            to + (sx - to).clamp(-limit, limit)
        } else {
            sx
        };
        let x = name_x(
            anchor + self.cell / 2.,
            t.width() as f32,
            px,
            pw - if self.search { 28. * s } else { 0. },
            s,
        );
        let y = self.cell_origin(self.sel).1 + self.cell + (NAME_H * s - t.height() as f32) / 2.;
        let (left, top) = (x.round() as i32, y.round() as i32);
        Some((
            t,
            RECT {
                left,
                top,
                right: left + t.width() as i32,
                bottom: top + t.height() as i32,
            },
        ))
    }

    // UpdateLayeredWindowIndirect cannot update global alpha for just one
    // region. During a fade reuse the pixels and submit the new alpha.
    pub(super) fn paint_frame(&mut self, sf: &mut Surface, now: Instant) {
        let Some(glass) = self.glass.as_ref() else {
            return;
        };
        let x = self.highlight_x(now);
        let current = Frame {
            first: self.first,
            sel: self.sel,
            x,
            alpha: self.alpha(now),
            caption: self.caption(x).map(|(_, r)| r),
        };
        let previous = self.frame.replace(current).filter(|p| p.first == current.first);
        if let Some(p) = previous {
            if p.sel == current.sel && p.x == current.x {
                if p.alpha != current.alpha {
                    sf.present_alpha(self.hwnd, self.pos.0, self.pos.1, current.alpha);
                }
                return;
            }
        }
        // A non-standard tall font or very narrow panel can overlap another layer.
        let (_, top) = self.cell_origin(self.sel);
        let bottom = (top + self.cell).ceil() as i32;
        let right = (self.search_center().0 - 13. * self.s).floor() as i32;
        let separate = |p: Frame| {
            p.caption
                .is_none_or(|r| r.top >= bottom && (!self.search || r.right <= right))
        };
        let mut damage = Damage::default();
        if let Some(p) = previous.filter(|p| separate(*p) && separate(current)) {
            damage.previous = Some(p);
            damage.current = Some(current);
            for i in self.first..(self.first + self.vis).min(self.apps.len()) {
                let (cx, cy) = self.cell_origin(i);
                if damage.cell(i, cx, self.cell) {
                    damage.restore(
                        sf,
                        glass,
                        RECT {
                            left: cx.floor() as i32,
                            top: cy.floor() as i32,
                            right: (cx + self.cell).ceil() as i32,
                            bottom,
                        },
                    );
                }
            }
            for rect in [p.caption, current.caption].into_iter().flatten() {
                damage.restore(sf, glass, rect);
            }
        } else {
            sf.bytes().copy_from_slice(glass.data());
        }
        self.draw(&mut sf.pixmap(), now, &damage);
        if current.alpha == 255
            && previous.is_some_and(|p| p.alpha == 255)
            && damage.rect.is_some_and(|r| sf.present_dirty(self.hwnd, r))
        {
            return;
        }
        sf.present_alpha(self.hwnd, self.pos.0, self.pos.1, current.alpha);
    }
    pub(super) fn local_pointer(&self) -> Option<(i32, i32)> {
        let mut point = POINT::default();
        unsafe { GetCursorPos(&mut point).ok()? };
        Some((
            point.x.saturating_sub(self.pos.0),
            point.y.saturating_sub(self.pos.1),
        ))
    }

    /// Commit the hit immediately, but keep the glass and icon zoom in motion.
    pub(super) fn point_to(&mut self, pointer: (i32, i32)) -> bool {
        self.point_at(pointer, Instant::now(), crate::flyout::motion())
    }

    pub(super) fn point_at(&mut self, pointer: (i32, i32), now: Instant, motion: bool) -> bool {
        if !self.shown || self.pointer == Some(pointer) {
            return false;
        }
        self.pointer = Some(pointer);
        let (x, y) = (pointer.0 as f32, pointer.1 as f32);
        let Some(i) = self.cell_at(x, y) else {
            return false;
        };
        if self.sel == i {
            return false; // no restart for motion within the same tile
        }
        self.slide = if motion {
            let turning = self.slide.is_some_and(|g| g.progress(now) < 1.);
            let (from, to) = (self.highlight_x(now), self.cell_origin(i).0);
            ((to - from).abs() > 0.01).then(|| Glide::pointer(from, to, self.cell, now, turning))
        } else {
            self.shown_at = None;
            None
        };
        self.sel = i;
        true
    }
}

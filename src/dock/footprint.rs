//! A sleeping layered window can outlive the DIB used to paint it.
//! Keep exact horizontal spans so a desktop return can still exclude its
//! controls. There is no per-frame scan outside the two handoff frames.
use super::Dock;
use std::sync::Arc;
use windows::Win32::{
    Foundation::{HWND, RECT},
    UI::WindowsAndMessaging::{GetWindowRect, IsWindowVisible},
};

impl Dock {
    pub(super) fn retire_surface(&mut self) {
        if self.surface.is_some() {
            self.retired_mask = if self.bd_slide.is_some()
                || (self.cfg.quick_actions
                    && !self.cfg.motion_reduced()
                    && !self.hidden
                    && self.hide < 1.)
            {
                Mask::read(self)
            } else {
                None
            };
            self.surface = None;
        }
    }
}

/// Only geometry survives this scan. No icon bytes, screen DC, device or
/// full-size image are retained by a hidden desktop.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Mask {
    pub(crate) hwnd: HWND,
    pub(crate) bounds: RECT,
    pub(crate) holes: Arc<[RECT]>,
    pub(crate) shadows: Arc<[Shadow]>,
}

/// Unchanged, low-opacity black shadows can be removed from a composited
/// background without storing an image of the Dock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Shadow {
    pub(crate) rect: RECT,
    pub(crate) alpha: u8,
}

impl Mask {
    pub(crate) fn read(dock: &mut Dock) -> Option<Self> {
        let hwnd = dock.hwnd;
        if !unsafe { IsWindowVisible(hwnd) }.as_bool() {
            return None;
        }
        let mut bounds = RECT::default();
        unsafe {
            GetWindowRect(hwnd, &mut bounds).ok()?;
        }
        let Some(surface) = dock.surface.as_mut() else {
            return dock
                .retired_mask
                .as_ref()
                .filter(|m| m.hwnd == hwnd && m.bounds == bounds)
                .cloned();
        };
        if (surface.w as i32, surface.h as i32)
            != (bounds.right - bounds.left, bounds.bottom - bounds.top)
        {
            return None;
        }
        Self::scan(hwnd, bounds, surface.bytes())
    }

    pub(crate) fn scan(hwnd: HWND, bounds: RECT, data: &[u8]) -> Option<Self> {
        // Bound both total work and region complexity, including snow.
        const MAX_RUNS: usize = 4096;
        let w = usize::try_from(bounds.right.checked_sub(bounds.left)?).ok()?;
        let h = usize::try_from(bounds.bottom.checked_sub(bounds.top)?).ok()?;
        let pixels = w.checked_mul(h)?;
        if pixels == 0 || pixels > 2_000_000 || data.len() != pixels * 4 {
            return None;
        }
        let mut holes = Vec::with_capacity(h.min(512));
        let mut shadows = Vec::new();
        let mut track_shadows = true;
        for (i, row) in data.chunks_exact(w * 4).enumerate() {
            let y = bounds.top + i as i32;
            let span = |left: usize, right: usize| RECT {
                left: bounds.left + left as i32,
                right: bounds.left + right as i32,
                top: y,
                bottom: y + 1,
            };
            let (mut ink, mut shade, mut alpha) = (None, 0, 0);
            // The extra transparent pixel closes the last run on a row.
            for (x, &[b, g, r, a]) in row
                .as_chunks::<4>()
                .0
                .iter()
                .chain(std::iter::once(&[0; 4]))
                .enumerate()
            {
                if a != 0 {
                    ink.get_or_insert(x);
                } else if let Some(left) = ink.take() {
                    if holes.len() >= MAX_RUNS {
                        return None;
                    }
                    holes.push(span(left, x));
                }
                if track_shadows {
                    let next = if a <= 48 && b | g | r == 0 { a } else { 0 };
                    if next != alpha {
                        if alpha > 0 {
                            if shadows.len() == MAX_RUNS {
                                // The footprint is still safe even without shadow recovery.
                                shadows = Vec::new();
                                track_shadows = false;
                                continue;
                            }
                            shadows.push(Shadow {
                                rect: span(shade, x),
                                alpha,
                            });
                        }
                        shade = x;
                        alpha = next;
                    }
                }
            }
        }
        Some(Self {
            hwnd,
            bounds,
            holes: holes.into(),
            shadows: shadows.into(),
        })
    }
}

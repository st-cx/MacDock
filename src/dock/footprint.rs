//! A sleeping layered window can outlive the DIB used to paint it.
//! Keep only coarse rectangles so a desktop return can still exclude its
//! controls. There is no per-frame scan outside the two handoff frames.
use super::Dock;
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
    pub(crate) holes: Vec<RECT>,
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

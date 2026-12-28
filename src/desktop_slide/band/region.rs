//! Physical-pixel regions for the two halves of the return hand-off.
//! All HRGNs use coordinates relative to the still until clip_live().
use super::*;
use std::mem::{size_of, size_of_val};

pub(super) struct Region(pub(super) HRGN);

impl Drop for Region {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(self.0);
        }
    }
}

impl Region {
    pub(super) fn rect(r: RECT) -> Option<Self> {
        let h = unsafe { CreateRectRgn(r.left, r.top, r.right, r.bottom) };
        (!h.is_invalid()).then(|| Self(h))
    }

    pub(super) fn full(r: RECT) -> Option<Self> {
        Self::rect(RECT {
            right: width(r),
            bottom: height(r),
            ..Default::default()
        })
    }

    // Each scan emits sorted nonintersecting one-row spans. Build a
    // single RGNDATA in DWORD-aligned storage instead of combining an
    // ever larger HRGN once per span. Do not batch different masks.
    pub(super) fn runs(r: RECT, spans: impl Iterator<Item = RECT>) -> Option<Self> {
        const HEADER: usize = size_of::<RGNDATAHEADER>() / 4;
        const _: () = assert!(
            HEADER == 8
                && size_of::<RECT>() == 16
                && std::mem::align_of::<RGNDATA>() == std::mem::align_of::<i32>()
        );
        let mut data = vec![0i32; HEADER];
        let mut bounds = RECT {
            left: width(r),
            top: height(r),
            ..Default::default()
        };
        for s in spans.filter(|s| overlap(r, *s)) {
            let (l, t, u, b) = (
                s.left.max(r.left) - r.left,
                s.top.max(r.top) - r.top,
                s.right.min(r.right) - r.left,
                s.bottom.min(r.bottom) - r.top,
            );
            debug_assert!(l < u && t < b);
            let n = data.len();
            debug_assert!(
                n == HEADER
                    || data[n - 1] <= t
                    || (data[n - 3] == t && data[n - 2] <= l && data[n - 1] == b)
            );
            // Adjacent shadows can have different opacity but share a clip.
            if n > HEADER && data[n - 3] == t && data[n - 2] == l && data[n - 1] == b {
                data[n - 2] = u;
            } else {
                data.extend_from_slice(&[l, t, u, b]);
            }
            bounds.left = bounds.left.min(l);
            bounds.top = bounds.top.min(t);
            bounds.right = bounds.right.max(u);
            bounds.bottom = bounds.bottom.max(b);
        }
        if data.len() == HEADER {
            return Self::rect(RECT::default());
        }
        let bytes = i32::try_from(size_of_val(&data[HEADER..])).ok()?;
        data[..HEADER].copy_from_slice(&[
            size_of::<RGNDATAHEADER>() as i32,
            RDH_RECTANGLES as i32,
            bytes / 16,
            bytes,
            bounds.left,
            bounds.top,
            bounds.right,
            bounds.bottom,
        ]);
        // SAFETY: RGNDATAHEADER and the RECT array use the same DWORD alignment.
        // ExtCreateRegion consumes a bounded copy before the Vec is dropped.
        let h = unsafe {
            ExtCreateRegion(
                None,
                size_of_val(data.as_slice()) as u32,
                data.as_ptr().cast(),
            )
        };
        (!h.is_invalid()).then(|| Self(h))
    }

    pub(super) fn ink(target: RECT, old: &Mask, now: &Mask) -> Option<Self> {
        if old.hwnd != now.hwnd || old.bounds != now.bounds || !overlap(now.bounds, target) {
            return None;
        }
        let mut ink = Self::runs(target, old.holes.iter().copied())?;
        if old.holes != now.holes {
            ink.combine(&Self::runs(target, now.holes.iter().copied())?, RGN_OR)?;
        }
        Some(ink)
    }

    pub(super) fn combine(&mut self, other: &Self, mode: RGN_COMBINE_MODE) -> Option<()> {
        (unsafe { CombineRgn(self.0, self.0, other.0, mode) } != RGN_ERROR).then_some(())
    }

    pub(super) fn complement(&self, r: RECT) -> Option<Self> {
        let mut full = Self::full(r)?;
        full.combine(self, RGN_DIFF)?;
        Some(full)
    }

    pub(super) fn empty(&self) -> Option<bool> {
        match unsafe { GetRgnBox(self.0, &mut RECT::default()) } {
            RGN_ERROR => None,
            NULLREGION => Some(true),
            _ => Some(false),
        }
    }

    pub(super) fn select(&self, dc: HDC) -> bool {
        !matches!(unsafe { SelectClipRgn(dc, self.0) }, RGN_ERROR | NULLREGION)
    }

    pub(super) fn shift(&mut self, dx: i32, dy: i32) -> Option<()> {
        (unsafe { OffsetRgn(self.0, dx, dy) } != RGN_ERROR).then_some(())
    }

    pub(super) fn install(self, hwnd: HWND) -> bool {
        if unsafe { SetWindowRgn(hwnd, self.0, false) } == 0 {
            return false;
        }
        std::mem::forget(self); // The window now owns the HRGN.
        true
    }
}

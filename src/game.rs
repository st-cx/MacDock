//! Full-screen owners are keyed by physical monitor bounds, including displays
//! without a Dock. Only the UI thread owns HWNDs. Capture workers see rectangles.
use crate::shell;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    RwLock,
};
use windows::Win32::Foundation::{HWND, RECT};

#[derive(Default)]
pub(crate) struct Screens {
    owners: Vec<(RECT, HWND, u32)>,
}

impl Screens {
    pub fn update(&mut self, front: Option<(HWND, RECT)>, local: Option<RECT>) {
        self.reconcile(front, local, shell::window_pid, crate::fullscreen_rect);
    }

    fn reconcile(
        &mut self,
        front: Option<(HWND, RECT)>,
        local: Option<RECT>,
        pid: impl Fn(HWND) -> u32,
        rect: impl Fn(HWND) -> Option<RECT>,
    ) {
        self.owners.retain(|&(r, h, p)| {
            if front.is_some_and(|(w, b)| b == r || w == h) {
                return false;
            }
            crate::screen_owner(None, Some(h), local == Some(r), |w| {
                p != 0 && p == pid(w) && rect(w) == Some(r)
            })
            .is_some()
        });
        if let Some((h, r)) = front {
            let p = pid(h);
            if p != 0 {
                self.owners.push((r, h, p));
            }
        }
    }

    pub fn owner(&self, r: RECT) -> Option<HWND> {
        self.owners.iter().find(|o| o.0 == r).map(|o| o.1)
    }

    pub fn publish(&self, enabled: bool) -> bool {
        let mut dst = BLOCKED.write().unwrap_or_else(|e| e.into_inner());
        if !enabled && dst.is_empty() {
            return false;
        }
        if enabled && self.owners.iter().map(|e| e.0).eq(dst.iter().copied()) {
            return false;
        }
        dst.clear();
        if enabled {
            dst.extend(self.owners.iter().map(|e| e.0));
        }
        ACTIVE.store(!dst.is_empty(), Ordering::Release);
        true
    }

    pub fn count(&self) -> usize {
        self.owners.len()
    }
    pub fn bounds(&self) -> impl Iterator<Item = RECT> + '_ {
        self.owners.iter().map(|e| e.0)
    }
}

static BLOCKED: RwLock<Vec<RECT>> = RwLock::new(Vec::new());
static ACTIVE: AtomicBool = AtomicBool::new(false);
pub fn active() -> bool {
    ACTIVE.load(Ordering::Acquire)
}

fn intersects(a: RECT, b: RECT) -> bool {
    a.left.max(b.left) < a.right.min(b.right) && a.top.max(b.top) < a.bottom.min(b.bottom)
}

pub fn protected(r: RECT) -> bool {
    active()
        && BLOCKED
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .any(|&s| intersects(s, r))
}

pub fn on_game_display(h: HWND) -> bool {
    active() && crate::window_monitor(h).is_some_and(protected)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn two_displays_are_independent_and_reused_handles_expire() {
        let a = RECT {
            left: -1920,
            top: 0,
            right: 0,
            bottom: 1080,
        };
        let b = RECT {
            left: 0,
            top: 0,
            right: 3840,
            bottom: 2160,
        };
        let x = HWND(10usize as *mut _);
        let y = HWND(20usize as *mut _);
        let mut s = Screens::default();
        let id = |h: HWND| h.0 as u32;
        let full = |h| Some(if h == x { a } else { b });
        s.reconcile(Some((x, a)), Some(a), id, full);
        s.reconcile(Some((y, b)), Some(b), id, full);
        assert_eq!(s.count(), 2);
        s.reconcile(None, Some(b), id, full);
        assert_eq!(s.owner(a), Some(x));
        assert_eq!(s.owner(b), None);
        s.reconcile(None, None, |_| 99, full);
        assert_eq!(s.count(), 0);
        s.reconcile(Some((x, a)), Some(a), id, full);
        s.reconcile(None, None, id, |_| None);
        assert_eq!(s.count(), 0);
        assert!(!intersects(a, b));
        assert!(intersects(a, RECT { left: -1, ..b }));
    }
}

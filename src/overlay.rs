//! Keep a motion surface between the Dock and application windows from
//! its first visible frame. Never raise or demote an external window.
use std::cell::RefCell;
use windows::Win32::{Foundation::{HWND, RECT}, UI::WindowsAndMessaging::*};

/// A freshly exposed STATIC control can repaint a desktop-sized image
/// with its theme brush. Use a bare class for compositor surfaces instead.
pub(crate) fn surface_class() -> Option<windows::core::PCWSTR> {
    use windows::Win32::{Foundation::{LPARAM,LRESULT,WPARAM}, System::LibraryLoader::GetModuleHandleW};
    static READY: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    unsafe extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        if m == WM_ERASEBKGND { return LRESULT(1); }
        DefWindowProcW(h, m, w, l)
    }
    let class = windows::core::w!("MacDockMotionSurface");
    let instance = unsafe {GetModuleHandleW(None)}.ok()?;
    READY.get_or_init(|| unsafe {
        RegisterClassW(&WNDCLASSW {
            hInstance: instance.into(),
            lpszClassName: class,
            lpfnWndProc: Some(proc),
            ..Default::default()
        }) != 0
    }).then_some(class)
}

thread_local! {
    static DOCKS:RefCell<Vec<HWND>>=const{RefCell::new(Vec::new())};
}

pub(crate) fn set_docks(windows: impl Iterator<Item = HWND>) {
    DOCKS.with(|cell| {
        let mut docks = cell.borrow_mut();
        docks.clear();
        docks.extend(windows.filter(|h| !h.is_invalid()));
    });
}

/// Detailed clipping is safe only when the visible Dock still matches
/// the surface whose alpha was inspected and no second Dock overlaps.
pub(crate) fn only_dock(area: RECT, matched: HWND, bounds: RECT) -> bool {
    DOCKS.with(|cell| {
        let Ok(docks) = cell.try_borrow() else { return false };
        let mut found = false;
        for &dock in docks.iter() {
            if !unsafe { IsWindowVisible(dock) }.as_bool() { continue; }
            let mut r = RECT::default();
            if unsafe { GetWindowRect(dock, &mut r) }.is_err() { return false; }
            if r.left < area.right && r.top < area.bottom && r.right > area.left && r.bottom > area.top {
                if found || matched != dock || r != bounds { return false; }
                found = true;
            }
        }
        found
    })
}

// Do not drag a second copy of the Dock along with a captured client.
// The live DWM image continues to supply the narrow edge under the Dock.
pub(crate) fn above_docks(mut rect: RECT) -> RECT {
    DOCKS.with(|cell| {
        let Ok(docks) = cell.try_borrow() else { return RECT::default() };
        for &dock in docks.iter() {
            if !unsafe { IsWindowVisible(dock) }.as_bool() {
                continue;
            }
            let mut b = RECT::default();
            // Without a trustworthy rectangle keep the live compositor image.
            if unsafe { GetWindowRect(dock, &mut b) }.is_err() {
                return RECT::default();
            }
            rect = without_dock(rect, b);
        }
        rect
    })
}

fn without_dock(r: RECT, dock: RECT) -> RECT {
    if dock.left >= r.right || dock.right <= r.left || dock.top >= r.bottom || dock.bottom <= r.top {
        return r;
    }
    // One maximal layer instead of allocating a separate bitmap for each
    // uncovered strip. All coordinates are physical and may be negative.
    [
        RECT { right: dock.left, ..r },
        RECT { left: dock.right, ..r },
        RECT { bottom: dock.top, ..r },
        RECT { top: dock.bottom, ..r },
    ].into_iter()
        .filter(|p| p.left < p.right && p.top < p.bottom)
        .max_by_key(|p| u64::from(p.right.abs_diff(p.left)) * u64::from(p.bottom.abs_diff(p.top)))
        .unwrap_or_default()
}

fn anchor(overlay: HWND) -> Option<HWND> {
    DOCKS.with(|cell| {
        let docks = cell.try_borrow().ok()?;
        let valid = |h: HWND| unsafe {
            h != overlay
                && crate::shell::window_pid(h) == std::process::id()
                && IsWindowVisible(h).as_bool()
                && GetWindowLongPtrW(h, GWL_EXSTYLE) & WS_EX_TOPMOST.0 as isize != 0
        };
        let mut visible = docks.iter().copied().filter(|h| valid(*h));
        let first = visible.next()?;
        if visible.next().is_none() {
            return Some(first);
        }
        // The lower of two topmost Docks must also remain above the motion.
        // Walk only the topmost band, bounded in case unrelated windows move.
        let mut h = first;
        let mut lowest = first;
        for _ in 0..96 {
            let Ok(next) = (unsafe { GetWindow(h, GW_HWNDNEXT) }) else {
                break;
            };
            if next == h || next.is_invalid() {
                break;
            }
            if unsafe { GetWindowLongPtrW(next, GWL_EXSTYLE) } & WS_EX_TOPMOST.0 as isize == 0 {
                break;
            }
            if docks.contains(&next) && valid(next) {
                lowest = next;
            }
            h = next;
        }
        Some(lowest)
    })
}

pub(crate) fn show_below_dock(overlay: HWND) {
    if overlay.is_invalid() {
        return;
    }
    let flags = SWP_NOSIZE | SWP_NOMOVE | SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_SHOWWINDOW;
    unsafe {
        if let Some(after) = anchor(overlay) {
            if SetWindowPos(overlay, after, 0, 0, 0, 0, flags).is_ok() {
                return;
            }
        }
        // No registered Dock on a private desktop, or it was just destroyed.
        let _ = ShowWindow(overlay, SW_SHOWNOACTIVATE);
    }
}

/// Only an overlapping topmost app can rise above a topmost Dock.
/// Repair that ordering on activation, without raising hidden Docks,
/// modifying the app's own topmost flag, or reordering on every frame.
pub(crate) fn keep_above_app(dock: HWND, app: HWND, screen: windows::Win32::Foundation::RECT) {
    unsafe {
        if dock == app
            || app.is_invalid()
            || dock.is_invalid()
            || GetWindowLongPtrW(app, GWL_EXSTYLE) & WS_EX_TOPMOST.0 as isize == 0
            || !IsWindowVisible(dock).as_bool()
            || !IsWindowVisible(app).as_bool()
            || IsIconic(app).as_bool()
            || crate::shell::window_pid(app) == std::process::id()
            || crate::shell::window_pid(dock) != std::process::id()
        {
            return;
        }
        let mut r = windows::Win32::Foundation::RECT::default();
        if GetWindowRect(app, &mut r).is_err()
            || screen.left >= r.right
            || screen.right <= r.left
            || screen.top >= r.bottom
            || screen.bottom <= r.top
            || app != GetForegroundWindow()
        {
            return;
        }
        let _ = SetWindowPos(
            dock,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_NOOWNERZORDER,
        );
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use windows::core::w;

    #[test]
    fn copies_exclude_every_visible_dock_in_physical_coordinates() {
        for origin in [-3840, 0, 2560] {
            let screen = RECT { left: origin, top: -80, right: origin + 2560, bottom: 1360 };
            let edge = RECT { left: origin + 386, top: 1201, right: origin + 2174, bottom: 1360 };
            let side = RECT { left: origin, right: origin + 129, ..screen };
            let other = RECT { left: screen.right, right: screen.right + 1280, ..edge };
            let clean = without_dock(screen, edge);
            assert_eq!(clean, RECT { bottom: edge.top, ..screen });
            assert_eq!(without_dock(clean, side), RECT { left: side.right, ..clean });
            assert_eq!(without_dock(screen, other), screen);
            assert_eq!(without_dock(clean, edge), clean);
            assert_eq!(without_dock(edge, screen), RECT::default());
        }
    }

    pub(crate) fn layer() -> HWND {
        unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
                w!("STATIC"),
                w!("isolated motion fixture"),
                WS_POPUP,
                20,
                20,
                200,
                140,
                None,
                None,
                None,
                None,
            )
            .unwrap()
        }
    }

    pub(crate) fn above(h: HWND, overlay: HWND) -> bool {
        let mut item = overlay;
        for _ in 0..128 {
            if let Ok(prev) = unsafe { GetWindow(item, GW_HWNDPREV) } {
                if prev == h {
                    return true;
                }
                item = prev;
            } else {
                break;
            }
        }
        false
    }

    #[test]
    #[ignore = "non-input desktop, synthetic topmost windows"]
    fn first_show_never_covers_either_dock() {
        let _desk = crate::desktop_tests::Desktop::isolated();
        unsafe {
            let (a, b, first, second) = (layer(), layer(), layer(), layer());
            let _ = ShowWindow(a, SW_SHOWNOACTIVATE);
            let _ = ShowWindow(b, SW_SHOWNOACTIVATE);
            set_docks([b, a].into_iter());
            let fg = GetForegroundWindow();
            for i in 0..120 {
                let h = if i % 2 == 0 { first } else { second };
                let front = if i % 3 == 0 { a } else { b };
                SetWindowPos(
                    front,
                    HWND_TOPMOST,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                )
                .unwrap();
                show_below_dock(h);
                assert!(IsWindowVisible(h).as_bool() && above(a, h) && above(b, h));
                assert_ne!(GetWindowLongPtrW(h, GWL_EXSTYLE) & WS_EX_TOPMOST.0 as isize, 0);
                assert_eq!(fg, GetForegroundWindow());
                let _ = ShowWindow(h, SW_HIDE);
            }
            DestroyWindow(a).unwrap();
            show_below_dock(first);
            assert!(above(b, first));
            set_docks(std::iter::empty());
            for h in [b, first, second] {
                DestroyWindow(h).unwrap();
            }
        }
    }
}

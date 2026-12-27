//! A foreground handle can change before the desktop has the corresponding
//! pixels. Validate the owner and the sampled area on both sides of a copy.
//! No colour heuristics: a solid page can be perfectly valid content.
use super::*;
use windows::Win32::Foundation::POINT;

pub(super) const CAPTURE_LIMIT: Duration = Duration::from_millis(450);
// Background PrintWindow allocates the entire outer rectangle even for a
// small fallback. During a burst let only the final selection request it.
// The explicit Dock press and its full-resolution capture never wait here.
const QUIET: Duration = Duration::from_millis(680);
const SETTLE: Duration = Duration::from_millis(190);

#[derive(Default)]
pub(super) struct PreviewPace(Option<Instant>);

impl PreviewPace {
    pub(super) fn switched(&mut self, now: Instant) {
        self.0 = Some(now + QUIET);
    }

    pub(super) fn deadline(&self, now: Instant) -> Instant {
        self.0.map_or(now + SETTLE, |after| after.max(now + SETTLE))
    }
}

#[test]
fn fallback_waits_out_a_switch_burst_but_not_normal_window_movement() {
    let mut pace = PreviewPace::default();
    let start = Instant::now();
    assert_eq!(pace.deadline(start), start + SETTLE);
    let mut at = start;
    for gap in [99, 325, 360, 520, 191, 470, 566, 303, 611] {
        pace.switched(at);
        let deadline = pace.deadline(at + Duration::from_millis(50));
        at += Duration::from_millis(gap);
        assert!(at < deadline);
    }
    pace.switched(at);
    assert_eq!(pace.deadline(at), at + QUIET);
    assert_eq!(pace.deadline(at + QUIET), at + QUIET + SETTLE);
}

const REAR_LIMIT: Duration = Duration::from_secs(6);

pub(super) fn proportional(img: &Pixmap, rect: R) -> bool {
    // Scaled previews round their dimensions independently, by up to one
    // pixel per axis. Avoid treating a different aspect ratio as this client.
    rect.w > 0.
        && rect.h > 0.
        && (img.width() as f64 * rect.h - img.height() as f64 * rect.w).abs() <= rect.w + rect.h
}

fn same_client(h: HWND, pid: u32, rect: RECT) -> bool {
    pid != 0
        && shell::window_pid(h) == pid
        && !crate::game::protected(rect)
        && switch::visible_client(h)
        && window_rect(h) == Some(rect)
}

pub(super) fn foreground(h: HWND, pid: u32, rect: RECT) -> bool {
    (unsafe { GetForegroundWindow() } == h) && same_client(h, pid, rect)
}

pub(super) fn restorable(s: &Snap, h: HWND) -> bool {
    s.pid != 0
        && shell::window_pid(h) == s.pid
        && !is_contour(&s.img)
        && proportional(&s.img, s.rect)
        && (s.minimized || s.at.elapsed() <= REAR_LIMIT)
}

// Non-input desktops have no foreground. The integration test supplies
// its own synthetic HWND for the cache lookup only, never for screen reads.
#[cfg(test)]
thread_local! {
    pub(super) static CACHE_FOREGROUND: std::cell::Cell<Option<HWND>> = const { std::cell::Cell::new(None) };
}

pub(super) fn reusable(s: &Snap, h: HWND, front: bool) -> bool {
    let limit = if front { CAPTURE_LIMIT } else { REAR_LIMIT };
    if s.cold || s.at.elapsed() > limit || is_contour(&s.img) || !proportional(&s.img, s.rect) {
        return false;
    }
    let Some(bounds) = window_rect(h) else {
        return false;
    };
    click::matches(s.rect, bounds)
        && if front {
            #[cfg(test)]
            if let Some(fixture) = CACHE_FOREGROUND.get() {
                return fixture == h && s.pid == std::process::id() && same_client(h, s.pid, bounds);
            }
            foreground(h, s.pid, bounds)
        } else {
            same_client(h, s.pid, bounds)
        }
}

fn exposed(h: HWND, r: RECT, mut root: impl FnMut(POINT) -> HWND) -> bool {
    // An always-on-top, nonactivating window can cover the client while it
    // keeps foreground. Sample only hit-test identities, never extra pixels.
    let (w, height) = (r.right - r.left, r.bottom - r.top);
    [(2, 2), (1, 1), (3, 1), (1, 3), (3, 3)]
        .into_iter()
        .all(|(x, y)| {
            root(POINT {
                x: r.left + w * x / 4,
                y: r.top + height * y / 4,
            }) == h
        })
}

fn guarded_copy<T>(mut eligible: impl FnMut() -> bool, copy: impl FnOnce() -> Option<T>) -> Option<T> {
    if !eligible() {
        return None;
    }
    let result = copy()?;
    eligible().then_some(result)
}

/// Worker only. No screen access if the target or its desktop changed.
pub(super) fn screen(h: HWND, pid: u32, rect: RECT, limit: i32) -> Option<Pixmap> {
    guarded_copy(
        || {
            foreground(h, pid, rect)
                && exposed(h, rect, |pt| unsafe { GetAncestor(WindowFromPoint(pt), GA_ROOT) })
        },
        || grab(rect, limit),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::COLORREF;

    #[test]
    fn foreground_copy_rejects_changed_owners_and_preserves_green_pages() {
        let h = hwnd_of(12);
        let other = hwnd_of(25);
        let r = RECT {
            left: -1200,
            top: -300,
            right: -200,
            bottom: 500,
        };
        assert!(exposed(h, r, |_| h));
        assert!(!exposed(h, r, |p| if p.x < -900 && p.y < 0 { other } else { h }));
        let mut states = [true, false].into_iter();
        assert!(guarded_copy(|| states.next().unwrap(), || Some(1)).is_none());
        assert!(guarded_copy::<u8>(|| false, || panic!("must not read stale rectangle")).is_none());
        let green = [7u8, 245, 32, 255];
        assert_eq!(guarded_copy(|| true, || Some(green)), Some(green));
        let area = R {
            x: -1200.,
            y: -300.,
            w: 1000.,
            h: 800.,
        };
        assert!(proportional(&Pixmap::new(128, 102).unwrap(), area));
        assert!(!proportional(&Pixmap::new(128, 72).unwrap(), area));
    }

    #[test]
    #[ignore = "private desktop, synthetic window and cache only"]
    fn cache_rejects_stale_moved_wrong_identity_and_invisible_clients() {
        let _desktop = crate::desktop_tests::Desktop::isolated();
        unsafe {
            let h = CreateWindowExW(
                WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_LAYERED,
                w!("STATIC"),
                w!("Cache fixture"),
                WS_POPUP,
                40,
                40,
                240,
                160,
                None,
                None,
                None,
                None,
            )
            .unwrap();
            SetLayeredWindowAttributes(h, COLORREF(0), 255, LWA_ALPHA).unwrap();
            let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
            let r = window_rect(h).unwrap();
            let mut s = Snap {
                minimized: false,
                pid: shell::window_pid(h),
                img: Arc::new(Pixmap::new(240, 160).unwrap()),
                cold: false,
                at: Instant::now(),
                rect: R {
                    x: r.left as f64,
                    y: r.top as f64,
                    w: (r.right - r.left) as f64,
                    h: (r.bottom - r.top) as f64,
                },
            };
            assert!(reusable(&s, h, false));
            s.pid ^= 1;
            assert!(!reusable(&s, h, false));
            s.pid ^= 1;
            s.at -= REAR_LIMIT;
            assert!(!reusable(&s, h, false));
            assert!(!restorable(&s, h));
            s.minimized = true;
            assert!(restorable(&s, h));
            s.minimized = false;
            s.at = Instant::now();
            s.cold = true;
            assert!(!reusable(&s, h, false));
            s.cold = false;
            s.rect.x += 12.;
            assert!(!reusable(&s, h, false));
            s.rect.x -= 12.;
            SetLayeredWindowAttributes(h, COLORREF(0), 0, LWA_ALPHA).unwrap();
            assert!(!reusable(&s, h, false));
            SetLayeredWindowAttributes(h, COLORREF(0), 255, LWA_ALPHA).unwrap();
            assert!(reusable(&s, h, false));
            let _ = ShowWindow(h, SW_SHOWMINNOACTIVE);
            assert!(!reusable(&s, h, false));
            DestroyWindow(h).unwrap();
        }
    }
}

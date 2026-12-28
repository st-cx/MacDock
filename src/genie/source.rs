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

pub(super) const REAR_LIMIT: Duration = Duration::from_secs(6);

// A freshly restored window keeps its exact image for a quick reversal.
// A new foreground capture can retire it once even a timed-out click
// couldn't use it. Without a click, keep the longer rear-window lifetime.
impl Snap {
    fn expired_large_preview(&self, now: Instant, limit: Duration) -> bool {
        !self.minimized
            && !self.cold
            && self.img.data().len() > SNAP_BYTES_ON_SCREEN
            && now.saturating_duration_since(self.at) > limit
    }
}

impl Genie {
    pub(super) fn retire_before_capture(
        &mut self,
        h: HWND,
        pid: u32,
        now: Instant,
        limit: Duration,
    ) -> Option<Snap> {
        self.retire_before_pixels(now, Some((h.0 as isize, pid, limit)))
    }

    // A burst postpones idle maintenance. Even the last rear fallback may
    // have expired by the time a different window needs a full-size image.
    // Move one large allocation to the existing worker for destruction
    // before that allocation. Never evict a native or pending minimize.
    pub(super) fn retire_before_pixels(
        &mut self,
        now: Instant,
        capture: Option<(isize, u32, Duration)>,
    ) -> Option<Snap> {
        let eligible = |key, s: &Snap, limit| {
            if !s.expired_large_preview(now, limit) { return false; }
            let owner = hwnd_of(key);
            unsafe { IsWindowVisible(owner).as_bool() && !IsIconic(owner).as_bool() }
        };
        // Preserve target priority even before prune() has run. The map can
        // briefly contain a second large image while a group is restored.
        if let Some((key, pid, age)) = capture {
            if self.snaps.get(&key).is_some_and(|s| s.pid == pid && eligible(key, s, age)) {
                return self.snaps.remove(&key);
            }
        }
        let key = self.snaps.iter().find_map(|(&key, s)| {
            (capture.is_none_or(|(target, _, _)| key != target)
                && eligible(key, s, REAR_LIMIT)).then_some(key)
        })?;
        self.snaps.remove(&key)
    }

    pub(super) fn sweep_previews(&mut self, front: HWND, now: Instant, idle: bool, pressure: bool) {
        let ttl = if pressure {
            Duration::from_secs(2)
        } else if idle {
            Duration::from_secs(3)
        } else {
            REAR_LIMIT
        };
        self.snaps.retain(|&key, s| {
            let win = hwnd_of(key);
            s.pid != 0
                && shell::window_pid(win) == s.pid
                && (now.saturating_duration_since(s.at) < ttl
                    || (!idle && win == front && !s.expired_large_preview(now, REAR_LIMIT))
                    || unsafe { IsIconic(win).as_bool() })
        });
    }
}

pub(super) fn proportional(img: tiny_skia::PixmapRef<'_>, rect: R) -> bool {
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
        && proportional(s.img.view(), s.rect)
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
    if s.cold || s.at.elapsed() > limit || is_contour(&s.img) || !proportional(s.img.view(), s.rect) {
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
pub(super) fn screen<T>(
    h: HWND, pid: u32, rect: RECT, limit: i32, finish: impl FnOnce(Surface) -> Option<T>,
) -> Option<T> {
    guarded_copy(
        || {
            foreground(h, pid, rect)
                && exposed(h, rect, |pt| unsafe { GetAncestor(WindowFromPoint(pt), GA_ROOT) })
        },
        || finish(grab_surface(rect, limit)?),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::COLORREF;

    #[test]
    fn large_preview_expires_only_after_its_last_fallback() {
        let at = Instant::now();
        let mut s = Snap {
            pid: 1,
            minimized: false,
            cold: false,
            at,
            rect: R {
                x: 0.,
                y: 0.,
                w: 2560.,
                h: 1440.,
            },
            img: Arc::new(Frame::from(Pixmap::new(2560, 1440).unwrap())),
        };
        for ms in [0, 85, 115, 175, 449, 450] {
            assert!(!s.expired_large_preview(at + Duration::from_millis(ms), CAPTURE_LIMIT));
        }
        let expired = at + CAPTURE_LIMIT + Duration::from_millis(1);
        assert!(s.expired_large_preview(expired, CAPTURE_LIMIT));
        assert!(!s.expired_large_preview(expired, REAR_LIMIT));
        assert!(!s.expired_large_preview(at + REAR_LIMIT, REAR_LIMIT));
        let later = at + REAR_LIMIT + Duration::from_secs(1);
        assert!(s.expired_large_preview(later, REAR_LIMIT));
        s.minimized = true;
        assert!(!s.expired_large_preview(later, CAPTURE_LIMIT));
        s.minimized = false;
        s.img = Arc::new(Frame::from(Pixmap::new(1536, 1024).unwrap()));
        assert_eq!(s.img.data().len(), SNAP_BYTES_ON_SCREEN);
        assert!(!s.expired_large_preview(later, CAPTURE_LIMIT));
    }

    #[test]
    #[ignore = "private desktop, synthetic QHD pixels only, no screen reads or input"]
    fn qhd_replacement_drops_stale_pixels_before_new_capture() {
        qhd_replacement(true);
    }

    #[test]
    #[ignore = "isolated desktop, synthetic previous and incoming QHD images"]
    fn unrelated_expired_frame_is_retired_before_capture_or_decode() {
        let _desktop = crate::desktop_tests::Desktop::isolated();
        let mut g = Genie::new();
        let create = || unsafe {
            let h = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                w!("STATIC"),
                w!("Synthetic window"),
                WS_POPUP,
                0, 0, 320, 180,
                None, None, None, None,
            )
            .unwrap();
            let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
            h
        };
        let previous = create();
        let incoming = create();
        let key = previous.0 as isize;
        let pid = std::process::id();
        let rect = R { x: 0., y: 0., w: 2560., h: 1440. };
        for decode in [false, true] {
            let mut image = Pixmap::new(2560, 1440).unwrap();
            image.fill(tiny_skia::Color::WHITE);
            let bytes = image.data().len();
            g.store(key, image, rect);
            let weak = Arc::downgrade(&g.snaps[&key].img);
            let deadline = g.snaps[&key].at + REAR_LIMIT;
            let stale = deadline + Duration::from_millis(1);
            let retire = |g: &mut Genie, now| {
                if decode {
                    g.retire_before_pixels(now, None)
                } else {
                    g.retire_before_capture(incoming, pid, now, CAPTURE_LIMIT)
                }
            };
            assert!(retire(&mut g, deadline).is_none());
            assert_eq!(weak.strong_count(), 1, "the rear fallback is still valid");
            g.snaps.get_mut(&key).unwrap().minimized = true;
            assert!(retire(&mut g, stale).is_none());
            assert_eq!(weak.strong_count(), 1, "a minimize can still be in flight");
            g.snaps.get_mut(&key).unwrap().minimized = false;
            unsafe { let _ = ShowWindow(previous, SW_SHOWMINNOACTIVE); }
            assert!(unsafe { IsIconic(previous).as_bool() });
            assert!(retire(&mut g, stale).is_none());
            assert_eq!(weak.strong_count(), 1, "the native minimize needs its frame");
            unsafe { let _ = ShowWindow(previous, SW_RESTORE); }
            assert!(!unsafe { IsIconic(previous).as_bool() });
            // Simulate a group restore before pruning. Remove the requested
            // window first regardless of the snapshot map's iteration order.
            if !decode {
                let other = incoming.0 as isize;
                let mut target = g.snaps[&key].clone();
                target.at += Duration::from_millis(30);
                let at = target.at;
                g.snaps.insert(other, target);
                let selected = retire(&mut g, stale).unwrap();
                assert_eq!(selected.at, at);
                assert!(!g.snaps.contains_key(&other));
                assert!(g.snaps.contains_key(&key));
                drop(selected);
            }
            let old = retire(&mut g, stale).unwrap();
            assert!(!g.snaps.contains_key(&key));
            assert_eq!(weak.strong_count(), 1, "UI thread only transfers ownership");
            std::thread::spawn(move || drop(old)).join().unwrap();
            assert_eq!(weak.strong_count(), 0);
            let mut replacement = Pixmap::new(2560, 1440).unwrap();
            replacement.fill(tiny_skia::Color::BLACK);
            assert_eq!(replacement.data().len(), bytes);
            println!("QHD decode={decode} retired_bytes={bytes} active_ws_commit_pws_kib={:?}",
                crate::desktop_tests::footprint());
        }
        unsafe {
            DestroyWindow(previous).unwrap();
            DestroyWindow(incoming).unwrap();
            DestroyWindow(g.hwnd).unwrap();
        }
    }

    #[test]
    #[ignore = "private desktop, synthetic control holding the previous QHD cache until insert"]
    fn qhd_replacement_control_retains_previous_until_insert() {
        qhd_replacement(false);
    }

    fn qhd_replacement(retire: bool) {
        let _desktop = crate::desktop_tests::Desktop::isolated();
        let mut g = Genie::new();
        g.gpu_tried = true;
        let h = unsafe {
            CreateWindowExW(
                WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
                w!("STATIC"),
                w!("QHD cache fixture"),
                WS_POPUP,
                0,
                0,
                2560,
                1440,
                None,
                None,
                None,
                None,
            )
            .unwrap()
        };
        unsafe {
            let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
        }
        let key = h.0 as isize;
        let pid = std::process::id();
        let rect = R {
            x: 0.,
            y: 0.,
            w: 2560.,
            h: 1440.,
        };
        let icon = R {
            x: 1250.,
            y: 1350.,
            w: 72.,
            h: 72.,
        };
        let mut image = Pixmap::new(2560, 1440).unwrap();
        image.fill(tiny_skia::Color::WHITE);
        let bytes = image.data().len();
        assert_eq!(bytes, 14_745_600);
        assert!(g.play(
            key,
            Arc::new(Frame::from(image)),
            rect,
            icon,
            true,
            Then::Nothing,
            Then::Nothing,
            Pour::Down
        ));
        g.finish_dissolve(None);
        let at = g.snaps[&key].at;
        let old = Arc::downgrade(&g.snaps[&key].img);
        assert!(g.retire_before_capture(h, pid, at + CAPTURE_LIMIT, CAPTURE_LIMIT).is_none());
        assert!(g.retire_before_capture(h, pid ^ 1, at + REAR_LIMIT, CAPTURE_LIMIT).is_none());
        g.sweep_previews(h, at + REAR_LIMIT, false, false);
        assert_eq!(old.strong_count(), 1);
        g.sweep_previews(h, at + REAR_LIMIT + Duration::from_millis(1), false, false);
        assert!(
            old.upgrade().is_none(),
            "active foreground kept an expired QHD frame"
        );

        // Use the real DIB-to-Pixmap conversion on generated pixels. This
        // measures live source bytes, not process working set or GPU memory.
        let mut seed = Pixmap::new(2560, 1440).unwrap();
        seed.fill(tiny_skia::Color::BLACK);
        g.store(key, seed, rect);
        let mut peak = 0;
        let mut high = (0, 0, 0);
        for value in 1..=8u8 {
            let s = &g.snaps[&key];
            let old = Arc::downgrade(&s.img);
            let next = s.at + CAPTURE_LIMIT + Duration::from_millis(1);
            if retire {
                assert!(g.retire_before_capture(h, pid, next, CAPTURE_LIMIT).is_some());
            }
            assert_eq!(old.strong_count(), usize::from(!retire));
            let mut dib = Surface::new(2560, 1440).unwrap();
            dib.bytes().fill(value);
            let frame = Pixmap::from_vec(
                opaque_copy(dib.bytes()),
                IntSize::from_wh(2560, 1440).unwrap(),
            )
            .unwrap();
            let cache: usize = g.snaps.values().map(|s| s.img.data().len()).sum();
            peak = peak.max(cache + dib.bytes().len() + frame.data().len());
            let (ws, commit, private) = crate::desktop_tests::footprint();
            high = (high.0.max(ws), high.1.max(commit), high.2.max(private));
            drop(dib);
            assert_eq!(frame.data()[..4], [value, value, value, 255]);
            g.store(key, frame, rect);
        }
        assert_eq!(peak, (2 + usize::from(!retire)) * bytes);
        println!("QHD 8 replacements retire={retire} pixels_bytes={peak} peak_KiB_ws_commit_pws={high:?}");
        let at = g.snaps[&key].at + Duration::from_secs(10);
        // Preserve both a native minimize and a committed minimize whose
        // asynchronous window-state notification has not arrived yet.
        unsafe {
            let _ = ShowWindow(h, SW_SHOWMINNOACTIVE);
        }
        assert!(unsafe { IsIconic(h) }.as_bool());
        assert!(g.retire_before_capture(h, pid, at, CAPTURE_LIMIT).is_none());
        g.sweep_previews(h, at, true, true);
        assert_eq!(g.snaps[&key].img.data().len(), bytes);
        unsafe {
            let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
        }
        g.snaps.get_mut(&key).unwrap().minimized = true;
        assert!(g.retire_before_capture(h, pid, at, CAPTURE_LIMIT).is_none());
        assert_eq!(g.snaps[&key].img.data().len(), bytes);
        g.snaps.clear();
        g.burst_close();
        unsafe {
            DestroyWindow(h).unwrap();
        }
    }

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
        assert!(proportional(Pixmap::new(128, 102).unwrap().as_ref(), area));
        assert!(!proportional(Pixmap::new(128, 72).unwrap().as_ref(), area));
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
                img: Arc::new(Frame::from(Pixmap::new(240, 160).unwrap())),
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

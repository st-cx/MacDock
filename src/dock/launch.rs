//! A slow launch may legitimately take seconds. Once its window is in
//! front, however, a late inventory pass must not replay the entrance.
use std::time::{Duration, Instant};

// Allow a short second look after Explorer reports a still-cloaked or
// untitled window. Leave room for a Stage presentation guard as well.
pub(super) const RECHECK_MS: u32 = 64;
const FRESH: Duration = Duration::from_millis(180);

type Target = (isize, u32);

#[derive(Default)]
pub(super) struct Arrivals {
    current: Option<(Target, Instant)>,
    can_recheck: bool,
    // A foreground change can precede the first complete app inventory.
    // Returning to an earlier window is a switch, not a new entrance.
    seen: Vec<Target>,
}

impl Arrivals {
    pub(super) fn observe(&mut self, target: Target, now: Instant) -> bool {
        if self.current.is_some_and(|(id, _)| id == target) {
            return false;
        }
        self.current = None;
        self.can_recheck = false;
        if target.0 == 0 || target.1 == 0 || self.seen.contains(&target) {
            return false;
        }
        // Bound storage even if launches overlap continuously.
        if self.seen.len() == 16 {
            self.seen.remove(0);
        }
        self.seen.push(target);
        self.current = Some((target, now));
        self.can_recheck = true;
        true
    }

    // Consume the opportunity even if the window was already in the
    // inventory. Its later disappearance must not start a retry loop.
    pub(super) fn take_recheck(&mut self, hwnd: isize, now: Instant) -> Option<u32> {
        let ((h, pid), first) = self.current?;
        if !std::mem::take(&mut self.can_recheck) || h != hwnd {
            return None;
        }
        let latest = FRESH.saturating_sub(Duration::from_millis(RECHECK_MS.into()));
        (now.saturating_duration_since(first) <= latest).then_some(pid)
    }

    pub(super) fn fresh(&self, target: Target, requested: Instant, now: Instant) -> bool {
        self.current.is_some_and(|(id, first)| {
            id == target && first >= requested && now.saturating_duration_since(first) <= FRESH
        })
    }

    pub(super) fn clear(&mut self) {
        self.current = None;
        self.can_recheck = false;
        self.seen.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slow_launch_and_explorer_retry_keep_the_first_foreground_time() {
        let request = Instant::now();
        let first = request + Duration::from_millis(9_600);
        let retry = first + Duration::from_millis(RECHECK_MS.into());
        let mut arrivals = Arrivals::default();
        let window = (10, 21);
        assert!(arrivals.observe(window, first));
        assert!(arrivals.fresh(window, request, first));
        assert_eq!(arrivals.take_recheck(window.0, first), Some(window.1));
        assert!(!arrivals.observe(window, retry));
        assert_eq!(arrivals.take_recheck(window.0, retry), None);
        assert!(arrivals.fresh(window, request, retry));
        assert!(!arrivals.fresh(window, request, first + FRESH + Duration::from_millis(1)));
        assert!(!arrivals.fresh(window, request, first + Duration::from_secs(4)));
    }

    #[test]
    fn recheck_never_polls_an_old_or_superseded_foreground() {
        let t = Instant::now();
        let mut arrivals = Arrivals::default();
        assert!(arrivals.observe((1, 12), t));
        assert_eq!(arrivals.take_recheck(1, t + FRESH), None);
        assert!(arrivals.observe((2, 15), t));
        assert_eq!(arrivals.take_recheck(1, t), None);
        assert_eq!(arrivals.take_recheck(2, t), None);
    }

    #[test]
    fn unrelated_focus_does_not_consume_or_rearm_a_launch() {
        let t = Instant::now();
        let mut arrivals = Arrivals::default();
        let early = (10, 3);
        let app = (11, 3);
        assert!(!arrivals.fresh(app, t, t));
        assert!(arrivals.observe(early, t));
        assert!(!arrivals.fresh(app, t, t));
        assert!(arrivals.observe(app, t));
        assert!(arrivals.fresh(app, t, t));
        assert!(!arrivals.observe(early, t));
        assert!(!arrivals.fresh(app, t, t));
        assert!(!arrivals.fresh(early, t, t));
        assert!(!arrivals.observe(app, t));
        assert!(!arrivals.fresh(app, t, t));
    }

    #[test]
    fn launch_requires_matching_pid_and_a_new_foreground_since_request() {
        let t = Instant::now();
        let later = t + Duration::from_millis(20);
        let mut arrivals = Arrivals::default();
        assert!(!arrivals.observe((10, 0), t));
        assert!(!arrivals.observe((0, 30), t));
        assert!(arrivals.observe((10, 30), t));
        assert!(!arrivals.fresh((10, 31), t, t));
        assert!(!arrivals.fresh((10, 30), later, later));
        assert!(arrivals.observe((10, 31), later));
        assert!(arrivals.fresh((10, 31), later, later));
        arrivals.clear();
        assert!(!arrivals.fresh((10, 31), later, later));
        assert!(arrivals.observe((10, 31), later));
    }
}

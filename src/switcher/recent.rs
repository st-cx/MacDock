//! Alt+Tab follows focus, not stacking order. Stage Manager may minimize
//! the outgoing app and Windows can put it behind every other window.
//! Only bounded, process-local (HWND, PID) pairs survive between chords.
//! No titles, paths, key events, disk history or work on the keyboard hook.
use super::*;

const LIMIT: usize = 96;
const ACK: Duration = Duration::from_millis(300);
static RECENT: Mutex<History> = Mutex::new(History::new());

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Client(isize, u32);

impl Client {
    fn read(h: HWND) -> Option<Self> {
        if h.is_invalid() { return None; }
        // Owned dialogs aren't separate switcher entries unless APPWINDOW.
        // Map a modal dialog back to its application, not a same-PID sibling.
        let root = unsafe {
            if GetWindowLongW(h, GWL_EXSTYLE) as u32 & WS_EX_APPWINDOW.0 == 0 {
                GetAncestor(h, GA_ROOTOWNER)
            } else { h }
        };
        let h = if root.is_invalid() { h } else { root };
        let pid = shell::window_pid(h);
        (pid != 0 && pid != std::process::id()).then_some(Self(h.0 as isize, pid))
    }

    fn of(w: &AppWindow) -> Self { Self(w.hwnd.0 as isize, w.pid) }
}

#[derive(Clone, Copy)]
struct Transfer {
    from: Client,
    to: Client,
    at: Instant,
}

struct History {
    order: Vec<Client>,
    pending: Option<Transfer>,
}

impl History {
    const fn new() -> Self { Self { order: Vec::new(), pending: None } }

    fn promote(&mut self, client: Client) {
        if let Some(i) = self.order.iter().position(|w| w.0 == client.0) {
            self.order[..=i].rotate_right(1);
            self.order[0] = client;
        } else {
            if self.order.len() == LIMIT { self.order.pop(); }
            self.order.insert(0, client);
        }
    }

    fn observe(&mut self, current: Client, now: Instant) {
        if let Some(p) = self.pending {
            if now.saturating_duration_since(p.at) >= ACK {
                self.pending = None;
            } else if current == p.to {
                // Ignore a transitory shell/background focus between the two.
                self.pending = None;
                self.promote(p.from);
            }
        }
        self.promote(current);
    }

    fn request(&mut self, from: Option<Client>, to: Option<Client>, now: Instant) {
        self.pending = None;
        if let (Some(from), Some(to)) = (from, to) {
            self.promote(from);
            if from != to { self.pending = Some(Transfer { from, to, at: now }); }
        }
    }

    fn snapshot(&mut self, current: Option<Client>, now: Instant) -> (Vec<Client>, Option<Client>) {
        if let Some(c) = current { self.observe(c, now); }
        // Stage restores and system activation are asynchronous. For a rapid
        // second tap, treat the just-chosen client as the pending front, but
        // never write a failed selection into focus history.
        let pending = self.pending.filter(|p| current == Some(p.from)
            && now.saturating_duration_since(p.at) < ACK);
        (self.order.clone(), pending.map(|p| p.to))
    }
}

fn history() -> std::sync::MutexGuard<'static, History> {
    RECENT.lock().unwrap_or_else(|e| e.into_inner())
}

pub(super) fn reset() { *history() = History::new(); }

pub(super) fn observe(h: HWND) {
    if let Some(c) = Client::read(h) {
        history().observe(c, Instant::now());
    }
}

pub(super) fn request(target: HWND) {
    let source = Client::read(unsafe { GetForegroundWindow() });
    let target = Client::read(target);
    history().request(source, target, Instant::now());
}

fn rank(wins: &mut [AppWindow], current: Option<Client>, (order, pending): (Vec<Client>, Option<Client>)) -> bool {
    let listed = |id| wins.iter().any(|w| Client::of(w) == id);
    let active = pending.filter(|&to| listed(to)).or_else(|| current.filter(|&c| listed(c)));
    // Stable for windows never used during this session. Sorting before
    // grouping also chooses the right tab/window for a multi-window app.
    wins.sort_by_cached_key(|w| {
        let id = Client::of(w);
        if Some(id) == active { 0 }
        else { 1 + order.iter().position(|c| *c == id).unwrap_or(LIMIT) }
    });
    active.is_some()
}

pub(super) fn arrange(wins: &mut [AppWindow]) -> bool {
    let current = Client::read(unsafe { GetForegroundWindow() });
    let snapshot = history().snapshot(current, Instant::now());
    rank(wins, current, snapshot)
}

pub(super) fn initial(n: usize, back: bool, active: bool) -> usize {
    if back { n.saturating_sub(1) } else { usize::from(n > 1 && active) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::tests::demo;

    const A: Client = Client(41, 901);
    const B: Client = Client(52, 902);
    const C: Client = Client(63, 903);

    fn sample(id: Client) -> AppWindow {
        AppWindow {
            hwnd: HWND(id.0 as *mut _), pid: id.1,
            exe: None, aumid: Some(format!("fixture-{}", id.1)),
            window_aumid: None, profile_directory: None, relaunch: None,
            title: format!("Test {}", id.0),
        }
    }

    fn chord(history: &mut History, now: Instant, front: Client, z: &[Client], per_window: bool)
        -> (Vec<Client>, Option<Client>)
    {
        let mut s = demo();
        s.per_window = per_window;
        s.shown = false;
        let mut wins = z.iter().copied().map(sample).collect::<Vec<_>>();
        let active = rank(&mut wins, Some(front), history.snapshot(Some(front), now));
        s.group(&wins);
        let list: Vec<_> = s.apps.iter()
            .map(|app| Client(app.wins[0].0 as isize, app.pids[0])).collect();
        let pick = initial(list.len(), false, active);
        let target = list.get(pick).copied();
        (list, target)
    }

    #[test]
    fn alternating_parked_apps_return_to_the_second_cell_even_if_windows_puts_them_last() {
        let mut history = History::new();
        let start = Instant::now();
        let (mut a, mut b) = (A, B);
        for i in 0..200 {
            let now = start + Duration::from_millis(i * 145);
            history.observe(a, now);
            history.request(Some(a), Some(b), now);
            // The app just left is at the bottom of the native z-order.
            let (list, target) = chord(&mut history, now + Duration::from_millis(80), b,
                &[C, b, Client(86, 906), a], false);
            assert_eq!(list, [b, a, C, Client(86, 906)]);
            assert_eq!(target, Some(a));
            std::mem::swap(&mut a, &mut b);
        }
    }

    #[test]
    fn immediate_second_tap_can_reverse_a_pending_restore_but_a_denial_is_not_history() {
        let mut history = History::new();
        let now = Instant::now();
        history.observe(C, now);
        history.request(Some(A), Some(B), now);
        let z = [C, B, A];
        assert_eq!(chord(&mut history, now, A, &z, true), (vec![B, A, C], Some(A)));
        assert_eq!(chord(&mut history, now + ACK, A, &z, true), (vec![A, C, B], Some(C)));
        history.request(Some(A), Some(B), now + ACK);
        assert_eq!(chord(&mut history, now + ACK, C, &z, true).0[0], C);
    }

    #[test]
    fn grouping_keeps_the_exact_last_window_and_hold_order_is_frozen() {
        let sibling = Client(44, A.1);
        for per_window in [false, true] {
            let mut history = History::new();
            let now = Instant::now();
            for id in [C, sibling, A, B] { history.observe(id, now); }
            let (snapshot, previous) = chord(&mut history, now, B, &[C, sibling, B, A], per_window);
            history.observe(C, now);
            assert_eq!(previous, Some(A));
            if per_window { assert_eq!(snapshot, [B, A, sibling, C]); }
            else { assert_eq!(snapshot, [B, A, C]); }
            assert_eq!(initial(snapshot.len(), true, true), snapshot.len() - 1);
        }
    }

    #[test]
    fn scope_and_identity_checks_do_not_revive_a_closed_or_recycled_window() {
        let mut history = History::new();
        let now = Instant::now();
        history.observe(C, now);
        history.observe(A, now);
        let reused = Client(A.0, 9999);
        assert_eq!(chord(&mut history, now, B, &[reused, B, C], true), (vec![B, C, reused], Some(C)));
        assert_eq!(chord(&mut history, now, B, &[reused, C], true).1, Some(C));
        assert_eq!(chord(&mut history, now, B, &[], true), (vec![], None));
        assert_eq!(chord(&mut history, now, C, &[C], false).1, Some(C));
        for i in 1..1000 { history.observe(Client(i, 10), now); }
        assert_eq!(history.order.len(), LIMIT);
    }

    #[test]
    fn focus_changes_from_the_dock_are_remembered_and_excluded_entries_are_skipped() {
        let mut history = History::new();
        let now = Instant::now();
        for id in [B, C, A, Client(600, 14), B] { history.observe(id, now); }
        let (list, pick) = chord(&mut history, now, B, &[B, C, A], false);
        assert_eq!(list, [B, A, C]);
        assert_eq!(pick, Some(A));
    }
}

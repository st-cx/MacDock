//! Keep transient callback identities separate from the saved layout.
//! Neither a reservation nor a saved token can ever receive a click.
use super::{
    order::{self, Token},
    Icon,
};
use std::cell::RefCell;
use windows::core::GUID;

const HOLD_MS: u64 = 2_000;
const APPEAR_MS: u64 = 140;
const HISTORY_LIMIT: usize = 128;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Key {
    Reserved,
    Menu(u32),
    Guid(GUID),
    Endpoint(u32, u32),
}

impl Key {
    fn of(icon: &Icon) -> Self {
        if icon.menu_pid != 0 {
            Self::Menu(icon.menu_pid)
        } else if let Some(guid) = icon.guid {
            Self::Guid(guid)
        } else {
            Self::Endpoint(icon.hwnd, icon.uid)
        }
    }
}

thread_local! {
    static LAST: RefCell<Vec<(Key, Token)>> = const { RefCell::new(Vec::new()) };
}

struct Slot {
    key: Key,
    preference: Token,
    rank: usize,
    index: Option<usize>,
    appeared: Option<u64>,
}

impl Slot {
    fn empty(key: Key, preference: Token) -> Self {
        Self {
            key,
            preference,
            rank: usize::MAX,
            index: None,
            appeared: None,
        }
    }
}

#[derive(Default)]
pub(crate) struct Grid {
    slots: Vec<Slot>,
    expected: Vec<(u32, Token)>,
    order: Vec<Token>,
    frozen: bool,
    dirty: bool,
    cold: bool,
    first: bool,
    fading: bool,
}

impl Grid {
    pub(crate) fn new(order: &[Token]) -> Self {
        Self {
            order: order.to_vec(),
            ..Self::default()
        }
    }

    pub(crate) fn prime(&mut self, expected: Vec<(u32, Token)>) {
        self.slots = LAST.with_borrow(|v| v.iter().map(|&(k, t)| Slot::empty(k, t)).collect());
        // On a Steam/Wallpaper restart its old slot and new PID used to
        // reserve two cells. Reuse only an obsolete reservation for the
        // same menu. A reservation has no callback or live icon index.
        for &(pid, preference) in &expected {
            if self.slots.iter().any(|s| s.key == Key::Menu(pid)) {
                continue;
            }
            if let Some(old) = self.slots.iter_mut().find(|slot| {
                slot.preference == preference
                    && matches!(slot.key, Key::Menu(previous)
                        if !expected.iter().any(|&(running, _)| running == previous))
            }) {
                old.key = Key::Menu(pid);
            }
        }
        self.expected = expected;
        self.first = true;
        self.dirty = true;
        self.cold = self.slots.is_empty();
    }

    pub(crate) fn remember(&self) {
        if self.slots.iter().all(|s| s.index.is_none()) {
            return;
        }
        LAST.with_borrow_mut(|last| {
            last.clear();
            last.extend(
                self.slots
                    .iter()
                    .filter(|s| s.index.is_some())
                    .map(|s| (s.key, s.preference))
                    .take(HISTORY_LIMIT),
            );
        });
    }

    pub(crate) fn update(&mut self, icons: &[Icon], indices: &[usize], elapsed: u64) {
        self.fill(
            indices
                .iter()
                .map(|&i| (Key::of(&icons[i]), icons[i].preference, i)),
            elapsed,
        );
    }

    pub(crate) fn freeze(&mut self, held: bool) {
        self.frozen = held;
    }

    pub(crate) fn move_to(&mut self, from: usize, to: usize) -> Option<Vec<Token>> {
        if from == to || self.index(from).is_none() || self.index(to).is_none() {
            return None;
        }
        let moved = self.slots.remove(from);
        self.slots.insert(to, moved);
        // Keep virtual positions for delayed registrations. Do not move the
        // saved positions of offline apps whose reservations already expired.
        self.order = order::merge(&self.order, self.slots.iter().map(|s| s.preference));
        self.remember();
        Some(self.order.clone())
    }

    fn fill(&mut self, entries: impl Iterator<Item = (Key, Token, usize)>, elapsed: u64) {
        let reserve = elapsed < HOLD_MS;
        for slot in &mut self.slots {
            slot.index = None;
        }
        for (key, preference, index) in entries {
            let pos = match self.slots.iter().position(|s| s.key == key) {
                Some(pos) => pos,
                None if self.frozen => continue,
                None => {
                    self.dirty = true;
                    self.slots.push(Slot::empty(key, preference));
                    self.slots.len() - 1
                }
            };
            let slot = &mut self.slots[pos];
            if slot.preference != preference {
                self.dirty = true;
                slot.preference = preference;
            }
            slot.index = Some(index);
            // Only delayed registrations fade in, not refreshes.
            slot.appeared
                .get_or_insert(if self.first { 0 } else { elapsed + 1 });
        }
        if self.first && reserve {
            for (pid, preference) in self.expected.drain(..) {
                let key = Key::Menu(pid);
                if !self.slots.iter().any(|s| s.key == key) {
                    self.slots.push(Slot::empty(key, preference));
                }
            }
        }
        self.first = false;
        if !self.frozen {
            if !reserve {
                let old = self.slots.len();
                self.slots.retain(|s| s.index.is_some());
                self.dirty |= old != self.slots.len();
            }
            if self.dirty {
                self.arrange(reserve);
                self.dirty = false;
            }
        }
        self.fading = self.slots.iter().any(|s| {
            s.index.is_some()
                && s.appeared
                    .is_some_and(|at| at != 0 && elapsed.saturating_sub(at - 1) < APPEAR_MS)
        });
    }

    fn arrange(&mut self, reserve: bool) {
        // Evict replaced endpoints at once, even during the warm-open grace
        // period. A still registered sibling must never be hidden here.
        self.slots.retain(|s| !matches!(s.key, Key::Reserved));
        if reserve && self.slots.iter().any(|s| s.index.is_none()) {
            let live: Vec<_> = self
                .slots
                .iter()
                .filter(|s| s.index.is_some())
                .map(|s| s.preference)
                .collect();
            self.slots.retain(|s| {
                s.index.is_some()
                    || s.preference == order::ANONYMOUS
                    || !live.contains(&s.preference)
            });
        }
        if self.order.is_empty() || self.slots.is_empty() {
            return;
        }
        let prefs: Vec<_> = self.slots.iter().map(|s| s.preference).collect();
        let ranks = order::ranks(&self.order, &prefs);
        for (s, rank) in self.slots.iter_mut().zip(ranks.iter()) {
            s.rank = rank.unwrap_or(usize::MAX);
        }
        if reserve && self.cold {
            // Limit empty cells on a machine where most saved apps are gone.
            let limit = (self.slots.len() + 8).min(64);
            for (i, &pref) in self.order.iter().take(limit).enumerate() {
                if ranks.contains(&Some(i)) {
                    continue;
                }
                let mut placeholder = Slot::empty(Key::Reserved, pref);
                placeholder.rank = i;
                self.slots.push(placeholder);
            }
        }
        self.slots.sort_by_key(|s| s.rank);
    }

    pub(crate) fn len(&self) -> usize {
        self.slots.len()
    }

    pub(crate) fn index(&self, slot: usize) -> Option<usize> {
        self.slots.get(slot)?.index
    }

    pub(crate) fn fading(&self) -> bool {
        self.fading
    }

    pub(crate) fn opacity(&self, slot: usize, elapsed: u64) -> f32 {
        match self.slots.get(slot).and_then(|s| s.appeared) {
            None | Some(0) => 1.,
            Some(at) => {
                let t = (elapsed.saturating_sub(at - 1) as f32 / APPEAR_MS as f32).min(1.);
                0.3 + 0.7 * t * t * (3. - 2. * t)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delayed_steam_and_duplicate_wallpaper_do_not_move_the_other_icons() {
        LAST.with_borrow_mut(Vec::clear);
        let mut grid = Grid::default();
        grid.prime(vec![(701, [701, 0, 1]), (702, [702, 0, 1])]);
        let initial: Vec<_> = (0..31)
            .map(|i| {
                if i == 28 {
                    Key::Menu(701)
                } else {
                    Key::Endpoint(11, i)
                }
            })
            .collect();
        let slots = |keys: &[Key]| {
            keys.iter()
                .copied()
                .enumerate()
                .map(|(i, key)| {
                    (
                        key,
                        match key {
                            Key::Menu(pid) => [pid as u64, 0, 1],
                            _ => [0; 3],
                        },
                        i,
                    )
                })
                .collect::<Vec<_>>()
        };
        grid.fill(slots(&initial).into_iter(), 100);
        assert_eq!(grid.len(), 32);
        assert_eq!(grid.index(31), None);
        let mut all = initial.clone();
        all.extend([Key::Menu(702), Key::Menu(701)]);
        grid.fill(slots(&all).into_iter(), 720);
        assert_eq!(grid.len(), 32);
        assert_eq!(grid.index(31), Some(31));
        assert_eq!(grid.index(28), Some(32));
        for i in 0..31 {
            if i != 28 {
                assert_eq!(grid.index(i), Some(i));
            }
        }
        assert!(grid.fading() && grid.opacity(31, 720) < 1.);
        grid.fill(slots(&all).into_iter(), 920);
        assert!(!grid.fading());
        grid.remember();

        // Opening again with reverse registration order keeps all old slots.
        let mut next = Grid::default();
        next.prime(vec![(702, [702, 0, 1]), (701, [701, 0, 1])]);
        all.truncate(32);
        all.reverse();
        next.fill(slots(&all).into_iter(), 80);
        for i in 0..32 {
            assert_eq!(next.index(i), Some(31 - i));
        }
        LAST.with_borrow_mut(Vec::clear);
    }

    #[test]
    fn restarted_menu_uses_one_empty_slot_until_the_new_process_registers() {
        let steam = [701, 0, 1];
        let other = (Key::Endpoint(40, 1), [901, 0, 5], 6);
        LAST.with_borrow_mut(|v| *v = vec![(Key::Menu(12), steam), (other.0, other.1)]);
        let mut grid = Grid::default();
        grid.prime(vec![(17, steam)]);
        grid.fill([other].into_iter(), 85);
        assert_eq!(grid.len(), 2);
        assert_eq!((grid.index(0), grid.index(1)), (None, Some(6)));
        grid.fill([other, (Key::Menu(17), steam, 7)].into_iter(), 460);
        assert_eq!((grid.index(0), grid.index(1)), (Some(7), Some(6)));
        grid.fill([other, (Key::Menu(17), steam, 7)].into_iter(), HOLD_MS);
        assert_eq!(
            (grid.len(), grid.index(0), grid.index(1)),
            (2, Some(7), Some(6))
        );

        // Simultaneous legitimate endpoints remain two separate receivers.
        let mut both = Grid::default();
        both.prime(vec![(12, steam), (17, steam)]);
        both.fill(
            [other, (Key::Menu(17), steam, 7), (Key::Menu(12), steam, 8)].into_iter(),
            150,
        );
        assert_eq!(
            (both.index(0), both.index(1), both.index(2)),
            (Some(8), Some(6), Some(7))
        );
        LAST.with_borrow_mut(Vec::clear);
    }

    #[test]
    fn unregistered_hints_have_no_click_target_and_expire() {
        let mut grid = Grid::default();
        LAST.with_borrow_mut(|v| {
            *v = vec![(Key::Menu(15), [15, 0, 1]), (Key::Endpoint(7, 2), [0; 3])]
        });
        grid.prime(vec![(15, [15, 0, 1])]);
        let source = [(Key::Endpoint(7, 2), [0; 3], 9)];
        grid.fill(source.into_iter(), 100);
        assert_eq!((grid.index(0), grid.index(1)), (None, Some(9)));
        grid.fill(source.into_iter(), HOLD_MS);
        assert_eq!((grid.len(), grid.index(0)), (1, Some(9)));
        LAST.with_borrow_mut(Vec::clear);
    }

    #[test]
    fn cold_start_reversed_registrations_frozen_drag_and_late_menu() {
        LAST.with_borrow_mut(Vec::clear);
        let entry = |i: usize| (Key::Endpoint(120 + i as u32, 1), [1 + i as u64, 0, 1], i);
        let mut g = Grid::new(&[]);
        g.prime(Vec::new());
        g.fill((0..33).map(entry), 140);
        let saved = g.move_to(32, 1).unwrap();
        assert_eq!(saved.len(), 33);
        assert_eq!(&saved[..4], &[[1, 0, 1], [33, 0, 1], [2, 0, 1], [3, 0, 1]]);
        LAST.with_borrow_mut(Vec::clear);
        let mut next = Grid::new(&saved);
        next.prime(vec![(700, [33, 0, 1])]);
        next.fill(
            (0..32)
                .rev()
                .map(|i| (Key::Endpoint(401, i as u32), [i as u64 + 1, 0, 1], i)),
            80,
        );
        assert_eq!(next.len(), 33);
        assert_eq!(next.index(1), None);
        assert_eq!(next.index(2), Some(1));
        assert!(next.move_to(3, 1).is_none());
        next.freeze(true);
        let set = || {
            (0..32)
                .rev()
                .map(|i| (Key::Endpoint(401, i as u32), [i as u64 + 1, 0, 1], i))
                .chain([
                    (Key::Menu(700), [33, 0, 1], 32),
                    (Key::Endpoint(900, 12), [101, 0, 2], 33),
                ])
        };
        next.fill(set(), 2600);
        assert_eq!(next.len(), 33);
        assert_eq!(next.index(2), Some(1));
        next.freeze(false);
        next.fill(set(), 2900);
        assert_eq!(next.len(), 34);
        assert_eq!(next.index(1), Some(32));
        assert_eq!(next.index(33), Some(33));
        assert_eq!(next.move_to(1, 32).unwrap()[32], [33, 0, 1]);
        LAST.with_borrow_mut(Vec::clear);
    }

    #[test]
    fn offline_icons_leave_no_permanent_gaps_and_restore_after_another_move() {
        LAST.with_borrow_mut(Vec::clear);
        let mut g = Grid::new(&[[1, 0, 1], [2, 0, 2], [3, 0, 3]]);
        g.prime(Vec::new());
        let e = |i| (Key::Endpoint(220, i as u32), [i as u64, 0, i as u64], i);
        g.fill([e(3), e(1)].into_iter(), 100);
        assert_eq!(g.index(1), None);
        g.fill([e(3), e(1)].into_iter(), 2200);
        assert_eq!(g.len(), 2);
        assert_eq!(g.move_to(0, 1).unwrap(), [[3, 0, 3], [2, 0, 2], [1, 0, 1]]);
        g.fill([e(2), e(3), e(1)].into_iter(), 3000);
        assert_eq!(
            (g.index(0), g.index(1), g.index(2)),
            (Some(3), Some(2), Some(1))
        );
        LAST.with_borrow_mut(Vec::clear);
    }
}

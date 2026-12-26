//! Presentation slots live in memory only. A previous slot is a layout
//! hint, never permission to invoke a callback from a closed tray host.
use super::Icon;
use std::cell::RefCell;
use windows::core::GUID;

const HOLD_MS: u64 = 2_000;
const APPEAR_MS: u64 = 140;
const HISTORY_LIMIT: usize = 128;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Key {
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
    static LAST: RefCell<Vec<Key>> = const { RefCell::new(Vec::new()) };
}

struct Slot {
    key: Key,
    index: Option<usize>,
    appeared: Option<u64>,
}

impl Slot {
    fn empty(key: Key) -> Self {
        Self {
            key,
            index: None,
            appeared: None,
        }
    }
}

#[derive(Default)]
pub(crate) struct Grid {
    slots: Vec<Slot>,
    expected: Vec<u32>,
    first: bool,
    fading: bool,
}

impl Grid {
    pub(crate) fn prime(&mut self, expected: Vec<u32>) {
        self.slots = LAST.with_borrow(|v| v.iter().copied().map(Slot::empty).collect());
        self.expected = expected;
        self.first = true;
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
                    .map(|s| s.key)
                    .take(HISTORY_LIMIT),
            );
        });
    }

    pub(crate) fn update(&mut self, icons: &[Icon], indices: &[usize], elapsed: u64) {
        self.fill(indices.iter().map(|&i| (Key::of(&icons[i]), i)), elapsed);
    }

    fn fill(&mut self, entries: impl Iterator<Item = (Key, usize)>, elapsed: u64) {
        for slot in &mut self.slots {
            slot.index = None;
        }
        for (key, index) in entries {
            let pos = self
                .slots
                .iter()
                .position(|s| s.key == key)
                .unwrap_or_else(|| {
                    self.slots.push(Slot::empty(key));
                    self.slots.len() - 1
                });
            let slot = &mut self.slots[pos];
            slot.index = Some(index);
            // First batch uses the normal panel transition. Only delayed
            // replies fade individually and an icon refresh never restarts it.
            slot.appeared
                .get_or_insert(if self.first { 0 } else { elapsed + 1 });
        }
        if self.first && elapsed < HOLD_MS {
            for pid in self.expected.drain(..) {
                let key = Key::Menu(pid);
                if !self.slots.iter().any(|s| s.key == key) {
                    self.slots.push(Slot::empty(key));
                }
            }
        }
        self.first = false;
        if elapsed >= HOLD_MS {
            self.slots.retain(|s| s.index.is_some());
        }
        self.fading = self.slots.iter().any(|s| {
            s.index.is_some()
                && s.appeared
                    .is_some_and(|at| at != 0 && elapsed.saturating_sub(at - 1) < APPEAR_MS)
        });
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
        grid.prime(vec![701, 702]);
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
                .map(|(i, key)| (key, i))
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
        next.prime(vec![702, 701]);
        all.truncate(32);
        all.reverse();
        next.fill(slots(&all).into_iter(), 80);
        for i in 0..32 {
            assert_eq!(next.index(i), Some(31 - i));
        }
        LAST.with_borrow_mut(Vec::clear);
    }

    #[test]
    fn unregistered_hints_have_no_click_target_and_expire() {
        let mut grid = Grid::default();
        LAST.with_borrow_mut(|v| *v = vec![Key::Menu(15), Key::Endpoint(7, 2)]);
        grid.prime(vec![15]);
        let source = [(Key::Endpoint(7, 2), 9)];
        grid.fill(source.into_iter(), 100);
        assert_eq!((grid.index(0), grid.index(1)), (None, Some(9)));
        grid.fill(source.into_iter(), HOLD_MS);
        assert_eq!((grid.len(), grid.index(0)), (1, Some(9)));
        LAST.with_borrow_mut(Vec::clear);
    }
}

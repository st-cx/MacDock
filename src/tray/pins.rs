//! Manual inline favorites are independent of grid positions. Only the
//! opaque preference token survives restart. A missing or ambiguous endpoint
//! reserves a refresh-only slot and can never trigger another application.
use super::{order::Token, Icon, Shortcut};
use std::cell::RefCell;
pub(crate) const MAX: usize = 4;
thread_local! {
    static CHOICE:RefCell<Vec<Token>>=const{RefCell::new(Vec::new())};
}
pub(crate) fn configure(cfg: &crate::config::Config) -> bool {
    let pins = if cfg.tray_favorites && cfg.inline_tray {
        normalize(&cfg.tray_pins)
    } else {
        Vec::new()
    };
    let empty = pins.is_empty();
    let changed = CHOICE.with_borrow_mut(|c| {
        if *c == pins {
            return false;
        }
        *c = pins;
        true
    });
    if changed {
        if empty {
            super::finish_refresh();
        }
        super::RECENT.with_borrow_mut(Vec::clear);
    }
    changed
}
pub(crate) fn configured() -> bool {
    CHOICE.with_borrow(|c| !c.is_empty())
}
pub(crate) fn selected() -> Vec<Token> {
    CHOICE.with(|c| c.borrow().clone())
}
pub(crate) fn valid(k: Token) -> bool {
    k[1] != 0 || (k[0] != 0 && k[2] != 0)
}
pub(crate) fn matches_pin(a: Token, b: Token) -> bool {
    // NIF_GUID takes precedence over an app's transient uID. Keep the
    // application identity to avoid handing a reused GUID to another owner.
    valid(a) && (a == b || (a[1] != 0 && a[1] == b[1] && a[0] == b[0]))
}
/// The same GUID may have more than one historical uID. Collapse those
/// aliases before displaying or editing the list so both views agree.
pub(crate) fn normalize(keys: &[Token]) -> Vec<Token> {
    let mut out = Vec::with_capacity(keys.len().min(MAX));
    for &key in keys {
        if valid(key) && !out.iter().any(|&old| matches_pin(old, key)) {
            out.push(key);
        }
        if out.len() == MAX {
            break;
        }
    }
    out
}
pub(crate) fn toggle(keys: &mut Vec<Token>, key: Token) -> bool {
    if !valid(key) {
        return false;
    }
    if let Some(i) = keys.iter().position(|old| matches_pin(*old, key)) {
        keys.remove(i);
        return true;
    }
    if keys.len() >= MAX {
        return false;
    }
    keys.push(key);
    true
}
fn match_one(pin: Token, keys: impl Iterator<Item = (usize, Token)>) -> Option<usize> {
    let mut found = None;
    for (n, key) in keys {
        if !matches_pin(pin, key) {
            continue;
        }
        if found.is_some() {
            return None;
        }
        found = Some(n);
    }
    found
}

pub(crate) fn index(pin: Token, cells: &[usize], icons: &[Icon]) -> Option<usize> {
    let i = match_one(
        pin,
        cells.iter().filter_map(|&i| {
            let ic = icons.get(i)?;
            ic.active().then_some((i, ic.preference))
        }),
    )?;
    let ic = &icons[i];
    (ic.pin_allowed && ic.actionable()).then_some(i)
}
pub(super) fn choose(pins: &[Token], cells: &[usize], icons: &[Icon]) -> Vec<usize> {
    pins.iter().filter_map(|&pin| index(pin, cells, icons)).collect()
}
pub(crate) fn slots(active: &[Shortcut]) -> Option<Vec<Option<Shortcut>>> {
    CHOICE.with(|c| {
        let pins = c.borrow();
        if pins.is_empty() {
            return None;
        }
        Some(
            pins.iter()
                .map(|&p| {
                    match_one(
                        p,
                        active
                            .iter()
                            .enumerate()
                            .filter_map(|(i, s)| Some((i, s.icon.as_ref()?.preference))),
                    )
                    .and_then(|i| active.get(i).cloned())
                })
                .collect(),
        )
    })
}

#[test]
fn missing_ambiguous_and_reversed_registrations_never_go_to_a_sibling() {
    let a = [123, 0, 1];
    let b = [123, 0, 2];
    let third = [0, 3, 0];
    let mut pins = Vec::new();
    for k in [a, b, third, [5, 4, 7]] {
        assert!(toggle(&mut pins, k));
    }
    assert!(!toggle(&mut pins, [4, 56, 7]));
    assert!(!toggle(&mut pins, [0; 3]));
    let scan = |arr: &[Token]| {
        pins.iter()
            .map(|&p| match_one(p, arr.iter().copied().enumerate()))
            .collect::<Vec<_>>()
    };
    assert_eq!(scan(&[third, a, a]), [None, None, Some(0), None]);
    assert_eq!(scan(&[b, a, third]), [Some(1), Some(0), Some(2), None]);
    assert_eq!(scan(&[third, b]), [None, Some(1), Some(0), None]);
    assert!(toggle(&mut pins, b));
    assert!(toggle(&mut pins, b));
    assert_eq!(pins, [a, third, [5, 4, 7], b]);
}

#[test]
fn guid_follows_its_app_when_the_registering_class_or_uid_changes() {
    let key = [123, 70, 6];
    let mut pins = vec![key];
    assert!(matches_pin(key, [123, 70, 99]));
    assert!(!matches_pin(key, [124, 70, 6]));
    assert!(!matches_pin(key, [123, 71, 6]));
    assert!(!matches_pin([123, 0, 6], [123, 0, 99]));
    assert!(toggle(&mut pins, [123, 70, 7]));
    assert!(pins.is_empty());
    assert_eq!(
        normalize(&[key, [123, 70, 99], [0; 3], [124, 70, 99]]),
        [key, [124, 70, 99]]
    );
}

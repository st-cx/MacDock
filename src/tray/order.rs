//! Presentation preferences only. Tokens are never used to route a message.
//! Do not persist HWND, PID, tooltip text, titles, or executable paths.
use windows::core::GUID;

pub(crate) type Token = [u64; 3];
pub(super) const ANONYMOUS: Token = [0; 3];

fn tag(bytes: &[u8]) -> u64 {
    bytes
        .iter()
        .fold(0xcbf29ce484222325_u64, |h, b| {
            (h ^ u64::from(*b)).wrapping_mul(0x100000001b3)
        })
        .max(1)
}

pub(super) fn app_id(path: Option<&str>, package: Option<&str>, class: &str) -> u64 {
    // AUMIDs survive changes to a versioned installation directory.
    if let Some(id) = package.filter(|s| !s.is_empty() && !path.is_some_and(super::single_menu)) {
        return tag(format!("id:{}", id.to_lowercase()).as_bytes());
    }
    if let Some(path) = path.filter(|s| !s.is_empty()) {
        let path = path.replace('/', "\\").to_lowercase();
        if super::single_menu(&path) {
            let name = path.rsplit('\\').next().unwrap_or(&path);
            return tag(if name == "steam.exe" {
                b"menu:steam"
            } else {
                b"menu:wallpaper"
            });
        }
        return tag(format!("exe:{path}").as_bytes());
    }
    if class.is_empty() {
        0
    } else {
        tag(format!("class:{class}").as_bytes())
    }
}

pub(super) fn token(app: u64, guid: Option<GUID>, uid: u32, class: &str, single: bool) -> Token {
    if single && app != 0 {
        return [app, 0, 1];
    }
    let g = guid.map_or(0, |id| tag(&id.to_u128().to_le_bytes()));
    let item = if app == 0 {
        0
    } else {
        tag(format!("{class}\0{uid}").as_bytes())
    };
    [app, g, item]
}

// Assign old positions one-to-one. Exact identity and GUID win globally before
// considering a fallback, so a new icon cannot take an existing sibling's slot.
pub(super) fn ranks(stored: &[Token], current: &[Token]) -> Vec<Option<usize>> {
    let mut result = vec![None; current.len()];
    let mut taken = vec![false; stored.len()];
    for pass in 0..4 {
        for (i, &item) in current.iter().enumerate() {
            if item == ANONYMOUS || result[i].is_some() {
                continue;
            }
            let [app, g, role] = item;
            if pass == 3
                && (app == 0
                    || current.iter().filter(|k| k[0] == app).count() != 1
                    || stored.iter().filter(|k| k[0] == app).count() != 1)
            {
                continue;
            }
            if let Some(j) = stored.iter().enumerate().position(|(j, old)| {
                if taken[j] {
                    return false;
                }
                match pass {
                    0 => item == *old,
                    1 => g != 0 && g == old[1],
                    2 => app != 0 && app == old[0] && role != 0 && role == old[2],
                    _ => app == old[0],
                }
            }) {
                result[i] = Some(j);
                taken[j] = true;
            }
        }
    }
    result
}

// Replace the visible subsequence only. An offline application keeps its
// previous rank without leaving a permanent clickable hole in the panel.
pub(super) fn merge(stored: &[Token], visible: impl Iterator<Item = Token>) -> Vec<Token> {
    let mut now = Vec::new();
    for key in visible.filter(|key| *key != ANONYMOUS) {
        if !now.contains(&key) {
            now.push(key);
        }
        if now.len() == crate::config::ORDER_LIMIT {
            break;
        }
    }
    let positions = ranks(stored, &now);
    let mut dormant = crate::config::ORDER_LIMIT.saturating_sub(now.len());
    let mut order = Vec::with_capacity(stored.len().max(now.len()));
    let mut pending = now.into_iter();
    for (i, &key) in stored.iter().enumerate() {
        if positions.contains(&Some(i)) {
            if let Some(next) = pending.next() {
                order.push(next);
            }
        } else if dormant != 0 {
            order.push(key);
            dormant -= 1;
        }
    }
    order.extend(pending);
    order
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_restarts_do_not_turn_numeric_handles_into_preferences() {
        let old = app_id(Some(r"X:\Program Files\Sample.EXE"), None, "Old");
        let new = app_id(Some("x:/program files/sample.exe"), None, "New");
        assert_eq!(old, new);
        assert_eq!(
            app_id(Some("v1/app.exe"), Some("studio!mail"), ""),
            app_id(Some("v2/app.exe"), Some("STUDIO!MAIL"), "")
        );
        let g = GUID::from_u128(0x9988);
        let a = token(old, None, 5, "A", false);
        let b = token(old, Some(g), 6, "A", false);
        let moved = token(37, Some(g), 22, "B", false);
        assert_eq!(ranks(&[a, b], &[moved, a]), [Some(1), Some(0)]);
        assert_eq!(ranks(&[a], &[token(new, None, 99, "B", false)]), [Some(0)]);
        // No guessing when the two clients cannot be told apart.
        assert_eq!(ranks(&[a, b], &[token(new, None, 99, "B", false)]), [None]);
        assert_eq!(token(0, None, 1, "", false), ANONYMOUS);
        assert_eq!(
            token(44, None, 1, "old", true),
            token(44, Some(g), 203, "new", true)
        );
        assert_ne!(
            app_id(Some("steam.exe"), None, ""),
            app_id(Some("wallpaper64.exe"), None, "")
        );
    }

    #[test]
    fn new_siblings_cannot_steal_a_matching_guid_and_offline_apps_return() {
        let a = [1, 101, 5];
        let b = [2, 0, 6];
        let c = [3, 0, 8];
        let fresh = [1, 102, 5];
        let moved = [1, 101, 12];
        assert_eq!(
            ranks(&[a, b, c], &[fresh, moved, c]),
            [None, Some(0), Some(2)]
        );
        assert_eq!(merge(&[a, b, c], [c, a].into_iter()), [c, b, a]);
        assert_eq!(merge(&[a, b, c], [fresh, b, c].into_iter()), [fresh, b, c]);
        let prior: Vec<_> = (1..=crate::config::ORDER_LIMIT as u64)
            .map(|i| [i, 0, 1])
            .collect();
        let v = merge(
            &prior,
            [[888, 0, 2], prior[1], ANONYMOUS, prior[1]].into_iter(),
        );
        assert_eq!(v.len(), crate::config::ORDER_LIMIT);
        assert!(v.contains(&[888, 0, 2]) && v.contains(&prior[1]) && !v.contains(&ANONYMOUS));
    }
}

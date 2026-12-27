//! Keep the visual order independent of pinning and window enumeration.
//! Window groups are built first. Only the final tiles may change places.
use super::{Config, Item};

/// Stable local rank tokens avoid persisting window titles or a second list of
/// executable paths. These tokens never select an app to run, close or unpin.
pub(super) fn id(key: &str) -> u64 {
    key.bytes().fold(0xcbf29ce484222325_u64, |h, c| {
        (h ^ u64::from(c)).wrapping_mul(0x100000001b3)
    })
}

fn pin_id(spec: &str) -> u64 {
    id(&format!("pin:{}", spec.to_lowercase()))
}

fn utility(it: &Item) -> bool {
    it.trash || it.stack || it.batteries
}

pub(super) fn visible(items: &[Item]) -> Vec<u64> {
    items
        .iter()
        .filter(|i| !i.leaving)
        .map(|i| id(&i.key))
        .collect()
}

fn position(order: &[u64], k: u64) -> Option<usize> {
    order.iter().position(|&v| v == k)
}

/// Leave the divider before the trailing group of system tiles. It must not
/// follow a battery or trash icon dragged between two application icons.
pub(super) fn divider(items: &mut [Item]) {
    for tile in items.iter_mut() {
        tile.sep_before = false;
    }
    let Some(last) = items.iter().rposition(|it| !it.leaving && !utility(it)) else {
        return;
    };
    if let Some(tail) = items[last + 1..].iter_mut().find(|it| !it.leaving) {
        tail.sep_before = true;
    }
}

/// Unknown items keep their discovery order. A new app goes after the last
/// known app, ahead of a trailing utilities group. An empty order costs only
/// the same divider pass as the original Dock.
pub(super) fn arrange(items: &mut [Item], order: &[u64]) {
    if !order.is_empty() {
        let mut app_end = 0;
        let mut pin_end = 0;
        for tile in items.iter().filter(|it| !utility(it)) {
            if let Some(rank) = position(order, id(&tile.key)) {
                app_end = app_end.max(rank + 1);
                if tile.pinned() {
                    pin_end = pin_end.max(rank + 1);
                }
            }
        }
        items.sort_by_cached_key(|it| match position(order, id(&it.key)) {
            Some(rank) => (rank, 2),
            None if it.pinned() => (pin_end, 0),
            None if utility(it) => (order.len(), 3),
            None => (app_end, 1),
        });
    }
    divider(items);
}

/// Fill only visible slots. An app on a different monitor, an offline
/// accessory or a closed app keeps its place for the next time it appears.
fn merge(existing: &[u64], now: &[u64]) -> Vec<u64> {
    let mut out = Vec::with_capacity(existing.len().max(now.len()));
    let mut live = now.iter().copied();
    let mut dormant = crate::config::ORDER_LIMIT.saturating_sub(now.len());
    for &old in existing {
        if now.contains(&old) {
            if let Some(value) = live.next() {
                out.push(value);
            }
        } else if dormant != 0 {
            out.push(old);
            dormant -= 1;
        }
    }
    out.extend(live);
    out.truncate(crate::config::ORDER_LIMIT);
    out
}

/// Only an actual drop writes a preference. Dragging a running tile through
/// pinned tiles must never change *which* apps are pinned, even if a group
/// disappears between press and release.
pub(super) fn commit(cfg: &mut Config, items: &[Item], before: &[u64]) -> bool {
    let after = visible(items);
    if before
        .iter()
        .copied()
        .filter(|v| after.contains(v))
        .eq(after.iter().copied().filter(|v| before.contains(v)))
    {
        return false;
    }
    let order = merge(&cfg.dock_order, &after);
    let mut pins = cfg.pinned.clone();
    pins.sort_by_cached_key(|spec| position(&after, pin_id(spec)).unwrap_or(usize::MAX));
    if cfg.dock_order == order && cfg.pinned == pins {
        return false;
    }
    cfg.dock_order = order;
    cfg.pinned = pins;
    true
}

/// A taskbar import deliberately changes the pin order. Retain non-pin slots
/// without allowing older ranks to undo the import on the next refresh.
pub(super) fn replace_pins(cfg: &mut Config, list: Vec<String>) {
    if !cfg.dock_order.is_empty() {
        let old = cfg.pinned.iter().map(|s| pin_id(s)).collect::<Vec<_>>();
        let new = list.iter().map(|s| pin_id(s)).collect::<Vec<_>>();
        let mut it = new.iter().copied();
        let mut at = 0;
        let mut ranks = Vec::new();
        for &rank in &cfg.dock_order {
            if old.contains(&rank) {
                if let Some(value) = it.next() {
                    ranks.push(value);
                }
                at = ranks.len();
            } else if !new.contains(&rank) {
                ranks.push(rank);
            }
        }
        ranks.splice(at..at, it);
        ranks.truncate(crate::config::ORDER_LIMIT);
        cfg.dock_order = ranks;
    }
    cfg.pinned = list;
}

/// Dragging a member out of a folder and choosing Keep in Dock should
/// preserve the same mixed order. Match a unique launch target, never
/// an executable shared by multiple browser profiles.
pub(super) fn pin(cfg: &mut Config, items: &[Item], spec: &str) -> bool {
    if cfg.pinned.iter().any(|s| super::eq_ic(s, spec)) {
        return false;
    }
    let mut running = items.iter().filter(|it| {
        !it.leaving && it.key.starts_with("run:")
            && it.launch.as_deref().is_some_and(|s| super::eq_ic(s, spec))
    });
    if let Some(item) = running.next().filter(|_| running.next().is_none()) {
        transfer(cfg, &item.key, Some(&format!("pin:{}", spec.to_lowercase())));
    }
    cfg.pinned.push(spec.to_owned());
    true
}

/// A group rename follows its existing slot even in a mixed pinned/running order.
pub(super) fn rename_folder(cfg:&mut Config,old:&str,new:&str)->bool{
    if old==new || ![old,new].iter().all(|s|crate::apps::folders::name(s).is_some()){return false;}
    let Some(at)=cfg.pinned.iter().position(|s|s==old) else{return false};
    let from=format!("pin:{old}");
    let to=format!("pin:{new}");
    if cfg.pinned.iter().any(|s|s==new){
        cfg.pinned.remove(at);
        transfer(cfg,&from,None);
    }else{
        cfg.pinned[at]=new.to_owned();
        transfer(cfg,&from,Some(&to));
    }
    for (a,b) in [(old,new),(from.as_str(),to.as_str())]{
        if let Some(v)=cfg.icon_overrides.remove(a){cfg.icon_overrides.entry(b.to_owned()).or_insert(v);}
    }
    true
}

#[test]
fn renamed_folder_keeps_mixed_order_without_duplicating_members(){
    let (a,b)=(crate::apps::folders::spec("学习"),crate::apps::folders::spec("资料"));
    let mut cfg=Config::default();
    cfg.pinned=vec!["app.exe".into(),a.clone(),"other.exe".into()];
    cfg.dock_order=vec![pin_id("app.exe"),id("run:background"),pin_id(&a),pin_id("other.exe")];
    assert!(rename_folder(&mut cfg,&a,&b));
    assert_eq!(cfg.dock_order[2],pin_id(&b));
    assert_eq!(cfg.pinned[1],b);
    assert!(!rename_folder(&mut cfg,"app.exe",&b));
    cfg.pinned.push(a.clone());
    assert!(rename_folder(&mut cfg,&a,&b));
    assert_eq!(cfg.pinned,vec!["app.exe",&b,"other.exe"]);
    assert_eq!(cfg.dock_order[1],id("run:background"));
}

/// "Keep in Dock" and "Remove from Dock" change an identity, not its slot.
pub(super) fn transfer(cfg: &mut Config, current: &str, replacement: Option<&str>) {
    let old = id(current);
    if let Some(new) = replacement.map(id).filter(|&k| k != old) {
        if cfg.dock_order.contains(&old) {
            cfg.dock_order.retain(|&k| k != new);
            if let Some(slot) = cfg.dock_order.iter_mut().find(|k| **k == old) {
                *slot = new;
            }
        }
    } else if replacement.is_none() {
        cfg.dock_order.retain(|&k| k != old);
    }
}

/// Use target slots, never animated pixels, for hit testing. Crossing a slot
/// moves its neighbours once. The small deadband prevents oscillation. A
/// quick drop directly on the last slot still reaches it without overshoot.
pub(super) fn slide(items: &mut [Item], from: usize, pointer: f64, release: bool) -> usize {
    let mut dest = from;
    for (i, tile) in items.iter().enumerate() {
        if i == from || tile.leaving || tile.size < 0.5 {
            continue;
        }
        let width = tile.wide * tile.size;
        let center = tile.slot_x + width * 0.5;
        // Preview as soon as the pointer reaches the middle of the neighbour.
        // The reverse move needs to reach the previous tile, leaving a wide,
        // stable deadband between the two targets.
        let threshold = if release {
            -0.22 * width
        } else {
            -0.12 * width
        };
        if ((i > from && pointer >= center + threshold)
            || (i < from && pointer <= center - threshold))
            && i.abs_diff(from) > dest.abs_diff(from)
        {
            dest = i;
        }
    }
    if dest != from {
        let span = &mut items[from.min(dest)..=from.max(dest)];
        if dest > from {
            span.rotate_left(1);
        } else {
            span.rotate_right(1);
        }
        for tile in span {
            tile.displaced = true;
        }
        items[dest].displaced = false;
        divider(items);
    }
    dest
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tiles(keys: &[&str]) -> Vec<Item> {
        keys.iter()
            .enumerate()
            .map(|(i, &key)| {
                let mut t = Item::new(key.into(), "demo".into(), None, 1.);
                t.slot_x = i as f64 * 52.;
                t.size = 40.;
                t.trash = key == "trash";
                t.stack = key == "downloads";
                t.batteries = key == "batteries";
                t
            })
            .collect()
    }
    fn keys(items: &[Item]) -> Vec<&str> {
        items.iter().map(|t| t.key.as_str()).collect()
    }
    fn config() -> Config {
        let mut cfg = Config::default();
        cfg.pinned = vec!["A".into(), "B".into()];
        cfg
    }

    #[test]
    fn every_direction_survives_focus_refresh_and_keeps_pin_membership() {
        let original = [
            "pin:a",
            "pin:b",
            "run:chat",
            "run:editor",
            "run:music",
            "downloads",
            "trash",
        ];
        for from in 0..original.len() {
            for to in 0..original.len() {
                let mut cfg = config();
                let mut items = tiles(&original);
                let start = visible(&items);
                let center = items[to].slot_x + items[to].size * 0.5;
                assert_eq!(slide(&mut items, from, center, true), to);
                assert_eq!(commit(&mut cfg, &items, &start), from != to);
                let mut expected = original.to_vec();
                let moved = expected.remove(from);
                expected.insert(to, moved);
                assert_eq!(keys(&items), expected);
                let mut pins = cfg.pinned.clone();
                pins.sort();
                assert_eq!(pins, ["A", "B"]);
                if from == to {
                    continue;
                }
                let mut refreshed = tiles(&[
                    "pin:a",
                    "pin:b",
                    "run:music",
                    "run:chat",
                    "run:editor",
                    "downloads",
                    "trash",
                ]);
                arrange(&mut refreshed, &cfg.dock_order);
                assert_eq!(keys(&refreshed), expected);
                assert!(refreshed.iter().filter(|it| it.sep_before).count() <= 1);
                assert!(refreshed.iter().all(|it| !it.sep_before || utility(it)));
            }
        }
    }

    #[test]
    fn closed_app_keeps_its_slot_and_newcomer_precedes_utilities() {
        let mut c = config();
        let initial = ["pin:a", "run:work", "pin:b", "run:chat", "trash"];
        c.dock_order = visible(&tiles(&initial));
        let mut remaining = tiles(&["pin:a", "pin:b", "run:chat", "trash"]);
        let start = visible(&remaining);
        remaining.swap(0, 2);
        assert!(commit(&mut c, &remaining, &start));
        let mut all = tiles(&["pin:b", "pin:a", "run:work", "run:new", "run:chat", "trash"]);
        arrange(&mut all, &c.dock_order);
        assert_eq!(
            keys(&all),
            ["run:chat", "run:work", "pin:b", "pin:a", "run:new", "trash"]
        );
        assert_eq!(c.pinned, ["B", "A"]);
    }

    #[test]
    fn import_and_keep_do_not_repin_other_windows_or_lose_the_new_order() {
        let mut c = config();
        c.dock_order = visible(&tiles(&["run:chat", "pin:a", "run:ide", "pin:b", "trash"]));
        replace_pins(&mut c, vec!["B".into(), "C".into()]);
        let mut after = tiles(&["pin:b", "pin:c", "run:ide", "run:chat", "trash"]);
        arrange(&mut after, &c.dock_order);
        assert_eq!(
            keys(&after),
            ["run:chat", "pin:b", "run:ide", "pin:c", "trash"]
        );
        transfer(&mut c, "run:chat", Some("pin:chat"));
        assert_eq!(c.dock_order[0], id("pin:chat"));
        transfer(&mut c, "pin:chat", Some("run:chat"));
        assert_eq!(c.dock_order[0], id("run:chat"));
        transfer(&mut c, "pin:b", None);
        assert!(!c.dock_order.contains(&id("pin:b")));
    }

    #[test]
    fn no_jitter_no_write_on_cancel_and_no_drop_on_a_departing_tile() {
        let mut c = config();
        let mut items = tiles(&["pin:a", "pin:b", "run:chat", "run:editor"]);
        items[3].leaving = true;
        let original = visible(&items);
        assert_eq!(slide(&mut items, 2, 96., false), 2);
        assert_eq!(slide(&mut items, 2, 220., true), 2);
        assert!(!commit(&mut c, &items, &original));
        assert!(c.dock_order.is_empty());
        assert_eq!(slide(&mut items, 2, 3., false), 0);
        arrange(&mut items, &original);
        assert_eq!(visible(&items), original);
        assert!(!commit(&mut c, &items, &original));
    }

    #[test]
    fn rank_storage_is_bounded_even_after_many_short_lived_apps() {
        let mut saved = vec![];
        for i in 0..1024 {
            saved = merge(&saved, &[id("pin:kept"), i]);
            assert!(saved.contains(&id("pin:kept")) && saved.contains(&i));
            assert!(saved.len() <= crate::config::ORDER_LIMIT);
        }
    }
}

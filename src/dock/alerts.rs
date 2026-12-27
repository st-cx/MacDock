//! Route existing notification metadata and shell flashes without inspecting
//! message text, polling the tray or guessing app identities from titles.

use super::{Dock, Item, ATTENTION_CYCLE};
use crate::shell::{eq_ic, window_pid};
use std::time::Instant;
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{GetAncestor, GetForegroundWindow, GA_ROOTOWNER};

impl Item {
    /// A direct .exe pin (and some shortcuts) has no static AppUserModelID.
    /// Borrow a single unambiguous ID for this refresh only. Writing it back
    /// would change future window grouping and survive a profile switch.
    pub(super) fn toast_owner(&self) -> Option<&str> {
        if let Some(id) = self.aumid.as_deref().filter(|id| !id.trim().is_empty()) {
            return Some(id);
        }
        if !self.pinned() {
            return None;
        }
        let exe = self.exe.as_deref()?;
        let mut ids = self.wins.iter().filter_map(|w| {
            // Launcher groups can also contain other executables. A process-
            // level AppID shared by several profiles cannot identify one.
            if !eq_ic(exe, w.exe.as_deref()?) {
                return None;
            }
            let id = match w.window_aumid.as_deref() {
                Some(id) => id,
                None if self.profile_directory.is_some() || w.profile_directory.is_some() => return None,
                None => w.aumid.as_deref()?,
            };
            (!id.trim().is_empty()).then_some(id)
        });
        let first = ids.next()?;
        ids.all(|id| eq_ic(id, first)).then_some(first)
    }
}

/// The shell may flash an owned dialog omitted from the Dock window list.
/// Prefer a tracked window over its owner. Neither a PID alone nor a stale
/// HWND from the last refresh is enough to identify the recipient.
fn flash_target(
    items: &[Item],
    (source, pid): (HWND, u32),
    owner: Option<(HWND, u32)>,
    foreground: [HWND; 2],
) -> Option<usize> {
    if source.0.is_null() || pid == 0 || foreground.contains(&source) {
        return None;
    }
    for (target, current_pid) in std::iter::once((source, pid)).chain(owner) {
        if current_pid != pid || target.0.is_null() {
            continue;
        }
        let mut matches = items
            .iter()
            .enumerate()
            .filter(|(_, it)| it.wins.iter().any(|w| w.hwnd == target));
        let Some((index, item)) = matches.next() else {
            continue;
        };
        if item.leaving
            || matches.next().is_some()
            || item
                .wins
                .iter()
                .any(|w| (w.hwnd == target && w.pid != pid) || foreground.contains(&w.hwnd))
        {
            return None;
        }
        return Some(index);
    }
    None
}

impl Dock {
    pub(super) fn wants_attention(&mut self, h: HWND) {
        if h.0.is_null() {
            return;
        }
        let fg = unsafe { GetForegroundWindow() };
        if h == fg {
            return;
        }
        let root = unsafe { GetAncestor(h, GA_ROOTOWNER) };
        let owner = (root != h && !root.0.is_null()).then(|| (root, window_pid(root)));
        let foreground = [fg, unsafe { GetAncestor(fg, GA_ROOTOWNER) }];
        let Some(index) = flash_target(&self.items, (h, window_pid(h)), owner, foreground) else {
            return;
        };
        // A flash requests attention. It does not supply an unread count.
        if self.items[index].alert(Instant::now(), false, self.cfg.motion_reduced()) {
            self.peek(ATTENTION_CYCLE * 5.0);
            self.wake();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::AppWindow;

    const CHAT: &str = r"C:\Apps\Chat.exe";

    fn hwnd(n: usize) -> HWND {
        HWND(n as *mut _)
    }

    fn window(n: usize, id: Option<&str>) -> AppWindow {
        AppWindow {
            hwnd: hwnd(n),
            pid: 7,
            exe: Some(CHAT.into()),
            aumid: id.map(str::to_owned),
            window_aumid: None,
            profile_directory: None,
            relaunch: None,
            title: String::new(),
        }
    }

    fn pin(n: usize) -> Item {
        let mut item = Item::new(format!("pin:{n}"), "Chat".into(), None, 1.);
        item.exe = Some(CHAT.into());
        item.wins.push(window(n, Some("Chat.App")));
        item
    }

    #[test]
    fn executable_pin_borrows_one_id_without_changing_its_identity() {
        let mut item = pin(1);
        item.wins.push(window(2, None));
        item.wins.push(window(3, Some("chat.app")));
        assert_eq!(item.toast_owner(), Some("Chat.App"));
        assert!(item.aumid.is_none());
        item.wins[2].window_aumid = Some("Other.Profile".into());
        assert_eq!(item.toast_owner(), None);
        item.wins.clear();
        assert_eq!(item.toast_owner(), None);
        item.aumid = Some("Pinned.App".into());
        item.wins.push(window(4, Some("Other.App")));
        assert_eq!(item.toast_owner(), Some("Pinned.App"));
    }

    #[test]
    fn unrelated_launcher_children_and_shared_profile_ids_are_not_toast_owners() {
        let mut item = pin(1);
        item.wins[0].exe = Some(r"C:\Apps\Child.exe".into());
        assert_eq!(item.toast_owner(), None);
        item.wins[0].exe = Some(CHAT.into());
        item.profile_directory = Some("Work".into());
        assert_eq!(item.toast_owner(), None);
        item.wins[0].window_aumid = Some("Chat.Work".into());
        assert_eq!(item.toast_owner(), Some("Chat.Work"));
    }

    #[test]
    fn dialog_flash_uses_a_same_process_owner_and_prefers_a_tracked_source() {
        let mut items = [pin(1), pin(2)];
        let away = [hwnd(9); 2];
        let owner = Some((hwnd(1), 7));
        assert_eq!(flash_target(&items, (hwnd(3), 7), owner, away), Some(0));
        assert_eq!(flash_target(&items, (hwnd(2), 7), owner, away), Some(1));
        assert_eq!(flash_target(&items, (hwnd(3), 8), owner, away), None);
        assert_eq!(flash_target(&items, (hwnd(3), 7), None, away), None);
        assert_eq!(flash_target(&items, (hwnd(2), 8), Some((hwnd(1), 8)), away), None);
        items[1].wins.push(window(1, None));
        assert_eq!(flash_target(&items, (hwnd(3), 7), owner, away), None);
    }

    #[test]
    fn foreground_and_disappearing_apps_do_not_alert() {
        let mut items = [pin(1)];
        items[0].wins.push(window(2, None));
        let dialog = (hwnd(3), 7);
        let owner = Some((hwnd(1), 7));
        for front in [[hwnd(3); 2], [hwnd(4), hwnd(1)], [hwnd(2); 2]] {
            assert_eq!(flash_target(&items, dialog, owner, front), None);
        }
        items[0].leaving = true;
        assert_eq!(flash_target(&items, dialog, owner, [hwnd(9); 2]), None);
    }

    #[test]
    fn invalid_or_reused_handles_cannot_redirect_to_an_owner() {
        let mut items = [pin(1), pin(2)];
        let away = [hwnd(9); 2];
        let owner = Some((hwnd(1), 7));
        items[1].wins[0].pid = 8;
        assert_eq!(flash_target(&items, (hwnd(2), 7), owner, away), None);
        assert_eq!(flash_target(&items, (hwnd(3), 0), owner, away), None);
        assert_eq!(flash_target(&items, (hwnd(0), 7), owner, away), None);
        assert_eq!(flash_target(&items, (hwnd(3), 7), Some((hwnd(2), 7)), away), None);
    }
}

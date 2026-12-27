//! Pinned folders reference existing My Apps categories. The identifier
//! cannot resolve as an executable or a filesystem path. Hex keeps names
//! differing only in case distinct even in the Dock's case-folded keys.
use super::*;
const PREFIX: &str = "macdock:folder:";
pub(super) const LIMIT: usize = 70;

pub(crate) fn spec(name: &str) -> String {
    use std::fmt::Write;
    let mut s = String::from(PREFIX);
    for b in name.as_bytes() {
        let _ = write!(s, "{b:02x}");
    }
    s
}
pub(crate) fn internal(spec: &str) -> bool {
    spec.starts_with(PREFIX)
}

pub(crate) fn name(spec: &str) -> Option<String> {
    let code = spec.strip_prefix(PREFIX)?;
    if code.is_empty()
        || code.len() > 512
        || code.len() % 2 != 0
        || !code.bytes().all(|c| c.is_ascii_hexdigit())
    {
        return None;
    }
    let bytes = (0..code.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&code[i..i + 2], 16).ok())
        .collect::<Option<Vec<_>>>()?;
    let name = String::from_utf8(bytes).ok()?;
    (!name.trim().is_empty() && !name.chars().any(char::is_control)).then_some(name)
}

pub(crate) fn icon(px: u32, spec: &str) -> Option<tiny_skia::Pixmap> {
    use tiny_skia::{FillRule, Paint, Transform};
    let mut out = tiny_skia::Pixmap::new(px, px)?;
    let k = px as f32 / 100.;
    let mut panel = |x: f32, y: f32, w: f32, h: f32, r: f32, rgb: [u8; 3]| {
        if let Some(p) = crate::gfx::rrect(x * k, y * k, w * k, h * k, r * k) {
            let mut ink = Paint {
                anti_alias: true,
                ..Default::default()
            };
            ink.set_color_rgba8(rgb[2], rgb[1], rgb[0], 255);
            out.fill_path(&p, &ink, FillRule::Winding, Transform::identity(), None);
        }
    };
    panel(5., 11., 44., 33., 9., [74, 156, 236]);
    panel(5., 20., 90., 69., 12., [60, 142, 219]);
    panel(5., 24., 90., 62., 11., [113, 191, 247]);
    let colors = [[243, 249, 255], [36, 91, 169], [255, 208, 97], [63, 127, 205]];
    let seed = spec.bytes().fold(0usize, |n, c| n.wrapping_add(c as usize));
    for i in 0..4 {
        panel(
            28. + 25. * (i % 2) as f32,
            33. + 25. * (i / 2) as f32,
            20.,
            20.,
            5.,
            colors[(seed + i) % 4],
        );
    }
    Some(out)
}

pub(super) fn menu(owner: windows::Win32::Foundation::HWND, pinned: bool) -> MenuChange {
    use crate::menu::{Anchor, Entry};
    let mut pt = windows::Win32::Foundation::POINT::default();
    if unsafe { windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut pt) }.is_err() {
        return MenuChange::Dismissed;
    }
    let (_, dpi) = crate::display::cursor_work_area();
    let entries = [
        Entry::item(if pinned {
            "Remove from Dock"
        } else {
            "Pin folder to Dock"
        }),
        Entry::item("Rename folder"),
    ];
    match crate::menu::apps_popup(owner, &entries, Anchor::Point(pt.x, pt.y), dpi) {
        Some(0) => MenuChange::TogglePin,
        Some(1) => MenuChange::RenameFolder,
        _ => MenuChange::Dismissed,
    }
}
impl Apps {
    pub(crate) fn dock_groups(mut self, enabled: bool, folder: Option<String>) -> Self {
        self.folder_pins = enabled;
        self.requested_folder = folder;
        self.select_requested();
        self
    }

    pub(super) fn select_requested(&mut self) {
        if self.apps.is_empty() {
            return;
        }
        let Some(folder) = self.requested_folder.take() else {
            return;
        };
        let id = self
            .folders
            .iter()
            .position(|s| *s == folder)
            .map(|i| CATS.len() + i);
        // A catalog batch can contain only unrelated apps. Wait for a
        // member while showing My Apps, unless the user navigates away.
        self.set_cat(Some(id.filter(|id| self.cats.contains(id)).unwrap_or(MY_APPS)));
        if id.is_some() && self.cat == Some(MY_APPS) {
            self.requested_folder = Some(folder);
        }
    }

    pub(super) fn folder_members(&self, category: usize) -> Vec<String> {
        // Removable drives and a catalog still being scanned must not
        // leave unavailable members in a second folder after a rename.
        let Some(name) = category.checked_sub(CATS.len()).and_then(|i| self.folders.get(i)) else {
            return vec![];
        };
        let key = format!("folder:{name}");
        self.overrides
            .iter()
            .filter(|(_, id)| **id == key)
            .map(|(s, _)| s.clone())
            .collect()
    }

    pub(super) fn source_folder(&self, specs: &[String]) -> Option<String> {
        let id = self.overrides.get(specs.first()?)?;
        let name = id.strip_prefix("folder:")?;
        let selected = specs.iter().collect::<std::collections::BTreeSet<_>>();
        let current = self.overrides.iter().filter(|(_, v)| *v == id).map(|(s, _)| s);
        (selected.len() == specs.len() && current.eq(selected)).then(|| spec(name))
    }

    /// Commit the category map before asking the Dock to retarget a pin.
    /// On a failed write keep the text and editing mode so Enter can retry.
    pub(super) fn finish_naming(&mut self) -> Cmd {
        let Some(specs) = self.naming.take() else {
            return Cmd::None;
        };
        let old = self.source_folder(&specs);
        let key = format!("folder:{}", self.query.trim());
        let link = spec(self.query.trim());
        if !self.assign_group(&specs, Some(key)) {
            self.naming = Some(specs);
            return Cmd::None;
        }
        old.filter(|s| *s != link)
            .map_or(Cmd::None, |before| Cmd::RenameFolder(before, link))
    }

    pub(super) fn pin_target(&self, id: u32) -> Option<&str> {
        if !self.folder_pins
            || self.naming.is_some()
            || !self.query.is_empty()
            || !self.cat.is_some_and(|c| (CATS.len()..MY_APPS).contains(&c))
        {
            return None;
        }
        let i = self.app_of(id.checked_sub(ID_APP)? as usize)?;
        let target = self.apps.get(i)?.spec.as_str();
        (!target.starts_with("macdock:")).then_some(target)
    }
}

/// Read the isolated test preferences without starting a system catalog scan.
#[cfg(test)]
pub(crate) fn test_panel(
    entries: &[&str],
    area: windows::Win32::Foundation::RECT,
    dpi: f64,
    folder: Option<String>,
) -> (Apps, u32) {
    let mut a = Apps::with_preferences(false);
    a.apps = entries
        .iter()
        .map(|s| App {
            spec: s.to_string(),
            name: s.to_string(),
            icon: None,
        })
        .collect();
    a.sort_out();
    a.fit_work_area(area, dpi);
    (a.dock_groups(true, folder), ID_APP)
}

#[test]
fn folder_links_are_separate_from_apps_paths_and_case_folds() {
    for n in ["工具", "工具🧰", "Ab", "工具: Work", "A.exe"] {
        let link = spec(n);
        assert_eq!(name(&link).as_deref(), Some(n));
        assert_eq!(link, link.to_lowercase());
        assert!(icon(72, &link).unwrap().data().iter().any(|&b| b > 0));
    }
    assert_ne!(spec("A"), spec("a"));
    for bad in [
        "macdock:folder:",
        "macdock:folder:00",
        "macdock:folder:ab",
        "macdock:folder:工具",
        "shell:AppsFolder\\Test",
    ] {
        assert!(name(bad).is_none());
    }
}

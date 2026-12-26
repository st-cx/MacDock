//! Read-only, on-demand Windows taskbar import. Explorer keeps ordered PIDLs
//! in Taskband, including packaged apps without a .lnk. Fall back to the pin
//! directory if this undocumented format changes. No writes to Explorer.
use crate::{config::APPS_ITEM, shell};
use std::{collections::HashSet, path::PathBuf, sync::mpsc};
use windows::core::w;
use windows::Win32::{
    Foundation::{HWND, LPARAM, WPARAM},
    System::{
        Com::{CoInitializeEx, CoTaskMemFree, CoUninitialize, COINIT_APARTMENTTHREADED},
        Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_BINARY},
    },
    UI::{
        Shell::{
            SHGetNameFromIDList, SIGDN, SIGDN_DESKTOPABSOLUTEPARSING, SIGDN_FILESYSPATH, SIGDN_PARENTRELATIVEPARSING,
        },
        WindowsAndMessaging::PostMessageW,
    },
};

pub struct Pin {
    pub name: String,
    pub spec: String,
    pub selected: bool,
    pub icon: Option<tiny_skia::Pixmap>,
    pub existing: bool,
}

fn taskband() -> Option<Vec<u8>> {
    let key = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Taskband");
    let mut size = 0;
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key,
            w!("Favorites"),
            RRF_RT_REG_BINARY,
            None,
            None,
            Some(&mut size),
        )
        .ok()
        .ok()?;
        if !(7..=4 * 1024 * 1024).contains(&size) {
            return None;
        }
        let mut bytes = vec![0; size as usize];
        RegGetValueW(
            HKEY_CURRENT_USER,
            key,
            w!("Favorites"),
            RRF_RT_REG_BINARY,
            None,
            Some(bytes.as_mut_ptr().cast()),
            Some(&mut size),
        )
        .ok()
        .ok()?;
        bytes.truncate(size as usize);
        Some(bytes)
    }
}

// Each record has a tag, byte count, then a null-terminated ITEMIDLIST.
// Validate every component and bound the total before passing it to Shell.
fn pidls(mut data: &[u8]) -> Vec<&[u8]> {
    let mut lists = Vec::new();
    while data.len() >= 5 && data[0] == 0 && lists.len() < 256 {
        let len = u32::from_le_bytes(data[1..5].try_into().unwrap()) as usize;
        if !(4..=65536).contains(&len) || data.len() - 5 < len {
            break;
        }
        let list = &data[5..5 + len];
        data = &data[5 + len..];
        let mut part = list;
        while part.len() >= 2 {
            let n = u16::from_le_bytes([part[0], part[1]]) as usize;
            if n == 0 && part.len() == 2 && part.len() < list.len() {
                lists.push(list);
            }
            if n < 3 || n > part.len() - 2 {
                break;
            }
            part = &part[n..];
        }
    }
    lists
}

fn name(pidl: &[u8], kind: SIGDN) -> Option<String> {
    // ITEMIDLIST is packed. The terminating 0 and all byte lengths were checked above.
    unsafe {
        let p = SHGetNameFromIDList(pidl.as_ptr().cast(), kind).ok()?;
        let result = p.to_string().ok();
        CoTaskMemFree(Some(p.0.cast()));
        result.filter(|v| !v.is_empty())
    }
}

fn resolve(pidl: &[u8]) -> Option<String> {
    if let Some(path) = name(pidl, SIGDN_FILESYSPATH) {
        let file = PathBuf::from(&path);
        if file.is_absolute()
            && file
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("lnk") || e.eq_ignore_ascii_case("exe"))
            && file.is_file()
        {
            return Some(path);
        }
    }
    let parsing = name(pidl, SIGDN_DESKTOPABSOLUTEPARSING)?;
    // Windows 11 can return the bare AUMID for both parsing names.
    if !parsing.contains('!')
        && !parsing
            .to_ascii_lowercase()
            .starts_with("::{4234d49b-0245-4df3-b780-3893943456e1}\\")
        && !parsing.to_ascii_lowercase().starts_with("shell:appsfolder\\")
    {
        return None;
    }
    let id = name(pidl, SIGDN_PARENTRELATIVEPARSING)?;
    if id.contains(['\\', '/', ':', '\0']) {
        return None;
    }
    Some(format!("shell:AppsFolder\\{id}"))
}

fn keys(spec: &str) -> Vec<String> {
    let lower = spec.to_lowercase();
    let mut out = vec![lower.clone()];
    if lower.ends_with(".lnk") {
        let (id, profile) = shell::shortcut_identity(spec);
        if profile.is_none() {
            if let Some(id) = id.or_else(|| shell::item_aumid(spec)) {
                out.push(format!("shell:appsfolder\\{}", id.to_lowercase()));
            }
            if let Some(target) = shell::link_target(spec) {
                out.push(target.to_lowercase());
            }
        }
    } else if lower.starts_with("shell:appsfolder\\") {
        if let Some(target) = shell::link_target(spec) {
            out.push(target.to_lowercase());
        }
    }
    out
}

fn scan(current: &[String]) -> Vec<Pin> {
    let mut specs: Vec<_> = taskband()
        .map(|bytes| pidls(&bytes).into_iter().filter_map(resolve).collect())
        .unwrap_or_default();
    if let Some(root) = std::env::var_os("APPDATA") {
        let folder = PathBuf::from(root).join(r"Microsoft\Internet Explorer\Quick Launch\User Pinned\TaskBar");
        let mut extra: Vec<_> = std::fs::read_dir(folder)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("lnk")) && p.is_file())
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        extra.sort();
        specs.extend(extra);
    }
    let mut seen = HashSet::new();
    let existing: HashSet<_> = current.iter().flat_map(|s| keys(s)).collect();
    specs
        .into_iter()
        .filter(|s| seen.insert(s.to_lowercase()))
        .take(256)
        .map(|spec| {
            let existing = keys(&spec).iter().any(|k| existing.contains(k));
            let name = shell::display_name(&spec).unwrap_or_else(|| spec.rsplit('\\').next().unwrap_or(&spec).into());
            let icon = shell::icon(&spec, 64)
                .map(|p| crate::tile::native(p, 64))
                .or_else(|| crate::gfx::monogram(&name, 64));
            Pin {
                name,
                spec,
                icon,
                existing,
                selected: true,
            }
        })
        .collect()
}

pub fn start(owner: HWND, current: Vec<String>) -> mpsc::Receiver<Vec<Pin>> {
    let (tx, rx) = mpsc::channel();
    let hwnd = owner.0 as isize;
    let _ = std::thread::Builder::new()
        .name("taskbar-pins".into())
        .spawn(move || unsafe {
            let init = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
            let rows = scan(&current);
            if init {
                CoUninitialize();
            }
            if tx.send(rows).is_ok() {
                let _ = PostMessageW(HWND(hwnd as *mut _), crate::flyout::WM_FLY_DATA, WPARAM(0), LPARAM(0));
            }
        });
    rx
}

pub fn selected(current: &[String], rows: &[Pin], replace: bool) -> Option<Vec<String>> {
    let mut result = if replace { vec![] } else { current.to_vec() };
    for p in rows.iter().filter(|p| p.selected && (replace || !p.existing)) {
        if !result.iter().any(|s| shell::eq_ic(s, &p.spec)) {
            result.push(p.spec.clone());
        }
    }
    if result.is_empty() {
        return None;
    }
    if replace && current.iter().any(|s| s == APPS_ITEM) {
        result.insert(1, APPS_ITEM.to_owned());
    }
    (result != current).then_some(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounds_and_order() {
        let data = [0, 5, 0, 0, 0, 3, 0, 1, 0, 0, 0, 6, 0, 0, 0, 4, 0, 2, 3, 0, 0, 255];
        assert_eq!(pidls(&data), [&data[5..10], &data[15..21]]);
        for n in 0..data.len() {
            let _ = pidls(&data[..n]);
        }
        for i in 0..data.len() {
            let mut mutated = data;
            mutated[i] = 255;
            for item in pidls(&mutated) {
                assert!(item.ends_with(&[0, 0]));
            }
        }
        assert!(pidls(&[0, 5, 0, 0, 0, 5, 0, 1, 0, 0]).is_empty());
    }
    #[test]
    fn merge_keeps_the_apps_button_and_never_erases_on_empty() {
        let pin = |s: &str, selected, existing| Pin {
            spec: s.into(),
            selected,
            existing,
            icon: None,
            name: String::new(),
        };
        let mut rows = vec![pin("a", true, true), pin("b", false, false), pin("c", true, false)];
        let current = vec!["A".into(), APPS_ITEM.into(), "d".into()];
        assert_eq!(selected(&current, &rows, false).unwrap(), ["A", APPS_ITEM, "d", "c"]);
        assert_eq!(selected(&current, &rows, true).unwrap(), ["a", APPS_ITEM, "c"]);
        for r in &mut rows {
            r.selected = false;
        }
        assert!(selected(&current, &rows, true).is_none());
    }
    #[test]
    #[ignore = "read-only local Windows taskbar"]
    fn read_local_pins() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        let data = taskband().unwrap_or_default();
        let rows = scan(&[]);
        let count = pidls(&data).len();
        println!(
            "records={count} resolved={} packaged={} icons={}",
            rows.len(),
            rows.iter().filter(|r| r.spec.starts_with("shell:")).count(),
            rows.iter().filter(|r| r.icon.is_some()).count()
        );
        assert!(rows.iter().all(|r| !r.spec.is_empty() && !r.name.is_empty()));
    }
}

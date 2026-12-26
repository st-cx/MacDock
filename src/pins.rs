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

fn taskbar_links() -> Vec<String> {
    let Some(root) = std::env::var_os("APPDATA") else {
        return vec![];
    };
    let folder = PathBuf::from(root).join(r"Microsoft\Internet Explorer\Quick Launch\User Pinned\TaskBar");
    let mut links: Vec<_> = std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|t| t.is_file()))
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("lnk")))
        .filter_map(|p| p.into_os_string().into_string().ok())
        .take(256)
        .collect();
    links.sort();
    links
}

fn profile_id(exe: &str, id: &str) -> bool {
    let Some(name) = std::path::Path::new(exe).file_name().and_then(|s| s.to_str()) else {
        return false;
    };
    if !["chrome.exe", "msedge.exe", "brave.exe", "vivaldi.exe"]
        .iter()
        .any(|v| shell::eq_ic(v, name))
    {
        return false;
    }
    let Some((_, suffix)) = id.rsplit_once('.') else {
        return false;
    };
    let suffix = suffix.to_ascii_lowercase();
    suffix == "default"
        || suffix
            .strip_prefix("profile")
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|v| v.is_ascii_digit()))
}

#[derive(Clone, Debug)]
pub(crate) struct ProfilePin {
    pub path: String,
    pub directory: String,
    id: String,
    exe: String,
}

// A Chromium window's AppID need not be registered in AppsFolder. Preserve the
// actual link (icon and extra switches) instead of constructing a command.
fn profile_links(paths: &[String]) -> Vec<ProfilePin> {
    paths
        .iter()
        .filter(|path| path.to_ascii_lowercase().ends_with(".lnk"))
        .filter_map(|path| {
            let (Some(id), Some(directory)) = shell::shortcut_identity(path) else {
                return None;
            };
            let exe = shell::link_target(path)?;
            if !profile_id(&exe, &id) || !shell::eq_ic(id.rsplit('.').next()?, &directory.replace(' ', "")) {
                return None;
            }
            Some(ProfilePin {
                id,
                directory,
                exe,
                path: path.clone(),
            })
        })
        .collect()
}

fn prefer_profile_links(specs: Vec<String>) -> Vec<String> {
    let mut aliases = std::collections::HashMap::<String, Option<String>>::new();
    if specs
        .iter()
        .any(|s| s.get(..17).is_some_and(|p| shell::eq_ic(p, r"shell:AppsFolder\")))
    {
        for link in profile_links(&specs) {
            let alias = format!(r"shell:appsfolder\{}", link.id.to_lowercase());
            let found = aliases.entry(alias).or_insert_with(|| Some(link.path.clone()));
            if found.as_ref().is_some_and(|prev| !shell::eq_ic(prev, &link.path)) {
                *found = None;
            }
        }
    }
    let mut seen = HashSet::new();
    specs
        .into_iter()
        .filter_map(|s| {
            let path = match aliases.get(&s.to_lowercase()) {
                Some(link) => link.clone()?, // ambiguous: show the actual links separately
                None => s,
            };
            seen.insert(path.to_lowercase()).then_some(path)
        })
        .collect()
}

fn matching_link<'a>(links: &'a [ProfilePin], exe: &str, id: &str) -> Option<&'a ProfilePin> {
    let mut matches = links
        .iter()
        .filter(|p| shell::eq_ic(exe, &p.exe) && shell::eq_ic(id, &p.id));
    let first = matches.next()?;
    matches.next().is_none().then_some(first)
}

#[derive(Default)]
struct Profiles {
    links: Vec<ProfilePin>,
    pending: Option<mpsc::Receiver<Vec<ProfilePin>>>,
    last: Option<std::time::Instant>,
}

impl Profiles {
    fn refresh(&mut self) {
        if let Some(rx) = self.pending.take() {
            match rx.try_recv() {
                Ok(rows) => self.links = rows,
                Err(mpsc::TryRecvError::Empty) => self.pending = Some(rx),
                Err(mpsc::TryRecvError::Disconnected) => {}
            }
        }
        if self.pending.is_some() || self.last.is_some_and(|t| t.elapsed().as_secs() < 60) {
            return;
        }
        self.last = Some(std::time::Instant::now());
        let (tx, rx) = mpsc::channel();
        self.pending = Some(rx);
        let _ = std::thread::Builder::new()
            .name("profile-pins".into())
            .spawn(move || unsafe {
                if CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() {
                    let links = profile_links(&taskbar_links());
                    CoUninitialize();
                    let _ = tx.send(links);
                }
            });
    }
}

/// The regular Dock refresh collects completed results. No blocking Shell
/// enumeration on the UI thread, no polling thread when the browser is closed.
pub(crate) fn running_link(exe: &str, id: &str) -> Option<ProfilePin> {
    if !profile_id(exe, id) {
        return None;
    }
    thread_local! {
        static CACHE: std::cell::RefCell<Profiles> = Default::default();
    }
    CACHE.with(|c| {
        let mut cache = c.borrow_mut();
        cache.refresh();
        matching_link(&cache.links, exe, id).cloned()
    })
}

fn scan(current: &[String]) -> Vec<Pin> {
    let mut specs: Vec<_> = taskband()
        .map(|bytes| pidls(&bytes).into_iter().filter_map(resolve).collect())
        .unwrap_or_default();
    specs.extend(taskbar_links());
    let existing: HashSet<_> = current.iter().flat_map(|s| keys(s)).collect();
    prefer_profile_links(specs)
        .into_iter()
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

#[cfg(test)]
fn profile_test_link(path: &std::path::Path, target: &str, args: &str, id: &str, icon: Option<&str>) {
    use windows::{
        core::{Interface, PCWSTR, PROPVARIANT},
        Win32::{
            Storage::EnhancedStorage::PKEY_AppUserModel_ID,
            System::Com::{CoCreateInstance, IPersistFile, CLSCTX_INPROC_SERVER},
            UI::Shell::{IShellLinkW, PropertiesSystem::IPropertyStore, ShellLink},
        },
    };
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).unwrap();
        link.SetPath(PCWSTR(shell::wide(target).as_ptr())).unwrap();
        link.SetArguments(PCWSTR(shell::wide(args).as_ptr())).unwrap();
        if let Some(ico) = icon {
            link.SetIconLocation(PCWSTR(shell::wide(ico).as_ptr()), 0).unwrap();
        }
        let store: IPropertyStore = link.cast().unwrap();
        store.SetValue(&PKEY_AppUserModel_ID, &PROPVARIANT::from(id)).unwrap();
        store.Commit().unwrap();
        let save: IPersistFile = link.cast().unwrap();
        save.Save(PCWSTR(shell::wide(path.to_str().unwrap()).as_ptr()), true)
            .unwrap();
    }
}

#[test]
fn chrome_pins_keep_their_profile_arguments_and_distinct_icons() {
    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            unsafe { CoUninitialize() };
        }
    }
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
    }
    let _com = Apartment;
    let dir = PathBuf::from(crate::config::dir()).join("profile-fixture");
    std::fs::create_dir_all(&dir).unwrap();
    // An inert target suffices. Never launch any file or touch the real taskbar.
    let target = dir.join("chrome.exe");
    std::fs::write(&target, []).unwrap();
    let exe = target.to_str().unwrap();
    let ico = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/icon-sizes.ico");
    let ico = ico.to_str().unwrap();
    let first = dir.join("Personal.lnk");
    let second = dir.join("测试 Profile 1.lnk");
    let id_a = "Chrome.Test.Default";
    let id_b = "Chrome.Test.Profile1";
    profile_test_link(&first, exe, "--profile-directory=Default", id_a, None);
    profile_test_link(&second, exe, r#"--profile-directory="Profile 1""#, id_b, Some(ico));
    let a = first.to_str().unwrap().to_owned();
    let b = second.to_str().unwrap().to_owned();
    let alias_b = format!(r"shell:AppsFolder\{id_b}");
    let links = prefer_profile_links(vec![alias_b, a.clone(), b.clone(), b.clone()]);
    assert_eq!(links, [b.clone(), a.clone()]);
    let known = profile_links(&links);
    let (tx, rx) = mpsc::channel();
    let mut cache = Profiles {
        links: Vec::new(),
        pending: Some(rx),
        last: Some(std::time::Instant::now()),
    };
    cache.refresh();
    assert!(cache.pending.is_some() && cache.links.is_empty());
    tx.send(known.clone()).unwrap();
    cache.refresh();
    assert!(cache.pending.is_none());
    assert_eq!(matching_link(&cache.links, exe, id_b).unwrap().directory, "Profile 1");
    assert_eq!(matching_link(&known, exe, id_a).unwrap().path, a);
    assert_eq!(matching_link(&known, exe, id_b).unwrap().path, b);
    assert!(matching_link(&known, "different.exe", id_b).is_none());
    assert!(matching_link(&known, exe, "Chrome.Test.Profile2").is_none());
    assert_eq!(shell::shortcut_identity(&b).1.as_deref(), Some("Profile 1"));
    let custom = crate::gfx::image_file(ico, 64).unwrap();
    assert!(shell::icon(&b, 64).is_some_and(|img| img.data() == custom.data()));
    let another = dir.join("Other.lnk");
    profile_test_link(
        &another,
        exe,
        r#"--profile-directory="Profile 1" --incognito"#,
        id_b,
        None,
    );
    let ambiguous = vec![b, another.to_string_lossy().into_owned()];
    assert!(matching_link(&profile_links(&ambiguous), exe, id_b).is_none());
    let mut input = ambiguous.clone();
    input.push(format!(r"shell:AppsFolder\{id_b}"));
    assert_eq!(prefer_profile_links(input), ambiguous);
}

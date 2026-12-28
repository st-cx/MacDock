//! Shell glue: app windows, process identity, display names, icons, launching and activation.
//! A port of Shell.cs, same rules for which windows count as apps.

use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::size_of;

use tiny_skia::{IntSize, Pixmap};
use windows::core::{Interface, BSTR, PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, SIZE};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows::Win32::Graphics::Gdi::{DeleteObject, GetObjectW, BITMAP, HBITMAP};
use windows::Win32::Storage::EnhancedStorage::{PKEY_AppUserModel_ID, PKEY_AppUserModel_RelaunchCommand, PKEY_Link_TargetParsingPath};
use windows::Win32::Storage::Packaging::Appx::GetApplicationUserModelId;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Threading::{
    GetCurrentProcessId, GetCurrentThreadId, OpenProcess, QueryFullProcessImageNameW, AttachThreadInput,
    PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{SendInput, INPUT};
use windows::Win32::UI::Shell::PropertiesSystem::{
    IPropertyStore, SHGetPropertyStoreForWindow, SHGetPropertyStoreFromParsingName, GPS_DEFAULT, PROPERTYKEY,
};
use windows::Win32::UI::Shell::{
    IExtractIconW, IShellItem, IShellItemImageFactory, SHCreateItemFromParsingName, ShellExecuteW, BHID_SFUIObject,
    SIGDN_NORMALDISPLAY, SIIGBF_BIGGERSIZEOK, SIIGBF_ICONONLY,
};
use windows::Win32::UI::WindowsAndMessaging::*;

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

fn from_wide(buf: &[u16]) -> String {
    let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..n])
}

pub fn eq_ic(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

// ------------------------------------------------------------------ property stores

fn read_string(ps: &IPropertyStore, key: &PROPERTYKEY) -> Option<String> {
    unsafe {
        let pv = ps.GetValue(key).ok()?;
        let s = BSTR::try_from(&pv).ok()?.to_string();
        (!s.is_empty()).then_some(s)
    }
}

fn store_string(parsing: &str, key: &PROPERTYKEY) -> Option<String> {
    unsafe {
        let w = wide(parsing);
        let ps: IPropertyStore = SHGetPropertyStoreFromParsingName(PCWSTR(w.as_ptr()), None, GPS_DEFAULT).ok()?;
        read_string(&ps, key)
    }
}

pub fn link_target(parsing: &str) -> Option<String> {
    store_string(parsing, &PKEY_Link_TargetParsingPath)
}
pub fn item_aumid(parsing: &str) -> Option<String> {
    store_string(parsing, &PKEY_AppUserModel_ID)
}

/// Extract Chromium's explicitly selected profile directory from launch arguments.
fn profile_directory(args: &str) -> Option<String> {
    let mut args = args.trim().chars().peekable();
    while args.peek().is_some() {
        while args.peek().is_some_and(|c| c.is_whitespace()) { args.next(); }
        let mut token = String::new();
        let mut quote = None;
        while let Some(&c) = args.peek() {
            if let Some(q) = quote {
                args.next();
                if c == q { quote = None; } else { token.push(c); }
            } else if c == '"' || c == '\'' {
                quote = Some(c);
                args.next();
            } else if c.is_whitespace() {
                break;
            } else {
                token.push(c);
                args.next();
            }
        }
        if let Some((key, value)) = token.split_once('=') {
            if key.eq_ignore_ascii_case("--profile-directory") && !value.is_empty() {
                return Some(value.to_string());
            }
        }
    }
    None
}

#[cfg(test)]
mod profile_argument_tests {
    #[test]
    fn extracts_chromium_profile_argument() {
        assert_eq!(super::profile_directory(r#"--profile-directory="Profile 1" --no-first-run"#).as_deref(), Some("Profile 1"));
        assert_eq!(super::profile_directory("--profile-directory=Default").as_deref(), Some("Default"));
        assert_eq!(super::profile_directory("--incognito").as_deref(), None);
    }
}

/// Read a shortcut's app identity and browser profile, if explicitly set in its arguments.
pub fn shortcut_identity(parsing: &str) -> (Option<String>, Option<String>) {
    use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
    use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};

    unsafe {
        let Ok(link) = CoCreateInstance::<_, IShellLinkW>(&ShellLink, None, CLSCTX_INPROC_SERVER) else {
            return (None, None);
        };
        let w = wide(parsing);
        let Ok(persist) = link.cast::<windows::Win32::System::Com::IPersistFile>() else {
            return (None, None);
        };
        if persist.Load(PCWSTR(w.as_ptr()), windows::Win32::System::Com::STGM_READ).is_err() {
            return (None, None);
        }
        let aumid = link.cast::<IPropertyStore>().ok().and_then(|store| read_string(&store, &PKEY_AppUserModel_ID));
        let mut args = [0u16; 2048];
        let args = link.GetArguments(&mut args).ok().map(|_| from_wide(&args));
        (aumid, args.as_deref().and_then(profile_directory))
    }
}

pub fn window_identity(h: HWND) -> (Option<String>, Option<String>) {
    #[cfg(test)]
    IDENTITY_QUERIES.set(IDENTITY_QUERIES.get() + 1);
    unsafe {
        let Ok(ps) = SHGetPropertyStoreForWindow::<_, IPropertyStore>(h) else { return (None, None) };
        (read_string(&ps, &PKEY_AppUserModel_ID), read_string(&ps, &PKEY_AppUserModel_RelaunchCommand))
    }
}

pub fn window_aumid(h: HWND) -> Option<String> {
    window_identity(h).0
}

pub fn display_name(parsing: &str) -> Option<String> {
    unsafe {
        let w = wide(parsing);
        let item: IShellItem = SHCreateItemFromParsingName(PCWSTR(w.as_ptr()), None).ok()?;
        let p = item.GetDisplayName(SIGDN_NORMALDISPLAY).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const c_void));
        s.filter(|s| !s.trim().is_empty())
    }
}

// ------------------------------------------------------------------ icons

/// The shell's own icon for anything parseable (shell:AppsFolder\…, .lnk, .exe), as premultiplied BGRA.
/// Shrunk to `max_px` so the cache holds what is drawn, not 256 px originals.
pub fn icon(parsing: &str, max_px: u32) -> Option<Pixmap> {
    unsafe {
        let w = wide(parsing);
        let item: IShellItem = SHCreateItemFromParsingName(PCWSTR(w.as_ptr()), None).ok()?;
        // Prefer native resources: the image factory can pad a small preview inside a bordered canvas.
        if let Some(pm) = resource_icon(&item, parsing, max_px) {
            return Some(pm);
        }
        let f: IShellItemImageFactory = item.cast().ok()?;
        let ask = if max_px > 128 { 256 } else { 128 };
        let hbm = f.GetImage(SIZE { cx: ask, cy: ask }, SIIGBF_ICONONLY | SIIGBF_BIGGERSIZEOK).ok()?;
        let pm = hbitmap_pixels(hbm);
        let _ = DeleteObject(hbm);
        let pm = pm?;
        if pm.width() <= max_px {
            return Some(pm);
        }
        let mut small = Pixmap::new(max_px, max_px)?;
        let s = max_px as f32 / pm.width() as f32;
        small.draw_pixmap(
            0,
            0,
            pm.as_ref(),
            &tiny_skia::PixmapPaint { quality: tiny_skia::FilterQuality::Bicubic, ..Default::default() },
            tiny_skia::Transform::from_scale(s, s),
            None,
        );
        Some(small)
    }
}

/// Use a packaged logo or the icon group specified by the shell item.
unsafe fn resource_icon(item: &IShellItem, parsing: &str, max_px: u32) -> Option<Pixmap> {
    let x: IExtractIconW = item.BindToHandler(None, &BHID_SFUIObject).ok()?;
    let mut buf = [0u16; 1024];
    let (mut idx, mut flags) = (0i32, 0u32);
    x.GetIconLocation(0, &mut buf, &mut idx, &mut flags).ok()?;
    let loc = from_wide(&buf);
    let lower = loc.to_ascii_lowercase();
    if let Some(cut) = lower.rfind(".png").filter(|&i| {
        let suffix = &lower[i + 4..];
        suffix.is_empty() || suffix.starts_with('-')
    }) {
        return best_logo(&loc[..cut + 4], max_px).and_then(|p| crate::gfx::image_file(&p, max_px));
    }
    if !(lower.ends_with(".exe") || lower.ends_with(".dll") || lower.ends_with(".ico")) {
        return None;
    }
    // With GIL_NOTFILENAME the index can be a shell cache token. Only use group zero
    // when the returned location is the executable this item actually launches.
    if flags & windows::Win32::UI::Shell::GIL_NOTFILENAME != 0 {
        let target = parsing.strip_prefix(r"shell:AppsFolder\").unwrap_or(parsing);
        if !lower.ends_with(".exe") || !(loc.eq_ignore_ascii_case(target)
            || link_target(parsing).is_some_and(|exe| loc.eq_ignore_ascii_case(&exe))) {
            return None;
        }
        idx = 0;
    }
    let px = max_px.clamp(1, 256);
    let mut hicon = HICON::default();
    let result = windows::Win32::UI::Shell::SHDefExtractIconW(PCWSTR(buf.as_ptr()), idx, 0, Some(&mut hicon), None, px);
    if hicon.0.is_null() { return None; }
    let image = result.ok().ok().and_then(|_| crate::gfx::icon_pixmap(hicon, px));
    let _ = DestroyIcon(hicon);
    image
}

/// Pick the best MRT variant of `stem.png`: transparent ("unplated") target sizes first, then scales.
/// Prefers the smallest image at least `want` px wide, else the largest one there is.
fn best_logo(png: &str, want: u32) -> Option<String> {
    let path = std::path::Path::new(png);
    let dir = path.parent()?;
    let stem = path.file_stem()?.to_str()?.to_ascii_lowercase();
    // nominal size from names like Square44x44Logo; plain logos are taken as 44
    let base: u32 = stem
        .find('x')
        .and_then(|i| {
            let d: String = stem[..i].chars().rev().take_while(|c| c.is_ascii_digit()).collect();
            d.chars().rev().collect::<String>().parse().ok()
        })
        .unwrap_or(44);
    let mut best: Option<(bool, bool, u32, String)> = None; // (big enough, unplated, size, path)
    for e in std::fs::read_dir(dir).ok()?.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        let n = name.to_ascii_lowercase();
        if !n.ends_with(".png") || !(n.starts_with(&format!("{stem}.")) ) || n.contains("contrast") || n.contains("lightunplated") {
            continue;
        }
        let quals = n.get(stem.len() + 1..n.len() - 4).unwrap_or("");
        let num = |key: &str| -> Option<u32> {
            let i = quals.find(key)? + key.len();
            quals[i..].chars().take_while(|c| c.is_ascii_digit()).collect::<String>().parse().ok()
        };
        let size = num("targetsize-").or_else(|| num("scale-").map(|s| base * s / 100)).unwrap_or(base);
        let unplated = quals.contains("unplated");
        let cand = (size >= want, unplated, size, e.path().to_string_lossy().to_string());
        let better = match &best {
            None => true,
            Some(b) => match (cand.0, b.0) {
                (true, false) => true,
                (false, true) => false,
                (true, true) => (cand.2, !cand.1) < (b.2, !b.1),
                (false, false) => (cand.2, cand.1) > (b.2, b.1),
            },
        };
        if better {
            best = Some(cand);
        }
    }
    best.map(|b| b.3)
}

/// The image factory hands back a premultiplied 32 bpp DIB, usually bottom-up.
unsafe fn hbitmap_pixels(hbm: HBITMAP) -> Option<Pixmap> {
    let mut bm = BITMAP::default();
    if GetObjectW(hbm, size_of::<BITMAP>() as i32, Some(&mut bm as *mut _ as *mut c_void)) == 0
        || bm.bmBits.is_null()
        || bm.bmBitsPixel != 32
    {
        return None;
    }
    let (w, h, stride) = (bm.bmWidth as usize, bm.bmHeight.unsigned_abs() as usize, bm.bmWidthBytes as usize);
    let mut v = vec![0u8; w * h * 4];
    let src = bm.bmBits as *const u8;
    for y in 0..h {
        let sy = if bm.bmHeight > 0 { h - 1 - y } else { y };
        std::ptr::copy_nonoverlapping(src.add(sy * stride), v.as_mut_ptr().add(y * w * 4), w * 4);
    }
    // some icons come back with colour above alpha; clamp so the premultiplied invariant holds
    for p in v.chunks_exact_mut(4) {
        let a = p[3];
        p[0] = p[0].min(a);
        p[1] = p[1].min(a);
        p[2] = p[2].min(a);
    }
    Pixmap::from_vec(v, IntSize::from_wh(w as u32, h as u32)?)
}

// ------------------------------------------------------------------ windows

#[derive(Clone)]
pub struct AppWindow {
    pub hwnd: HWND,
    pub pid: u32,
    pub exe: Option<String>,
    pub aumid: Option<String>,
    pub window_aumid: Option<String>,
    pub profile_directory: Option<String>,
    /// the command the window says starts another one like it (System.AppUserModel.RelaunchCommand)
    pub relaunch: Option<String>,
    pub title: String,
}

// Long-lived menu and tray instances can resolve processes without ever
// enumerating windows. Bound this cache at insertion, not in app_windows().
const PROCESS_LIMIT: usize = 384;

pub(crate) struct RecentPids<T>(HashMap<u32, (std::time::Instant, T)>);

impl<T> Default for RecentPids<T> {
    fn default() -> Self { Self(HashMap::new()) }
}

impl<T> RecentPids<T> {
    pub(crate) fn get(&self, pid: u32, now: std::time::Instant) -> Option<&T> {
        let (at, value) = self.0.get(&pid)?;
        // Spread refreshes for many windows first seen on a single pass.
        let lifetime = std::time::Duration::from_millis(30_000 + u64::from(pid % 4096));
        (now.saturating_duration_since(*at) < lifetime).then_some(value)
    }

    pub(crate) fn insert(&mut self, pid: u32, now: std::time::Instant, value: T) {
        if self.0.len() >= PROCESS_LIMIT && !self.0.contains_key(&pid) {
            if let Some((&oldest, _)) = self.0.iter().min_by_key(|(_, (at, _))| *at) {
                self.0.remove(&oldest);
            }
        }
        self.0.insert(pid, (now, value));
    }
}

struct WindowIdentity {
    pid: u32,
    first: std::time::Instant,
    queried: std::time::Instant,
    seen: std::time::Instant,
    aumid: Option<String>,
    relaunch: Option<String>,
}

impl WindowIdentity {
    fn fresh(&self, now: std::time::Instant) -> bool {
        // A new Chrome window may set its per-profile AUMID after showing.
        // Preserve early retries, but coalesce repeated scans in one burst.
        let young = now.saturating_duration_since(self.first).as_secs() < 6;
        let gap = std::time::Duration::from_millis(if young { 200 } else { 5000 });
        now.saturating_duration_since(self.queried) < gap
    }
}

#[derive(Default)]
pub struct Shell {
    procs: RecentPids<(Option<String>, Option<String>)>,
    idents: HashMap<isize, WindowIdentity>,
}

impl Shell {
    pub fn process_info(&mut self, pid: u32) -> (Option<String>, Option<String>) {
        let now = std::time::Instant::now();
        if let Some(c) = self.procs.get(pid, now) {
            return c.clone();
        }
        let mut r = (None, None);
        unsafe {
            if let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
                let mut buf = [0u16; 1024];
                let mut n = buf.len() as u32;
                if QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut n).is_ok() {
                    r.0 = Some(from_wide(&buf[..n as usize]));
                }
                let mut ab = [0u16; 512];
                let mut len = ab.len() as u32;
                if GetApplicationUserModelId(h, &mut len, PWSTR(ab.as_mut_ptr())).is_ok() {
                    r.1 = Some(from_wide(&ab));
                }
                let _ = CloseHandle(h);
            }
        }
        self.procs.insert(pid, now, r.clone());
        r
    }

    /// Top-level windows that would get a taskbar button, in z-order (front first).
    pub fn app_windows(&mut self) -> Vec<AppWindow> {
        self.collect_windows(true, false, None)
    }

    pub fn overview_windows(all_spaces:bool) -> Vec<AppWindow> {
        Self::default().collect_windows(false, all_spaces, None)
    }

    // The desktop already remembers the original Z order. Validate just that
    // set on return, without enumerating unrelated windows or copying titles.
    pub(crate) fn desktop_restore_target(h: HWND, expected_pid: u32) -> bool {
        Self::restorable(h, expected_pid, std::process::id())
    }

    fn restorable(h: HWND, expected_pid: u32, me: u32) -> bool {
        expected_pid != 0 && unsafe { IsIconic(h) }.as_bool()
            && Self::candidate(h, me, Some(expected_pid), false).is_some()
            && unsafe { GetWindowTextLengthW(h) } > 0 && Self::app_class(h).is_some()
    }

    fn candidate(h: HWND, me: u32, only: Option<u32>, all_spaces: bool) -> Option<u32> {
        unsafe {
            if !IsWindowVisible(h).as_bool() { return None; }
            let ex = GetWindowLongPtrW(h, GWL_EXSTYLE) as u32;
            if ex & WS_EX_APPWINDOW.0 == 0 && (ex & WS_EX_TOOLWINDOW.0 != 0
                || GetWindow(h, GW_OWNER).is_ok_and(|owner| !owner.is_invalid())) {
                return None;
            }
            let pid = window_pid(h);
            if pid == 0 || pid == me || only.is_some_and(|target| pid != target) { return None; }
            let mut cloaked = 0u32;
            if DwmGetWindowAttribute(h, DWMWA_CLOAKED, &mut cloaked as *mut _ as *mut c_void, 4).is_ok()
                && cloaked != 0 && !(all_spaces && cloaked == 2) {
                return None;
            }
            Some(pid)
        }
    }

    /// None for shell surfaces. Otherwise return whether the process hosts
    /// an application frame requiring packaged-app identity resolution.
    fn app_class(h: HWND) -> Option<bool> {
        let mut buf = [0u16; 256];
        let n = unsafe { GetClassNameW(h, &mut buf) } as usize;
        let is = |name: &str| n == name.len() && buf[..n].iter().copied().eq(name.encode_utf16());
        if n == 0 || is("Progman") || is("WorkerW") || is("Shell_TrayWnd")
            || is("Shell_SecondaryTrayWnd") || is("Windows.UI.Core.CoreWindow") {
            return None;
        }
        Some(is("ApplicationFrameWindow"))
    }

    /// Destructive menu actions need a fresh identity, including a browser
    /// profile assigned just after launch. Avoid querying unrelated apps.
    pub fn windows_for_quit(pid: u32) -> Vec<AppWindow> {
        if pid == 0 { return Vec::new(); }
        Self::default().collect_windows(true, false, Some(pid))
    }

    fn collect_windows(&mut self, identity: bool, all_spaces: bool, only: Option<u32>) -> Vec<AppWindow> {
        let now = std::time::Instant::now();
        let mut all: Vec<HWND> = Vec::new();
        unsafe extern "system" fn collect(h: HWND, l: LPARAM) -> windows::Win32::Foundation::BOOL {
            (*(l.0 as *mut Vec<HWND>)).push(h);
            true.into()
        }
        unsafe {
            let _ = EnumWindows(Some(collect), LPARAM(&mut all as *mut _ as isize));
        }
        let me = unsafe { GetCurrentProcessId() };
        let mut out = Vec::new();
        for h in all {
            unsafe {
                let Some(pid) = Self::candidate(h, me, only, all_spaces) else { continue };
                let mut tb = [0u16; 512];
                let tn = GetWindowTextW(h, &mut tb);
                if tn <= 0 {
                    continue;
                }
                let Some(frame) = Self::app_class(h) else { continue };
                let title = String::from_utf16_lossy(&tb[..tn as usize]);
                if !identity {
                    out.push(AppWindow { hwnd:h, pid,title,exe:None,aumid:None,window_aumid:None,
                        profile_directory:None,relaunch:None });
                    continue;
                }
                let (mut exe, paumid) = self.process_info(pid);
                if exe.as_deref().is_some_and(crate::apps::dock_test_binary) {continue;}
                let (waumid, window_relaunch) = self.identity(h, pid, now);
                let mut aumid = waumid.clone().or(paumid);
                if frame {
                    // the real app lives in a child CoreWindow owned by another process
                    let mut inner = (pid, 0u32);
                    unsafe extern "system" fn child(c: HWND, l: LPARAM) -> windows::Win32::Foundation::BOOL {
                        let st = &mut *(l.0 as *mut (u32, u32));
                        let mut cp = 0u32;
                        GetWindowThreadProcessId(c, Some(&mut cp));
                        if cp != st.0 {
                            st.1 = cp;
                            return false.into();
                        }
                        true.into()
                    }
                    let _ = EnumChildWindows(h, Some(child), LPARAM(&mut inner as *mut _ as isize));
                    if inner.1 != 0 {
                        let ip = self.process_info(inner.1);
                        exe = ip.0;
                        aumid = aumid.or(ip.1);
                    }
                    if aumid.is_none() {
                        continue;
                    }
                }
                let profile_directory = window_relaunch.as_deref().and_then(profile_directory);
                out.push(AppWindow { hwnd: h, pid, exe, aumid, window_aumid: waumid, profile_directory, relaunch: window_relaunch, title });
            }
        }
        // Each query marks the entry with this pass's timestamp. No second
        // list of HWNDs or quadratic membership scan on the UI thread.
        self.idents.retain(|_, entry| entry.seen == now);
        out
    }

    fn identity(&mut self, h: HWND, pid: u32, now: std::time::Instant) -> (Option<String>, Option<String>) {
        self.identity_with(h, pid, now, || {
            if unsafe { IsHungAppWindow(h) }.as_bool() { None } else { Some(window_identity(h)) }
        })
    }

    fn identity_with(&mut self, h: HWND, pid: u32, now: std::time::Instant,
        query: impl FnOnce() -> Option<(Option<String>, Option<String>)>) -> (Option<String>, Option<String>) {
        let key = h.0 as isize;
        if let Some(e) = self.idents.get_mut(&key).filter(|e| e.pid == pid) {
            e.seen = now;
            if !e.fresh(now) {
                if let Some((aumid, relaunch)) = query() {
                    e.queried = now;
                    e.aumid = aumid;
                    e.relaunch = relaunch;
                }
            }
            return (e.aumid.clone(), e.relaunch.clone());
        }
        // A handle reused by a new PID must never inherit the old app's
        // identity, even if the replacement is currently unresponsive.
        let Some((aumid, relaunch)) = query() else {
            self.idents.remove(&key);
            return (None, None);
        };
        self.idents.insert(key, WindowIdentity {
            pid, first: now, queried: now, seen: now,
            aumid: aumid.clone(), relaunch: relaunch.clone(),
        });
        (aumid, relaunch)
    }
}

pub fn friendly_name(exe: Option<&str>, aumid: Option<&str>, fallback: &str) -> String {
    if let Some(a) = aumid {
        if let Some(n) = display_name(&format!("shell:AppsFolder\\{a}")) {
            return n;
        }
    }
    if let Some(e) = exe {
        if let Some(n) = display_name(e) {
            return n.trim_end_matches(".exe").to_string();
        }
        return std::path::Path::new(e).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    }
    fallback.to_string()
}

// ------------------------------------------------------------------ actions

pub fn is_shell(target: &str) -> bool {
    target.len() > 6 && target.get(..6).is_some_and(|prefix| eq_ic(prefix, "shell:"))
}

#[test]
fn launch_classification_handles_multibyte_shortcuts() {
    assert!(!is_shell(r"D:\a\微信.lnk"));
    assert!(!is_shell(r"D:\常用\微信.exe"));
    assert!(!is_shell("shell:"));
    assert!(is_shell(r"Shell:AppsFolder\微信"));
}

pub fn launch(target: &str) {
    unsafe {
        let open = wide("open");
        if is_shell(target) {
            let (exe, arg) = (wide("explorer.exe"), wide(target));
            ShellExecuteW(HWND::default(), PCWSTR(open.as_ptr()), PCWSTR(exe.as_ptr()), PCWSTR(arg.as_ptr()), PCWSTR::null(), SW_SHOWNORMAL);
        } else {
            // a file type with no app behind it (.json on a stock Windows 10) makes ShellExecute stall ~30 s
            // and then fail silently, so such a file goes straight to Notepad
            if std::path::Path::new(target).is_file() && !has_handler(target) {
                let (exe, arg) = (wide("notepad.exe"), wide(&format!("\"{target}\"")));
                ShellExecuteW(HWND::default(), PCWSTR(open.as_ptr()), PCWSTR(exe.as_ptr()), PCWSTR(arg.as_ptr()), PCWSTR::null(), SW_SHOWNORMAL);
                return;
            }
            let t = wide(target);
            ShellExecuteW(HWND::default(), PCWSTR(open.as_ptr()), PCWSTR(t.as_ptr()), PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL);
        }
    }
}

/// Whether the file's type has an app registered to open it.
fn has_handler(path: &str) -> bool {
    let Some(ext) = std::path::Path::new(path).extension().and_then(|e| e.to_str()) else { return false };
    if ext.eq_ignore_ascii_case("exe") || ext.eq_ignore_ascii_case("lnk") || ext.eq_ignore_ascii_case("bat") || ext.eq_ignore_ascii_case("cmd") {
        return true;
    }
    let ext = wide(&format!(".{ext}"));
    let mut n = 0u32;
    unsafe {
        let r = windows::Win32::UI::Shell::AssocQueryStringW(
            windows::Win32::UI::Shell::ASSOCF_INIT_IGNOREUNKNOWN,
            windows::Win32::UI::Shell::ASSOCSTR_EXECUTABLE,
            PCWSTR(ext.as_ptr()),
            PCWSTR::null(),
            windows::core::PWSTR::null(),
            &mut n,
        );
        r.is_ok() && n > 0
    }
}

/// WindowPlacement may lose the restore flag on Chromium's custom minimize
/// button. Remember only verified maximized windows, bounded by HWND + PID and
/// their original normal rect. Any subsequent ordinary presentation clears it.
type ZoomMap = HashMap<isize, (u32, windows::Win32::Foundation::RECT)>;
static ZOOMED: std::sync::LazyLock<std::sync::Mutex<ZoomMap>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(HashMap::new()));

fn placement(h: HWND) -> Option<WINDOWPLACEMENT> {
    let mut wp = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
    unsafe { GetWindowPlacement(h, &mut wp) }.ok()?;
    Some(wp)
}

pub fn observe_placement(h: HWND) {
    unsafe {
        if h.0.is_null() || IsIconic(h).as_bool() || !IsWindowVisible(h).as_bool() { return; }
        let key = h.0 as isize;
        let mut history = ZOOMED.lock().unwrap_or_else(|e|e.into_inner());
        if !IsZoomed(h).as_bool() || GetWindowLongW(h,GWL_STYLE) as u32 & WS_CAPTION.0 != WS_CAPTION.0 {
            history.remove(&key);
            return;
        }
        if let Some(wp) = placement(h) {
            if history.len() >= 128 { history.retain(|&h,(pid,_)| window_pid(HWND(h as *mut _)) == *pid); }
            if history.len() < 128 { history.insert(key, (window_pid(h), wp.rcNormalPosition)); }
        }
    }
}

pub(crate) fn maximized_on_restore(h: HWND) -> bool {
    let Some(wp) = placement(h) else {return false};
    let previous = ZOOMED.lock().unwrap_or_else(|e|e.into_inner()).remove(&(h.0 as isize));
    wp.flags.0 & WPF_RESTORETOMAXIMIZED.0 != 0 ||
        previous.is_some_and(|(pid, r)| pid != 0 && pid == window_pid(h) && r == wp.rcNormalPosition)
}

pub fn minimize(h: HWND) {
    let _ = try_minimize(h);
}

/// Return queue acceptance, not completion. The owner thread can be busy.
pub(crate) fn try_minimize(h: HWND) -> bool {
    observe_placement(h);
    unsafe {
        PostMessageW(h, WM_SYSCOMMAND, windows::Win32::Foundation::WPARAM(SC_MINIMIZE as usize), LPARAM(0)).is_ok()
    }
}

#[cfg(test)]
thread_local! {
    static RESTORE_COUNTS: std::cell::Cell<(usize,usize)> = const { std::cell::Cell::new((0,0)) };
}
#[cfg(test)]
pub(crate) fn take_restore_counts() -> (usize,usize) {
    RESTORE_COUNTS.take()
}

/// Un-minimizes a window. ShowWindowAsync, because a plain ShowWindow on another app's window waits until that app
/// handles it, so an app that is busy or hung would freeze the dock or Alt+Tab with it. It is refused
/// (ERROR_ACCESS_DENIED) for an elevated window, e.g. an Administrator PowerShell, because UIPI blocks a
/// medium-integrity dock from it, but WM_SYSCOMMAND passes through, so that is the fallback.
pub fn restore(h: HWND) {
    #[cfg(test)]
    RESTORE_COUNTS.update(|(calls, commands)| (calls + 1, commands));
    unsafe {
        if !IsIconic(h).as_bool() {
            return;
        }
        #[cfg(test)]
        RESTORE_COUNTS.update(|(calls, commands)| (calls, commands + 1));
        let zoomed = maximized_on_restore(h);
        let (show, command) = if zoomed { (SW_SHOWMAXIMIZED, SC_MAXIMIZE) } else { (SW_RESTORE, SC_RESTORE) };
        if !ShowWindowAsync(h, show).as_bool() {
            let _ = PostMessageW(h, WM_SYSCOMMAND, windows::Win32::Foundation::WPARAM(command as usize), LPARAM(0));
        }
    }
}

/// Puts text on the clipboard; false when the clipboard is busy.
pub fn copy_text(s: &str) -> bool {
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData};
    use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
    use windows::Win32::System::Ole::CF_UNICODETEXT;
    let w: Vec<u16> = s.encode_utf16().chain(Some(0)).collect();
    unsafe {
        if OpenClipboard(HWND::default()).is_err() {
            return false;
        }
        let _ = EmptyClipboard();
        let ok = GlobalAlloc(GMEM_MOVEABLE, w.len() * 2).ok().is_some_and(|h| {
            let p = GlobalLock(h) as *mut u16;
            if p.is_null() {
                return false;
            }
            std::ptr::copy_nonoverlapping(w.as_ptr(), p, w.len());
            let _ = GlobalUnlock(h);
            // the clipboard owns the memory from here; on failure it is a few bytes left behind
            SetClipboardData(CF_UNICODETEXT.0 as u32, HANDLE(h.0)).is_ok()
        });
        let _ = CloseClipboard();
        ok
    }
}

/// The switch that makes an app open another window instead of going to the one it has, by exe file name. Browsers
/// and editors hand a second start over to the running copy, and only this says "a new window" for sure.
fn new_window_switch(exe: &str) -> Option<&'static str> {
    let name = exe.rsplit(['\\', '/']).next().unwrap_or(exe).to_ascii_lowercase();
    match name.as_str() {
        "chrome.exe" | "msedge.exe" | "brave.exe" | "vivaldi.exe" | "opera.exe" | "chromium.exe" | "thorium.exe" | "helium.exe" | "arc.exe"
        | "comet.exe" | "dia.exe" => Some("--new-window"),
        "firefox.exe" | "librewolf.exe" | "waterfox.exe" | "floorp.exe" | "zen.exe" | "thunderbird.exe" => Some("-new-window"),
        "code.exe" | "code - insiders.exe" | "vscodium.exe" | "cursor.exe" | "windsurf.exe" | "antigravity.exe" | "kiro.exe" | "trae.exe"
        | "positron.exe" => Some("--new-window"),
        _ => None,
    }
}

/// A command line split into its program and the rest ("C:\a b\x.exe" --flag → the path, "--flag").
fn split_command(cmd: &str) -> Option<(String, String)> {
    let cmd = cmd.trim();
    if let Some(rest) = cmd.strip_prefix('"') {
        let end = rest.find('"')?;
        return Some((rest[..end].to_string(), rest[end + 1..].trim().to_string()));
    }
    // unquoted: the program ends at ".exe", else at the first space
    let lower = cmd.to_ascii_lowercase();
    let end = lower.find(".exe ").map(|i| i + 4).or_else(|| cmd.find(' ')).unwrap_or(cmd.len());
    let exe = cmd[..end].trim();
    (!exe.is_empty()).then(|| (exe.to_string(), cmd[end..].trim().to_string()))
}

/// One argument for a Windows command line, in quotes, written so the program reads back exactly `s`
/// (CommandLineToArgvW rules, which Chromium, Firefox and the C runtime all follow): a `"` inside becomes `\"`,
/// and backslashes are doubled only where a `"` follows them. A profile name with a `"` in it (from a shortcut or a
/// window's relaunch command) can then not end the argument early and add switches of its own.
fn quote_arg(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    let mut slashes = 0;
    for c in s.chars() {
        if c == '\\' {
            slashes += 1;
            continue;
        }
        // backslashes are taken literally unless a quote comes after them
        out.push_str(&"\\".repeat(if c == '"' { 2 * slashes + 1 } else { slashes }));
        out.push(c);
        slashes = 0;
    }
    out.push_str(&"\\".repeat(2 * slashes)); // the closing quote follows them
    out.push('"');
    out
}

fn run(exe: &str, args: &str) {
    unsafe {
        let (open, e, a) = (wide("open"), wide(exe), wide(args));
        ShellExecuteW(HWND::default(), PCWSTR(open.as_ptr()), PCWSTR(e.as_ptr()), PCWSTR(a.as_ptr()), PCWSTR::null(), SW_SHOWNORMAL);
    }
}

/// How another window of a running app gets opened (the first that applies).
#[derive(Debug, PartialEq)]
pub enum NewWindow {
    /// the app's exe with its new-window switch (and the browser profile the window is in)
    Switch(String, String),
    /// what the window itself says relaunches it, as the taskbar does on a middle click
    Relaunch(String, String),
    /// start it again the way the dock launches it: packaged apps, Explorer, and anything that opens a window
    /// per start (a second start of a single-instance app only brings its window up; nothing can do more)
    Launch(String),
}

/// Decide how to open another window of an app from what the dock knows about it.
pub fn new_window_plan(exe: Option<&str>, launch: Option<&str>, relaunch: Option<&str>, profile: Option<&str>) -> Option<NewWindow> {
    // a web app installed from a browser runs in the browser's exe: its window relaunches as the app, not as a
    // browser window
    let web_app = relaunch.is_some_and(|r| r.contains("--app-id=") || r.contains("--app="));
    if let Some((e, sw)) = exe.filter(|_| !web_app).and_then(|e| new_window_switch(e).map(|sw| (e, sw))) {
        let args = match profile.map(String::from).or_else(|| relaunch.and_then(profile_directory)) {
            Some(p) => format!("{sw} --profile-directory={}", quote_arg(&p)),
            None => sw.to_string(),
        };
        return Some(NewWindow::Switch(e.to_string(), args));
    }
    if let Some((e, a)) = relaunch.and_then(split_command) {
        return Some(NewWindow::Relaunch(e, a));
    }
    launch.or(exe).map(|l| NewWindow::Launch(l.to_string()))
}

/// Open another window of a running app. False when there is nothing to start.
pub fn new_window(exe: Option<&str>, launch: Option<&str>, relaunch: Option<&str>, profile: Option<&str>) -> bool {
    match new_window_plan(exe, launch, relaunch, profile) {
        Some(NewWindow::Switch(e, a)) | Some(NewWindow::Relaunch(e, a)) => run(&e, &a),
        Some(NewWindow::Launch(l)) => self::launch(&l),
        None => return false,
    }
    true
}

#[cfg(test)]
mod new_window_tests {
    use super::*;

    #[test]
    fn browsers_and_editors_get_their_switch_and_keep_the_profile() {
        let chrome = r"C:\Program Files\Google\Chrome\Application\chrome.exe";
        assert_eq!(new_window_plan(Some(chrome), Some(r"shell:AppsFolder\Chrome"), None, None), Some(NewWindow::Switch(chrome.into(), "--new-window".into())));
        // the window's relaunch command names its profile: the new window opens in the same one
        let relaunch = format!("\"{chrome}\" --profile-directory=\"Profile 1\"");
        assert_eq!(
            new_window_plan(Some(chrome), None, Some(&relaunch), None),
            Some(NewWindow::Switch(chrome.into(), "--new-window --profile-directory=\"Profile 1\"".into()))
        );
        // a pinned profile shortcut wins over what the window says
        assert_eq!(
            new_window_plan(Some(chrome), None, Some(&relaunch), Some("Default")),
            Some(NewWindow::Switch(chrome.into(), "--new-window --profile-directory=\"Default\"".into()))
        );
        let code = r"C:\Users\x\AppData\Local\Programs\Microsoft VS Code\Code.exe";
        assert_eq!(new_window_plan(Some(code), None, None, None), Some(NewWindow::Switch(code.into(), "--new-window".into())));
        let fx = r"C:\Program Files\Mozilla Firefox\firefox.exe";
        assert_eq!(new_window_plan(Some(fx), None, None, None), Some(NewWindow::Switch(fx.into(), "-new-window".into())));
    }

    /// What the started program gets as its arguments, as Windows splits the command line.
    fn argv(cmd: &str) -> Vec<String> {
        let w: Vec<u16> = cmd.encode_utf16().chain([0]).collect();
        let mut n = 0;
        unsafe {
            let v = windows::Win32::UI::Shell::CommandLineToArgvW(PCWSTR(w.as_ptr()), &mut n);
            assert!(!v.is_null());
            (0..n as usize).map(|i| (*v.add(i)).to_string().unwrap()).collect() // a few bytes left to the test's end
        }
    }

    #[test]
    fn the_profile_name_stays_one_argument() {
        let chrome = r"C:\Program Files\Google\Chrome\Application\chrome.exe";
        for p in ["Profile 1", "Default", r#"x" --remote-debugging-port=9222 "y"#, r"ends in a backslash\", r#"a\"b"#, r"C:\a\\b c", ""] {
            let Some(NewWindow::Switch(_, args)) = new_window_plan(Some(chrome), None, None, Some(p)) else { panic!("{p:?}") };
            assert_eq!(argv(&format!("\"{chrome}\" {args}"))[1..], ["--new-window".to_string(), format!("--profile-directory={p}")], "{p:?}");
        }
        assert_eq!(quote_arg("Profile 1"), r#""Profile 1""#);
        assert_eq!(quote_arg(r#"a"b"#), r#""a\"b""#);
        assert_eq!(quote_arg(r"a\"), r#""a\\""#);
        assert_eq!(quote_arg(r"a\b"), r#""a\b""#);
    }

    #[test]
    fn other_apps_relaunch_or_start_again() {
        // an app that names its own relaunch command is started with it
        assert_eq!(
            new_window_plan(Some(r"C:\App\app.exe"), Some(r"C:\App\app.exe"), Some(r#""C:\App\launcher.exe" --app-id=abc"#), None),
            Some(NewWindow::Relaunch(r"C:\App\launcher.exe".into(), "--app-id=abc".into()))
        );
        // a web app installed from Chrome keeps its own relaunch command
        let chrome = r"C:\Program Files\Google\Chrome\Application\chrome.exe";
        let pwa = r#""C:\Program Files\Google\Chrome\Application\chrome_proxy.exe" --profile-directory=Default --app-id=abcdef"#;
        assert_eq!(
            new_window_plan(Some(chrome), None, Some(pwa), None),
            Some(NewWindow::Relaunch(r"C:\Program Files\Google\Chrome\Application\chrome_proxy.exe".into(), "--profile-directory=Default --app-id=abcdef".into()))
        );
        // Explorer and packaged apps: launched again through the shell, as the dock opens them
        let explorer = r"shell:AppsFolder\Microsoft.Windows.Explorer";
        assert_eq!(new_window_plan(Some(r"C:\Windows\explorer.exe"), Some(explorer), None, None), Some(NewWindow::Launch(explorer.into())));
        // only the exe is known: start it again
        assert_eq!(new_window_plan(Some(r"C:\Windows\notepad.exe"), None, None, None), Some(NewWindow::Launch(r"C:\Windows\notepad.exe".into())));
        assert_eq!(new_window_plan(None, None, None, None), None);
    }

    #[test]
    fn command_lines_split_at_the_program() {
        assert_eq!(split_command(r#""C:\a b\x.exe" --flag 1"#), Some((r"C:\a b\x.exe".into(), "--flag 1".into())));
        assert_eq!(split_command(r"C:\a b\x.exe --flag"), Some((r"C:\a b\x.exe".into(), "--flag".into())));
        assert_eq!(split_command(r"C:\tools\x.exe"), Some((r"C:\tools\x.exe".into(), String::new())));
        assert_eq!(split_command("   "), None);
    }
}

/// Raises a window without waiting on its app (BringWindowToTop would, and blocks on a hung one).
pub fn raise(h: HWND) {
    unsafe {
        let _ = SetWindowPos(h, HWND_TOP, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS);
    }
}

/// Put a window in front of the others without activating it, from a process that is not in front: HWND_TOP is
/// refused then (it returns success and does nothing), while a trip through the topmost band is let through and
/// leaves the window at the top of the normal one. For a drag in progress, whose source keeps the focus.
pub fn bring_up(h: HWND) {
    unsafe {
        if IsHungAppWindow(h).as_bool() {
            return;
        }
        if IsIconic(h).as_bool() {
            // back the way it was minimized from (maximized too), without taking the focus from the drag source
            let _ = ShowWindowAsync(h, SW_SHOWNOACTIVATE);
        }
        let on_top = GetWindowLongPtrW(h, GWL_EXSTYLE) & WS_EX_TOPMOST.0 as isize != 0;
        let f = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS;
        let _ = SetWindowPos(h, HWND_TOPMOST, 0, 0, 0, 0, f);
        if !on_top {
            let _ = SetWindowPos(h, HWND_NOTOPMOST, 0, 0, 0, 0, f); // an always-on-top window stays so
        }
    }
}

pub fn activate(h: HWND) {
    restore(h);
    focus_window(h);
}

// Browser renderers often submit a GPU surface separately from the native
// frame. A clean parent update region alone cannot tell when that happened.
pub(crate) fn composited_client(h: HWND) -> bool {
    let mut class = [0; 48];
    let n = unsafe { windows::Win32::UI::WindowsAndMessaging::GetClassNameW(h, &mut class) } as usize;
    ["Chrome_WidgetWin_", "MozillaWindowClass", "Chrome_RenderWidgetHostHWND"]
        .iter()
        .any(|prefix| n >= prefix.len() && class[..prefix.len()].iter().copied().eq(prefix.encode_utf16()))
}

// Stage Manager already queued restoration with the saved placement.
pub fn focus_window(h: HWND) {
    unsafe {
        if SetForegroundWindow(h).as_bool() {
            raise(h);
            return;
        }
        // an empty input makes us the last input again, which is what SetForegroundWindow checks
        SendInput(&[INPUT::default()], size_of::<INPUT>() as i32);
        if SetForegroundWindow(h).as_bool() {
            raise(h);
            return;
        }
        // sharing input with a hung foreground app would hang us with it
        let fg = GetForegroundWindow();
        if IsHungAppWindow(fg).as_bool() {
            raise(h);
            return;
        }
        let fg_thread = GetWindowThreadProcessId(fg, None);
        let me = GetCurrentThreadId();
        let _ = AttachThreadInput(me, fg_thread, true);
        let _ = SetForegroundWindow(h);
        raise(h);
        let _ = AttachThreadInput(me, fg_thread, false);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    #[ignore = "requires MyTerm installed"]
    fn myterm_dock_icon() {
        unsafe { let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED); }
        let exe = format!(r"{}\Programs\MyTerm\myterm.exe", std::env::var("LOCALAPPDATA").unwrap());
        let link = format!(r"{}\Microsoft\Windows\Start Menu\Programs\MyTerm\MyTerm.lnk", std::env::var("APPDATA").unwrap());
        for spec in [exe.clone(), format!(r"shell:AppsFolder\{exe}"), link] {
            let raw = super::icon(&spec, 256).unwrap();
            let tile = crate::tile::make(&raw, 91).unwrap();
            let terminal_pixels = tile.data().chunks_exact(4)
                .filter(|p| p[3] > 220 && p[..3].iter().all(|&channel| channel < 72)).count();
            assert!(terminal_pixels > 91 * 91 / 5, "undersized terminal glyph for {spec}");
        }
    }

    #[test]
    fn packaged_icons() {
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED);
        }
        for (i, spec) in [
            r"shell:AppsFolder\Microsoft.WindowsTerminal_8wekyb3d8bbwe!App",
            r"shell:AppsFolder\windows.immersivecontrolpanel_cw5n1h2txyewy!microsoft.windows.immersivecontrolpanel",
            r"shell:AppsFolder\Microsoft.OutlookForWindows_8wekyb3d8bbwe!Microsoft.OutlookforWindows",
        ]
        .iter()
        .enumerate()
        {
            let pm = super::icon(spec, 128);
            match pm {
                Some(p) => {
                    let mut c = p.clone();
                    for px in c.data_mut().chunks_exact_mut(4) {
                        px.swap(0, 2);
                    }
                    std::fs::write(format!("target/icon{i}_{}x{}.rgba", c.width(), c.height()), c.data()).unwrap();
                    println!("{spec}: {}x{}", p.width(), p.height());
                }
                None => println!("{spec}: none"),
            }
        }
    }
}

/// Open Explorer with the file selected.
pub fn show_in_explorer(path: &str) {
    unsafe {
        let (open, exe, arg) = (wide("open"), wide("explorer.exe"), wide(&format!("/select,\"{path}\"")));
        ShellExecuteW(HWND::default(), PCWSTR(open.as_ptr()), PCWSTR(exe.as_ptr()), PCWSTR(arg.as_ptr()), PCWSTR::null(), SW_SHOWNORMAL);
    }
}

/// File name of a process's exe ("SnippingTool.exe"), uncached.
pub fn exe_name(pid: u32) -> Option<String> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut n = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut n).is_ok();
        let _ = CloseHandle(h);
        if !ok || n as usize>buf.len(){return None;}
        let path = from_wide(&buf[..n as usize]);
        Some(path.rsplit('\\').next().unwrap_or(&path).to_string())
    }
}

/// A Direct3D app owns the screen in exclusive full-screen mode (a game, not a borderless window or a browser in
/// F11, which Windows reports as merely "busy"). Nothing can be drawn over that, and showing a window there can
/// throw the game out of the mode, so the dock never comes up over it.
pub fn exclusive_fullscreen() -> bool {
    use windows::Win32::UI::Shell::{SHQueryUserNotificationState, QUNS_RUNNING_D3D_FULL_SCREEN};
    unsafe { SHQueryUserNotificationState() }.is_ok_and(|s| s == QUNS_RUNNING_D3D_FULL_SCREEN)
}

pub fn window_pid(h: HWND) -> u32 {
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
    pid
}

/// "Change Icon…": an Open dialog for an image (PNG, ICO, JPG) or an exe / dll / shortcut to take the icon from.
pub fn pick_icon_file(owner: HWND) -> Option<String> {
    pick_file(owner, false)
}

pub fn pick_application(owner: HWND) -> Option<String> {
    pick_file(owner, true).filter(|s| std::path::Path::new(s).is_file() &&
        matches!(s.rsplit('.').next().unwrap_or("").to_ascii_lowercase().as_str(), "exe" | "lnk"))
}

fn pick_file(owner: HWND, app: bool) -> Option<String> {
    use windows::core::w;
    use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    use windows::Win32::UI::Shell::{FileOpenDialog, IFileOpenDialog, SIGDN_FILESYSPATH};
    unsafe {
        let d: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let images = wide(crate::i18n::t(if app {"Apps"} else {"Icons and images"}));
        let all = wide(crate::i18n::t("All files"));
        let title = wide(crate::i18n::t(if app {"Add portable app…"} else {"Choose an icon"}));
        let types = [
            COMDLG_FILTERSPEC { pszName: PCWSTR(images.as_ptr()), pszSpec: if app {w!("*.exe;*.lnk")} else {w!("*.png;*.ico;*.jpg;*.jpeg;*.bmp;*.exe;*.dll;*.lnk")} },
            COMDLG_FILTERSPEC { pszName: PCWSTR(all.as_ptr()), pszSpec: w!("*.*") },
        ];
        d.SetFileTypes(&types).ok()?;
        d.SetTitle(PCWSTR(title.as_ptr())).ok()?;
        d.Show(owner).ok()?;
        let item = d.GetResult().ok()?;
        let p = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const c_void));
        s
    }
}

#[cfg(test)]
mod launch_fallback {
    #[test]
    #[ignore]
    fn unassociated_file_opens_in_notepad() {
        let p = std::env::current_dir().unwrap().join("target").join("macdock_noassoc.zzqq");
        std::fs::write(&p, "{}").unwrap();
        assert!(!super::has_handler(p.to_str().unwrap()));
        assert!(super::has_handler(r"C:\Windows\win.ini"));
        let t = std::time::Instant::now();
        super::launch(p.to_str().unwrap());
        assert!(t.elapsed().as_secs() < 2, "launch took {:?}", t.elapsed());
    }
}

#[cfg(test)]
thread_local! {
    static IDENTITY_QUERIES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[test]
#[ignore = "private desktop, synthetic windows and virtual scan times"]
fn identity_scan_benchmark() {
    use std::time::{Instant, Duration};
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
    let _desktop = crate::desktop_tests::Desktop::isolated();
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
        let wins: Vec<_> = (0..20).map(|_| CreateWindowExW(WS_EX_TOOLWINDOW, windows::core::w!("STATIC"),
            windows::core::w!("fixture"), WS_POPUP, 0,0,64,64,None,None,None,None).unwrap()).collect();
        let mut shell = Shell::default();
        let start = Instant::now();
        IDENTITY_QUERIES.set(0);
        for tick in 0..100 {
            let now = start + Duration::from_millis(tick*10);
            for &h in &wins {
                assert_eq!(shell.identity(h, std::process::id(), now), (None,None));
            }
        }
        let elapsed = start.elapsed().as_micros();
        let count = IDENTITY_QUERIES.get();
        assert_eq!(count, 100);
        println!("identity_scan lookups={count} elapsed_us={elapsed}");
        for h in wins { DestroyWindow(h).unwrap(); }
        CoUninitialize();
    }
}

#[test]
#[ignore = "synthetic minimized clients on a non-input desktop"]
fn desktop_return_validates_only_named_iconic_app_windows() {
    use windows::core::w;
    let _desktop = crate::desktop_tests::Desktop::isolated();
    let pid = std::process::id();
    // The synthetic clients run here. A different caller ID lets the test
    // distinguish genuine application windows from our own helper surfaces.
    let included = |h| Shell::restorable(h, pid, 0);
    unsafe {
        let create = |ex, owner| {
            CreateWindowExW(ex | WS_EX_NOACTIVATE, w!("STATIC"), w!("fixture"),
                WS_OVERLAPPEDWINDOW, 40, 50, 300, 260, owner, None, None, None).unwrap()
        };
        let h = create(WINDOW_EX_STYLE::default(), HWND::default());
        let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
        assert!(!included(h));
        let _ = ShowWindow(h, SW_SHOWMINNOACTIVE);
        assert!(included(h));
        assert!(!Shell::desktop_restore_target(h, pid));
        assert!(!Shell::restorable(h, pid.wrapping_add(1), 0));
        assert!(!Shell::restorable(h, 0, 0));
        for (ex, want) in [(WS_EX_TOOLWINDOW, false), (WINDOW_EX_STYLE::default(), false),
            (WS_EX_APPWINDOW, true)] {
            let owned = create(ex, h);
            let _ = ShowWindow(owned, SW_SHOWMINNOACTIVE);
            assert_eq!(included(owned), want);
            DestroyWindow(owned).unwrap();
        }
        SetWindowTextW(h, w!("")).unwrap();
        assert!(!included(h));
        SetWindowTextW(h, w!("新窗口")).unwrap();
        assert!(included(h));
        let _ = ShowWindow(h, SW_HIDE);
        assert!(!included(h));
        DestroyWindow(h).unwrap();
        assert!(!included(h));
    }
}

#[test]
fn recently_seen_window_retries_profiles_and_forgets_recycled_handles() {
    use std::time::{Instant, Duration};
    let mut shell = Shell::default();
    let h = HWND(1234usize as *mut _);
    let start = Instant::now();
    let at = |ms| start + Duration::from_millis(ms);
    let missed = || panic!("fresh window caused a redundant query");
    let named = || Some((Some("work".into()), Some("relaunch".into())));
    assert_eq!(shell.identity_with(h, 2, at(0), || Some((None, None))), (None, None));
    assert_eq!(shell.identity_with(h, 2, at(199), missed), (None, None));
    assert_eq!(shell.identity_with(h, 2, at(200), named), named().unwrap());
    assert_eq!(shell.identity_with(h, 2, at(400), || None), named().unwrap());
    assert_eq!(shell.identity_with(h, 2, at(5800), named), named().unwrap());
    assert_eq!(shell.identity_with(h, 2, at(10799), missed), named().unwrap());
    assert_eq!(shell.identity_with(h, 2, at(10800), || Some((None,None))), (None,None));
    assert_eq!(shell.identity_with(h, 3, at(10801), named), named().unwrap());
    assert_eq!(shell.identity_with(h, 4, at(10802), || None), (None,None));
    assert!(shell.idents.is_empty());
}

#[test]
fn pid_cache_is_bounded_even_without_window_enumeration() {
    use std::time::{Instant, Duration};
    let mut cache = RecentPids::default();
    let start = Instant::now();
    for pid in 1..=5000u32 {
        let now = start + Duration::from_millis(pid as u64);
        cache.insert(pid, now, pid);
        assert_eq!(cache.get(pid, now), Some(&pid));
        assert!(cache.0.len() <= PROCESS_LIMIT);
    }
    assert!(cache.get(1, start).is_none());
    assert!(cache.get(5000, start + Duration::from_secs(45)).is_none());
}

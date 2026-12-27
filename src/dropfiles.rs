//! OLE owns the drag. Publish immutable screen-space destinations, not mutable
//! item indices. Drop must decide synchronously, including shell cancellation.
use crate::dock::DockEv;
use std::cell::{Cell, RefCell};
use windows::core::{implement, IUnknown, Interface, Result, HSTRING};
use windows::Win32::Foundation::{HWND, POINTL};
use windows::Win32::System::Com::{
    CoCreateInstance, CoTaskMemFree, IDataObject, CLSCTX_LOCAL_SERVER, DVASPECT_CONTENT, FORMATETC,
    TYMED_HGLOBAL,
};
use windows::Win32::System::Ole::{
    IDropTarget, IDropTarget_Impl, RegisterDragDrop, ReleaseStgMedium, CF_HDROP, DROPEFFECT,
    DROPEFFECT_COPY, DROPEFFECT_MOVE, DROPEFFECT_NONE,
};
use windows::Win32::System::SystemServices::{
    MK_CONTROL, MK_RBUTTON, MK_SHIFT, MODIFIERKEYS_FLAGS,
};
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{
    ApplicationActivationManager, FileOperation, IApplicationActivationManager, IFileOperation,
    IShellItemArray, SHCreateShellItemArrayFromIDLists, SHParseDisplayName, ShellExecuteW,
    DROPFILES, FOFX_RECYCLEONDELETE, FOF_ALLOWUNDO,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Zone {
    Open(Option<String>, Option<String>),
    Trash,
}

type Zones = Vec<(i32, i32, i32, i32, Zone)>;
thread_local! {
    static ZONES: RefCell<std::collections::HashMap<isize, Zones>> = RefCell::default();
}

pub fn set_zones(hwnd: HWND, z: Zones) {
    ZONES.with(|c| {
        let mut zones = c.borrow_mut();
        if z.is_empty() {
            zones.remove(&(hwnd.0 as isize));
        } else {
            zones.insert(hwnd.0 as isize, z);
        }
    });
}

fn hit<T>(hwnd: HWND, pt: &POINTL, read: impl FnOnce(&Zone) -> T) -> Option<T> {
    ZONES.with(|c| {
        let all = c.borrow();
        let zones = all.get(&(hwnd.0 as isize))?;
        let cell = zones
            .iter()
            .find(|r| pt.x >= r.0 && pt.x < r.2 && pt.y >= r.1 && pt.y < r.3)?;
        Some(read(&cell.4))
    })
}

fn permitted(zone: &Zone, allowed: DROPEFFECT) -> DROPEFFECT {
    let desired = match zone {
        Zone::Open(..) => DROPEFFECT_COPY,
        Zone::Trash => DROPEFFECT_MOVE,
    };
    if allowed.0 & desired.0 != 0 {
        desired
    } else {
        DROPEFFECT_NONE
    }
}

// A right-button drag normally requests an action menu. This surface has
// none. A modifier must never turn a copy/link request into a destructive move.
fn requested(zone: &Zone, allowed: DROPEFFECT, keys: MODIFIERKEYS_FLAGS) -> DROPEFFECT {
    let modifiers = MK_CONTROL.0 | MK_SHIFT.0 | windows::Win32::System::Ole::MK_ALT;
    if keys.0 & MK_RBUTTON.0 != 0 || (*zone == Zone::Trash && keys.0 & modifiers != 0) {
        return DROPEFFECT_NONE;
    }
    permitted(zone, allowed)
}

pub(crate) fn hdrop_format() -> FORMATETC {
    FORMATETC {
        cfFormat: CF_HDROP.0,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    }
}

// CF_HDROP comes from arbitrary OLE sources. Validate the allocated span,
// header, encoding, terminators and entire list before passing any path on.
const MAX_PATHS: usize = 1024;
pub(crate) const MAX_UNITS: usize = 1_048_576;
pub(crate) fn files_of(data: &IDataObject) -> Vec<String> {
    use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
    unsafe {
        let Ok(mut med) = data.GetData(&hdrop_format()) else {
            return vec![];
        };
        let mut files = None;
        if med.tymed == TYMED_HGLOBAL.0 as u32 && !med.u.hGlobal.0.is_null() {
            let mem = med.u.hGlobal;
            let size = GlobalSize(mem);
            if (std::mem::size_of::<DROPFILES>()..=MAX_UNITS * 2 + 8192).contains(&size) {
                let ptr = GlobalLock(mem).cast::<u8>();
                if !ptr.is_null() {
                    files = decode_paths(std::slice::from_raw_parts(ptr, size));
                    let _ = GlobalUnlock(mem);
                }
            }
        }
        ReleaseStgMedium(&mut med);
        files.unwrap_or_default()
    }
}

fn decode_paths(bytes: &[u8]) -> Option<Vec<String>> {
    use windows::Win32::Globalization::{MultiByteToWideChar, CP_ACP, MB_ERR_INVALID_CHARS};
    let header = std::mem::size_of::<DROPFILES>();
    if bytes.len() < header {
        return None;
    }
    let info = unsafe { bytes.as_ptr().cast::<DROPFILES>().read_unaligned() };
    let offset = info.pFiles as usize;
    if offset < header {
        return None;
    }
    let mut src = bytes.get(offset..)?;
    let mut files = Vec::new();
    let mut budget = MAX_UNITS;
    let mut units = Vec::new();
    loop {
        units.clear();
        if info.fWide.as_bool() {
            loop {
                let ch = u16::from_le_bytes(src.get(..2)?.try_into().ok()?);
                src = &src[2..];
                if ch == 0 {
                    break;
                }
                if units.len() >= 32_767 {
                    return None;
                }
                units.push(ch);
            }
        } else {
            let end = src.iter().position(|&ch| ch == 0)?;
            if end != 0 {
                let n =
                    unsafe { MultiByteToWideChar(CP_ACP, MB_ERR_INVALID_CHARS, &src[..end], None) };
                if !(1..=32_767).contains(&n) {
                    return None;
                }
                units.resize(n as usize, 0);
                if unsafe {
                    MultiByteToWideChar(CP_ACP, MB_ERR_INVALID_CHARS, &src[..end], Some(&mut units))
                } != n
                {
                    return None;
                }
            }
            src = &src[end + 1..];
        }
        if units.is_empty() {
            return (!files.is_empty()).then_some(files);
        }
        if files.len() >= MAX_PATHS {
            return None;
        }
        budget = budget.checked_sub(units.len())?;
        let path = String::from_utf16(&units).ok()?;
        if !valid_path(&path) {
            return None;
        }
        files.push(path);
    }
}

fn ordinary_component(name: &str) -> bool {
    if name.is_empty()
        || name.ends_with(['.', ' '])
        || name.contains(['*', '?', ':', '"', '<', '>', '|'])
        || name.chars().any(char::is_control)
    {
        return false;
    }
    // Win32 normalizes DOS devices even with an extension, e.g. "NUL.txt".
    let base = name.split('.').next().unwrap_or_default().trim_end();
    !["con", "prn", "aux", "nul", "conin$", "conout$"]
        .iter()
        .any(|s| s.eq_ignore_ascii_case(base))
        && !base.get(..3).is_some_and(|prefix| {
            (prefix.eq_ignore_ascii_case("com") || prefix.eq_ignore_ascii_case("lpt"))
                && matches!(
                    &base[3..],
                    "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
        })
}

pub(crate) fn drive_path(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() > 3
        && b[0].is_ascii_alphabetic()
        && b[1] == b':'
        && matches!(b[2], b'\\' | b'/')
        && s[3..].split(['\\', '/']).all(ordinary_component)
}

fn valid_path(s: &str) -> bool {
    if drive_path(s) {
        return true;
    }
    // A normal share document can be opened explicitly with an application,
    // but device namespaces and share roots are not files.
    let Some(tail) = s.strip_prefix(r"\\") else {
        return false;
    };
    let mut parts = tail.split('\\');
    parts.next().is_some_and(ordinary_component)
        && parts.next().is_some_and(ordinary_component)
        && parts.next().is_some_and(ordinary_component)
        && parts.all(ordinary_component)
        && !tail.contains('/')
}

#[implement(IDropTarget)]
struct Target {
    hwnd: HWND,
    dispatch: Dispatch,
    source: RefCell<Option<IUnknown>>,
    allowed: Cell<u32>,
    last: RefCell<Option<Zone>>,
}
impl Target_Impl {
    fn feedback(&self, keys: MODIFIERKEYS_FLAGS, pt: &POINTL, effect: *mut DROPEFFECT) {
        if effect.is_null() {
            return;
        }
        let input = DROPEFFECT(unsafe { *effect }.0 & self.allowed.get());
        let mut last = self.last.borrow_mut();
        let chosen = if self.source.borrow().is_some() {
            hit(self.hwnd, pt, |zone| {
                let e = requested(zone, input, keys);
                if e != DROPEFFECT_NONE && last.as_ref() != Some(zone) {
                    *last = Some(zone.clone());
                }
                e
            })
            .unwrap_or(DROPEFFECT_NONE)
        } else {
            DROPEFFECT_NONE
        };
        if chosen == DROPEFFECT_NONE {
            *last = None;
        }
        unsafe {
            *effect = chosen;
        }
    }
    fn leave(&self) {
        self.allowed.set(0);
        self.last.borrow_mut().take();
        set_zones(self.hwnd, vec![]);
        let source = self.source.borrow_mut().take();
        if source.is_some() {
            crate::push(crate::Ev::Dock(self.hwnd, DockEv::DragFiles(false)));
        }
    }
}
impl IDropTarget_Impl for Target_Impl {
    fn DragEnter(
        &self,
        data: Option<&IDataObject>,
        keys: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> Result<()> {
        self.leave();
        if effect.is_null() {
            return Ok(());
        }
        let source = data
            .filter(|_| keys.0 & MK_RBUTTON.0 == 0)
            .filter(|d| unsafe { d.QueryGetData(&hdrop_format()) }.is_ok())
            .and_then(|d| d.cast::<IUnknown>().ok());
        self.allowed.set(unsafe { *effect }.0);
        if source.is_some() {
            self.source.replace(source);
            crate::push(crate::Ev::Dock(self.hwnd, DockEv::DragFiles(true)));
        }
        self.feedback(keys, pt, effect);
        Ok(())
    }
    fn DragOver(
        &self,
        keys: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> Result<()> {
        if self.source.borrow().is_some() {
            crate::push(crate::Ev::Dock(self.hwnd, DockEv::Wake));
        }
        self.feedback(keys, pt, effect);
        Ok(())
    }
    fn DragLeave(&self) -> Result<()> {
        self.leave();
        Ok(())
    }
    fn Drop(
        &self,
        data: Option<&IDataObject>,
        keys: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> Result<()> {
        if effect.is_null() {
            self.leave();
            return Ok(());
        }
        let allowed = DROPEFFECT(self.allowed.get() & unsafe { *effect }.0);
        unsafe {
            *effect = DROPEFFECT_NONE;
        }
        let zone = hit(self.hwnd, pt, Clone::clone);
        let identity = data.and_then(|d| d.cast::<IUnknown>().ok());
        let stable = identity.is_some()
            && self.source.borrow().as_ref().map(Interface::as_raw)
                == identity.as_ref().map(Interface::as_raw)
            && self.last.borrow().as_ref() == zone.as_ref();
        self.leave(); // release all borrows before OLE can dispatch another message
        if let (true, Some(z), Some(data)) = (stable, zone, data) {
            if requested(&z, allowed, keys) != DROPEFFECT_NONE {
                let files = files_of(data);
                unsafe {
                    *effect = (self.dispatch)(&z, allowed, &files, data);
                }
            }
        }
        Ok(())
    }
}

fn perform(
    zone: &Zone,
    allowed: DROPEFFECT,
    files: &[String],
    open: impl FnOnce(Option<&str>, Option<&str>, &[String]) -> bool,
    trash: impl FnOnce(&[String]),
) -> DROPEFFECT {
    if files.is_empty() || permitted(zone, allowed) == DROPEFFECT_NONE {
        return DROPEFFECT_NONE;
    }
    match zone {
        Zone::Open(exe, id) if open(exe.as_deref(), id.as_deref(), files) => DROPEFFECT_COPY,
        // The target moved the originals. Never ask the source to delete them again.
        Zone::Trash => {
            trash(files);
            DROPEFFECT_NONE
        }
        _ => DROPEFFECT_NONE,
    }
}

type Dispatch = fn(&Zone, DROPEFFECT, &[String], &IDataObject) -> DROPEFFECT;
fn dispatch(zone: &Zone, allowed: DROPEFFECT, files: &[String], data: &IDataObject) -> DROPEFFECT {
    perform(zone, allowed, files, open_with, |paths| {
        if recycle(paths) {
            mark_handled(data);
        }
    })
}
fn target(hwnd: HWND, dispatch: Dispatch) -> IDropTarget {
    Target {
        hwnd,
        dispatch,
        source: RefCell::default(),
        allowed: Cell::new(0),
        last: RefCell::default(),
    }
    .into()
}

pub fn register(hwnd: HWND) {
    let t = target(hwnd, dispatch);
    unsafe {
        let _ = RegisterDragDrop(hwnd, &t);
    }
}
pub fn unregister(hwnd: HWND) {
    unsafe {
        let _ = windows::Win32::System::Ole::RevokeDragDrop(hwnd);
    }
    set_zones(hwnd, vec![]);
}

pub(crate) fn shell_items(files: &[String]) -> Option<IShellItemArray> {
    if files.is_empty() {
        return None;
    }
    unsafe {
        let mut ptrs: Vec<*const ITEMIDLIST> = Vec::with_capacity(files.len());
        for f in files {
            let mut p = std::ptr::null_mut();
            if SHParseDisplayName(&HSTRING::from(f.as_str()), None, &mut p, 0, None).is_err()
                || p.is_null()
            {
                break;
            }
            ptrs.push(p);
        }
        let ok = if ptrs.len() == files.len() {
            SHCreateShellItemArrayFromIDLists(&ptrs).ok()
        } else {
            None
        };
        for p in ptrs {
            CoTaskMemFree(Some(p.cast()));
        }
        ok
    }
}

fn open_packaged(aumid: &str, files: &[String]) -> bool {
    unsafe {
        let Ok(mgr) = CoCreateInstance::<_, IApplicationActivationManager>(
            &ApplicationActivationManager,
            None,
            CLSCTX_LOCAL_SERVER,
        ) else {
            return false;
        };
        shell_items(files).is_some_and(|arr| {
            mgr.ActivateForFile(&HSTRING::from(aumid), &arr, &HSTRING::from("open"))
                .is_ok()
        })
    }
}
use crate::shell::is_shell;

pub(crate) fn local_drive(path: &str) -> Option<u32> {
    use windows::Win32::Storage::FileSystem::{
        GetDriveTypeW, GetFileAttributesW, FILE_ATTRIBUTE_REPARSE_POINT,
    };
    if !drive_path(path) {
        return None;
    }
    let root = format!(r"{}:\", &path[..1]);
    let drive = unsafe { GetDriveTypeW(&HSTRING::from(root.as_str())) };
    if !matches!(drive, 2 | 3 | 6) {
        return None;
    }
    // A local drive prefix alone cannot rule out a link to an offline share.
    // Check each parent before accessing the next one. An invalid attribute
    // mask is all ones and is rejected too. Cap pathological nesting.
    let path = path.replace('/', r"\");
    for (i, end) in path
        .match_indices('\\')
        .skip(1)
        .map(|(i, _)| i)
        .chain([path.len()])
        .enumerate()
    {
        if i >= 128
            || unsafe { GetFileAttributesW(&HSTRING::from(&path[..end])) }
                & FILE_ATTRIBUTE_REPARSE_POINT.0
                != 0
        {
            return None;
        }
    }
    Some(drive)
}

// The same policy is used at DragOver and Drop. Keep this hot path free of
// filesystem access, shortcut resolution, and case-folding allocations.
fn document_handler(exe: &str) -> bool {
    let name = exe.rsplit(['\\', '/']).next().unwrap_or_default();
    name.as_bytes().last_chunk::<4>().is_some_and(|ext|ext.eq_ignore_ascii_case(b".exe"))
        && !["explorer.exe","cmd.exe","powershell.exe","powershell_ise.exe","pwsh.exe",
            "wscript.exe","cscript.exe","mshta.exe","rundll32.exe","regsvr32.exe",
            "msiexec.exe","mmc.exe","wsl.exe","wt.exe","windowsterminal.exe"]
            .iter().any(|s| name.eq_ignore_ascii_case(s))
}

fn accepts_documents(exe: &str) -> bool {
    document_handler(exe) && drive_path(exe)
}

pub(crate) fn offer_open(target: Option<&str>, packaged: bool) -> bool {
    let Some(target) = target else {return packaged;};
    if is_shell(target) || target.as_bytes().last_chunk::<4>().is_some_and(|ext|ext.eq_ignore_ascii_case(b".lnk")) {
        return true; // resolution is deferred until an actual drop
    }
    if packaged && target.split(['\\','/']).any(|s|s.eq_ignore_ascii_case("WindowsApps")) {
        return true;
    }
    document_handler(target) && target.as_bytes().get(1)==Some(&b':')
}

fn open_with(target: Option<&str>, aumid: Option<&str>, files: &[String]) -> bool {
    if files.is_empty() || files.iter().any(|p| !valid_path(p)) {
        return false;
    }
    let exe = target.and_then(|t| {
        if is_shell(t) || (drive_path(t) && t.to_ascii_lowercase().ends_with(".lnk")) {
            crate::shell::link_target(t).filter(|p| !is_shell(p))
        } else {
            Some(t.to_owned())
        }
    });
    let packaged = exe
        .as_deref()
        .is_none_or(|e| e.to_ascii_lowercase().contains(r"\windowsapps\"));
    if packaged && aumid.is_some_and(|a| open_packaged(a, files)) {
        return true;
    }
    let Some(exe) = exe.filter(|e| accepts_documents(e) && std::path::Path::new(e).is_file())
    else {
        return false;
    };
    let args = files
        .iter()
        .map(|f| format!("\"{f}\""))
        .collect::<Vec<_>>()
        .join(" ");
    if exe.encode_utf16().count() + args.encode_utf16().count() + 4 > 32767 {
        return false;
    }
    unsafe {
        ShellExecuteW(
            HWND::default(),
            &HSTRING::from("open"),
            &HSTRING::from(exe),
            &HSTRING::from(args),
            windows::core::PCWSTR::null(),
            SW_SHOWNORMAL,
        )
        .0 as isize
            > 32
    }
}

fn recycle(files: &[String]) -> bool {
    use windows::Win32::System::Com::CLSCTX_INPROC_SERVER;
    use windows::Win32::UI::Shell::{SHQueryRecycleBinW, SHQUERYRBINFO};
    // Decline remote, removable or inaccessible volumes. Leave Shell prompts
    // enabled and let the Shell honor the user's Recycle Bin configuration.
    let mut checked = 0u32;
    for path in files {
        if local_drive(path) != Some(3) {
            return false;
        }
        let bit = 1u32 << (path.as_bytes()[0].to_ascii_uppercase() - b'A');
        if checked & bit != 0 {
            continue;
        }
        let root = format!(r"{}:\", &path[..1]);
        let mut info = SHQUERYRBINFO {
            cbSize: std::mem::size_of::<SHQUERYRBINFO>() as u32,
            ..Default::default()
        };
        if unsafe { SHQueryRecycleBinW(&HSTRING::from(root.as_str()), &mut info) }.is_err() {
            return false;
        }
        checked |= bit;
    }
    let Some(items) = shell_items(files) else {
        return false;
    };
    unsafe {
        let Ok(op) =
            CoCreateInstance::<_, IFileOperation>(&FileOperation, None, CLSCTX_INPROC_SERVER)
        else {
            return false;
        };
        if op
            .SetOperationFlags(FOF_ALLOWUNDO | FOFX_RECYCLEONDELETE)
            .is_err()
            || op.DeleteItems(&items).is_err()
        {
            return false;
        }
        let result = op.PerformOperations();
        let aborted = op.GetAnyOperationsAborted();
        result.is_ok() && aborted.is_ok_and(|a| !a.as_bool())
    }
}

// Shell optimized moves signal NONE in both places (see "Handling Shell Data
// Transfer Scenarios"). The source must not attempt an unoptimized delete.
fn mark_handled(data: &IDataObject) {
    use windows::Win32::System::{
        Com::{STGMEDIUM, STGMEDIUM_0},
        DataExchange::RegisterClipboardFormatW,
        Memory::{GlobalAlloc, GHND},
    };
    unsafe {
        let format = RegisterClipboardFormatW(windows::core::w!("Performed DropEffect"));
        if format == 0 {
            return;
        }
        let Ok(mem) = GlobalAlloc(GHND, std::mem::size_of::<u32>()) else {
            return;
        };
        let fmt = FORMATETC {
            cfFormat: format as u16,
            ..hdrop_format()
        };
        let mut med = STGMEDIUM {
            tymed: TYMED_HGLOBAL.0 as u32,
            u: STGMEDIUM_0 { hGlobal: mem },
            ..Default::default()
        };
        if data.SetData(&fmt, &med, true).is_err() {
            ReleaseStgMedium(&mut med);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn denied_direct_drops_are_not_offered_while_dragging() {
        for path in [r"C:\Windows\Explorer.EXE",r"C:\Windows\Cmd.exe", r"D:\wt.exe", r"D:\Temp", r"D:\safe.bat"] {
            assert!(!offer_open(Some(path),false));
            assert!(!accepts_documents(path));
        }
        assert!(offer_open(Some(r"D:\中文\图片.EXE"),false));
        assert!(offer_open(Some(r"D:\link.lnk"),false));
        assert!(offer_open(Some(r"shell:AppsFolder\viewer"),false));
        assert!(offer_open(None,true));
        assert!(offer_open(Some(r"C:\Program Files\WindowsApps\Example\viewer.exe"),true));
        assert!(!offer_open(None,false));
    }

    #[test]
    fn never_claim_an_effect_the_source_disallowed() {
        for bits in 0..8 {
            for z in [Zone::Trash, Zone::Open(Some("viewer".into()), None)] {
                assert_eq!(permitted(&z, DROPEFFECT(bits)).0 & !bits, 0);
            }
        }
    }
    #[test]
    fn copy_only_and_empty_drags_cannot_delete_and_failed_launch_is_not_success() {
        let files = ["example.pdf".into()];
        let app = Zone::Open(None, Some("demo".into()));
        for z in [Zone::Trash, app.clone()] {
            assert_eq!(
                perform(
                    &z,
                    DROPEFFECT(3),
                    &[],
                    |_, _, _| unreachable!(),
                    |_| unreachable!()
                ),
                DROPEFFECT_NONE
            );
        }
        assert_eq!(
            perform(
                &Zone::Trash,
                DROPEFFECT_COPY,
                &files,
                |_, _, _| unreachable!(),
                |_| unreachable!()
            ),
            DROPEFFECT_NONE
        );
        assert_eq!(
            perform(
                &app,
                DROPEFFECT_MOVE,
                &files,
                |_, _, _| unreachable!(),
                |_| unreachable!()
            ),
            DROPEFFECT_NONE
        );
        for ok in [false, true] {
            let got = perform(
                &app,
                DROPEFFECT_COPY,
                &files,
                |_, id, _| {
                    assert_eq!(id, Some("demo"));
                    ok
                },
                |_| unreachable!(),
            );
            assert_eq!(got, if ok { DROPEFFECT_COPY } else { DROPEFFECT_NONE });
        }
        let mut calls = 0;
        let reported = perform(
            &Zone::Trash,
            DROPEFFECT_MOVE,
            &files,
            |_, _, _| unreachable!(),
            |_| calls += 1,
        );
        assert_eq!((calls, reported), (1, DROPEFFECT_NONE));
    }
    #[test]
    fn malformed_paths_and_short_lists_never_become_shell_commands() {
        for bad in [
            r"C:\",
            r"C:\CON.txt",
            r"C:\sub/../bad",
            r"C:\nul .pdf",
            r"C:\com2.log",
            r"C:\lpt².md",
            r"C:\windows\..\x",
            r"C:\x:stream",
            r"C:\a\b.",
            r"C:\folder\",
            r"\\.\PhysicalDrive0",
            r"\\server\share",
            r"\\?\C:\x",
            r"\\host\share\..",
            r"C:\a|b",
            r"C:\a*",
            "C:\\a\nb",
            "C:\\x\0tail",
            "C:\\\"a",
            "1:\\a",
            "🙂:\\a",
        ] {
            assert!(!valid_path(bad), "{bad:?}");
        }
        for good in [
            r"C:\x\图表 1.txt",
            r"\\server\share\é.txt",
            r"C:\常用/应用程序.exe",
            r"D:\.vscode",
        ] {
            assert!(valid_path(good), "{good:?}");
        }
        for bad in [
            r"D:\sample.bat",
            r"D:\report.txt",
            r"C:\Windows\explorer.exe",
            r"C:\Windows\System32\cmd.exe",
            r"C:\WiNdOwS\PowerShell.EXE",
            "powershell.exe",
            r"D:\Terminal.lnk",
            "shell:AppsFolder\\abc",
            r"\\server\share\x.exe",
        ] {
            assert!(!accepts_documents(bad), "{bad:?}");
        }
        assert!(accepts_documents(r"C:\Program Files\应用\Démø.EXE"));

        let header = std::mem::size_of::<DROPFILES>();
        let packet = |wide: bool, payload: &[u8]| {
            let mut buf = vec![0; header];
            let info = DROPFILES {
                pFiles: header as u32,
                fWide: wide.into(),
                ..Default::default()
            };
            unsafe {
                buf.as_mut_ptr().cast::<DROPFILES>().write_unaligned(info);
            }
            buf.extend(payload);
            buf
        };
        let wide = |s: &str| {
            packet(
                true,
                &s.encode_utf16()
                    .flat_map(u16::to_le_bytes)
                    .collect::<Vec<_>>(),
            )
        };
        let mut raw = wide("D:\\示例.txt\0C:\\第 2 张.txt\0\0");
        assert_eq!(
            decode_paths(&raw).unwrap(),
            [r"D:\示例.txt", r"C:\第 2 张.txt"]
        );
        for n in 0..raw.len() {
            assert!(decode_paths(&raw[..n]).is_none(), "prefix {n}");
        }
        raw[..4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(decode_paths(&raw).is_none());
        raw[..4].copy_from_slice(&1u32.to_le_bytes());
        assert!(decode_paths(&raw).is_none());
        assert!(decode_paths(&wide("C:\\ok\0\\\\.\\x\0\0")).is_none());
        assert!(decode_paths(&wide(&format!("{}\0", "C:\\a\0".repeat(MAX_PATHS + 1)))).is_none());
        assert!(decode_paths(&packet(true, &[67, 0, 58, 0, 92, 0, 0, 216, 0, 0, 0, 0])).is_none());
        assert!(decode_paths(&packet(false, b"C:\\a\0")).is_none());
        assert_eq!(
            decode_paths(&packet(false, b"C:\\a\0D:\\b\0\0")).unwrap(),
            [r"C:\a", r"D:\b"]
        );
    }

    #[test]
    fn real_ole_targets_require_the_same_source_and_destination() {
        use windows::Win32::System::Ole::{OleInitialize, OleUninitialize};
        use windows::Win32::System::SystemServices::MK_LBUTTON;
        thread_local! {static CALLS:Cell<(usize,usize)>=const{Cell::new((0,0))};}
        fn inert(z: &Zone, allowed: DROPEFFECT, files: &[String], _: &IDataObject) -> DROPEFFECT {
            if files != [r"D:\应用\图 1.pdf", r"F:\test.txt"] {
                return DROPEFFECT_NONE;
            }
            let (opened, recycled) = CALLS.get();
            perform(
                z,
                allowed,
                files,
                |_, _, _| {
                    CALLS.set((opened + 1, recycled));
                    true
                },
                |_| CALLS.set((opened, recycled + 1)),
            )
        }
        // No real shell launches or file operations, even on a failing assertion.
        let h = HWND(0x1559 as *mut _);
        let pt = POINTL { x: -900, y: 60 };
        let open = Zone::Open(Some(r"D:\viewer.exe".into()), None);
        let publish = |z| set_zones(h, vec![(-950, 0, -850, 85, z)]);
        unsafe {
            OleInitialize(None).unwrap();
        }
        {
            let paths = [r"D:\应用\图 1.pdf".into(), r"F:\test.txt".into()];
            let data = crate::shelf::test_object(&paths);
            let other = crate::shelf::test_object(&paths);
            let t = target(h, inert);
            let run = |from: Zone, to: Zone, keys, drop_data: &IDataObject, leave: bool| {
                publish(Zone::Trash);
                let mut effect = DROPEFFECT(3);
                unsafe {
                    t.DragEnter(&data, MK_LBUTTON, pt, &mut effect).unwrap();
                }
                assert_eq!(effect, DROPEFFECT_NONE); // never inherit a previous drag
                publish(from);
                effect = DROPEFFECT(3);
                unsafe {
                    t.DragOver(MK_LBUTTON, pt, &mut effect).unwrap();
                }
                let preview = effect;
                if leave {
                    unsafe {
                        t.DragLeave().unwrap();
                    }
                }
                publish(to);
                effect = DROPEFFECT(3);
                unsafe {
                    t.Drop(drop_data, keys, pt, &mut effect).unwrap();
                }
                assert!(hit(h, &pt, Clone::clone).is_none());
                (preview, effect)
            };
            let plain = MODIFIERKEYS_FLAGS(0);
            assert_eq!(
                run(open.clone(), open.clone(), plain, &data, false),
                (DROPEFFECT_COPY, DROPEFFECT_COPY)
            );
            assert_eq!(
                run(Zone::Trash, Zone::Trash, plain, &data, false),
                (DROPEFFECT_MOVE, DROPEFFECT_NONE)
            );
            for key in [
                MK_CONTROL,
                MK_SHIFT,
                MK_RBUTTON,
                MODIFIERKEYS_FLAGS(windows::Win32::System::Ole::MK_ALT),
            ] {
                assert_eq!(
                    run(Zone::Trash, Zone::Trash, key, &data, false).1,
                    DROPEFFECT_NONE
                );
            }
            for (a, b) in [
                (open.clone(), Zone::Trash),
                (Zone::Trash, open.clone()),
                (open.clone(), Zone::Open(Some("other".into()), None)),
            ] {
                assert_eq!(run(a, b, plain, &data, false).1, DROPEFFECT_NONE);
            }
            assert_eq!(
                run(open.clone(), open.clone(), plain, &other, false).1,
                DROPEFFECT_NONE
            );
            assert_eq!(
                run(open.clone(), open.clone(), plain, &data, true).1,
                DROPEFFECT_NONE
            );
            assert_eq!(CALLS.get(), (1, 1));
        }
        unsafe {
            OleUninitialize();
        }
    }

    #[test]
    fn zones_are_screen_relative_and_gaps_are_not_targets() {
        let h = HWND(0x7311 as *mut _);
        set_zones(h, vec![(-210, 2, -150, 40, Zone::Trash)]);
        for (x, y, yes) in [
            (-210, 2, true),
            (-151, 39, true),
            (-150, 39, false),
            (-160, 40, false),
            (20, 20, false),
        ] {
            assert_eq!(hit(h, &POINTL { x, y }, Clone::clone).is_some(), yes);
        }
        set_zones(h, vec![]);
        assert!(hit(h, &POINTL { x: -180, y: 30 }, Clone::clone).is_none());
    }
}

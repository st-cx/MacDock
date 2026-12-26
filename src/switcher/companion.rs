//! Opt-in bridge for Alt+Tab over an administrator window. The shell receives
//! only the bundled component and the current process ID. No installer, task,
//! extra logon entry, persistent service or change to Windows policy.
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use windows::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_SHARE_READ, FILE_SHARE_WRITE,
};

#[cfg(companion_embedded)]
const BUNDLED: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/macdock-hotkeys.exe"));
#[cfg(not(companion_embedded))]
const BUNDLED: &[u8] = &[];

static WANTED: AtomicBool = AtomicBool::new(false);
static READY: AtomicBool = AtomicBool::new(false);
static STARTING: AtomicBool = AtomicBool::new(false);
static EXPECTED: AtomicU32 = AtomicU32::new(0);

pub(super) fn wants() -> bool {
    WANTED.load(Ordering::Acquire)
}
pub(super) fn starting() -> bool {
    STARTING.load(Ordering::Acquire)
}
pub(super) fn accepts(pid: u32) -> bool {
    matches_child(wants(), EXPECTED.load(Ordering::Acquire), pid)
}
pub(super) fn revoke(pid: u32) {
    let _ = EXPECTED.compare_exchange(pid, 0, Ordering::AcqRel, Ordering::Acquire);
}

fn matches_child(wanted: bool, child: u32, pid: u32) -> bool {
    wanted && child != 0 && child == pid
}

pub(super) fn note(enabled: bool) -> &'static str {
    if BUNDLED.is_empty() {
        "This build does not include the administrator component."
    } else if !enabled {
        "Only the Alt+Tab component requests administrator rights."
    } else if super::assist_pid() != 0 {
        "The separate Alt+Tab component is running as administrator."
    } else if starting() {
        "Waiting for the Alt+Tab component to start…"
    } else {
        "Standard mode. Turn this option off and on to retry."
    }
}

pub(super) fn configure(on: bool) {
    if WANTED.swap(on, Ordering::AcqRel) == on {
        return;
    }
    if on {
        try_start();
    } else {
        EXPECTED.store(0, Ordering::Release);
        super::ASSIST_PID.store(0, Ordering::Release);
        super::recheck();
    }
}

#[cfg(test)]
pub(super) fn test_owner(id: u32) {
    configure(true);
    EXPECTED.store(id, Ordering::Release);
}

pub(super) fn ready() {
    READY.store(true, Ordering::Release);
    try_start();
}

fn try_start() {
    // Only a setting transition or the initial switcher startup can get here.
    // An unsuccessful launch must not cause a loop of elevation prompts.
    if cfg!(test)
        || BUNDLED.is_empty()
        || !READY.load(Ordering::Acquire)
        || !wants()
        || super::assist_pid() != 0
        || STARTING.swap(true, Ordering::AcqRel)
    {
        return;
    }
    if std::thread::Builder::new()
        .name("Alt+Tab setup".into())
        .spawn(|| {
            let _ = launch();
            STARTING.store(false, Ordering::Release);
            crate::update::notify_settings();
        })
        .is_err()
    {
        STARTING.store(false, Ordering::Release);
    }
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid Alt+Tab component")
}

// Hold the two application directories without delete sharing across the
// shell request. Refuse links, junctions, surprising types and changed bytes.
fn directory(path: &Path) -> io::Result<File> {
    match fs::create_dir(path) {
        Ok(()) => (),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
        Err(e) => return Err(e),
    }
    let dir = OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0 | FILE_FLAG_BACKUP_SEMANTICS.0)
        .share_mode(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0)
        .open(path)?;
    let meta = dir.metadata()?;
    if !meta.is_dir() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
        return Err(invalid());
    }
    Ok(dir)
}

fn verified_file(path: &Path, bytes: &[u8]) -> io::Result<File> {
    if !bytes.starts_with(b"MZ") {
        return Err(invalid());
    }
    // Never overwrite an existing executable, even a damaged one.
    match OpenOptions::new()
        .write(true)
        .create_new(true)
        .share_mode(0)
        .open(path)
    {
        Ok(mut f) => {
            f.write_all(bytes)?;
            f.sync_all()?;
        }
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
        Err(e) => return Err(e),
    }
    let mut f = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ.0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(path)?;
    let meta = f.metadata()?;
    if !meta.is_file()
        || meta.len() != bytes.len() as u64
        || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0
    {
        return Err(invalid());
    }
    let mut chunk = [0u8; 16384];
    for expected in bytes.chunks(chunk.len()) {
        let buf = &mut chunk[..expected.len()];
        f.read_exact(buf)?;
        if buf != expected {
            return Err(invalid());
        }
    }
    Ok(f)
}

fn launch() -> Option<()> {
    use sha2::{Digest, Sha256};
    use std::path::PathBuf;
    use windows::core::{w, HSTRING, PCWSTR};
    use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_TIMEOUT};
    use windows::Win32::System::Com::{
        CoInitializeEx, CoTaskMemFree, CoUninitialize, COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::System::Threading::{GetProcessId, WaitForSingleObject};
    use windows::Win32::UI::Shell::{
        FOLDERID_LocalAppData, SHGetKnownFolderPath, ShellExecuteExW, KNOWN_FOLDER_FLAG,
        SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
    };
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            unsafe {
                CoUninitialize();
            }
        }
    }
    struct Child(HANDLE);
    impl Drop for Child {
        fn drop(&mut self) {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }

    if !wants() {
        return None;
    }
    let (base, _com) = unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().ok()?;
        let com = Apartment;
        let path = SHGetKnownFolderPath(&FOLDERID_LocalAppData, KNOWN_FOLDER_FLAG(0), None).ok()?;
        use std::os::windows::ffi::OsStringExt;
        let base = PathBuf::from(std::ffi::OsString::from_wide(path.as_wide()));
        CoTaskMemFree(Some(path.0.cast()));
        (base, com)
    };
    if !matches!(base.components().next(), Some(std::path::Component::Prefix(p)) if matches!(p.kind(),std::path::Prefix::Disk(_)))
        || !base.is_absolute()
    {
        return None;
    }
    let root = base.join("MacDock-StCX");
    let _root = directory(&root).ok()?;
    let dir = root.join("Components");
    let _dir = directory(&dir).ok()?;
    let hash = format!("{:x}", Sha256::digest(BUNDLED));
    let file = dir.join(format!("MacDock-Hotkeys-{}.exe", &hash[..16]));
    let _pinned = verified_file(&file, BUNDLED).ok()?;
    let exe = HSTRING::from(file.as_os_str());
    let args = HSTRING::from(format!("--session {}", std::process::id()));
    let directory = HSTRING::from(dir.as_os_str());
    let mut req = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(exe.as_ptr()),
        lpParameters: PCWSTR(args.as_ptr()),
        lpDirectory: PCWSTR(directory.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    if !wants() {
        return None;
    }
    unsafe {
        ShellExecuteExW(&mut req).ok()?;
    }
    if req.hProcess.is_invalid() {
        return None;
    }
    let process = Child(req.hProcess);
    let id = unsafe { GetProcessId(process.0) };
    if id == 0 || !wants() {
        return None;
    }
    EXPECTED.store(id, Ordering::Release);
    for _ in 0..120 {
        if !wants() || unsafe { WaitForSingleObject(process.0, 50) } != WAIT_TIMEOUT {
            break;
        }
        if super::assist_pid() == id {
            return Some(());
        }
    }
    let _ = EXPECTED.compare_exchange(id, 0, Ordering::AcqRel, Ordering::Acquire);
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_accept_the_launched_process_while_enabled() {
        assert!(!matches_child(false, 107, 107));
        assert!(!matches_child(true, 0, 0));
        assert!(!matches_child(true, 107, 108));
        assert!(matches_child(true, 107, 107));
    }

    #[test]
    fn component_cache_never_overwrites_modified_files() {
        let dir =
            std::env::temp_dir().join(format!("MacDock-component-test-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let file = dir.join("sample.bin");
        let bytes = b"MZtest-only";
        {
            let _guard = directory(&dir).unwrap();
            assert!(verified_file(&file, b"").is_err());
            assert!(!file.exists());
            let locked = verified_file(&file, bytes).unwrap();
            assert!(fs::write(&file, b"MZchanged!!").is_err());
            drop(locked);
            assert!(verified_file(&file, bytes).is_ok());
            assert!(verified_file(&file, b"MZchanged!!").is_err());
            assert_eq!(fs::read(&file).unwrap(), bytes);
        }
        fs::remove_file(file).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}

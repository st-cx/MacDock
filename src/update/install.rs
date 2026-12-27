//! Portable updater. The running binary copies itself beside the installation.
//! Its child receives the verified bytes on a private pipe, preflights the new
//! binary, and waits for a clean parent exit. Only allowlisted files are moved.
use super::{sha_valid, verified, version, Release, MAX_ZIP, VERSION};
use std::{
    collections::HashSet,
    fs::{self, OpenOptions},
    io::{self, Cursor, Read, Write},
    os::windows::{ffi::OsStringExt, fs::MetadataExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};
use windows::{
    core::PWSTR,
    Win32::{
        Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0},
        System::{Com::CoCreateGuid, Diagnostics::ToolHelp::*, Threading::*},
    },
};
#[path = "../package_files.rs"]
mod package_files;
use package_files::FILES;
const CLEAN: &str = "MACDOCK_UPDATED_STAGE";
const MAX_EXPANDED: u64 = 128 << 20;

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid MacDock update")
}
fn ordinary(path: &Path, dir: bool) -> io::Result<()> {
    let m = fs::symlink_metadata(path)?;
    if m.file_attributes() & 0x400 != 0 || (if dir { !m.is_dir() } else { !m.is_file() }) {
        return Err(invalid());
    }
    Ok(())
}
fn stage_name(pid: u32) -> io::Result<String> {
    let nonce = unsafe { CoCreateGuid() }.map_err(|_| invalid())?.to_u128();
    Ok(format!(".macdock-update-{pid}-{nonce:032x}"))
}
fn valid_name(name: &str) -> bool {
    let Some((pid, nonce)) = name.strip_prefix(".macdock-update-").and_then(|s| s.split_once('-')) else {
        return false;
    };
    pid.bytes().all(|b| b.is_ascii_digit())
        && pid.parse::<u32>().is_ok_and(|n| n > 0)
        && nonce.len() == 32
        && nonce.bytes().all(|b| b.is_ascii_hexdigit())
}
fn extract(bytes: &[u8], dest: &Path) -> io::Result<()> {
    if bytes.is_empty() || bytes.len() > MAX_ZIP {
        return Err(invalid());
    }
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).map_err(|_| invalid())?;
    if zip.len() != FILES.len() {
        return Err(invalid());
    }
    let mut seen = HashSet::new();
    let mut remaining = MAX_EXPANDED;
    fs::create_dir(dest)?;
    fs::create_dir(dest.join("fonts"))?;
    for i in 0..zip.len() {
        let mut file = zip.by_index(i).map_err(|_| invalid())?;
        let name = FILES
            .iter()
            .copied()
            .find(|s| s.as_bytes() == file.name_raw())
            .ok_or_else(invalid)?;
        if file.is_symlink()
            || !file.is_file()
            || file.encrypted()
            || !seen.insert(name)
            || file.size() == 0
            || file.size() > remaining
        {
            return Err(invalid());
        }
        let size = file.size();
        remaining -= size;
        let mut out = OpenOptions::new().write(true).create_new(true).open(dest.join(name))?;
        if io::copy(&mut file.by_ref().take(size + 1), &mut out)? != size {
            return Err(invalid());
        }
        out.sync_all()?;
    }
    Ok(())
}
fn preflight(dest: &Path, tag: &str) -> io::Result<()> {
    let exe = dest.join("macdock.exe");
    ordinary(&exe, false)?;
    let mut child = Command::new(exe)
        .current_dir(dest)
        .arg("--self-test")
        .creation_flags(CREATE_NO_WINDOW.0)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .stdin(Stdio::null())
        .spawn()?;
    let started = Instant::now();
    loop {
        if let Some(s) = child.try_wait()? {
            if !s.success() {
                return Err(invalid());
            }
            break;
        }
        if started.elapsed() > Duration::from_secs(20) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::ErrorKind::TimedOut.into());
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    let mut out = Vec::new();
    child
        .stdout
        .take()
        .ok_or_else(invalid)?
        .take(4096)
        .read_to_end(&mut out)?;
    let data: serde_json::Value = serde_json::from_slice(&out).map_err(|_| invalid())?;
    if data["ok"] != true || data["version"] != tag || data["arch"] != "x86_64" {
        return Err(invalid());
    }
    Ok(())
}
fn discard_tree(dir: &Path) {
    if ordinary(dir, true).is_err() {
        return;
    }
    let fonts = dir.join("fonts");
    let fonts_ok = ordinary(&fonts, true).is_ok();
    for name in FILES {
        if !name.contains('/') || fonts_ok {
            let path = dir.join(name);
            if ordinary(&path, false).is_ok() {
                let _ = fs::remove_file(path);
            }
        }
    }
    if fonts_ok {
        let _ = fs::remove_dir(fonts);
    }
    let _ = fs::remove_dir(dir);
}
fn discard(stage: &Path) {
    if ordinary(stage, true).is_err() {
        return;
    }
    for which in ["old", "new"] {
        discard_tree(&stage.join(which));
    }
    let worker = stage.join("worker.exe");
    if ordinary(&worker, false).is_ok() {
        let _ = fs::remove_file(worker);
    }
    let _ = fs::remove_dir(stage);
}
/// An injected environment value must never direct cleanup to a different
/// directory. Expect only the child's immediate, uniquely named sibling.
pub fn cleanup() {
    let Ok(name) = std::env::var(CLEAN) else { return };
    std::env::remove_var(CLEAN);
    if !valid_name(&name) {
        return;
    }
    let Ok(exe) = std::env::current_exe() else { return };
    let Some(root) = exe.parent() else { return };
    let stage = root.join(name);
    let _ = std::thread::Builder::new()
        .name("release-cleanup".into())
        .spawn(move || {
            for _ in 0..20 {
                std::thread::sleep(Duration::from_millis(250));
                if ordinary(&stage, true).is_err() {
                    break;
                }
                let worker = stage.join("worker.exe");
                if ordinary(&worker, false).is_ok() && fs::remove_file(&worker).is_err() {
                    continue;
                }
                discard(&stage);
                break;
            }
        });
}

/// Record a replacement before moving the new file. If that move fails,
/// its old copy must participate in rollback too. A failed rollback keeps
/// the recovery directory intact for manual recovery.
fn replace(root: &Path, stage: &Path, launch: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
    let old = stage.join("old");
    let new = stage.join("new");
    ordinary(root, true)?;
    ordinary(stage, true)?;
    ordinary(&new, true)?;
    ordinary(&new.join("fonts"), true)?;
    fs::create_dir(&old)?;
    fs::create_dir(old.join("fonts"))?;
    match fs::create_dir(root.join("fonts")) {
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => ordinary(&root.join("fonts"), true)?,
        other => other?,
    }
    let mut moved = Vec::new();
    let result = (|| {
        for &name in FILES {
            let dst = root.join(name);
            let src = new.join(name);
            ordinary(&src, false)?;
            let exists = match ordinary(&dst, false) {
                Ok(()) => {
                    fs::rename(&dst, old.join(name))?;
                    true
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => false,
                Err(e) => return Err(e),
            };
            moved.push((name, exists, false));
            fs::rename(&src, &dst)?;
            if let Some(entry) = moved.last_mut() {
                entry.2 = true;
            }
        }
        launch()
    })();
    if let Err(e) = result {
        let mut complete = true;
        for (name, exists, installed) in moved.into_iter().rev() {
            let dst = root.join(name);
            if installed && fs::rename(&dst, new.join(name)).is_err() {
                complete = false;
                continue;
            }
            if exists && fs::rename(old.join(name), &dst).is_err() {
                complete = false;
            }
        }
        if complete {
            discard_tree(&old);
        }
        return Err(e);
    }
    Ok(())
}

pub(super) fn begin(info: &Release, bytes: &[u8], arm: impl FnOnce(std::process::ChildStdin) -> bool) -> io::Result<()> {
    let exe = std::env::current_exe()?;
    let root = exe.parent().ok_or_else(invalid)?;
    if !exe.file_name().is_some_and(|s| s.eq_ignore_ascii_case("macdock.exe"))
        || !verified(bytes, info.size, &info.digest)
    {
        return Err(invalid());
    }
    ordinary(root, true)?;
    ordinary(&exe, false)?;
    let pid = std::process::id();
    let stage = root.join(stage_name(pid)?);
    fs::create_dir(&stage)?;
    let result = (|| {
        let worker = stage.join("worker.exe");
        let mut file = OpenOptions::new().write(true).create_new(true).open(&worker)?;
        io::copy(&mut fs::File::open(&exe)?, &mut file)?;
        file.sync_all()?;
        drop(file);
        let mut child = Command::new(&worker)
            .current_dir(&stage)
            .arg("--apply-update")
            .arg(pid.to_string())
            .arg(&info.tag)
            .arg(&info.digest)
            .arg(info.size.to_string())
            .creation_flags(CREATE_NO_WINDOW.0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let handshake = (|| {
            let mut input = child.stdin.take().ok_or_else(invalid)?;
            input.write_all(bytes)?;
            let mut msg = [0u8; 8];
            child.stdout.take().ok_or_else(invalid)?.read_exact(&mut msg)?;
            if &msg != b"MD_READY" || !arm(input) {
                return Err(invalid());
            }
            Ok(())
        })();
        // A successful handoff ends this process. Only a rejected quit or
        // failed handshake can reach the cleanup path while it is alive.
        let _ = child.wait();
        handshake?;
        Err(invalid())
    })();
    if result.is_err() {
        discard(&stage);
    }
    result
}

struct Handle(HANDLE);
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}
fn parent(root: &Path, pid: u32) -> io::Result<Handle> {
    unsafe {
        let handle = Handle(
            OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE, false, pid).map_err(|_| invalid())?,
        );
        let snap = Handle(CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).map_err(|_| invalid())?);
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        Process32FirstW(snap.0, &mut entry).map_err(|_| invalid())?;
        while entry.th32ProcessID != std::process::id() {
            Process32NextW(snap.0, &mut entry).map_err(|_| invalid())?;
        }
        if entry.th32ParentProcessID != pid {
            return Err(invalid());
        }
        let mut buf = vec![0u16; 32768];
        let mut len = buf.len() as u32;
        QueryFullProcessImageNameW(handle.0, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len)
            .map_err(|_| invalid())?;
        let path = PathBuf::from(std::ffi::OsString::from_wide(&buf[..len as usize]));
        if path.canonicalize()? != root.join("macdock.exe").canonicalize()? {
            return Err(invalid());
        }
        Ok(handle)
    }
}

fn require_approval(input: &mut impl Read) -> io::Result<()> {
    let mut permit = [0];
    input.read_exact(&mut permit)?;
    if permit != [1] {
        return Err(invalid());
    }
    Ok(())
}

pub fn worker() -> io::Result<()> {
    let args: Vec<String> = std::env::args_os()
        .skip(2)
        .filter_map(|a| a.into_string().ok())
        .collect();
    let [pid, tag, digest, size] = args.as_slice() else {
        return Err(invalid());
    };
    let pid = pid.parse::<u32>().map_err(|_| invalid())?;
    let size = size.parse::<usize>().map_err(|_| invalid())?;
    if size == 0 || size > MAX_ZIP || version(tag) <= version(VERSION) || !sha_valid(digest) {
        return Err(invalid());
    }
    let exe = std::env::current_exe()?;
    let stage = exe.parent().ok_or_else(invalid)?;
    let root = stage.parent().ok_or_else(invalid)?;
    let name = stage.file_name().and_then(|s| s.to_str()).ok_or_else(invalid)?;
    if exe.file_name().is_none_or(|s| s != "worker.exe")
        || !valid_name(name)
        || !name.starts_with(&format!(".macdock-update-{pid}-"))
    {
        return Err(invalid());
    }
    ordinary(stage, true)?;
    ordinary(root, true)?;
    let parent = parent(root, pid)?;
    let mut bytes = vec![0; size];
    let mut input = std::io::stdin().lock();
    input.read_exact(&mut bytes)?;
    if !verified(&bytes, size, digest) {
        return Err(invalid());
    }
    let new = stage.join("new");
    extract(&bytes, &new)?;
    drop(bytes);
    preflight(&new, tag)?;
    std::io::stdout().write_all(b"MD_READY")?;
    std::io::stdout().flush()?;
    require_approval(&mut input)?;
    drop(input);
    if unsafe { WaitForSingleObject(parent.0, 25_000) } != WAIT_OBJECT_0 {
        return Err(io::ErrorKind::TimedOut.into());
    }
    let start = || Command::new(root.join("macdock.exe"));
    let result = replace(root, stage, || {
        start()
            .current_dir(root)
            .env(CLEAN, name)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map(|_| ())
    });
    if result.is_err() {
        let mut command = start();
        if !stage.join("old").exists() {
            command.env(CLEAN, name);
        }
        let _ = command
            .current_dir(root)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::fs::OpenOptionsExt;
    #[test]
    fn preflight_or_parent_exit_alone_cannot_commit_an_update() {
        assert!(require_approval(&mut &[][..]).is_err());
        assert!(require_approval(&mut &[0][..]).is_err());
        assert!(require_approval(&mut &[2, 1][..]).is_err());
        assert!(require_approval(&mut &[1][..]).is_ok());
    }
    struct Fixture {
        root: PathBuf,
        stage: PathBuf,
    }
    impl Fixture {
        fn new() -> Self {
            let root = std::env::temp_dir().join(stage_name(std::process::id()).unwrap());
            let stage = root.join("stage");
            fs::create_dir(&root).unwrap();
            fs::create_dir(&stage).unwrap();
            fs::create_dir(root.join("fonts")).unwrap();
            fs::write(root.join("config.json"), "local").unwrap();
            for name in FILES {
                fs::write(root.join(name), "old").unwrap();
            }
            Self { root, stage }
        }
        fn ready(&self) {
            extract(&archive(FILES), &self.stage.join("new")).unwrap();
        }
        fn check(&self, expected: &str) {
            for name in FILES {
                assert_eq!(fs::read_to_string(self.root.join(name)).unwrap(), expected, "{name}");
            }
            assert_eq!(fs::read_to_string(self.root.join("config.json")).unwrap(), "local");
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            discard(&self.stage);
            let _ = fs::remove_file(self.root.join("config.json"));
            discard_tree(&self.root);
        }
    }
    fn archive(paths: &[&str]) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for name in paths {
            zip.start_file(
                name,
                zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated),
            )
            .unwrap();
            zip.write_all(b"new").unwrap();
        }
        zip.finish().unwrap().into_inner()
    }
    #[test]
    fn replace_keeps_local_files() {
        let f = Fixture::new();
        f.ready();
        replace(&f.root, &f.stage, || Ok(())).unwrap();
        f.check("new");
        assert_eq!(fs::read(f.stage.join("old/macdock.exe")).unwrap(), b"old");
    }
    #[test]
    fn locked_last_file_rolls_everything_back() {
        let f = Fixture::new();
        f.ready();
        let locked = OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(f.root.join("macdock.exe"))
            .unwrap();
        assert!(replace(&f.root, &f.stage, || panic!("launched despite lock")).is_err());
        drop(locked);
        f.check("old");
    }
    #[test]
    fn failed_launch_restores_exact_previous_layout() {
        let f = Fixture::new();
        f.ready();
        let absent = f.root.join("Release Notes.md");
        fs::remove_file(&absent).unwrap();
        assert!(replace(&f.root, &f.stage, || Err(invalid())).is_err());
        assert!(!absent.exists());
        fs::write(absent, "old").unwrap();
        f.check("old");
    }
    #[test]
    fn partially_locked_new_file_restores_the_last_backup() {
        let f = Fixture::new();
        f.ready();
        let locked = OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(f.stage.join("new/macdock.exe"))
            .unwrap();
        assert!(replace(&f.root, &f.stage, || panic!("launched despite lock")).is_err());
        drop(locked);
        f.check("old");
    }
    #[test]
    fn rejects_corruption_unknown_paths_and_untrusted_cleanup_names() {
        for name in [
            "",
            ".macdock-update-0-",
            "../../outside",
            "C:\\Windows",
            ".macdock-update-9-00000000000000000000000000000000/..",
        ] {
            assert!(!valid_name(name));
        }
        assert!(valid_name(&stage_name(1).unwrap()));
        for path in [
            "../config.json",
            "images/bad",
            "macdock.exe:bad",
            "fonts\\Inter.ttf",
            "MACDOCK.exe",
        ] {
            let f = Fixture::new();
            let mut manifest = FILES.to_vec();
            manifest[0] = path;
            assert!(extract(&archive(&manifest), &f.stage.join("new")).is_err());
            f.check("old");
        }
        let f = Fixture::new();
        let mut damaged = archive(FILES);
        damaged.truncate(damaged.len() / 2);
        assert!(extract(&damaged, &f.stage.join("new")).is_err());
        assert!(extract(&archive(&FILES[1..]), &f.stage.join("new")).is_err());
        f.check("old");
    }
    #[test]
    #[ignore = "requires a locally built portable archive"]
    fn packaged_executable_passes_preflight_and_rollback() {
        let file = std::env::var_os("MACDOCK_TEST_PACKAGE").unwrap();
        let bytes = fs::read(file).unwrap();
        let f = Fixture::new();
        let dir = f.stage.join("new");
        extract(&bytes, &dir).unwrap();
        preflight(&dir, VERSION).unwrap();
        assert!(preflight(&dir, "v0.0.1").is_err());
        assert!(replace(&f.root, &f.stage, || Err(invalid())).is_err());
        f.check("old");
        preflight(&dir, VERSION).unwrap();
    }
}

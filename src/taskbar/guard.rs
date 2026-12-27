//! Optional taskbar crash recovery. The companion is the same unprivileged
//! binary. It waits on two kernel objects, never polls the user's desktop,
//! and can only restore a journal left by its parent.
use std::{
    os::windows::{
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
        process::CommandExt,
    },
    process::{Child, Command},
    sync::Mutex,
};
use windows::{
    core::{w, PCWSTR, PWSTR},
    Win32::{
        Foundation::{HANDLE, WAIT_ABANDONED, WAIT_OBJECT_0},
        System::Threading::*,
    },
};

static GUARD: Mutex<Option<Guard>> = Mutex::new(None);
struct Guard {
    stop: OwnedHandle,
    child: Child,
}
fn raw(h: &OwnedHandle) -> HANDLE {
    HANDLE(h.as_raw_handle())
}
unsafe fn own(h: HANDLE) -> OwnedHandle {
    unsafe { OwnedHandle::from_raw_handle(h.0) }
}
fn label(pid: u32, nonce: u128, name: &str) -> Vec<u16> {
    crate::shell::wide(&format!(r"Local\MacDock.Taskbar.{pid}.{nonce:x}.{name}"))
}
fn image(h: HANDLE) -> Option<Vec<u16>> {
    let mut buf = vec![0; 32768];
    let mut n = buf.len() as u32;
    unsafe {
        QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut n).ok()?;
    }
    buf.truncate(n as usize);
    Some(buf)
}

impl Guard {
    fn spawn(mut cmd: Command) -> Option<Self> {
        let pid = std::process::id();
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?
            .as_nanos();
        let event = |name| unsafe {
            CreateEventW(None, true, false, PCWSTR(label(pid, nonce, name).as_ptr()))
                .ok()
                .map(|h| own(h))
        };
        let ready = event("ready")?;
        let stop = event("stop")?;
        let child = cmd
            .env("MACDOCK_GUARD_OWNER", format!("{pid}/{nonce}"))
            .creation_flags(CREATE_NO_WINDOW.0)
            .spawn()
            .ok()?;
        let guard = Self { child, stop };
        let result =
            unsafe { WaitForMultipleObjects(&[raw(&ready), HANDLE(guard.child.as_raw_handle())], false, 1250) };
        (result == WAIT_OBJECT_0).then_some(guard)
    }
}
impl Drop for Guard {
    fn drop(&mut self) {
        unsafe {
            let _ = SetEvent(raw(&self.stop));
        }
    }
}

pub(super) fn arm() -> bool {
    let Ok(mut guard) = GUARD.lock() else {
        return false;
    };
    if guard
        .as_mut()
        .is_some_and(|g| matches!(g.child.try_wait(), Ok(None)))
    {
        return true;
    }
    let Ok(path) = std::env::current_exe() else {
        return false;
    };
    let mut cmd = Command::new(path);
    cmd.arg("--taskbar-guard");
    *guard = Guard::spawn(cmd);
    guard.is_some()
}
pub(super) fn disarm() {
    if let Ok(mut guard) = GUARD.lock() {
        guard.take();
    }
}

fn wait_owner() -> Option<bool> {
    let raw_input = std::env::var("MACDOCK_GUARD_OWNER").ok()?;
    let (pid, nonce) = raw_input.split_once('/')?;
    let pid = pid.parse::<u32>().ok()?;
    let nonce = nonce.parse::<u128>().ok()?;
    if pid == std::process::id() || pid == 0 {
        return None;
    }
    unsafe {
        let parent = own(OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
            false,
            pid,
        )
        .ok()?);
        if image(raw(&parent))? != image(GetCurrentProcess())? {
            return None;
        }
        let stop = own(OpenEventW(
            SYNCHRONIZATION_SYNCHRONIZE,
            false,
            PCWSTR(label(pid, nonce, "stop").as_ptr()),
        )
        .ok()?);
        let ready = own(OpenEventW(
            EVENT_MODIFY_STATE,
            false,
            PCWSTR(label(pid, nonce, "ready").as_ptr()),
        )
        .ok()?);
        SetEvent(raw(&ready)).ok()?;
        drop(ready);
        let result = WaitForMultipleObjects(&[raw(&stop), raw(&parent)], false, INFINITE);
        // Stop wins even if both events became ready during an update.
        Some(result.0 == WAIT_OBJECT_0.0 + 1 && WaitForSingleObject(raw(&stop), 0) != WAIT_OBJECT_0)
    }
}

fn exclusive(name: PCWSTR, work: impl FnOnce() -> bool) -> bool {
    unsafe {
        let Ok(h) = CreateMutexW(None, false, name) else {
            return false;
        };
        let mutex = own(h);
        if !matches!(
            WaitForSingleObject(raw(&mutex), 0),
            WAIT_OBJECT_0 | WAIT_ABANDONED
        ) {
            return false;
        }
        let again = work();
        let _ = ReleaseMutex(raw(&mutex));
        again
    }
}

pub(crate) fn run() {
    if wait_owner() != Some(true) {
        return;
    }
    // A crash, not a clean exit. Let a replacement acquire the singleton
    // first. Release it between short retries if Explorer is restarting.
    for delay in [320, 450, 800, 1500, 2500, 4500] {
        std::thread::sleep(std::time::Duration::from_millis(delay));
        if !exclusive(w!("MacDock.Singleton"), || {
            if super::saved().is_none() {
                return false;
            }
            super::restore(true);
            super::saved().is_some()
        }) {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const MODE: &str = "MACDOCK_TEST_OWNER_EXIT";
    fn child(role: &str) -> Command {
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args([
            "--exact",
            "taskbar::guard::tests::guard_child",
            "--ignored",
            "--nocapture",
        ])
        .env("MACDOCK_TEST_GUARD_ROLE", role);
        cmd
    }
    #[test]
    #[ignore = "subprocess fixture, never opens a real taskbar"]
    fn guard_child() {
        let Ok(role) = std::env::var("MACDOCK_TEST_GUARD_ROLE") else {
            return;
        };
        if role == "wait" {
            let crash = wait_owner().expect("handshake failed");
            assert_eq!(crash, std::env::var(MODE).unwrap() == "crash");
            let signal = crate::shell::wide(&std::env::var("MACDOCK_GUARD_TEST_SIGNAL").unwrap());
            unsafe {
                let ok = own(OpenEventW(EVENT_MODIFY_STATE, false, PCWSTR(signal.as_ptr())).unwrap());
                SetEvent(raw(&ok)).unwrap();
            }
        } else {
            let g = Guard::spawn(child("wait")).unwrap();
            if std::env::var(MODE).unwrap() == "crash" {
                // Exit this isolated owner without running the Rust destructor.
                std::process::exit(27);
            }
            drop(g);
        }
    }
    #[test]
    #[ignore = "mock owner and watcher processes. No system setting is read or changed"]
    fn guard_distinguishes_abrupt_exit_and_normal_shutdown() {
        for mode in ["crash", "clean"] {
            let name = format!(r"Local\MacDock.Test.Guard.{}.{mode}", std::process::id());
            let wname = crate::shell::wide(&name);
            let event = unsafe { own(CreateEventW(None, true, false, PCWSTR(wname.as_ptr())).unwrap()) };
            let mut c = child("own");
            c.env(MODE, mode).env("MACDOCK_GUARD_TEST_SIGNAL", name);
            let status = c.status().unwrap();
            assert_eq!(status.code(), Some(if mode == "crash" { 27 } else { 0 }));
            unsafe {
                assert_eq!(WaitForSingleObject(raw(&event), 4000), WAIT_OBJECT_0);
            }
        }
    }

    #[test]
    fn replacement_owner_blocks_stale_recovery() {
        let name = crate::shell::wide(&format!(r"Local\MacDock.Test.Mutex.{}", std::process::id()));
        let (tx, rx) = std::sync::mpsc::channel();
        let (done, wait) = std::sync::mpsc::channel();
        let owner = name.clone();
        let thread = std::thread::spawn(move || {
            exclusive(PCWSTR(owner.as_ptr()), || {
                tx.send(()).unwrap();
                wait.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
                true
            })
        });
        rx.recv_timeout(std::time::Duration::from_secs(3)).unwrap();
        assert!(!exclusive(PCWSTR(name.as_ptr()), || panic!(
            "a replacement is already running"
        )));
        done.send(()).unwrap();
        assert!(thread.join().unwrap());
        assert!(exclusive(PCWSTR(name.as_ptr()), || true));
    }
}

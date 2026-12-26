//! The elevated shortcut component has to confirm the owner is still there,
//! even if the visible panel is waiting for another app's window list. Only
//! liveness checks go to this message-only window on the input thread.
use super::*;

static PORT: AtomicIsize = AtomicIsize::new(0);
static REARM: AtomicBool = AtomicBool::new(false);
static RENEWALS: AtomicU32 = AtomicU32::new(0);
static RECOVERIES: AtomicU32 = AtomicU32::new(0);

pub(super) fn request_check() {
    if assist_pid() != 0 {
        REARM.store(true, Ordering::Release);
    }
}

pub(super) fn port() -> usize {
    PORT.load(Ordering::Acquire) as usize
}
pub(super) fn renewals() -> usize {
    RENEWALS.load(Ordering::Relaxed) as usize
}
pub(super) fn recoveries() -> usize {
    RECOVERIES.load(Ordering::Relaxed) as usize
}

fn pulse(op: usize, id: isize) -> usize {
    let expired = assist_pid() == 0;
    if !matches!(op, PULSE | RENEWED | RESUMED) || assist_message(PULSE, id) != PROTOCOL {
        return 0;
    }
    match op {
        RENEWED => {
            RENEWALS.fetch_add(1, Ordering::Relaxed);
        }
        RESUMED => {
            RECOVERIES.fetch_add(1, Ordering::Relaxed);
        }
        _ => {}
    }
    if REARM.swap(false, Ordering::AcqRel) || expired {
        RENEW
    } else {
        PROTOCOL
    }
}

unsafe extern "system" fn receiver(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_SW_ASSIST {
        return LRESULT(pulse(wp.0, lp.0) as isize);
    }
    if msg == WM_SW_CLOSE_ONE || msg == WM_SW_TAB || msg == WM_CLOSE {
        return LRESULT(0);
    }
    DefWindowProcW(h, msg, wp, lp)
}

pub(super) struct Endpoint(HWND);
impl Endpoint {
    pub(super) fn create() -> Option<Self> {
        unsafe {
            let hinst = GetModuleHandleW(None).ok()?;
            let class = w!("MacDockShortcutStatus");
            let wc = WNDCLASSW {
                lpfnWndProc: Some(receiver),
                hInstance: hinst.into(),
                lpszClassName: class,
                ..Default::default()
            };
            RegisterClassW(&wc);
            let h = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class,
                w!("MacDock Alt+Tab"),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                HMENU::default(),
                hinst,
                None,
            )
            .ok()?;
            PORT.store(h.0 as isize, Ordering::Release);
            Some(Self(h))
        }
    }
}
impl Drop for Endpoint {
    fn drop(&mut self) {
        PORT.store(0, Ordering::Release);
        unsafe {
            let _ = DestroyWindow(self.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "isolated message-only windows, no hooks or keyboard input"]
    fn busy_painter_does_not_block_shortcut_health() {
        // Both windows belong to our test. One deliberately stops dispatching
        // and the other runs the same small message pump as the input thread.
        let (tx, rx) = mpsc::channel();
        let worker = std::thread::spawn(move || unsafe {
            let _port = Endpoint::create().unwrap();
            tx.send(windows::Win32::System::Threading::GetCurrentThreadId())
                .unwrap();
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, HWND::default(), 0, 0).0 > 0 {
                DispatchMessageW(&msg);
            }
        });
        let tid = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let (tx, rx) = mpsc::channel();
        let (done, wait) = mpsc::channel();
        let slow = std::thread::spawn(move || unsafe {
            let h = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                w!("Busy"),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                HMENU::default(),
                GetModuleHandleW(None).unwrap(),
                None,
            )
            .unwrap();
            tx.send(h.0 as isize).unwrap();
            let _ = wait.recv_timeout(Duration::from_secs(7));
            DestroyWindow(h).unwrap();
        });
        let blocked = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let pid = std::process::id();
        ENABLED.store(true, Ordering::Release);
        companion::test_owner(pid);
        assert_eq!(assist_message(HELLO, pid as isize), PROTOCOL);
        let send = |target: isize, op: usize, owner: u32| unsafe {
            let mut result = 0;
            let ok = SendMessageTimeoutW(
                HWND(target as _),
                WM_SW_ASSIST,
                WPARAM(op),
                LPARAM(owner as isize),
                SMTO_ABORTIFHUNG | SMTO_BLOCK | SMTO_ERRORONEXIT,
                220,
                Some(&mut result),
            );
            (ok.0 != 0).then_some(result)
        };
        let port = port() as isize;
        assert_ne!(port, blocked);
        assert_eq!(send(blocked, PULSE, pid), None);
        for _ in 0..6 {
            assert_eq!(send(port, PULSE, pid), Some(PROTOCOL));
            std::thread::sleep(Duration::from_millis(105));
        }
        assert_eq!(send(port, PULSE, pid + 1), Some(0));
        assert_eq!(send(port, LEAVE, pid), Some(0));
        request_check();
        assert_eq!(send(port, PULSE, pid), Some(RENEW));
        assert_eq!(send(port, RENEWED, pid), Some(PROTOCOL));
        assert_eq!(send(port, PULSE, pid), Some(PROTOCOL));
        assert_eq!(renewals(), 1);
        // Simulated sleep. Expire the lease and reject another PID.
        ASSIST_TICK.fetch_sub(5000, Ordering::Relaxed);
        assert_eq!(assist_pid(), 0);
        assert_eq!(send(port, PULSE, pid + 1), Some(0));
        assert_eq!(send(port, PULSE, pid), Some(RENEW));
        assert_eq!(assist_pid(), pid);
        assert_eq!(send(port, RENEWED, pid), Some(PROTOCOL));
        assert_eq!(renewals(), 2);
        companion::configure(false);
        assert_eq!(send(port, PULSE, pid), Some(0));
        assert_eq!(assist_pid(), 0);
        ENABLED.store(false, Ordering::Release);
        done.send(()).unwrap();
        unsafe {
            PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0)).unwrap();
        }
        slow.join().unwrap();
        worker.join().unwrap();
        println!("220 ms timeout reproduced. Six pulses survived the stalled UI, native conflict and sleep renewals, revoked on disable.");
    }
}

//! Pace the UI with the compositor, without making input wait for DwmFlush.
//! Only one flush can be outstanding. No timer or periodic thread wakes at idle.
use std::{
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    sync::{
        mpsc::{sync_channel, SyncSender},
        Arc,
    },
    time::{Duration, Instant},
};
use windows::Win32::{
    Foundation::{HANDLE, WAIT_OBJECT_0},
    Graphics::Dwm::DwmFlush,
    System::Threading::{CreateEventW, SetEvent, WaitForSingleObject},
    UI::WindowsAndMessaging::{MsgWaitForMultipleObjectsEx, MWMO_INPUTAVAILABLE, QS_ALLINPUT},
};

const STALLED: Duration = Duration::from_millis(46);
const FALLBACK: Duration = Duration::from_millis(8);

fn vsync() {
    if unsafe { DwmFlush() }.is_err() {
        // A disconnected/virtual display may have no compositor.
        std::thread::sleep(FALLBACK);
    }
}

struct Worker {
    tick: Arc<OwnedHandle>,
    request: SyncSender<()>,
}

impl Worker {
    fn new(mut flush: impl FnMut() + Send + 'static) -> Option<Self> {
        let tick = unsafe {
            let raw = CreateEventW(None, false, false, None).ok()?;
            Arc::new(OwnedHandle::from_raw_handle(raw.0))
        };
        let done = Arc::clone(&tick);
        let (request, frames) = sync_channel(1);
        std::thread::Builder::new()
            .name("ui-vsync".into())
            .stack_size(256 * 1024)
            .spawn(move || {
                while frames.recv().is_ok() {
                    flush();
                    if unsafe { SetEvent(HANDLE(done.as_raw_handle())) }.is_err() {
                        break;
                    }
                }
            })
            .ok()?;
        Some(Self { tick, request })
    }
}

pub(crate) struct FrameClock {
    worker: Option<Worker>,
    pending: Option<Instant>,
    fallback: Option<Instant>,
    elapsed: f64,
}

impl FrameClock {
    pub(crate) fn new() -> Self {
        Self::with_flush(vsync)
    }
    fn with_flush(flush: impl FnMut() + Send + 'static) -> Self {
        Self {
            worker: Worker::new(flush),
            pending: None,
            fallback: None,
            elapsed: 0.,
        }
    }

    /// Re-enter the message pump as soon as input or a timer arrives. Never
    /// wait on a renderer if the UI already has work.
    pub(crate) fn ready(&mut self, wait: bool) -> bool {
        let Some(start) = self.pending else {
            return true;
        };
        let Some(worker) = self.worker.as_ref() else {
            return true;
        };
        let handle = HANDLE(worker.tick.as_raw_handle());
        let result = unsafe {
            if wait {
                let timeout = STALLED.saturating_sub(start.elapsed());
                let timeout = if timeout.is_zero() {
                    self.fallback
                        .map_or(Duration::ZERO, |t| FALLBACK.saturating_sub(t.elapsed()))
                } else {
                    timeout
                };
                MsgWaitForMultipleObjectsEx(
                    Some(&[handle]),
                    timeout.as_millis().max(1) as u32,
                    QS_ALLINPUT,
                    MWMO_INPUTAVAILABLE,
                )
            } else {
                WaitForSingleObject(handle, 0)
            }
        };
        if result == WAIT_OBJECT_0 {
            self.pending = None;
            self.fallback = None;
            self.elapsed = start.elapsed().as_secs_f64() * 1000.;
            return true;
        }
        // On display reset the compositor may stall. Keep the original
        // worker, bound the fallback rate, and never accumulate requests.
        start.elapsed() >= STALLED && self.fallback.is_none_or(|t| t.elapsed() >= FALLBACK)
    }

    pub(crate) fn submitted(&mut self, ui_ms: f64) {
        if self.pending.is_some() {
            self.fallback = Some(Instant::now());
            return;
        }
        crate::genie::loop_times(ui_ms, self.elapsed);
        let now = Instant::now();
        if self
            .worker
            .as_ref()
            .is_some_and(|w| w.request.try_send(()).is_ok())
        {
            self.pending = Some(now);
        } else {
            self.worker = None;
            vsync();
            self.elapsed = now.elapsed().as_secs_f64() * 1000.;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::{
        Foundation::{HWND, LPARAM, WPARAM},
        System::Threading::GetCurrentThreadId,
        UI::WindowsAndMessaging::*,
    };

    #[test]
    #[ignore = "private desktop, synthetic thread message only"]
    fn input_pumped_while_a_display_tick_is_outstanding() {
        let _desktop = crate::desktop_tests::Desktop::isolated();
        let (tx, rx) = sync_channel(1);
        let (gate, hold) = sync_channel(1);
        let mut clock = FrameClock::with_flush(move || {
            tx.send(()).unwrap();
            let _ = hold.recv_timeout(Duration::from_secs(1));
        });
        let mut msg = MSG::default();
        let id = unsafe { GetCurrentThreadId() };
        unsafe {
            let _ = PeekMessageW(&mut msg, HWND::default(), 0, 0, PM_NOREMOVE);
        }
        clock.submitted(0.);
        rx.recv_timeout(Duration::from_secs(2)).unwrap();
        unsafe {
            PostThreadMessageW(id, WM_APP + 172, WPARAM(1), LPARAM(0)).unwrap();
        }
        assert!(!clock.ready(true));
        unsafe {
            assert!(PeekMessageW(&mut msg, HWND::default(), WM_APP + 172, WM_APP + 172, PM_REMOVE).as_bool());
        }
        assert!(rx.try_recv().is_err());
        gate.send(()).unwrap();
        let start = Instant::now();
        while clock.pending.is_some() && start.elapsed() < Duration::from_secs(1) {
            clock.ready(true);
        }
        assert!(clock.pending.is_none());
        assert!(clock.ready(false));
        assert!(rx.try_recv().is_err());
    }
}

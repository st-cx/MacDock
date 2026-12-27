//! Budget large GDI print surfaces across fan, background and rear windows.
//! The deliberate foreground click keeps its independent, full-size capture.
//! HALFTONE shrinks before the worker hands off its pixels. DIBs held by slow clients
//! count towards one process-wide ceiling, even after a group has timed out.
use std::{
    sync::{Condvar, Mutex},
    time::Instant,
};

const REAR_BYTES: usize = 16 << 20;
const SOURCE_BYTES: usize = 36 << 20;

pub(super) fn pixels(count: usize) -> usize {
    (REAR_BYTES / 4 / count.max(1)).max(1)
}

struct Pool {
    used: Mutex<usize>,
    ready: Condvar,
}
impl Pool {
    const fn new() -> Self {
        Self {
            used: Mutex::new(0),
            ready: Condvar::new(),
        }
    }
    fn claim(&self, bytes: usize, until: Instant) -> Option<Claim<'_>> {
        if bytes == 0 || bytes > SOURCE_BYTES {
            return None;
        }
        let mut used = self.used.lock().ok()?;
        while *used > SOURCE_BYTES - bytes {
            let left = until.checked_duration_since(Instant::now())?;
            let (next, result) = self.ready.wait_timeout(used, left).ok()?;
            if result.timed_out() {
                return None;
            }
            used = next;
        }
        if Instant::now() >= until {
            return None;
        }
        *used += bytes;
        Some(Claim { pool: self, bytes })
    }
}
pub(super) struct Claim<'a> {
    pool: &'a Pool,
    bytes: usize,
}
impl Drop for Claim<'_> {
    fn drop(&mut self) {
        if let Ok(mut n) = self.pool.used.lock() {
            *n -= self.bytes;
            self.pool.ready.notify_all();
        }
    }
}
pub(super) fn claim(w: i32, h: i32, until: Instant) -> Option<Claim<'static>> {
    POOL.claim(source_bytes(w,h)?,until)
}

static POOL: Pool = Pool::new();
fn source_bytes(w: i32, h: i32) -> Option<usize> {
    usize::try_from(w)
        .ok()?
        .checked_mul(usize::try_from(h).ok()?)?
        .checked_mul(4)
}

// Call only on a capture worker. One preview spanning two 4K monitors
// can still be made, but must hold the entire budget while printing.
pub(super) fn preview(w:i32,h:i32) -> Option<Claim<'static>> {
    let bytes=source_bytes(w,h)?;
    if bytes > 18_000_000 * 4 { return None; }
    POOL.claim(bytes.min(SOURCE_BYTES),Instant::now()+std::time::Duration::from_millis(8))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    #[test]
    fn never_start_a_late_capture_and_return_all_space_on_drop() {
        let pool = Pool::new();
        let end = Instant::now() + Duration::from_secs(2);
        assert!(pool.claim(0, end).is_none());
        assert!(pool.claim(SOURCE_BYTES + 1, end).is_none());
        let a = pool.claim(SOURCE_BYTES - 32, end).unwrap();
        let b = pool.claim(32, end).unwrap();
        assert!(pool
            .claim(1, Instant::now() + Duration::from_millis(2))
            .is_none());
        drop(a);
        drop(b);
        assert!(pool.claim(SOURCE_BYTES, Instant::now()).is_none());
        assert!(pool.claim(SOURCE_BYTES, end).is_some());
        assert_eq!(*pool.used.lock().unwrap(), 0);
    }
    #[test]
    fn multi_monitor_preview_is_exclusive_and_returns_its_budget() {
        assert!(preview(-1, 200).is_none() && preview(9000,9000).is_none());
        let hold = preview(7680,2160).unwrap();
        assert!(preview(2560,1440).is_none());
        assert!(claim(512,512,Instant::now()+Duration::from_millis(2)).is_none());
        drop(hold);
        let _a = claim(2560,1440,Instant::now()+Duration::from_secs(1)).unwrap();
        let _b = preview(2560,1440).unwrap();
        assert!(preview(2560,1440).is_none());
    }
    #[test]
    fn captures_fit_landscape_portrait_and_tiny_groups() {
        for n in [1, 2, 3, 4, 16, 63, 128] {
            for (w, h) in [
                (2560, 1440),
                (1080, 1920),
                (1920, 1080),
                (3600, 100),
                (100, 3600),
                (1, 8000000),
                (16, 16),
            ] {
                let (dw, dh) = crate::gfx::fit_pixels(w, h, pixels(n));
                assert!(dw > 0 && dh > 0 && dw <= w && dh <= h);
                assert!((dw as usize) * (dh as usize) * 4 * n <= REAR_BYTES);
                if w as usize * h as usize <= pixels(n) {
                    assert_eq!((dw, dh), (w, h));
                }
            }
        }
    }
}

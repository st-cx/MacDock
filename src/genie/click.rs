//! A Dock click has a short, cancellable preparation phase. The UI can
//! process another click while the screen copy or a covered app is slow.
//! A completed copy is never applied to another foreground window.
use super::*;
use std::sync::mpsc::{sync_channel, Receiver, TryRecvError};

pub(super) type Pictures = Vec<(isize, Frame, R)>;
const CLICK_WAIT: Duration = Duration::from_millis(85);

// The UI is the sole owner. A replacement, timeout or Stage selection
// immediately invalidates not-yet-started reads without a UI-thread join.
#[derive(Clone)]
pub(super) struct Request {
    owner: std::sync::Weak<()>,
    until: Instant,
}
impl Request {
    pub(super) fn new(owner: &Arc<()>, started: Instant) -> Self {
        Self { owner: Arc::downgrade(owner), until: started + CLICK_WAIT }
    }
    pub(super) fn current(&self) -> bool {
        self.owner.strong_count() != 0 && Instant::now() < self.until
    }
    pub(super) fn deadline(&self, local: Instant) -> Instant {
        local.min(self.until)
    }
}
static CAPTURES: AtomicU32 = AtomicU32::new(0);
struct Permit;
impl Permit {
    fn take() -> Option<Self> {
        CAPTURES
            .try_update(Ordering::AcqRel, Ordering::Relaxed, |n| (n < 2).then_some(n + 1))
            .ok()?;
        Some(Self)
    }
}
impl Drop for Permit {
    fn drop(&mut self) {
        CAPTURES.fetch_sub(1, Ordering::Release);
    }
}

pub(super) struct Click {
    h: HWND,
    wins: Vec<(HWND, u32)>,
    icon: R,
    pour: Pour,
    bounds: RECT,
    started: Instant,
    rx: Receiver<Pictures>,
    _owner: Arc<()>,
}

impl Click {
    pub(super) fn matches(&self, wins: &[HWND]) -> bool {
        wins.iter().any(|h| {
            self.wins
                .iter()
                .any(|(w, pid)| w == h && shell::window_pid(*w) == *pid)
        })
    }
    pub(super) fn blocked(&self) -> bool {
        self.icon.blocked() || self.wins.iter().any(|(h, _)| crate::game::on_game_display(*h))
    }
}

pub(super) fn matches(rect: R, r: RECT) -> bool {
    (rect.x, rect.y, rect.w, rect.h)
        == (
            r.left as f64,
            r.top as f64,
            (r.right - r.left) as f64,
            (r.bottom - r.top) as f64,
        )
}
impl Genie {
    pub(super) fn new_capture(&mut self, h: HWND, wins: &[HWND], icon: R, pour: Pour) -> Option<Click> {
        let pid = shell::window_pid(h);
        if pid == 0 || pid == std::process::id() || unsafe { GetForegroundWindow() } != h {
            return None;
        }
        let bounds = window_rect(h).filter(|r| !crate::game::protected(*r))?;
        let key = h.0 as isize;
        let has_full = self.snaps.get(&key).is_some_and(|s| {
            s.pid == pid
                && source::reusable(s, h, true)
                && matches(s.rect, bounds)
                && s.img.width() as i32 >= (bounds.right - bounds.left).min(SNAP_W)
                && s.at.elapsed() < Duration::from_millis(115)
        });
        let clients: Vec<_> = wins
            .iter()
            .map(|&w| (w, shell::window_pid(w)))
            .filter(|(_, p)| *p != 0)
            .collect();
        let others: Vec<_> = clients
            .iter()
            .filter(|(w, _)| *w != h && unsafe { !IsIconic(*w).as_bool() && IsWindowVisible(*w).as_bool() })
            .map(|(w, p)| (w.0 as isize, *p))
            .collect();
        if has_full && others.is_empty() {
            return None;
        }
        let permit = Permit::take()?;
        // Release stale pixels before the worker allocates its DIB and output.
        // A recent image remains available if the worker misses CLICK_WAIT.
        let retired = if has_full { None } else {
            self.retire_before_capture(h, pid, Instant::now(), source::CAPTURE_LIMIT)
        };
        let (tx, rx) = sync_channel(1);

        let started = Instant::now();
        let owner = Arc::new(());
        let request = Request::new(&owner, started);
        let ok = std::thread::Builder::new()
            .name("dock-grab".into())
            .spawn(move || {
                let _permit = permit;
                drop(retired);
                if !request.current() { return; }
                let h = hwnd_of(key);
                let mut pictures = Vec::new();
                if !has_full {
                    if let Some(img) = source::screen(h, pid, bounds, SNAP_W, Frame::captured) {
                        pictures.push((
                            key,
                            img,
                            R {
                                x: bounds.left as f64,
                                y: bounds.top as f64,
                                w: (bounds.right - bounds.left) as f64,
                                h: (bounds.bottom - bounds.top) as f64,
                            },
                        ));
                    }
                }
                if !others.is_empty() && request.current() && source::foreground(h, pid, bounds) {
                    let extra: Vec<_> = others
                        .into_iter()
                        .filter(|(k, p)| shell::window_pid(hwnd_of(*k)) == *p)
                        .map(|(k, _)| k)
                        .collect();
                    pictures.extend(grab_windows(&extra, &request).into_iter().map(|(key,img,r)| (key,img.into(),r)));
                }
                let _ = tx.send(pictures);
            })
            .is_ok();
        ok.then_some(Click {
            h,
            wins: clients,
            icon,
            pour,
            bounds,
            started,
            rx,
            _owner: owner,
        })
    }

    pub(super) fn prepare_click(&mut self, h: HWND, wins: &[HWND], icon: R, pour: Pour) -> bool {
        let pressed = self.press.take();
        if let Some(mut job) = pressed {
            unsafe {
                let _ = KillTimer(self.hwnd, TIMER_PRESS);
            }
            if wins == [h]
                && job.h == h
                && job.matches(wins)
                && !job.blocked()
                && job.started.elapsed() <= Duration::from_millis(150)
                && window_rect(h) == Some(job.bounds)
                && unsafe { GetForegroundWindow() } == h
            {
                job.icon = icon;
                job.pour = pour;
                self.click = Some(job);
                return true;
            }
        }
        self.click = self.new_capture(h, wins, icon, pour);
        self.click.is_some()
    }

    pub(super) fn accept_click(&mut self) {
        let Some(job) = self.click.take() else {
            return;
        };
        if self.paused || self.anim.is_some() || job.blocked() || unsafe { GetForegroundWindow() } != job.h {
            return;
        }
        let pictures = match job.rx.try_recv() {
            Ok(p) => p,
            Err(TryRecvError::Empty) if job.started.elapsed() < CLICK_WAIT => {
                self.click = Some(job);
                return;
            }
            _ => Vec::new(),
        };
        let live: Vec<_> = job
            .wins
            .into_iter()
            .filter_map(|(h, pid)| {
                (pid == shell::window_pid(h)
                    && unsafe { IsWindowVisible(h).as_bool() && !IsIconic(h).as_bool() })
                .then_some(h)
            })
            .collect();
        if !live.contains(&job.h) {
            return;
        }
        let pictures = pictures
            .into_iter()
            .filter(|(k, img, rect)| {
                job.started.elapsed() < source::CAPTURE_LIMIT
                    && source::proportional(img.view(), *rect)
                    && live.contains(&hwnd_of(*k))
                    && switch::visible_client(hwnd_of(*k))
                    && window_rect(hwnd_of(*k)).is_some_and(|r| matches(*rect, r))
            })
            .collect();
        self.begin_minimize(job.h, live, job.icon, job.pour, pictures);
    }
}

#[test]
fn stale_copy_requests_expire_without_extending_the_budget_for_group_members() {
    let owner = Arc::new(());
    let start = Instant::now();
    let request = Request::new(&owner, start);
    assert!(request.current());
    assert_eq!(request.deadline(start + Duration::from_secs(1)), start + CLICK_WAIT);
    let rear = request.clone();
    drop(owner);
    assert!(!request.current() && !rear.current());
    let replacement = Arc::new(());
    assert!(!rear.current());
    assert!(!Request::new(&replacement, start - CLICK_WAIT).current());
    assert!(grab_windows(&[0], &rear).is_empty());
}

//! Hand the last submitted frame to a different foreground window. A
//! retained frame owns no callbacks, input, captures or animation textures
//! beyond what the visible renderer is already using.
use super::*;
use windows::Win32::Graphics::Dwm::DWMWA_CLOAKED;
#[cfg(test)]
mod tests;

const COVER_LIMIT: Duration = Duration::from_millis(180);
const PAINT_INTERVAL: Duration = Duration::from_millis(16);
const UNDO_LIMIT: Duration = Duration::from_millis(340);
const BACKING_LIMIT: Duration = Duration::from_millis(240);
const COMPOSITED_PAINT: f64 = 0.115;
const DIRTY_LIMIT: f64 = 0.175;

// Only the current restore worker can request focus. A newer queued gesture
// can leave it permission to show its window *under* the rendered endpoint
// without racing a second ShowWindowAsync against the first one.
static BACKING_ONLY: AtomicU32 = AtomicU32::new(u32::MAX);

pub(super) fn backing_only(generation: u32) {
    BACKING_ONLY.store(generation, Ordering::Release);
}

pub(super) fn can_focus(generation: u32) -> bool {
    current(generation) && BACKING_ONLY.load(Ordering::Acquire) != generation
}

pub(super) fn claim() -> u32 {
    RESTORE_GENERATION.fetch_add(1, Ordering::AcqRel).wrapping_add(1)
}

pub(super) fn current(generation: u32) -> bool {
    RESTORE_GENERATION.load(Ordering::Acquire) == generation
}

/// Called only on the existing restore worker, never on the Dock thread.
/// Do not queue focus over an earlier minimize. The normal window is
/// restored passively so an old command cannot take focus after a switch.
pub(super) fn restore_single(h: HWND, pid: u32, generation: u32) {
    let valid = || current(generation) && pid != 0 && shell::window_pid(h) == pid;
    if !valid() {
        return;
    }
    unsafe {
        let previous = GetForegroundWindow();
        if IsIconic(h).as_bool() {
            let zoomed = shell::maximized_on_restore(h) && can_focus(generation);
            if !valid() {
                return;
            }
            // Preserve the shell's maximize history and its fallback when
            // ShowWindowAsync is unavailable for the destination.
            let show = if zoomed {
                SW_SHOWMAXIMIZED
            } else {
                SW_SHOWNOACTIVATE
            };
            if !ShowWindowAsync(h, show).as_bool() && valid() && can_focus(generation) {
                let cmd = if zoomed { SC_MAXIMIZE } else { SC_RESTORE };
                if PostMessageW(h, WM_SYSCOMMAND, WPARAM(cmd as usize), LPARAM(0)).is_err() {
                    return;
                }
            }
            let start = Instant::now();
            while IsIconic(h).as_bool() {
                if !valid() || !can_focus(generation) || start.elapsed() >= UNDO_LIMIT {
                    return;
                }
                std::thread::sleep(Duration::from_millis(3));
            }
        }
        if !valid() || !IsWindowVisible(h).as_bool() {
            return;
        }
        let fg = GetForegroundWindow();
        if fg == h
            || (!fg.0.is_null()
                && (GetAncestor(fg, GA_ROOTOWNER) == h || (fg != previous && !crate::is_desktop(fg))))
        {
            return;
        }
        // The isolated desktop fixtures run in this process. Never call a
        // focus helper that could synthesize input from a test worker.
        if pid != std::process::id() && valid() && can_focus(generation) {
            shell::focus_window(h);
        }
    }
}

/// Preserve an earlier group restore without requesting focus over a newer
/// selection. SW_RESTORE and SW_SHOWMAXIMIZED would both request activation.
pub(super) fn background(wins: Vec<HWND>) {
    for h in wins.into_iter().rev() {
        if unsafe { IsIconic(h) }.as_bool() {
            let _ = unsafe { ShowWindowAsync(h, SW_SHOWNOACTIVATE) };
        }
    }
}

pub(super) fn visible_client(h: HWND) -> bool {
    client_bounds(h).is_some()
}

fn client_bounds(h: HWND) -> Option<RECT> {
    if unsafe { IsIconic(h).as_bool() || !IsWindowVisible(h).as_bool() } {
        return None;
    }
    let mut cloaked = 0u32;
    let mut rect = RECT::default();
    unsafe {
        if GetWindowLongW(h, GWL_EXSTYLE) as u32 & WS_EX_LAYERED.0 != 0 {
            let mut alpha = 255;
            let mut flags = LAYERED_WINDOW_ATTRIBUTES_FLAGS::default();
            if GetLayeredWindowAttributes(h, None, Some(&mut alpha), Some(&mut flags)).is_ok()
                && flags.contains(LWA_ALPHA)
                && alpha < 224
            {
                return None;
            }
        }
        (GetWindowRect(h, &mut rect).is_ok()
            && rect.right > rect.left
            && rect.bottom > rect.top
            && (DwmGetWindowAttribute(h, DWMWA_CLOAKED, &mut cloaked as *mut _ as *mut _, 4).is_err()
                || cloaked == 0))
            .then_some(rect)
    }
}

use crate::shell::composited_client;

#[derive(Default)]
pub(super) struct Landing {
    bounds: Option<RECT>,
    grace: f64,
    fading: bool,
}

impl Anim {
    /// Hold the last submitted snapshot; never block the renderer for a
    /// foreign paint. Check dirty child regions only at the end of the grace
    /// period, at most twice per stable landing, even on a video page.
    pub(super) fn reveal_phase(&mut self, landed: Instant, transfer: bool) -> f64 {
        if !transfer && (self.landing.fading || landed.elapsed().as_secs_f64() >= RESTORE_WAIT_MAX) {
            let shown = self.shown.get_or_insert_with(Instant::now);
            return shown.elapsed().as_secs_f64() - self.landing.grace.max(RESTORE_PAINT);
        }
        let Some(front) = self.items.last() else {
            return -1.;
        };
        let h = hwnd_of(front.h);
        if front.h == 0 || front.pid == 0 || shell::window_pid(h) != front.pid {
            return if transfer {
                -1.
            } else {
                self.shown
                    .get_or_insert_with(Instant::now)
                    .elapsed()
                    .as_secs_f64()
                    - RESTORE_PAINT
            };
        }
        if !transfer
            && self.shown.is_none()
            && self.items.iter().rev().skip(1).any(|it| {
                let member = hwnd_of(it.h);
                it.pid != 0
                    && shell::window_pid(member) == it.pid
                    && unsafe { IsIconic(member).as_bool() || !IsWindowVisible(member).as_bool() }
            })
        {
            return -1.;
        }
        let Some(bounds) = client_bounds(h) else {
            self.shown = None;
            self.landing = Landing::default();
            return -1.;
        };
        if self.landing.bounds != Some(bounds) {
            self.landing = Landing {
                bounds: Some(bounds),
                grace: if composited_client(h) {
                    COMPOSITED_PAINT
                } else {
                    RESTORE_PAINT
                },
                fading: false,
            };
            self.shown = Some(Instant::now());
            return -1.;
        }
        let age = self
            .shown
            .get_or_insert_with(Instant::now)
            .elapsed()
            .as_secs_f64();
        if age < self.landing.grace {
            return -1.;
        }
        if !self.landing.fading && age < DIRTY_LIMIT && crate::stage::dirty_client(h, bounds) {
            self.landing.grace = if age < COMPOSITED_PAINT {
                COMPOSITED_PAINT
            } else {
                DIRTY_LIMIT
            };
            return -1.;
        }
        self.landing.fading = true;
        age - self.landing.grace
    }
}

pub(super) struct Cover {
    target: HWND,
    pid: u32,
    previous: HWND,
    started: Instant,
    visible: Option<Instant>,
    paint: Duration,
    area: R,
}

impl Cover {
    fn new(target: HWND, area: R, started: Instant) -> Option<Self> {
        let pid = shell::window_pid(target);
        if pid == 0
            || area.blocked()
            || crate::game::on_game_display(target)
            || crate::fullscreen_rect(target).is_some()
        {
            return None;
        }
        Some(Self {
            target,
            pid,
            previous: unsafe { GetForegroundWindow() },
            started,
            visible: None,
            paint: if composited_client(target) || unsafe { IsIconic(target) }.as_bool() {
                Duration::from_secs_f64(COMPOSITED_PAINT)
            } else {
                PAINT_INTERVAL
            },
            area,
        })
    }

    fn keep(&mut self, now: Instant, foreground: HWND) -> bool {
        let h = self.target;
        if now.saturating_duration_since(self.started) >= COVER_LIMIT
            || shell::window_pid(h) != self.pid
            || self.area.blocked()
            || crate::game::on_game_display(h)
        {
            return false;
        }
        let selected = foreground == h
            || (!foreground.0.is_null()
                && unsafe { GetAncestor(foreground, GA_ROOTOWNER) } == h
                && shell::window_pid(foreground) == self.pid);
        if !selected
            && !foreground.0.is_null()
            && foreground != self.previous
            && !crate::is_desktop(foreground)
        {
            return false;
        }
        if !selected || !visible_client(h) {
            self.visible = None;
            return true;
        }
        if crate::fullscreen_rect(h).is_some() {
            return false;
        }
        // At least two presentation opportunities, even if several input
        // messages are dispatched in the same frame.
        now.saturating_duration_since(*self.visible.get_or_insert(now)) < self.paint
    }
}

impl Genie {
    /// A restored endpoint can be the only thing covering the desktop.
    /// Do not replace it with the next icon-sized frame until the real
    /// client has painted. Only overlapping restores run these checks.
    pub(super) fn wait_for_backing_window(&mut self) -> bool {
        let mut stalled = false;
        if let Some(a) = self.anim.as_mut() {
            let Some(landed) = a.finished else { return false };
            if a.restore {
                if matches!(a.done, Then::Restore(..)) {
                    // A reversed minimize still needs its normal acknowledgement.
                    return false;
                }
                if a.reveal_phase(landed, true) < 0. {
                    if landed.elapsed() < BACKING_LIMIT {
                        return true;
                    }
                    stalled = true;
                }
            }
        }
        while let Some(job) = self.restores.pop_front() {
            let (icon, pour) = (job.icon, job.pour);
            // A -> B -> C -> B can already have posted a passive show of B.
            // Do not throw away the latest selection just because it completed.
            let visible = job
                .wins
                .first()
                .copied()
                .filter(|&(h, pid)| pid != 0 && shell::window_pid(h) == pid && visible_client(h));
            let wins = job.live();
            if let Some((front, _)) = visible {
                self.yield_to_switch(front);
                dispatch_restore(
                    front,
                    if wins.is_empty() { vec![front] } else { wins },
                    self.intent,
                );
                return true;
            }
            let Some(&front) = wins.first() else { continue };
            if stalled {
                // Never start another half-second animation on bare desktop
                // if the previous app stopped pumping messages. Hand the
                // existing endpoint directly to the next real client.
                self.yield_to_switch(front);
                dispatch_restore(front, wins, self.intent);
                return true;
            }
            self.finish_dissolve(None);
            self.restore(front, wins, icon, pour);
            break;
        }
        false
    }

    pub(super) fn cancel_for_game(&mut self) {
        // Only retire our own generation. A selection on a different
        // display may already have advanced it.
        let _ = RESTORE_GENERATION.compare_exchange(
            self.intent,
            self.intent.wrapping_add(1),
            Ordering::AcqRel,
            Ordering::Acquire,
        );
        self.cancel_obsolete();
    }

    pub(super) fn new_intent(&mut self) {
        if self.cover.is_some() {
            self.hide_overlay();
        } else if self.busy() && !current(self.intent) {
            self.cancel_obsolete();
        }
        self.intent = claim();
    }

    pub(super) fn cancel_obsolete(&mut self) {
        self.cancel_press();
        self.click = None;
        self.minimizes.clear();
        self.restores.clear();
        // finish_dissolve also returns a useful image to the cache, but
        // never runs the discarded animation's start/end operations.
        self.finish_dissolve(None);
    }

    fn retire_preview(&mut self) {
        self.preview_pace.switched(Instant::now());
        self.capture = None;
        if self.pending.take().is_some() {
            unsafe { let _ = KillTimer(self.hwnd, TIMER_PENDING); }
        }
    }

    /// A rail press already submitted its own surface. Never stack another
    /// cover over it, revive discarded commands or keep an unused capture.
    pub(crate) fn yield_to_stage(&mut self) {
        self.retire_preview();
        if self.cover.is_some() { self.hide_overlay(); }
        self.cancel_obsolete();
        // A visible foreground can be sampled again. Keep genuine minimize
        // snapshots so reversing a window still has its exact pixels.
        self.snaps.retain(|&key, s| s.minimized ||
            (s.pid != 0 && s.img.data().len() <= SNAP_BYTES_ON_SCREEN && shell::window_pid(hwnd_of(key)) == s.pid));
    }

    pub(crate) fn yield_to_switch(&mut self, target: HWND) {
        self.retire_preview();
        self.intent = claim();
        let previous = self.cover.take();
        let retained = previous.is_some();
        let active = self
            .anim
            .as_ref()
            .is_some_and(|a| a.restore || a.finished.is_none());
        if !self.paused && (active || retained) && unsafe { IsWindowVisible(self.overlay()) }.as_bool() {
            let area = self.gpu_area.or_else(|| self.surface.as_ref().map(|s| s.1));
            let started = previous.map_or_else(Instant::now, |c| c.started);
            self.cover = area.and_then(|r| Cover::new(target, r, started));
        }
        self.cancel_obsolete();
        // The departing, still-visible client can be sampled again. Its
        // large snapshot is not a restore record. Keep actual minimized
        // pixels, including an async minimize whose endpoint has not run.
        self.snaps.retain(|&key, s| {
            s.minimized || s.img.data().len() <= SNAP_BYTES_ON_SCREEN || key == target.0 as isize
                || unsafe { IsIconic(hwnd_of(key)).as_bool() }
        });
        if retained && self.cover.is_none() {
            self.hide_overlay();
        }
    }

    pub(super) fn poll_cover(&mut self) {
        if self.paused
            || !current(self.intent)
            || self
                .cover
                .as_mut()
                .is_none_or(|c| !c.keep(Instant::now(), unsafe { GetForegroundWindow() }))
        {
            self.hide_overlay();
        }
    }

    pub(super) fn start_operation(&self, a: &mut Anim) {
        let command = std::mem::replace(&mut a.started, Then::Nothing);
        if !current(self.intent) {
            a.reverse_windows.clear();
            return;
        }
        if let Then::Minimize(_) = command {
            // reverse_windows already excludes windows minimized before
            // the click. Only posted commands can need a subsequent undo.
            a.reverse_windows.retain(|&(h, pid)| {
                pid != 0
                    && shell::window_pid(h) == pid
                    && !unsafe { IsIconic(h) }.as_bool()
                    && shell::try_minimize(h)
            });
        }
    }

    /// A reversal can arrive before the target thread processes SC_MINIMIZE.
    /// In that case keep the opaque endpoint and poll from the existing frame
    /// clock. No sleep, extra timer or process query on ordinary animation frames.
    pub(super) fn complete_restore(&self, a: &mut Anim) -> bool {
        if !current(self.intent) {
            a.done = Then::Nothing;
            return true;
        }
        let Then::Restore(front, wins) = &mut a.done else {
            return true;
        };
        wins.retain(|h| {
            a.reverse_windows
                .iter()
                .any(|(w, pid)| w == h && *pid != 0 && shell::window_pid(*h) == *pid)
        });
        if !a.initial_restore {
            if a.finished.is_some_and(|t| t.elapsed() < UNDO_LIMIT)
                && wins.iter().any(|&h| !unsafe { IsIconic(h) }.as_bool())
            {
                return false;
            }
            // A declined command must not activate or resize an unrelated
            // visible window, including after a timeout.
            wins.retain(|&h| unsafe { IsIconic(h) }.as_bool());
        }
        let chosen = wins
            .iter()
            .find(|&&w| w == *front)
            .or_else(|| wins.first())
            .copied();
        let wins = std::mem::take(wins);
        a.done = Then::Nothing;
        if let Some(front) = chosen {
            if self.restores.is_empty() && self.minimizes.is_empty() {
                dispatch_restore(front, wins, self.intent);
            } else {
                background(wins);
            }
        }
        true
    }
}

impl Anim {
    pub(super) fn prepare_undo(&mut self) {
        let mut wins = Vec::with_capacity(self.reverse_windows.len());
        for h in self
            .items
            .iter()
            .rev()
            .map(|it| hwnd_of(it.h))
            .chain(self.reverse_windows.iter().map(|w| w.0))
        {
            if !wins.contains(&h) && self.reverse_windows.iter().any(|w| w.0 == h) {
                wins.push(h);
            }
        }
        if let Some(&front) = wins.first() {
            self.done = Then::Restore(front, wins);
        }
    }
}

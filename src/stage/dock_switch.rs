//! Transfer a foreground selection without parking the source in the gap
//! between ShowWindowAsync and the destination's first usable frames.
//! All polling is bounded and stops when there is no selection in progress.
use super::*;
use std::time::Duration;
use windows::Win32::Graphics::Gdi::GetUpdateRect;

pub(super) const DIRECT: usize = 11;
const LIMIT_TIME: Duration = Duration::from_millis(900);
const VISIBLE_MIN: Duration = Duration::from_millis(34);
const RESTORED_MIN: Duration = Duration::from_millis(115);

thread_local! {
    // WM_NULL is only a message-pump acknowledgement. It is not a paint
    // notification. A sequence number never holds pointers into a Rail.
    static ACKS: RefCell<Vec<(usize, bool)>> = const { RefCell::new(Vec::new()) };
    static NEXT_ACK: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

unsafe extern "system" fn acknowledged(_: HWND, _: u32, key: usize, _: LRESULT) {
    let _ = ACKS.try_with(|v| {
        if let Ok(mut acks) = v.try_borrow_mut() {
            if let Some(item) = acks.iter_mut().find(|(k, _)| *k == key) {
                item.1 = true;
            }
        }
    });
}

struct Ack(usize);
impl Ack {
    fn request(h: HWND) -> Option<Self> {
        let key = NEXT_ACK.get().wrapping_add(1).max(1);
        NEXT_ACK.set(key);
        ACKS.with_borrow_mut(|a| a.push((key, false)));
        let token = Self(key);
        // SendMessageCallback returns immediately for a different GUI thread.
        // The application and this thread keep pumping their messages.
        unsafe { SendMessageCallbackW(h, WM_NULL, WPARAM(0), LPARAM(0), Some(acknowledged), key) }.ok()?;
        Some(token)
    }
    fn ready(&self) -> bool {
        ACKS.with_borrow(|a| a.iter().any(|&(k, ok)| k == self.0 && ok))
    }
}
impl Drop for Ack {
    fn drop(&mut self) {
        let _ = ACKS.try_with(|v| v.borrow_mut().retain(|&(k, _)| k != self.0));
    }
}

pub(super) fn composition() -> Option<u64> {
    let mut info = DWM_TIMING_INFO {
        cbSize: std::mem::size_of::<DWM_TIMING_INFO>() as u32,
        ..Default::default()
    };
    unsafe { DwmGetCompositionTimingInfo(HWND::default(), &mut info) }.ok()?;
    // vblank advances even if nothing new was composed. The global
    // displayed-frame counter is still only a clock, never proof of a
    // particular client's paint, so check its windows separately.
    let stamp = info.cFrameDisplayed;
    (stamp != 0).then_some(stamp)
}

#[derive(Default)]
struct PaintGate {
    bounds: Option<RECT>,
    clean: Option<Instant>,
    prior: Option<u64>,
    samples: u8,
}

impl PaintGate {
    fn sample(&mut self, now: Instant, bounds: RECT, dirty: bool, stamp: Option<u64>, restored: bool) -> bool {
        if dirty || self.bounds != Some(bounds) {
            *self = Self {
                bounds: Some(bounds),
                ..Default::default()
            };
        }
        if dirty {
            return false;
        }
        let from = *self.clean.get_or_insert(now);
        if stamp.is_some() && stamp != self.prior {
            self.prior = stamp;
            self.samples = self.samples.saturating_add(1);
        }
        let elapsed = now.saturating_duration_since(from);
        // Count distinct compositor ticks after the target pump has advanced.
        // Some virtual displays report a frozen or missing DWM clock. Only
        // fall back to elapsed time after a longer continuous clean interval.
        let hold = if restored { RESTORED_MIN } else { VISIBLE_MIN };
        elapsed >= hold && (self.samples >= 3 || elapsed >= Duration::from_millis(210))
    }
}

/// The left rail restores a parked window behind a DWM thumbnail. A
/// thumbnail tracks blank frames too. Keep the last opaque image until the
/// actual client (including large children) has caught up. Rendering can be
/// interrupted at any instant without posting another activation.
pub(crate) struct Landing {
    target: Id,
    start: Instant,
    probe: Option<Instant>,
    composited: bool,
    focus: bool,
    ack: Option<Ack>,
    paint: PaintGate,
}

impl Landing {
    pub(super) fn new(target: Id, focus: bool) -> Self {
        Self {
            target, start: frame_time(), probe: None, focus,
            composited: shell::composited_client(target.0),
            ack: None, paint: PaintGate::default(),
        }
    }

    pub(crate) fn desktop(hwnd: HWND, pid: u32) -> Self {
        Self::new(Id(hwnd,pid), false)
    }

    pub(crate) fn desktop_ready(&mut self, screen: RECT) -> bool {
        self.complete_before(screen, LIMIT_TIME)
    }

    pub(super) fn complete(&mut self, screen: RECT) -> bool {
        self.complete_before(screen, Duration::from_millis(320))
    }

    fn complete_before(&mut self, screen: RECT, limit: Duration) -> bool {
        let now = frame_time();
        // Bounded even if a client closes, stops responding or draws forever.
        if now.saturating_duration_since(self.start) >= limit {
            return true;
        }
        if self.probe.is_some_and(|at| now.saturating_duration_since(at) < Duration::from_millis(6)) {
            return false;
        }
        self.probe = Some(now);
        let id = self.target;
        if !id.valid() { return true; }
        let Some(bounds) = ready(id, screen) else {
            self.paint = PaintGate::default();
            self.ack = None;
            return false;
        };
        if std::mem::take(&mut self.focus) {
            // Never raise an iconic window between posting ShowWindowAsync
            // and the browser actually accepting its restored placement.
            #[cfg(test)]
            let allowed = !stress::TESTING.get();
            #[cfg(not(test))]
            let allowed = true;
            if allowed && unsafe { GetForegroundWindow() } != id.0 {
                shell::focus_window(id.0);
            }
        }
        if self.ack.is_none() && self.paint.bounds.is_none() {
            self.ack = Ack::request(id.0);
        }
        let dirty = self.ack.as_ref().is_some_and(|a| !a.ready()) || dirty_client(id.0, bounds);
        self.paint.sample(now, bounds, dirty, (!dirty).then(composition).flatten(), self.composited)
    }
}

// First paint can trail activation even for a native client. Fade the
// outgoing DWM surface over the new one, with the real source still alive
// underneath. No desktop readback, CPU bitmap or changes to foreign styles.
struct ForegroundCover {
    thumb: Thumb, // unregister before destroying host
    _host: Flight,
    source: Id,
    rect: RECT,
    alpha: u8,
    since: Instant,
    fade: Option<Instant>,
}

impl ForegroundCover {
    fn new(screen: RECT, source: &Entry, target: Id, foreground: HWND) -> Option<Self> {
        if source.id.0 != foreground || source.id == target || ICONS_ONLY.get()
            || !crate::flyout::motion()
            || !target.marked() || !unsafe { IsIconic(target.0).as_bool() }
        { return None; }
        let bounds = ready(source.id, screen)?;
        if crate::game::protected(bounds) || dirty_client(source.id.0, bounds)
            || crate::fullscreen_rect(source.id.0).is_some() {return None;}
        let host = Flight::host(screen)?;
        let thumb = Thumb::new(host.host,source)?;
        let rect = local(bounds,screen);
        if !thumb.show(rect,255){return None;}
        crate::overlay::show_below_dock(host.host);
        Some(Self { thumb, _host:host, source:source.id, rect, alpha:255, since:frame_time(), fade:None })
    }

    fn step(&mut self, now: Instant, clean: Option<Instant>) -> bool {
        if !self.source.valid() || self.source.marked() || unsafe { IsIconic(self.source.0).as_bool() } {
            return false;
        }
        // Start revealing during, not after, the existing paint interval.
        // Once started never jump back to opaque. Even a hung destination
        // cannot leave a click-through replica over the user's next action.
        if self.fade.is_none() {
            let at = clean.map(|t| t+Duration::from_millis(66))
                .unwrap_or(self.since+Duration::from_millis(215))
                .min(self.since+Duration::from_millis(215));
            if now<at {return true;}
            self.fade=Some(at);
        }
        let t=(now.saturating_duration_since(self.fade.unwrap()).as_secs_f32()/0.049).min(1.);
        let alpha=(255.*(1.-t*t*(3.-2.*t))).round() as u8;
        if alpha==0 {return false;}
        if alpha!=self.alpha && !self.thumb.show(self.rect,alpha){return false;}
        self.alpha=alpha;
        true
    }
}

pub(super) struct Direct {
    pub(super) target: Id,
    owned: bool,
    restored: bool,
    rescan: bool,
    source: Option<Id>,
    focus: bool,
    start: Instant,
    visible: Option<Instant>,
    ack: Option<Ack>,
    paint: PaintGate,
    // Freeze the *existing* interrupted flight. Never allocate a new
    // screenshot, make a second flight or run its old completion action.
    cover: Option<Flight>,
    foreground: Option<ForegroundCover>,
}

impl Direct {
    /// A rail click may arrive after focus changed but before apply()
    /// reorders the groups. Use the picture that is still predominant.
    /// A frozen, interrupted rail flight already carries its own tracks.
    pub(super) fn outgoing(&self, screen: RECT) -> Option<Id> {
        if let Some(flight) = self.cover.as_ref() {
            // This is the last frame actually submitted, not the trajectory
            // extrapolated while the Dock was waiting for its own target.
            if flight.still.is_some() || flight.sweeping {
                return None;
            }
            return flight.tracks.iter().filter_map(|t| {
                let (r, alpha) = t.last.get()?;
                if alpha == 0 || !t.id.valid() { return None; }
                let pixels = u64::from(width(r).unsigned_abs()) * u64::from(height(r).unsigned_abs());
                Some((pixels.saturating_mul(u64::from(alpha)), t.id))
            }).max_by_key(|(weight, _)| *weight).map(|(_, id)| id);
        }
        let covered = self.foreground.as_ref().is_some_and(|f| f.alpha >= 128);
        if self.visible.is_some() && !covered && ready(self.target, screen).is_some() {
            return Some(self.target);
        }
        self.source.filter(|id| ready(*id, screen).is_some())
    }

    pub(super) fn fading(&self) -> bool {
        self.foreground.as_ref().is_some_and(|f|f.fade.is_some())
    }
    pub(super) fn fade_frame(&mut self) {
        if self.foreground.as_mut().is_some_and(|f| !f.step(frame_time(),self.paint.clean)) {
            self.foreground=None;
        }
    }
    /// During a restore Explorer can report the old foreground again before
    /// the actual target receives activation. A later user selection still
    /// wins as soon as the target has taken over.
    pub(super) fn prior_foreground(&self, h: HWND) -> bool {
        self.visible.is_none() && self.source.is_some_and(|id| id.0 == h && id.valid())
    }
}

fn presentable(h: HWND) -> bool {
    unsafe {
        if GetWindowLongW(h, GWL_EXSTYLE) as u32 & WS_EX_LAYERED.0 != 0 {
            let mut alpha = 255;
            let mut flags = LAYERED_WINDOW_ATTRIBUTES_FLAGS::default();
            // Per-pixel UpdateLayeredWindow clients need not expose a global
            // opacity. Do not assume failure means a transparent surface.
            if GetLayeredWindowAttributes(h, None, Some(&mut alpha), Some(&mut flags)).is_ok()
                && flags.contains(LWA_ALPHA) && alpha < 224
            {
                return false;
            }
        }
        let mut r = RECT::default();
        GetClientRect(h, &mut r).is_ok() && width(r) > 0 && height(r) > 0
    }
}

/// The top-level frame can be clean while the content HWND is still
/// invalid. Look only at large, visible children and bound work even in a
/// legacy UI with hundreds of controls. No messages to foreign WndProcs.
pub(crate) fn dirty_client(h: HWND, area: RECT) -> bool {
    struct Probe { left: u8, minimum: i64, dirty: bool }
    unsafe extern "system" fn check(child: HWND, param: LPARAM) -> BOOL {
        let p = &mut *(param.0 as *mut Probe);
        p.left -= 1;
        if IsWindowVisible(child).as_bool() && GetUpdateRect(child, None, false).as_bool() {
            let mut r = RECT::default();
            if GetClientRect(child, &mut r).is_ok() && i64::from(width(r)) * i64::from(height(r)) >= p.minimum {
                p.dirty = true;
            }
        }
        (!p.dirty && p.left > 0).into()
    }
    unsafe {
        if !presentable(h) || GetUpdateRect(h, None, false).as_bool() {return true;}
        if GetWindow(h, GW_CHILD).is_err() {return false;}
        let mut p = Probe {left: 20, minimum: i64::from(width(area)) * i64::from(height(area)) / 6, dirty: false};
        let _ = EnumChildWindows(h, Some(check), LPARAM(&mut p as *mut _ as isize));
        p.dirty
    }
}

fn ready(id: Id, screen: RECT) -> Option<RECT> {
    if !id.valid() || id.marked() || !contains(screen, foreground_center(id.0)?) {
        return None;
    }
    unsafe {
        let mut cloaked = 0u32;
        if DwmGetWindowAttribute(id.0, DWMWA_CLOAKED, &mut cloaked as *mut _ as *mut _, 4).is_ok()
            && cloaked != 0
        {
            return None;
        }
        let mut area = RECT::default();
        GetWindowRect(id.0, &mut area).ok()?;
        (width(area) >= 32 && height(area) >= 24).then_some(area)
    }
}

pub(crate) fn switching() -> bool {
    RAILS.with(|rails| {
        rails
            .try_borrow()
            .is_ok_and(|r| r.iter().any(|v| v.direct.is_some()))
    })
}

/// During a cross-over the old foreground is still active on purpose.
/// Selecting it again means "stay here", not "minimize and expose desktop".
pub(crate) fn reselecting(h: HWND) -> bool {
    RAILS.with(|rails| rails.try_borrow().is_ok_and(|r| r.iter().any(|rail| {
        rail.pending().is_some_and(|next| next.0 != h)
            && (rail.groups.iter().flatten().any(|e| e.id.0 == h && e.id.valid())
                || rail.direct.as_ref().is_some_and(|d|d.prior_foreground(h)))
    })))
}

pub(crate) fn cancel_switch_for(h: HWND) {
    with_rails_mut(|rail| {
        if rail.direct.as_ref().is_some_and(|s| s.target.0 == h) {
            rail.cancel_direct();
        }
        if rail.groups.first().is_some_and(|g|g.iter().any(|e|e.id.0 == h)) {
            // A click on the already restored owner starts a real minimize.
            // A late landing fade must never cover that new motion.
            if rail.flight.as_ref().is_some_and(|f|f.pending.is_none()) {
                rail.flight = None;
                rail.spare = None;
                cancel(rail.host, MOTION);
                rail.release_idle_surfaces();
            }
            rail.follow = None;
            cancel(rail.host, FOLLOW);
        }
    });
}

impl Rail {
    /// An interrupted rail flight belongs to the Dock until the next
    /// selection. Transfer it back before cancel_direct destroys its host.
    pub(super) fn take_motion(&mut self) -> Option<Flight> {
        self.flight.take().or_else(|| self.direct.as_mut()?.cover.take()).or_else(|| {
            let host = self.idle_motion.take()?;
            cancel(self.host, RETIRE_HOST);
            Some(*host)
        })
    }

    /// Keep one hidden NOREDIRECTIONBITMAP host only after a second rapid
    /// interruption. Never retain a thumbnail, captured bitmap, or operation.
    fn retire_interrupted(&mut self, mut old: Flight, now: Instant) {
        if !self.last_transfer.replace(now).is_some_and(|t|
            now.saturating_duration_since(t) < Duration::from_millis(900))
        {
            return;
        }
        unsafe {
            let _ = ShowWindow(old.host, SW_HIDE);
            if IsWindowVisible(old.host).as_bool() || SetTimer(self.host, RETIRE_HOST, 750, None) == 0 {
                return;
            }
        }
        old.handoff = None;
        old.still = None;
        old.tracks.clear();
        old.restoring = None;
        old.pending = None;
        old.outgoing = None;
        self.idle_motion = Some(Box::new(old));
    }

    pub(super) fn cancel_direct(&mut self) {
        if self.direct.take().is_some() {
            cancel(self.host, DIRECT);
        }
    }

    fn direct_switch(&mut self, id: Id) -> bool {
        self.begin_transfer(id, false)
    }

    /// Foreground changes without a Dock-owned restore (tray, app launch,
    /// ordinary minimize, Alt+Tab) need the very same presentation gate.
    pub(super) fn follow_transfer(&mut self, id: Id) {
        if self.direct.is_none() {
            self.begin_transfer(id, true);
        }
    }

    fn begin_transfer(&mut self, id: Id, follow: bool) -> bool {
        if self.blocked || !id.valid() {
            return false;
        }
        if let Some(s) = self
            .direct
            .as_ref()
            .filter(|s| s.target == id && frame_time().saturating_duration_since(s.start) < LIMIT_TIME)
        {
            return s.owned;
        }
        let known = self.groups.iter().flatten().any(|e| e.id == id);
        let parked = known && id.marked();
        if (parked || !known) && !unsafe { eligible(id.0) } {
            return false;
        }
        if self.pair.as_ref().is_some_and(|p| p.contains(id.0)) {
            return false;
        }
        // The most recent direct target can be on screen while groups[0]
        // still names the previous owner. A fast A -> B -> C must protect B.
        let current = unsafe { GetForegroundWindow() };
        #[cfg(test)]
        let current = stress::FOREGROUND.get().unwrap_or(current);
        let source = self.groups.iter().flatten()
            .find(|e| e.id.0 == current && e.id.valid() && !e.id.marked())
            .or_else(|| self.groups.first()?.first())
            .map(|entry| entry.id);
        let rescan=follow || !known || !self.engaged;
        let restored=rescan || parked || unsafe { IsIconic(id.0).as_bool() };
        let previous = self.direct.as_mut().and_then(|d| d.cover.take());
        let fading = self.direct.as_mut().and_then(|d| d.foreground.take());
        self.cancel_direct();
        self.follow = None;
        for t in [FOLLOW, RETURN, START, MOTION] {
            cancel(self.host, t);
        }
        let mut old = self.flight.take().or(previous);
        if let Some(f)=old.as_mut() {
            // Retain only the submitted picture of the interrupted flight.
            // Never accept an in-flight, full-screen readback for it.
            f.handoff=None;
            f.restoring=None;
        }
        self.spare = None;
        self.release_idle_surfaces();
        if self.pair.is_some() {
            self.end_pair(false);
        }

        // A sidebar flight may already have parked the source. On interruption,
        // put its last real owner back under the cover if there is no visible
        // application left. Ignore unrelated manually minimized windows.
        if let Some(source) = old.as_ref().and_then(|f| f.outgoing) {
            if source != id
                && source.marked()
                && !self.groups.iter().flatten().any(|e| {
                    e.id.valid()
                        && !e.id.marked()
                        && unsafe { IsWindowVisible(e.id.0).as_bool() && !IsIconic(e.id.0).as_bool() }
                })
            {
                if let Some(previous) = self.groups.iter().flatten().find(|e| e.id == source) {
                    previous.restore();
                }
            }
        }
        let foreground = if parked && !follow && old.is_none() {
            // Keep the current opacity on a redirect before first focus.
            // Never restart an old cover or reveal an obsolete picture.
            fading.filter(|f| f.source.0 == current && f.source != id && f.source.valid())
                .or_else(|| self.groups.iter().flatten().find(|e| Some(e.id) == source)
                    .and_then(|e| ForegroundCover::new(self.screen, e, id, current)))
        } else { None };
        if parked {
            if let Some(group) = self.groups.iter().find(|g| g.iter().any(|e| e.id == id)) {
                for entry in group.iter().rev() {
                    entry.restore();
                }
            }
        }

        // Returning false delegates the actual restore to Genie or the
        // shell. Keep the handoff alive independently: their first
        // foreground event is often earlier than their first painted frame.
        self.peek = None;
        self.hot = None;
        self.direct = Some(Direct {
            target: id,
            owned: parked,
            restored,
            rescan,
            source,
            focus: parked && !follow,
            start: frame_time(),
            visible: None,
            ack: None,
            paint: PaintGate::default(),
            cover: old.take(),
            foreground,
        });
        self.direct_tick(unsafe { GetForegroundWindow() });
        parked
    }

    pub(super) fn direct_tick(&mut self, mut foreground: HWND) {
        let Some(mut s) = self.direct.take() else {
            return;
        };
        cancel(self.host, DIRECT);
        let now = frame_time();
        let id = s.target;
        if self.blocked || !id.valid() || now.saturating_duration_since(s.start) >= LIMIT_TIME {
            // The foreground must never be parked on a timeout.
            return;
        }
        let area = ready(id, self.screen);
        if area.is_some() && s.focus {
            s.focus = false;
            #[cfg(test)]
            let allowed = !stress::TESTING.get();
            #[cfg(not(test))]
            let allowed = true;
            if allowed && foreground != id.0 {
                shell::focus_window(id.0);
                foreground = unsafe { GetForegroundWindow() };
            }
        }
        if let Some(bounds) = area.filter(|_| foreground == id.0) {
            if s.visible.is_none() {
                s.visible = Some(now);
                s.ack = Ack::request(id.0);
            }
            // Never trust IsIconic/foreground alone. On restoration, both
            // can change before the first WM_PAINT or swap-chain present.
            let dirty = s.ack.as_ref().is_some_and(|a| !a.ready())
                || dirty_client(id.0, bounds);
            if s.paint.sample(now, bounds, dirty, (!dirty).then(composition).flatten(), s.restored) {
                // Only a cold activation needs to rebuild the inventory.
                // Recheck focus after enumeration; the user may have picked
                // a different group while obtaining window identities.
                if s.rescan { self.scan(); }
                #[cfg(test)]
                let synthetic = stress::TESTING.get();
                #[cfg(not(test))]
                let synthetic = false;
                if !synthetic && unsafe { GetForegroundWindow() } != id.0 { return; }
                if !id.valid() || !select(&mut self.groups, id, false) {return;}
                self.apply(false);
                self.sync_sidebar();
                if let Some(old) = s.cover.take() {
                    self.retire_interrupted(old, now);
                }
                return;
            }
        } else {
            if s.visible.is_some() && foreground != id.0 {
                return;
            }
            s.visible = None;
            s.ack = None;
            s.paint = PaintGate::default();
        }
        s.fade_frame();
        if unsafe { SetTimer(self.host, DIRECT, 13, None) } != 0 {
            self.direct = Some(s);
        }
    }
}

/// Shared by Dock and Alt+Tab. True only for a Stage-owned restoration. Ordinary activation and
/// application-initiated minimize/restore stay with the Dock and Genie.
pub(crate) fn activate_direct(h: HWND) -> bool {
    RAILS.with(|rails| {
        let Ok(mut rails) = rails.try_borrow_mut() else {
            return false;
        };
        if rails.is_empty() {
            return false;
        }
        let id = Id(h, shell::window_pid(h));
        if !id.valid() {
            return false;
        }
        let owner = rails
            .iter()
            .position(|r| r.groups.iter().flatten().any(|e| e.id == id))
            .or_else(|| {
                use windows::Win32::Graphics::Gdi::{
                    GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONULL,
                };
                let mut info = MONITORINFO {
                    cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                    ..Default::default()
                };
                unsafe { GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONULL), &mut info) }
                    .ok()
                    .ok()?;
                rails.iter().position(|r| r.screen == info.rcMonitor)
            });
        owner.is_some_and(|i| rails[i].direct_switch(id))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn foreground_and_elapsed_time_alone_cannot_park_the_source() {
        let mut gate = PaintGate::default();
        let base = Instant::now();
        let a = rect(80, 120, 1200, 760);
        let b = rect(0, 32, 2558, 1406);
        let mut sample = |ms, area, dirty, frame| {
            gate.sample(base + Duration::from_millis(ms), area, dirty, Some(frame), true)
        };
        for t in [0, 24, 40, 90, 140, 250] {
            assert!(!sample(t, a, true, t));
        }
        assert!(!sample(260, a, false, 1));
        assert!(!sample(310, a, false, 2));
        // A maximize or a late invalidation restarts the settled interval.
        assert!(!sample(420, b, false, 3));
        assert!(!sample(540, b, false, 3));
        assert!(!sample(550, b, false, 4));
        assert!(sample(560, b, false, 5));
        assert!(!sample(570, b, true, 6));
        assert!(!sample(580, b, false, 7));
    }
    #[test]
    fn slow_virtual_compositor_can_settle_but_never_with_a_dirty_window() {
        let mut gate = PaintGate::default();
        let t = Instant::now();
        let b = rect(-1250, -23, 940, 832);
        assert!(!gate.sample(t, b, false, Some(2), false));
        assert!(!gate.sample(t + Duration::from_millis(199), b, false, Some(2), false));
        assert!(gate.sample(t + Duration::from_millis(240), b, false, Some(2), false));
        assert!(!gate.sample(t + Duration::from_millis(541), b, true, None, false));
        for n in [550,568,586,604,622] {
            assert!(!gate.sample(t + Duration::from_millis(n), b, false, None, false));
        }
        assert!(gate.sample(t + Duration::from_millis(765), b, false, None, false));
    }
}

#[cfg(test)]
pub(super) fn probe_foreground_cover(screen: RECT, source: &Entry, target: Id) {
    assert!(ForegroundCover::new(screen,source,target,target.0).is_none());
    let mut cover=ForegroundCover::new(screen,source,target,source.id.0).expect("live DWM cover");
    let start=cover.since;
    assert!(cover.step(start+Duration::from_millis(65),Some(start)));
    assert_eq!(cover.alpha,255);
    assert!(cover.step(start+Duration::from_millis(82),Some(start)));
    let mid=cover.alpha;
    assert!((1..255).contains(&mid));
    assert!(cover.step(start+Duration::from_millis(96),None));
    assert!(cover.alpha < mid,"a late dirty tick must never flash the cover back on");
    assert!(!cover.step(start+Duration::from_millis(116),None));
    let mut late=ForegroundCover::new(screen,source,target,source.id.0).unwrap();
    assert!(!late.step(late.since+Duration::from_millis(290),None));
}

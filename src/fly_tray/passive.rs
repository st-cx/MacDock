//! Outside-click detection while the notification grid deliberately leaves
//! keyboard focus on the user's current application. No persistent hook.
use windows::Win32::{
    Foundation::{HWND, POINT},
    UI::{Input::KeyboardAndMouse::GetAsyncKeyState, WindowsAndMessaging::*},
};

pub(crate) struct Passive {
    previous: HWND,
    pub(crate) left: bool,
    right: bool,
    escape: bool,
}

impl Passive {
    pub(crate) fn new(previous: HWND) -> Self {
        unsafe {
            Self {
                previous,
                left: GetAsyncKeyState(1) < 0,
                right: GetAsyncKeyState(2) < 0 || GetAsyncKeyState(4) < 0,
                escape: GetAsyncKeyState(0x1b) < 0,
            }
        }
    }

    fn changed(&mut self, active: HWND, panel: HWND) -> bool {
        if active.0.is_null() || active == panel {
            return false;
        }
        // The foreground can be empty between DestroyWindow and activation.
        if self.previous.0.is_null() {
            self.previous = active;
        }
        self.previous != active
    }

    pub(crate) fn dismiss(&mut self, panel: HWND) -> bool {
        unsafe {
            let left = GetAsyncKeyState(1) < 0;
            let right = GetAsyncKeyState(2) < 0 || GetAsyncKeyState(4) < 0;
            let escape = GetAsyncKeyState(0x1b) < 0;
            let press = (left && !self.left) || (right && !self.right);
            let cancel = escape && !self.escape;
            self.left = left;
            self.right = right;
            self.escape = escape;
            let active = GetForegroundWindow();
            if cancel || self.changed(active, panel) {
                return true;
            }
            if !press {
                return false;
            }
            let mut p = POINT::default();
            GetCursorPos(&mut p).is_ok() && GetAncestor(WindowFromPoint(p), GA_ROOT) != panel
        }
    }
}

#[test]
fn passive_does_not_dismiss_during_focus_handoff() {
    let grid = HWND(2 as _);
    let owner = HWND(3 as _);
    let mut state = Passive {
        previous: HWND::default(),
        left: false,
        right: false,
        escape: false,
    };
    for h in [HWND::default(), grid, owner, HWND::default(), owner] {
        assert!(!state.changed(h, grid));
    }
    assert!(state.changed(HWND(4 as _), grid));
}

#[test]
#[ignore = "native flyout transition on a private desktop"]
fn calendar_to_passive_grid_keeps_first_timer_tick() {
    use crate::{
        flyout::{FlyEv, Flyout},
        menubar::Extra,
    };
    let _desk = crate::desktop_tests::Desktop::isolated();
    let prior = crate::flyout::motion();
    crate::flyout::set_motion(true);
    let mut old = Flyout::open(
        Extra::Calendar,
        Box::new(crate::fly_cal::CalFly::new()),
        480,
        32,
        1.,
    );
    let old_window = old.hwnd;
    old.restore_focus();
    old.close();
    assert!(crate::flyout::fading());
    let mut grid = Flyout::open(
        Extra::Tray,
        Box::new(crate::fly_tray::TrayFly::new(&[])),
        480,
        32,
        1.,
    );
    assert!(!crate::flyout::fading());
    assert!(!unsafe { IsWindow(old_window) }.as_bool());
    assert!(grid.handle(FlyEv::TrayCheck).is_none());
    grid.close();
    crate::flyout::finish_exit(None);
    crate::flyout::set_motion(prior);
}

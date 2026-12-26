//! Fixed shortcut commands shared by the normal switcher and the optional
//! one-session companion. No typed characters or arbitrary window messages.
use super::{down, BACKTICK};
use std::sync::atomic::Ordering;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

pub const WM_SW_TAB: u32 = WM_APP + 1; // wparam 1 = backwards
pub const WM_SW_MOVE: u32 = WM_APP + 2; // wparam 0 = left, 1 = right
pub const WM_SW_COMMIT: u32 = WM_APP + 3;
pub const WM_SW_CANCEL: u32 = WM_APP + 4;
pub const WM_SW_QUIT: u32 = WM_APP + 5;
pub const WM_SW_HIDE: u32 = WM_APP + 6;
pub const WM_SW_CYCLE: u32 = WM_APP + 9; // Alt+`: wparam 1 = backwards
pub const WM_SW_CLOSE_ONE: u32 = WM_APP + 10;
pub const WM_SW_HEALTH: u32 = WM_APP + 113;
pub const WM_SW_ASSIST: u32 = WM_APP + 114;
pub const HELLO: usize = 1;
pub const PULSE: usize = 2;
pub const LEAVE: usize = 3;
pub const PROTOCOL: usize = 0x4D44_0103;
pub const RENEW: usize = PROTOCOL + 1;
pub const RENEWED: usize = 4;
pub const RESUMED: usize = 5;

// Local sessions have positive tags. A secondary session carries an owner
// and sequence, so an old disconnect or release cannot stop a new shortcut.
#[allow(dead_code)] // constructed by the optional companion, verified in the UI
pub fn assisted_tag(owner: u32, serial: u32) -> isize {
    let n = ((owner as u64) << 31) | ((serial & 0x7fff_ffff).max(1) as u64);
    -(n as isize)
}
pub fn assisted_by(tag: isize, owner: u32) -> bool {
    tag < 0 && owner != 0 && (tag.unsigned_abs() as u64 >> 31) == owner as u64
}

#[test]
fn helper_tag_is_not_interchangeable_with_the_normal_handler() {
    for pid in [1, 7, 1000, u32::MAX] {
        for serial in [1, 403, u32::MAX] {
            let key = assisted_tag(pid, serial);
            assert!(assisted_by(key, pid));
            assert!(!assisted_by(key, pid.wrapping_add(1)));
            assert!(!assisted_by(1, pid));
            assert!(!assisted_by(0, pid));
        }
    }
}

// State lives on the hook thread. Windows updates GetAsyncKeyState *after* a hook
// returns. Pair the swallowed downs with their ups even if Alt was released first.
#[derive(Default)]
pub struct Keys {
    alt: u8,
    last_alt: Option<u32>,
    ctrl: u8,
    win: u8,
    shift: u8,
    owned: [u64; 4],
    pub activity: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Route {
    Pass,
    Eat,
    Post(u32, usize),
}

impl Keys {
    // Maintain modifier state from the ordered events. GetAsyncKeyState can
    // still refer to the previous event during a WH_KEYBOARD_LL callback.
    pub fn reconcile(&mut self) {
        let pair = |a: VIRTUAL_KEY, b: VIRTUAL_KEY| {
            down(a.0 as i32) as u8 | ((down(b.0 as i32) as u8) << 1)
        };
        self.win = pair(VK_LWIN, VK_RWIN);
        self.shift = pair(VK_LSHIFT, VK_RSHIFT);
        self.ctrl = pair(VK_LCONTROL, VK_RCONTROL);
        self.alt = pair(VK_LMENU, VK_RMENU);
        self.last_alt = None;
        // An up sent to a different desktop must not swallow the next plain W,
        // Tab or Delete. Reconciliation only runs outside a chord.
        self.owned = [0; 4];
    }
    pub fn event(
        &mut self,
        key: VIRTUAL_KEY,
        wp: u32,
        flag: bool,
        tick: u32,
        active: bool,
        held: impl FnOnce() -> bool,
    ) -> Route {
        let press = matches!(wp, WM_KEYDOWN | WM_SYSKEYDOWN);
        let modifier = match key {
            VK_LSHIFT | VK_SHIFT => Some((&mut self.shift, 1)),
            VK_RSHIFT => Some((&mut self.shift, 2)),
            VK_LCONTROL | VK_CONTROL => Some((&mut self.ctrl, 1)),
            VK_RCONTROL => Some((&mut self.ctrl, 2)),
            VK_LWIN => Some((&mut self.win, 1)),
            VK_RWIN => Some((&mut self.win, 2)),
            _ => None,
        };
        if let Some((slot, bit)) = modifier {
            if press {
                *slot |= bit
            } else {
                *slot &= !bit
            }
            return Route::Pass;
        }
        let is_alt = matches!(key, VK_MENU | VK_LMENU | VK_RMENU);
        if is_alt {
            self.last_alt = press.then_some(tick);
        }
        let mut alt = flag;
        if press && matches!(key, VK_TAB | VK_OEM_3) && !flag {
            // A rapid pair can be delivered as WM_KEYDOWN without an Alt
            // context bit. Never clear an Alt-down that just arrived. Still
            // release stale state across a lock/unlock or desktop transition.
            let recent =
                self.alt != 0 && self.last_alt.is_some_and(|t| tick.wrapping_sub(t) <= 160);
            alt = recent || (self.alt != 0 && wp == WM_SYSKEYDOWN) || held();
            if !alt {
                self.alt = 0;
                self.last_alt = None;
            }
        }
        self.route(
            key,
            press,
            alt,
            self.win != 0,
            self.ctrl != 0,
            self.shift != 0,
            active,
        )
    }
    pub fn route(
        &mut self,
        key: VIRTUAL_KEY,
        pressed: bool,
        alt_flag: bool,
        win: bool,
        ctrl: bool,
        shift: bool,
        active: bool,
    ) -> Route {
        self.activity = true;
        let alt_bit = match key {
            VK_LMENU | VK_MENU => 1,
            VK_RMENU => 2,
            _ => 0,
        };
        if alt_bit != 0 {
            if pressed {
                self.alt |= alt_bit;
            } else {
                self.alt &= !alt_bit;
            }
            return if !pressed && active && self.alt == 0 {
                Route::Post(WM_SW_COMMIT, 0)
            } else {
                Route::Pass
            };
        }
        if key.0 > 255 {
            return Route::Pass;
        }
        let slot = &mut self.owned[key.0 as usize / 64];
        let bit = 1u64 << (key.0 % 64);
        let owned = *slot & bit != 0;
        if !pressed {
            *slot &= !bit;
            return if owned { Route::Eat } else { Route::Pass };
        }
        if owned
            && matches!(
                key,
                VK_DELETE | VK_W | VK_F4 | VK_Q | VK_H | VK_ESCAPE | VK_RETURN
            )
        {
            return Route::Eat;
        }
        let alt = alt_flag || self.alt != 0;
        let route = match key {
            VK_TAB if !win && !ctrl && alt => (WM_SW_TAB, shift as usize),
            VK_OEM_3 if alt && !ctrl && !win && !active && BACKTICK.load(Ordering::Relaxed) => {
                (WM_SW_CYCLE, shift as usize)
            }
            _ if !active || win || ctrl => return if owned { Route::Eat } else { Route::Pass },
            VK_ESCAPE => (WM_SW_CANCEL, 0),
            VK_LEFT => (WM_SW_MOVE, 0),
            VK_RIGHT => (WM_SW_MOVE, 1),
            VK_HOME => (WM_SW_MOVE, 2),
            VK_END => (WM_SW_MOVE, 3),
            VK_RETURN => (WM_SW_COMMIT, 0),
            VK_DELETE | VK_W | VK_F4 => (WM_SW_CLOSE_ONE, 0),
            VK_Q => (WM_SW_QUIT, 0),
            VK_H => (WM_SW_HIDE, 0),
            _ => return Route::Pass,
        };
        *slot |= bit;
        Route::Post(route.0, route.1)
    }
}

//! Match the system composition UI to our painted text caret.
//! No text or candidate contents leave the focused flyout.
use std::cell::{Cell, RefCell};

pub(crate) mod inline;
use windows::Win32::{
    Foundation::{HWND, POINT, RECT, WPARAM},
    Graphics::Gdi::HBITMAP,
    UI::{
        Input::{Ime::*, KeyboardAndMouse::GetFocus},
        WindowsAndMessaging::*,
    },
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Caret {
    x: i32,
    top: i32,
    height: i32,
}

impl Caret {
    pub fn at(x: f32, y: f32, height: f32, s: f32) -> Option<Self> {
        let (x, y, h) = (x * s, y * s, height * s);
        if ![x, y, h].into_iter().all(f32::is_finite) || h <= 0. {
            return None;
        }
        Some(Self {
            x: x.round() as i32,
            top: y.round() as i32,
            height: (h.round() as i32).clamp(1, 512),
        })
    }
    pub fn moved(self, x: i32, y: i32) -> Self {
        Self {
            x: self.x.saturating_add(x),
            top: self.top.saturating_add(y),
            ..self
        }
    }
    pub fn zoom(self, ax: f32, ay: f32, z: f32) -> Self {
        let scale = |v: i32, a: f32| (a + (v as f32 - a) * z).round() as i32;
        Self {
            x: scale(self.x, ax),
            top: scale(self.top, ay),
            height: scale(self.height, 0.).clamp(1, 512),
        }
    }

    fn forms(self, w: i32, h: i32, index: u32) -> (COMPOSITIONFORM, CANDIDATEFORM) {
        let x = self.x.clamp(0, w.saturating_sub(1).max(0));
        let top = self.top.clamp(0, h.saturating_sub(1).max(0));
        let pos = POINT { x, y: top };
        let exclude = RECT {
            left: 0,
            top: top.saturating_sub(3).max(0),
            right: w.max(1),
            bottom: top.saturating_add(self.height + 5).min(h.max(1)),
        };
        (
            COMPOSITIONFORM {
                dwStyle: CFS_POINT,
                ptCurrentPos: pos,
                rcArea: RECT::default(),
            },
            CANDIDATEFORM {
                dwIndex: index,
                dwStyle: CFS_EXCLUDE,
                ptCurrentPos: pos,
                rcArea: exclude,
            },
        )
    }
}

// Settings can remain open behind a search panel. Retain one position per HWND
// and never borrow the collection during an IMM call (it can reenter us).
thread_local! {
    static TARGETS:RefCell<Vec<(HWND,Caret)>>=const{RefCell::new(Vec::new())};
    static SYSTEM:Cell<Option<(HWND,i32)>>=const{Cell::new(None)};
    static POSITIONING:Cell<bool>=const{Cell::new(false)};
    static COMPOSING:Cell<Option<HWND>>=const{Cell::new(None)};
    static HIGH:Cell<Option<(HWND,u16)>>=const{Cell::new(None)};
}

fn target(h: HWND) -> Option<Caret> {
    TARGETS.with_borrow(|list| list.iter().find(|entry| entry.0 == h).map(|entry| entry.1))
}
fn forget(h: HWND) {
    TARGETS.with_borrow_mut(|list| list.retain(|entry| entry.0 != h));
}
pub fn place(h: HWND, caret: Option<Caret>) {
    let Some(c) = caret else {
        if target(h).is_some() {
            forget(h);
            event(h, WM_KILLFOCUS, WPARAM(0), 0);
        }
        return;
    };
    let changed = TARGETS.with_borrow_mut(|list| {
        if let Some(entry) = list.iter_mut().find(|(w, _)| *w == h) {
            std::mem::replace(&mut entry.1, c) != c
        } else {
            list.push((h, c));
            true
        }
    });
    if changed || SYSTEM.get().is_none_or(|p| p.0 != h) {
        position(h, 0)
    }
}

fn position(h: HWND, index: u32) {
    let Some(c) = target(h) else { return };
    if h.0.is_null() || unsafe { GetFocus() } != h || POSITIONING.replace(true) {
        return;
    }
    struct Guard;
    impl Drop for Guard {
        fn drop(&mut self) {
            POSITIONING.set(false)
        }
    }
    let _guard = Guard;
    unsafe {
        let mut bounds = RECT::default();
        if GetClientRect(h, &mut bounds).is_err() || bounds.right <= 0 || bounds.bottom <= 0 {
            return;
        }
        let (composition, candidate) = c.forms(bounds.right, bounds.bottom, index);
        // A native caret, kept invisible because the layer paints its own
        // blinking bar, also supplies a location for TSF input methods.
        if SYSTEM.get() != Some((h, c.height)) {
            if CreateCaret(h, HBITMAP::default(), 1, c.height).is_ok() {
                SYSTEM.set(Some((h, c.height)))
            } else {
                SYSTEM.set(None)
            }
        }
        if SYSTEM.get().is_some_and(|(w, _)| w == h) {
            let _ = SetCaretPos(composition.ptCurrentPos.x, composition.ptCurrentPos.y);
        }
        let ctx = ImmGetContext(h);
        if !ctx.0.is_null() {
            let _ = ImmSetCompositionWindow(ctx, &composition);
            let _ = ImmSetCandidateWindow(ctx, &candidate);
            let _ = ImmReleaseContext(h, ctx);
        }
    }
}

pub fn event(h: HWND, msg: u32, wp: WPARAM, lp: isize) {
    match msg {
        WM_KILLFOCUS | WM_NCDESTROY => {
            if SYSTEM.get().is_some_and(|(owner, _)| owner == h) {
                SYSTEM.set(None);
                unsafe {
                    let _ = DestroyCaret();
                }
            }
            if msg == WM_NCDESTROY {
                forget(h)
            }
            if COMPOSING.get() == Some(h) {
                COMPOSING.set(None)
            }
            if HIGH.get().is_some_and(|(owner, _)| owner == h) {
                HIGH.set(None)
            }
        }
        WM_SETFOCUS | WM_INPUTLANGCHANGE => position(h, 0),
        WM_IME_STARTCOMPOSITION => {
            if target(h).is_some() {
                COMPOSING.set(Some(h))
            }
            position(h, 0);
        }
        WM_IME_ENDCOMPOSITION if COMPOSING.get() == Some(h) => COMPOSING.set(None),
        WM_IME_NOTIFY if matches!(wp.0 as u32, IMN_OPENCANDIDATE | IMN_CHANGECANDIDATE) => {
            // The lParam mask addresses up to four candidate lists.
            let mask = (lp as u32) & 15;
            if mask == 0 {
                position(h, 0)
            } else {
                for n in 0..4 {
                    if mask & (1 << n) != 0 {
                        position(h, n)
                    }
                }
            }
        }
        _ => {}
    }
}

pub fn composing(h: HWND) -> bool {
    COMPOSING.get() == Some(h)
}

// WM_CHAR supplies UTF-16 code units, including for IME commits.
pub fn character(h: HWND, unit: usize) -> Option<char> {
    let prior = HIGH.take();
    let u = u16::try_from(unit).ok()?;
    match u {
        0xd800..=0xdbff => {
            HIGH.set(Some((h, u)));
            None
        }
        0xdc00..=0xdfff => {
            let (_, hi) = prior.filter(|p| p.0 == h)?;
            char::from_u32(0x10000 + ((hi as u32 - 0xd800) << 10) + (u as u32 - 0xdc00))
        }
        _ => char::from_u32(u as u32),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ime_caret_follows_logical_text_and_excludes_line() {
        for s in [1., 1.25, 1.5, 1.75, 2., 3.] {
            for offset in [0., 38., 215.] {
                let a = Caret::at(312. + offset, 54., 18., s).unwrap();
                let (p, c) = a.forms(2600, 1200, 2);
                assert_eq!(p.ptCurrentPos.x, ((312. + offset) * s).round() as i32);
                assert_eq!(p.ptCurrentPos.y, c.ptCurrentPos.y);
                assert_eq!(
                    (p.dwStyle, c.dwStyle, c.dwIndex),
                    (CFS_POINT, CFS_EXCLUDE, 2)
                );
                assert!(c.rcArea.bottom > c.ptCurrentPos.y + a.height);
                assert_eq!(a.zoom(650., 176., 1.), a);
            }
        }
        let (p, c) = Caret::at(-20., 4000., 14., 1.25)
            .unwrap()
            .forms(240, 200, 0);
        assert_eq!(
            (p.ptCurrentPos.x, p.ptCurrentPos.y, c.rcArea.bottom),
            (0, 199, 200)
        );
        assert!(Caret::at(f32::NAN, 10., 2., 1.).is_none());
    }
    #[test]
    #[ignore = "checks caret and IMM anchors on a private non-input desktop"]
    fn private_ime_anchors() {
        use windows::{core::w, Win32::UI::Input::KeyboardAndMouse::SetFocus};
        let _desktop = crate::desktop_tests::Desktop::isolated();
        unsafe {
            let create = || {
                CreateWindowExW(
                    WS_EX_TOOLWINDOW,
                    w!("STATIC"),
                    w!("Test"),
                    WS_POPUP,
                    0,
                    0,
                    1800,
                    920,
                    HWND::default(),
                    HMENU::default(),
                    None,
                    None,
                )
                .unwrap()
            };
            let a = create();
            let b = create();
            let _ = ShowWindow(a, SW_SHOWNOACTIVATE);
            let _ = SetFocus(a);
            assert_eq!(GetFocus(), a);
            let mut candidate = 0;
            let mut composition = 0;
            for scale in [1., 1.25, 1.5, 1.75, 2., 3.] {
                for offset in [0., 38., 114.] {
                    let pos = Caret::at(342. + offset, 61., 16., scale).unwrap();
                    place(a, Some(pos));
                    place(b, Caret::at(150., 270., 14., scale));
                    event(a, WM_IME_STARTCOMPOSITION, WPARAM(0), 0);
                    assert!(composing(a));
                    let mut pt = POINT::default();
                    GetCaretPos(&mut pt).unwrap();
                    assert_eq!((pt.x, pt.y), (pos.x, pos.top));
                    let ctx = ImmGetContext(a);
                    if !ctx.0.is_null() {
                        let mut cf = COMPOSITIONFORM::default();
                        let mut anchor = CANDIDATEFORM::default();
                        if ImmGetCompositionWindow(ctx, &mut cf).as_bool() {
                            assert_eq!((cf.ptCurrentPos.x, cf.ptCurrentPos.y), (pos.x, pos.top));
                            composition += 1;
                        }
                        if ImmGetCandidateWindow(ctx, 0, &mut anchor).as_bool() {
                            assert_eq!(
                                (anchor.ptCurrentPos.x, anchor.ptCurrentPos.y),
                                (pos.x, pos.top)
                            );
                            assert!(anchor.rcArea.bottom >= pos.top + pos.height);
                            candidate += 1;
                        }
                        let _ = ImmReleaseContext(a, ctx);
                    }
                    event(a, WM_IME_ENDCOMPOSITION, WPARAM(0), 0);
                }
            }
            println!("Native caret probes 18, IMM composition anchors {composition}, candidate anchors {candidate}");
            for h in [a, b] {
                event(h, WM_NCDESTROY, WPARAM(0), 0);
                assert!(target(h).is_none());
                let _ = DestroyWindow(h);
            }
        }
    }
    #[test]
    fn char_pairs_do_not_cross_flyout_windows() {
        let h = HWND(1 as _);
        let b = HWND(2 as _);
        assert_eq!(character(h, 0xd840), None);
        assert_eq!(character(h, 0xdc00), Some('𠀀'));
        assert_eq!(character(h, 0xd840), None);
        assert_eq!(character(b, 0xdc00), None);
        assert_eq!(character(b, '搜' as usize), Some('搜'));
        assert_eq!(character(b, 0xd83c), None);
        event(b, WM_KILLFOCUS, WPARAM(0), 0);
        assert_eq!(character(b, 0xdc00), None);
    }
}

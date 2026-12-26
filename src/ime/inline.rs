//! Only the two search flyouts opt in. The IME retains ownership of its
//! candidate lists. Pending text stays local and never enters search history.
use super::*;
use crate::flyout::FlyEv;

thread_local! {
    static OWNER: Cell<Option<HWND>> = const { Cell::new(None) };
    static PENDING: RefCell<Option<Preedit>> = const { RefCell::new(None) };
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Preedit {
    pub text: String,
    /// UTF-8 boundary corresponding to IMM's UTF-16 caret offset.
    pub cursor: usize,
}

impl Preedit {
    fn from_units(units: &[u16], cursor: i32) -> Option<Self> {
        let text = String::from_utf16(units).ok()?;
        if text.is_empty() {
            return None;
        }
        let n = usize::try_from(cursor)
            .unwrap_or(units.len())
            .min(units.len());
        let n = if n > 0 && n < units.len() && (0xdc00..=0xdfff).contains(&units[n]) {
            n - 1
        } else {
            n
        };
        let cursor = if n == units.len() {
            text.len()
        } else {
            String::from_utf16(&units[..n]).ok()?.len()
        };
        Some(Self { text, cursor })
    }
}

pub(crate) fn enable(h: HWND) {
    if !h.0.is_null() {
        OWNER.set(Some(h));
        PENDING.replace(None);
    }
}

pub(crate) fn disable(h: HWND) {
    if OWNER.get() == Some(h) {
        OWNER.set(None);
        PENDING.replace(None);
    }
}

pub(crate) fn pending() -> Option<Preedit> {
    let owner = OWNER.get()?;
    if unsafe { GetFocus() } != owner {
        return None;
    }
    PENDING.with_borrow(Clone::clone)
}

pub(crate) fn context_flags(h: HWND, flags: isize) -> isize {
    if OWNER.get() == Some(h) {
        // Keep every candidate, guideline and soft keyboard bit.
        flags & !(ISC_SHOWUICOMPOSITIONWINDOW as isize)
    } else {
        flags
    }
}

fn read(ctx: HIMC, field: IME_COMPOSITION_STRING) -> Option<Vec<u16>> {
    let bytes = unsafe { ImmGetCompositionStringW(ctx, field, None, 0) };
    if !(0..=8192).contains(&bytes) || bytes % 2 != 0 {
        return None;
    }
    let mut buf = vec![0_u16; bytes as usize / 2];
    if !buf.is_empty() {
        let got = unsafe {
            ImmGetCompositionStringW(ctx, field, Some(buf.as_mut_ptr().cast()), bytes as u32)
        };
        if got != bytes {
            return None;
        }
    }
    Some(buf)
}

fn update(h: HWND, result: Option<String>, pending: Option<Preedit>) {
    if OWNER.get() != Some(h) {
        return;
    }
    let changed = PENDING.with_borrow_mut(|p| {
        if *p == pending {
            false
        } else {
            *p = pending;
            true
        }
    });
    if changed || result.is_some() {
        crate::push(crate::Ev::Fly(h.0 as isize, FlyEv::Composition(result)));
    }
}

/// Return true only for messages consumed here. In particular, never both
/// push a committed string and ask DefWindowProc to synthesize WM_CHAR.
pub(crate) fn handle(h: HWND, msg: u32, flags: isize) -> bool {
    if OWNER.get() != Some(h) {
        return false;
    }
    match msg {
        WM_NCDESTROY => {
            disable(h);
            false
        }
        WM_KILLFOCUS | WM_INPUTLANGCHANGE => {
            update(h, None, None);
            false
        }
        WM_IME_STARTCOMPOSITION => {
            update(h, None, None);
            true
        }
        WM_IME_ENDCOMPOSITION => {
            update(h, None, None);
            true
        }
        WM_IME_COMPOSITION => {
            let mask = flags as u32;
            if mask == 0 {
                update(h, None, None);
                return true;
            }
            if mask & (GCS_RESULTSTR.0 | GCS_COMPSTR.0 | GCS_CURSORPOS.0) == 0 {
                return mask & CS_INSERTCHAR == 0;
            }
            let ctx = unsafe { ImmGetContext(h) };
            if ctx.0.is_null() {
                return false;
            }
            let result = if mask & GCS_RESULTSTR.0 != 0 {
                read(ctx, GCS_RESULTSTR).and_then(|u| String::from_utf16(&u).ok())
            } else {
                None
            };
            let pending = if mask & (GCS_COMPSTR.0 | GCS_CURSORPOS.0) != 0 {
                let cursor = unsafe { ImmGetCompositionStringW(ctx, GCS_CURSORPOS, None, 0) };
                read(ctx, GCS_COMPSTR).and_then(|u| Preedit::from_units(&u, cursor))
            } else {
                None
            };
            unsafe {
                let _ = ImmReleaseContext(h, ctx);
            }
            if mask & GCS_RESULTSTR.0 != 0 && result.is_none() {
                update(h, None, None);
                return false;
            }
            update(h, result, pending);
            true
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "creates test HWNDs on a private desktop"]
    fn preedit_on_private_desktop() {
        use windows::{core::w, Win32::UI::Input::KeyboardAndMouse::SetFocus};
        let _desktop = crate::desktop_tests::Desktop::isolated();
        crate::gfx::load_fonts();
        let h = unsafe {
            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                w!("STATIC"),
                w!("Search"),
                WS_POPUP,
                0,
                0,
                1200,
                600,
                HWND::default(),
                HMENU::default(),
                None,
                None,
            )
            .unwrap();
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            let _ = SetFocus(hwnd);
            assert_eq!(GetFocus(), hwnd);
            hwnd
        };
        enable(h);
        let mut cases = 0;
        for s in [1., 1.25, 1.5, 1.75, 2., 3.] {
            for (text, cursor) in [("pin'yin", 2), ("中文", 2), ("ni𠀀hao", 4)] {
                let mut canvas =
                    tiny_skia::Pixmap::new((220. * s) as u32, (48. * s) as u32).unwrap();
                update(
                    h,
                    None,
                    Preedit::from_units(&text.encode_utf16().collect::<Vec<_>>(), cursor),
                );
                crate::flyout::Ui::canvas(&mut canvas, s, |ui| {
                    assert!(ui.composing_search(
                        "abcdefg".repeat(7).as_str(),
                        10.,
                        23.,
                        181.,
                        16.,
                        (255, 255, 255, 255)
                    ));
                });
                // The DIB is premultiplied BGRA. White text alone cannot pass this test.
                assert!(canvas
                    .data()
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .any(|p| p[3] > 0 && p[0] > p[2]));
                assert!(!handle(h, WM_KILLFOCUS, 0));
                assert!(pending().is_none());
                cases += 1;
            }
        }
        println!("{cases} inline composition images with native focus, cleared on blur");
        disable(h);
        unsafe {
            DestroyWindow(h).unwrap();
        }
        crate::EVENTS.with_borrow_mut(Vec::clear);
    }

    #[test]
    fn context_keeps_all_candidate_windows_and_other_panels() {
        let a = HWND(1 as _);
        let b = HWND(2 as _);
        enable(a);
        let flags = ISC_SHOWUIALL as isize;
        assert_eq!(
            context_flags(a, flags) as u32,
            ISC_SHOWUIALL ^ ISC_SHOWUICOMPOSITIONWINDOW
        );
        assert_eq!(context_flags(b, flags), flags);
        disable(a);
        assert_eq!(context_flags(a, flags), flags);
    }
    #[test]
    fn utf16_and_temporary_text_never_commit_twice() {
        let a = HWND(1 as _);
        let b = HWND(2 as _);
        enable(a);
        let s: Vec<u16> = "ni𠀀hao".encode_utf16().collect();
        assert_eq!(Preedit::from_units(&s, 3).unwrap().cursor, 2);
        assert_eq!(Preedit::from_units(&s, 4).unwrap().cursor, 6);
        assert_eq!(Preedit::from_units(&s, -1).unwrap().cursor, 9);
        assert!(Preedit::from_units(&[0xd800], 1).is_none());
        crate::EVENTS.with_borrow_mut(Vec::clear);
        update(a, None, Preedit::from_units(&s, 4));
        update(a, None, Preedit::from_units(&s, 4));
        update(b, Some("ignored".into()), None);
        update(a, Some("你好".into()), None);
        assert!(handle(a, WM_IME_ENDCOMPOSITION, 0));
        let commits = crate::EVENTS.with_borrow_mut(|q| {
            q.drain(..)
                .filter_map(|e| {
                    if let crate::Ev::Fly(_, FlyEv::Composition(s)) = e {
                        Some(s)
                    } else {
                        None
                    }
                })
                .collect::<Vec<_>>()
        });
        assert_eq!(commits, [None, Some(String::from("你好"))]);
        update(a, None, Preedit::from_units(&s, 0));
        assert!(handle(a, WM_IME_COMPOSITION, 0));
        assert!(PENDING.with_borrow(Option::is_none));
        disable(a);
        crate::EVENTS.with_borrow_mut(Vec::clear);
    }
}

//! Drag feedback is a separate OLE target. It never accepts a file or invokes
//! a preview's click/close action. The drag source keeps focus throughout.
use super::*;
use windows::core::{implement, Result};
use windows::Win32::Foundation::POINTL;
use windows::Win32::System::{Com::IDataObject, Ole::*, SystemServices::MODIFIERKEYS_FLAGS};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_ESCAPE, VK_LBUTTON, VK_RBUTTON};

pub(super) static READY: AtomicBool = AtomicBool::new(false);
pub(super) static OPEN_DRAG: AtomicBool = AtomicBool::new(false);
static OVER: AtomicBool = AtomicBool::new(false);

#[derive(Default)]
pub(super) struct Dwell(Option<(isize, u32, Instant)>);

impl Dwell {
    pub(super) fn poll(&mut self, now: Instant, candidate: Option<(isize, u32)>) -> Option<(isize, u32)> {
        let Some((h, pid)) = candidate.filter(|&(h, p)| h != 0 && p > 0) else {
            self.0 = None;
            return None;
        };
        match self.0 {
            Some((old, p, at)) if (h, pid) == (old, p) => {
                if now.saturating_duration_since(at).as_millis() >= 295 {
                    self.0 = None;
                    return Some((h, pid));
                }
            }
            _ => self.0 = Some((h, pid, now)),
        }
        None
    }
}
pub(super) fn held() -> bool {
    unsafe {
        GetAsyncKeyState(VK_ESCAPE.0 as i32) >= 0
            && (GetAsyncKeyState(VK_LBUTTON.0 as i32) < 0 || GetAsyncKeyState(VK_RBUTTON.0 as i32) < 0)
    }
}
pub(super) fn inside() -> bool {
    OPEN_DRAG.load(Ordering::Acquire) && OVER.load(Ordering::Relaxed)
}

// Keep the apartment tied to the entire picker thread's scope, even if the
// window or its optional drop registration could not be created.
pub(super) struct OleSession;
impl OleSession {
    pub(super) unsafe fn new() -> Option<Self> {
        OleInitialize(None).ok().map(|_| Self)
    }
}
impl Drop for OleSession {
    fn drop(&mut self) {
        unsafe {
            OleUninitialize();
        }
    }
}
pub(super) struct Registration(HWND);
impl Registration {
    pub(super) unsafe fn new(hwnd: HWND) -> Option<Self> {
        let target: IDropTarget = Preview.into();
        RegisterDragDrop(hwnd, &target).ok()?;
        READY.store(true, Ordering::Release);
        Some(Self(hwnd))
    }
}
impl Drop for Registration {
    fn drop(&mut self) {
        READY.store(false, Ordering::Release);
        OVER.store(false, Ordering::Relaxed);
        OPEN_DRAG.store(false, Ordering::Release);
        unsafe {
            let _ = RevokeDragDrop(self.0);
        }
    }
}
#[implement(IDropTarget)]
struct Preview;
fn reject(out: *mut DROPEFFECT) {
    if !out.is_null() {
        unsafe {
            *out = DROPEFFECT_NONE;
        }
    }
}
impl IDropTarget_Impl for Preview_Impl {
    fn DragEnter(
        &self,
        d: Option<&IDataObject>,
        _: MODIFIERKEYS_FLAGS,
        _: &POINTL,
        e: *mut DROPEFFECT,
    ) -> Result<()> {
        reject(e);
        let files = d.is_some_and(|obj| unsafe { obj.QueryGetData(&crate::dropfiles::hdrop_format()) }.is_ok());
        OVER.store(files && OPEN_DRAG.load(Ordering::Acquire), Ordering::Relaxed);
        Ok(())
    }
    fn DragOver(&self, _: MODIFIERKEYS_FLAGS, _: &POINTL, e: *mut DROPEFFECT) -> Result<()> {
        reject(e);
        Ok(())
    }
    fn DragLeave(&self) -> Result<()> {
        OVER.store(false, Ordering::Relaxed);
        Ok(())
    }
    fn Drop(
        &self,
        _: Option<&IDataObject>,
        _: MODIFIERKEYS_FLAGS,
        _: &POINTL,
        e: *mut DROPEFFECT,
    ) -> Result<()> {
        reject(e);
        OVER.store(false, Ordering::Relaxed);
        if OPEN_DRAG.load(Ordering::Relaxed) {
            post(WM_PICK_HIDE);
        }
        Ok(())
    }
}

#[test]
fn drag_dwell_restarts_on_gap_target_change_and_reused_handle() {
    let t = Instant::now();
    let mut d = Dwell::default();
    let at = |ms| t + std::time::Duration::from_millis(ms);
    assert_eq!(d.poll(t, Some((1, 2))), None);
    assert_eq!(d.poll(at(290), Some((2, 3))), None);
    assert_eq!(d.poll(at(420), Some((2, 5))), None);
    assert_eq!(d.poll(at(690), None), None);
    assert_eq!(d.poll(at(710), Some((2, 5))), None);
    assert_eq!(d.poll(at(1004), Some((2, 5))), None);
    assert_eq!(d.poll(at(1005), Some((2, 5))), Some((2, 5)));
    assert_eq!(d.poll(at(1010), Some((2, 5))), None);
}

#[test]
#[ignore = "uses a private non-input desktop and a disposable OLE receiver"]
fn preview_accepts_hover_but_never_file_actions() {
    use windows::core::w;
    use windows::Win32::UI::WindowsAndMessaging::*;
    let _desktop = crate::desktop_tests::Desktop::isolated();
    unsafe {
        let _ole = OleSession::new().unwrap();
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            w!("STATIC"),
            w!("Preview test"),
            WS_POPUP,
            0,
            0,
            100,
            120,
            None,
            None,
            GetModuleHandleW(None).unwrap(),
            None,
        )
        .unwrap();
        let registered = Registration::new(hwnd).unwrap();
        assert!(Registration::new(hwnd).is_none());
        assert!(READY.load(Ordering::Acquire));
        {
            let object = crate::shelf::test_object(&[r"F:\窗口\测试.txt".into()]);
            let target: IDropTarget = Preview.into();
            let pos = POINTL { x: 4, y: 10 };
            let keys = MODIFIERKEYS_FLAGS(1);
            for drag in [false, true] {
                OPEN_DRAG.store(drag, Ordering::Release);
                let mut effect = DROPEFFECT(3);
                target.DragEnter(&object, keys, pos, &mut effect).unwrap();
                assert_eq!(inside(), drag);
                assert_eq!(effect, DROPEFFECT_NONE);
                effect = DROPEFFECT(3);
                target.DragOver(keys, pos, &mut effect).unwrap();
                assert_eq!(effect, DROPEFFECT_NONE);
                target.DragLeave().unwrap();
                assert!(!inside());
                effect = DROPEFFECT(3);
                target.DragEnter(&object, keys, pos, &mut effect).unwrap();
                effect = DROPEFFECT(3);
                target
                    .Drop(&object, MODIFIERKEYS_FLAGS(0), pos, &mut effect)
                    .unwrap();
                assert_eq!(effect, DROPEFFECT_NONE);
                assert!(!inside());
            }
        }
        drop(registered);
        assert!(!READY.load(Ordering::Acquire));
        assert!(!OPEN_DRAG.load(Ordering::Acquire));
        DestroyWindow(hwnd).unwrap();
    }
}

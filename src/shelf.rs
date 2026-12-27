//! Session-only file shelf. Lazy STA, no clipboard, history, network path
//! lookup or mouse hook. No active timer when hidden or holding a collection.
use crate::{
    dropfiles::{files_of, hdrop_format},
    gfx,
    i18n::t,
    overview::{label, panel},
};
use std::cell::{Cell, RefCell};
use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
use std::path::Path;
use std::sync::{
    atomic::{AtomicBool, AtomicIsize, Ordering},
    Mutex,
};
use windows::core::{implement, w, Result, HRESULT};
use windows::Win32::{
    Foundation::{
        BOOL, DRAGDROP_S_CANCEL, DRAGDROP_S_DROP, DRAGDROP_S_USEDEFAULTCURSORS, HANDLE, HWND, LPARAM, LRESULT,
        POINT, POINTL, RECT, WPARAM,
    },
    Storage::FileSystem::{GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS},
    System::{Com::IDataObject, LibraryLoader::GetModuleHandleW, Ole::*, SystemServices::MODIFIERKEYS_FLAGS},
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

const LIMIT: usize = 64;
const WIDTH: i32 = 298;
const HEADER: i32 = 42;
const ROW: i32 = 32;
const PAGE: usize = 4;
const OPEN: u32 = WM_APP + 1;
const START_DRAG: u32 = WM_APP + 2;
const COVERED: u32 = WM_APP + 3;
const CLEAR: u32 = WM_APP + 4;
const DRAW: u32 = WM_APP + 5;

#[derive(Copy, Clone, Default)]
struct Request {
    screen: RECT,
    scale: f64,
    automatic: bool,
}
static HOST: AtomicIsize = AtomicIsize::new(0);
static IN_USE: AtomicBool = AtomicBool::new(false);
pub(crate) fn in_use() -> bool {
    IN_USE.load(Ordering::Acquire)
        || NEXT.try_lock().map_or(true, |request| request.is_some())
}
static STARTING: AtomicBool = AtomicBool::new(false);
static NEXT: Mutex<Option<Request>> = Mutex::new(None);
static GAME: Mutex<Vec<RECT>> = Mutex::new(Vec::new());
thread_local! {
    static STATE:RefCell<Shelf>=RefCell::new(Shelf::default());
    static EXPORTING:Cell<bool>=const{Cell::new(false)};
}
fn post(msg: u32) -> bool {
    let id = HOST.load(Ordering::Acquire);
    id != 0 && unsafe { PostMessageW(HWND(id as *mut _), msg, WPARAM(0), LPARAM(0)) }.is_ok()
}
pub fn show(screen: RECT, scale: f64, automatic: bool) {
    if covered(screen) {
        return;
    }
    *NEXT.lock().unwrap_or_else(|e| e.into_inner()) = Some(Request {
        screen,
        scale,
        automatic,
    });
    if post(OPEN) || STARTING.swap(true, Ordering::AcqRel) {
        return;
    }
    if std::thread::Builder::new()
        .name("file-shelf".into())
        .spawn(|| {
            unsafe {
                run();
            }
            HOST.store(0, Ordering::Release);
            IN_USE.store(false, Ordering::Release);
            STARTING.store(false, Ordering::Release);
        })
        .is_err()
    {
        STARTING.store(false, Ordering::Release);
    }
}
pub fn clear() {
    NEXT.lock().unwrap_or_else(|e| e.into_inner()).take();
    post(CLEAR);
}
pub fn fullscreen(screens: impl Iterator<Item = RECT>) {
    let mut last = GAME.lock().unwrap_or_else(|e| e.into_inner());
    let now: Vec<_> = screens.collect();
    if *last != now {
        *last = now;
        post(COVERED);
    }
}
fn covered(screen: RECT) -> bool {
    GAME.lock().unwrap_or_else(|e| e.into_inner()).contains(&screen)
}

#[derive(Clone, PartialEq, Eq, Debug)]
struct Entry {
    path: String,
    stamp: (u32, u32, u32, u32, u32),
}
fn inspect(path: &str) -> Option<Entry> {
    crate::dropfiles::local_drive(path)?;
    let file = std::fs::OpenOptions::new()
        .access_mode(0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0)
        .open(path)
        .ok()?;
    let mut data = BY_HANDLE_FILE_INFORMATION::default();
    unsafe { GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &mut data) }.ok()?;
    let ct = data.ftCreationTime;
    Some(Entry {
        path: path.into(),
        stamp: (
            data.dwVolumeSerialNumber,
            data.nFileIndexHigh,
            data.nFileIndexLow,
            ct.dwHighDateTime,
            ct.dwLowDateTime,
        ),
    })
}

#[derive(Default)]
struct Shelf {
    surface: Option<gfx::Surface>,
    files: Vec<Entry>,
    first: usize,
    request: Request,
    x: i32,
    y: i32,
    visible: bool,
    shown_for_drag: bool,
    hover: Option<Button>,
    pressed: Option<(Button, i32, i32)>,
    drag: Option<Button>,
    warn: bool,
    over: bool,
}
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
enum Button {
    Title,
    Close,
    Remove(usize),
    Item(usize),
    All,
    Clear,
    Prev,
    Next,
}

impl Shelf {
    fn insert(&mut self, paths: &[String]) -> bool {
        if paths.is_empty() || paths.len() > LIMIT {
            return false;
        }
        let Some(batch) = paths.iter().map(|s| inspect(s)).collect::<Option<Vec<_>>>() else {
            return false;
        };
        self.merge(batch)
    }
    fn merge(&mut self, batch: Vec<Entry>) -> bool {
        // Commit the whole batch, or leave the previous collection intact.
        let mut merged = self.files.clone();
        for file in batch {
            if let Some(old) = merged.iter_mut().find(|old| old.path == file.path) {
                *old = file;
            } else if merged.len() >= LIMIT {
                return false;
            } else {
                merged.push(file);
            }
        }
        self.files = merged;
        self.first = self.files.len().saturating_sub(1) / PAGE * PAGE;
        self.shown_for_drag = false;
        true
    }
    fn paths(&self, b: Button) -> Option<Vec<String>> {
        let files = match b {
            Button::Item(i) => self.files.get(i..i.checked_add(1)?)?,
            Button::All if !self.files.is_empty() => &self.files[..],
            _ => return None,
        };
        files
            .iter()
            .map(|e| (inspect(&e.path).as_ref() == Some(e)).then(|| e.path.clone()))
            .collect()
    }
    fn rows(&self) -> usize {
        self.files.len().saturating_sub(self.first).clamp(1, PAGE)
    }
    fn height(&self) -> i32 {
        HEADER + self.rows() as i32 * ROW + 48
    }
    fn hit(&self, x: i32, y: i32) -> Option<Button> {
        if !(0..WIDTH).contains(&x) || !(0..self.height()).contains(&y) {
            return None;
        }
        if y < HEADER {
            return Some(if x >= WIDTH - 38 {
                Button::Close
            } else {
                Button::Title
            });
        }
        let row = ((y - HEADER) / ROW) as usize;
        if row < self.rows() {
            let i = self.first + row;
            return (i < self.files.len()).then_some(if x >= WIDTH - 38 {
                Button::Remove(i)
            } else {
                Button::Item(i)
            });
        }
        if self.files.is_empty() {
            return None;
        }
        match x {
            0..=113 => Some(Button::All),
            114..=143 if self.first > 0 => Some(Button::Prev),
            179..=209 if self.first + PAGE < self.files.len() => Some(Button::Next),
            216.. => Some(Button::Clear),
            _ => None,
        }
    }
    fn px(&self, n: i32) -> i32 {
        (n as f64 * self.request.scale).round() as i32
    }
    fn logical(&self, lp: LPARAM) -> (i32, i32) {
        let d = self.request.scale.max(0.5);
        (
            (lp.0 as i16 as f64 / d).floor() as i32,
            ((lp.0 >> 16) as i16 as f64 / d).floor() as i32,
        )
    }
    fn place(&mut self, r: Request, cursor: POINT) {
        self.request = r;
        let left = cursor.x > r.screen.left + (r.screen.right - r.screen.left) / 2;
        self.x = if left {
            r.screen.left + self.px(42)
        } else {
            r.screen.right - self.px(WIDTH + 42)
        };
        self.y = r.screen.top + self.px(78);
    }
    fn hide(&mut self, h: HWND) {
        self.surface = None;
        self.visible = false;
        self.pressed = None;
        self.drag = None;
        self.hover = None;
        self.over = false;
        self.shown_for_drag = false;
        unsafe {
            if GetCapture() == h {
                let _ = ReleaseCapture();
            }
            let _ = KillTimer(h, 1);
            let _ = ShowWindow(h, SW_HIDE);
            // The layered HWND can otherwise keep the full last frame when closed.
            if let Some(mut blank) = gfx::Surface::new(1, 1) {
                blank.bytes().fill(0);
                blank.present_alpha(h, self.x, self.y, 0);
            }
        }
    }
    fn available(&self) -> bool {
        self.visible && !covered(self.request.screen)
    }
    fn move_by(&mut self, dx: i32, dy: i32) {
        let r = self.request.screen;
        let max_x = (r.right - self.px(WIDTH)).max(r.left);
        let max_y = (r.bottom - self.px(self.height())).max(r.top);
        self.x = (self.x + self.px(dx)).clamp(r.left, max_x);
        self.y = (self.y + self.px(dy)).clamp(r.top, max_y);
    }
    fn draw(&mut self, h: HWND) {
        if !self.available() {
            return;
        }
        let sc = self.request.screen;
        let (w, ht) = (self.px(WIDTH), self.px(self.height()));
        if w <= 0 || ht <= 0 || w > sc.right - sc.left || ht > sc.bottom - sc.top {
            self.hide(h);
            return;
        }
        self.x = self.x.clamp(sc.left, sc.right - w);
        self.y = self.y.clamp(sc.top, sc.bottom - ht);
        let Some(mut surf) = self
            .surface
            .take()
            .filter(|s| s.w == w as u32 && s.h == ht as u32)
            .or_else(|| gfx::Surface::new(w as u32, ht as u32))
        else {
            self.hide(h);
            return;
        };
        self.paint(&mut surf);
        surf.present(h, self.x, self.y);
        self.surface = Some(surf);
        unsafe {
            let _ = SetWindowPos(
                h,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
            );
        }
    }
    fn paint(&self, surf: &mut gfx::Surface) {
        let mut pm = surf.pixmap();
        pm.fill(tiny_skia::Color::TRANSPARENT);
        let z = |x| self.px(x);
        let box_at = |pm: &mut tiny_skia::PixmapMut, x, y, w, h, r, c| {
            panel(
                pm,
                RECT {
                    left: z(x),
                    top: z(y),
                    right: z(x + w),
                    bottom: z(y + h),
                },
                z(r) as f32,
                c,
            )
        };
        let text = |pm: &mut tiny_skia::PixmapMut, s: &str, x, y, sz, w| label(pm, s, z(x), z(y), z(sz), z(w));
        let at = self.height();
        box_at(
            &mut pm,
            0,
            0,
            WIDTH,
            at,
            17,
            if self.over {
                [152, 194, 79, 255]
            } else {
                [132, 126, 124, 202]
            },
        );
        box_at(&mut pm, 1, 1, WIDTH - 2, at - 2, 16, [52, 43, 37, 249]);
        let heading = if self.warn && !self.files.is_empty() {
            t("Check files")
        } else {
            t("File shelf")
        };
        let title = format!("{}   {}/{}", heading, self.files.len(), LIMIT);
        for x in [18, 22, 26] {
            for y in [17, 22] {
                box_at(&mut pm, x, y, 2, 2, 1, [230, 234, 244, 175]);
            }
        }
        text(&mut pm, &title, WIDTH / 2, 21, 15, 208);
        text(&mut pm, "×", WIDTH - 19, 20, 19, 28);
        if self.files.is_empty() {
            box_at(
                &mut pm,
                10,
                HEADER,
                WIDTH - 20,
                ROW,
                9,
                if self.over {
                    [130, 117, 45, 255]
                } else {
                    [255, 255, 255, 22]
                },
            );
            text(
                &mut pm,
                t("Drop local files here"),
                WIDTH / 2,
                HEADER + 16,
                13,
                248,
            );
            text(
                &mut pm,
                if self.warn {
                    t("Unavailable or full")
                } else {
                    t("References only · cleared on exit")
                },
                WIDTH / 2,
                at - 24,
                12,
                276,
            );
            return;
        }
        for (row, e) in self.files.iter().skip(self.first).take(PAGE).enumerate() {
            let i = row + self.first;
            let hot = matches!(self.hover,Some(Button::Item(k)|Button::Remove(k)) if k==i);
            let y = HEADER + row as i32 * ROW;
            box_at(
                &mut pm,
                9,
                y + 1,
                WIDTH - 18,
                ROW - 2,
                8,
                if hot {
                    [221, 128, 44, 172]
                } else {
                    [255, 255, 255, 19]
                },
            );
            let s = Path::new(&e.path)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("…");
            text(&mut pm, "⠿", 24, y + 16, 14, 24);
            text(&mut pm, s, 146, y + 16, 13, 216);
            text(&mut pm, "×", WIDTH - 20, y + 16, 15, 26);
        }
        let y = at - 24;
        box_at(&mut pm, 10, y - 14, 100, 28, 10, [183, 112, 37, 255]);
        text(&mut pm, t("Drag all"), 60, y, 13, 96);
        if self.first > 0 {
            text(&mut pm, "‹", 130, y, 18, 24);
        }
        if self.first + PAGE < self.files.len() {
            text(&mut pm, "›", 194, y, 18, 24);
        }
        text(
            &mut pm,
            &format!("{}/{}", self.first / PAGE + 1, self.files.len().div_ceil(PAGE)),
            162,
            y,
            11,
            40,
        );
        text(&mut pm, t("Clear"), 252, y, 13, 70);
    }
}

#[implement(IDropSource)]
struct Export;
impl IDropSource_Impl for Export_Impl {
    fn QueryContinueDrag(&self, esc: BOOL, keys: MODIFIERKEYS_FLAGS) -> HRESULT {
        if esc.as_bool() || (EXPORTING.get() && !available()) {
            DRAGDROP_S_CANCEL
        } else if keys.0 & 1 == 0 {
            DRAGDROP_S_DROP
        } else {
            HRESULT(0)
        }
    }
    fn GiveFeedback(&self, _: DROPEFFECT) -> HRESULT {
        DRAGDROP_S_USEDEFAULTCURSORS
    }
}
// CF_HDROP is a multi-string of absolute UTF-16 paths. Some namespace
// handlers cannot bind a Shell array spanning different parent directories.
fn data_for(paths: &[String]) -> Option<IDataObject> {
    use windows::Win32::{
        System::{
            Com::{STGMEDIUM, STGMEDIUM_0, TYMED_HGLOBAL},
            Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GHND},
        },
        UI::Shell::{SHCreateDataObject, DROPFILES},
    };
    if paths.is_empty() || paths.len() > LIMIT || paths.iter().any(|s| s.is_empty() || s.contains('\0')) {
        return None;
    }
    let mut list = Vec::<u16>::new();
    for (i, p) in paths.iter().enumerate() {
        let n = list.len();
        list.extend(p.encode_utf16());
        if list.len() - n > 32_767 || list.len() > crate::dropfiles::MAX_UNITS + i {
            return None;
        }
        list.push(0);
    }
    list.push(0);
    let offset = std::mem::size_of::<DROPFILES>();
    unsafe {
        let obj: IDataObject = SHCreateDataObject(None, None, None).ok()?;
        let mem = GlobalAlloc(GHND, offset + list.len() * 2).ok()?;
        let mut med = STGMEDIUM {
            tymed: TYMED_HGLOBAL.0 as u32,
            u: STGMEDIUM_0 { hGlobal: mem },
            ..Default::default()
        };
        let p = GlobalLock(mem) as *mut u8;
        if p.is_null() {
            ReleaseStgMedium(&mut med);
            return None;
        }
        p.cast::<DROPFILES>().write_unaligned(DROPFILES {
            pFiles: offset as u32,
            fWide: true.into(),
            ..Default::default()
        });
        std::ptr::copy_nonoverlapping(list.as_ptr().cast::<u8>(), p.add(offset), list.len() * 2);
        let _ = GlobalUnlock(mem);
        if obj.SetData(&hdrop_format(), &med, true).is_err() {
            ReleaseStgMedium(&mut med);
            return None;
        }
        Some(obj)
    }
}
#[cfg(test)]
pub(crate) fn test_object(paths: &[String]) -> IDataObject {
    data_for(paths).unwrap()
}

fn recent_data(path: &Path) -> Option<IDataObject> {
    let entry = inspect(path.to_str()?)?;
    data_for(&[entry.path])
}

/// Called from an OLE-initialized menu thread while a primary-button drag is
/// still active. It is a distinct source, so the shelf may accept it as well.
pub(crate) fn drag_recent_file(path: &Path) -> bool {
    recent_data(path).is_some_and(|object| matches!(export(object), ExportResult::Copied))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ExportResult {
    Copied,
    Cancelled,
    Failed,
}
fn export(obj: IDataObject) -> ExportResult {
    // An asynchronous START_DRAG may arrive after button-up or Escape.
    // Do not turn that stale event into a drop on an unrelated window.
    if unsafe { GetAsyncKeyState(VK_LBUTTON.0 as i32) >= 0 || GetAsyncKeyState(VK_ESCAPE.0 as i32) < 0 } {
        return ExportResult::Cancelled;
    }
    let source: IDropSource = Export.into();
    let mut effect = DROPEFFECT_NONE;
    // Never grant MOVE: neither a successful copy nor cancellation touches the originals.
    let status = unsafe { DoDragDrop(&obj, &source, DROPEFFECT_COPY, &mut effect) };
    if status == DRAGDROP_S_DROP && effect == DROPEFFECT_COPY {
        ExportResult::Copied
    } else if status.is_ok() {
        ExportResult::Cancelled
    } else {
        ExportResult::Failed
    }
}

#[implement(IDropTarget)]
struct Import {
    files: Cell<bool>,
    allowed: Cell<bool>,
}
fn accept(out: *mut DROPEFFECT, yes: bool) -> bool {
    if out.is_null() {
        return false;
    }
    let ok = yes && unsafe { *out }.0 & DROPEFFECT_COPY.0 != 0;
    unsafe {
        *out = if ok { DROPEFFECT_COPY } else { DROPEFFECT_NONE };
    }
    ok
}
fn change(action: impl FnOnce(&mut Shelf)) {
    STATE.with(|v| {
        if let Ok(mut s) = v.try_borrow_mut() {
            action(&mut s);
            IN_USE.store(s.visible || !s.files.is_empty() || s.drag.is_some(), Ordering::Release);
        }
    });
}
fn available() -> bool {
    STATE.with(|v| v.try_borrow().is_ok_and(|s| s.available()))
}
impl IDropTarget_Impl for Import_Impl {
    fn DragEnter(
        &self,
        d: Option<&IDataObject>,
        _: MODIFIERKEYS_FLAGS,
        _: &POINTL,
        e: *mut DROPEFFECT,
    ) -> Result<()> {
        let ok = !EXPORTING.get()
            && available()
            && d.is_some_and(|o| unsafe { o.QueryGetData(&hdrop_format()) }.is_ok());
        self.files.set(ok);
        self.allowed.set(accept(e, ok));
        change(|s| {
            s.over = self.allowed.get();
            s.warn = !s.over && !EXPORTING.get();
        });
        post(DRAW);
        Ok(())
    }
    fn DragOver(&self, _: MODIFIERKEYS_FLAGS, _: &POINTL, e: *mut DROPEFFECT) -> Result<()> {
        let ok = accept(
            e,
            self.files.get() && self.allowed.get() && !EXPORTING.get() && available(),
        );
        change(|s| {
            if s.over != ok {
                s.over = ok;
                post(DRAW);
            }
        });
        Ok(())
    }
    fn DragLeave(&self) -> Result<()> {
        self.files.set(false);
        self.allowed.set(false);
        change(|s| {
            s.over = false;
            s.warn = false;
        });
        post(DRAW);
        Ok(())
    }
    fn Drop(
        &self,
        d: Option<&IDataObject>,
        _: MODIFIERKEYS_FLAGS,
        _: &POINTL,
        e: *mut DROPEFFECT,
    ) -> Result<()> {
        let mut accepted = false;
        let allowed = self.allowed.replace(false);
        if self.files.replace(false)
            && allowed
            && available()
            && !EXPORTING.get()
            && !e.is_null()
            && unsafe { *e }.0 & DROPEFFECT_COPY.0 != 0
        {
            if let Some(obj) = d {
                let files = files_of(obj);
                change(|s| accepted = s.available() && s.insert(&files));
            }
        }
        change(|s| {
            s.over = false;
            s.warn = !accepted && !EXPORTING.get();
        });
        accept(e, accepted);
        post(DRAW);
        Ok(())
    }
}

fn pointer(h: HWND, msg: u32, lp: LPARAM) {
    let mut capture = false;
    let mut release = false;
    change(|s| {
        if !s.available() || EXPORTING.get() {
            return;
        }
        let (x, y) = s.logical(lp);
        let hit = s.hit(x, y);
        match msg {
            WM_LBUTTONDOWN => {
                s.pressed = hit.map(|b| (b, x, y));
                capture = s.pressed.is_some();
            }
            WM_LBUTTONUP => {
                let pressed = s.pressed.take().map(|p| p.0);
                release = pressed.is_some();
                if pressed.is_none() || pressed != hit {
                    return;
                }
                match hit {
                    Some(Button::Remove(i)) if i < s.files.len() => {
                        s.files.remove(i);
                        if s.first >= s.files.len() {
                            s.first = s.first.saturating_sub(PAGE);
                        }
                    }
                    Some(Button::Clear) => {
                        s.files.clear();
                        s.first = 0;
                    }
                    Some(Button::Next) => s.first += PAGE,
                    Some(Button::Prev) => s.first = s.first.saturating_sub(PAGE),
                    Some(Button::Close) => {
                        s.hide(h);
                        return;
                    }
                    _ => return,
                }
                s.warn = false;
                s.hover = None;
                post(DRAW);
            }
            WM_MOUSEMOVE => {
                if let Some((b, px, py)) = s.pressed {
                    if b == Button::Title {
                        s.move_by(x - px, y - py);
                        unsafe {
                            let _ = SetWindowPos(
                                h,
                                HWND::default(),
                                s.x,
                                s.y,
                                0,
                                0,
                                SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOSIZE,
                            );
                        }
                        return;
                    }
                    if matches!(b, Button::Item(_) | Button::All)
                        && ((px - x).abs() >= 4 || (py - y).abs() >= 4)
                    {
                        s.drag = Some(b);
                        s.pressed = None;
                        release = true;
                        post(START_DRAG);
                    }
                }
                if s.hover != hit {
                    s.hover = hit;
                    unsafe {
                        let mut t = TRACKMOUSEEVENT {
                            cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: h,
                            dwHoverTime: 0,
                        };
                        let _ = TrackMouseEvent(&mut t);
                    }
                    post(DRAW);
                }
            }
            _ => {}
        }
    });
    unsafe {
        if capture {
            SetCapture(h);
        }
        if release {
            let _ = ReleaseCapture();
        }
    }
}

unsafe extern "system" fn proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        OPEN => {
            let Some(r) = NEXT.lock().unwrap_or_else(|e| e.into_inner()).take() else {
                return LRESULT(0);
            };
            if covered(r.screen) || EXPORTING.get() {
                return LRESULT(0);
            }
            let mut cursor = POINT::default();
            let _ = GetCursorPos(&mut cursor);
            change(|s| {
                if r.automatic && s.visible && s.request.screen == r.screen {
                    return;
                }
                s.place(r, cursor);
                s.visible = true;
                s.warn = false;
                s.shown_for_drag = r.automatic && s.files.is_empty();
                if s.shown_for_drag {
                    SetTimer(h, 1, 200, None);
                }
                s.draw(h);
            })
        }
        CLEAR => change(|s| {
            s.hide(h);
            *s = Shelf::default();
        }),
        COVERED => change(|s| {
            if s.visible && covered(s.request.screen) {
                s.hide(h);
            }
        }),
        WM_DISPLAYCHANGE => change(|s| s.hide(h)),
        WM_TIMER if wp.0 == 1 => change(|s| {
            if !s.shown_for_drag || !s.files.is_empty() {
                let _ = KillTimer(h, 1);
            } else if !s.over
                && GetAsyncKeyState(VK_LBUTTON.0 as i32) >= 0
                && GetAsyncKeyState(VK_RBUTTON.0 as i32) >= 0
            {
                s.hide(h);
            }
        }),
        WM_LBUTTONDOWN | WM_LBUTTONUP | WM_MOUSEMOVE => pointer(h, msg, lp),
        WM_CAPTURECHANGED => change(|s| s.pressed = None),
        WM_CANCELMODE => change(|s| {
            s.drag = None;
            s.pressed = None;
            if GetCapture() == h {
                let _ = ReleaseCapture();
            }
        }),
        0x02a3 => change(|s| {
            if s.hover.take().is_some() {
                post(DRAW);
            }
        }), // WM_MOUSELEAVE
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_CLOSE => change(|s| s.hide(h)),
        DRAW => change(|s| s.draw(h)),
        START_DRAG => {
            if EXPORTING.replace(true) {
                return LRESULT(0);
            }
            let mut pending = None;
            change(|s| {
                if let Some(b) = s.drag.take().filter(|_| s.available()) {
                    pending = Some(s.paths(b));
                }
            });
            let result = match pending {
                None => ExportResult::Cancelled,
                Some(paths) => paths
                    .and_then(|p| data_for(&p))
                    .map(export)
                    .unwrap_or(ExportResult::Failed),
            };
            EXPORTING.set(false);
            change(|s| {
                s.warn = result == ExportResult::Failed;
                s.hover = None;
                s.pressed = None;
            });
            post(DRAW);
        }
        _ => return DefWindowProcW(h, msg, wp, lp),
    }
    LRESULT(0)
}
unsafe fn run() {
    if OleInitialize(None).is_err() {
        return;
    }
    let Ok(inst) = GetModuleHandleW(None) else {
        OleUninitialize();
        return;
    };
    let name = w!("MacDockFileShelf");
    let wc = WNDCLASSW {
        lpfnWndProc: Some(proc),
        hInstance: inst.into(),
        lpszClassName: name,
        hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
        ..Default::default()
    };
    RegisterClassW(&wc);
    let Ok(h) = CreateWindowExW(
        WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST | WS_EX_LAYERED,
        name,
        w!("MacDock File Shelf"),
        WS_POPUP,
        0,
        0,
        1,
        1,
        HWND::default(),
        HMENU::default(),
        inst,
        None,
    ) else {
        OleUninitialize();
        return;
    };
    let obj: IDropTarget = Import {
        files: Cell::new(false),
        allowed: Cell::new(false),
    }
    .into();
    if RegisterDragDrop(h, &obj).is_ok() {
        HOST.store(h.0 as isize, Ordering::Release);
        post(OPEN);
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, HWND::default(), 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        HOST.store(0, Ordering::Release);
        let _ = RevokeDragDrop(h);
    }
    let _ = DestroyWindow(h);
    OleUninitialize();
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn local_drive_paths_only_and_no_move() {
        use crate::dropfiles::drive_path as local;
        for bad in [
            r"\\server\a\b",
            r"\\?\C:\file",
            r"C:\..\x",
            r"C:\f:ads",
            "",
            r"C:\",
            r"X:a",
            "é:\\abc",
            "ab🙂",
        ] {
            assert!(!local(bad));
        }
        assert!(local(r"F:\课程\作业.pdf"));
        let mut e = DROPEFFECT_MOVE;
        assert!(!accept(&mut e, true));
        assert_eq!(e, DROPEFFECT_NONE);
        e = DROPEFFECT(3);
        assert!(accept(&mut e, true));
        assert_eq!(e, DROPEFFECT_COPY);
    }
    fn item(n: usize) -> Entry {
        Entry {
            path: format!(r"F:\{n}.txt"),
            stamp: (0, 0, 0, 0, n as u32),
        }
    }
    #[test]
    fn bounded_atomic_collection_and_target_separation() {
        let mut s = Shelf::default();
        assert!(s.merge((0..63).map(item).collect()));
        assert!(!s.merge(vec![item(63), item(64)]));
        assert_eq!(s.files.len(), 63);
        assert!(s.merge(vec![item(15), item(63)]));
        assert_eq!(s.files.len(), 64);
        assert_eq!(s.hit(44, HEADER + 4), Some(Button::Item(60)));
        assert_eq!(s.hit(WIDTH - 6, HEADER + 4), Some(Button::Remove(60)));
        assert_eq!(s.hit(20, s.height() - 20), Some(Button::All));
    }
    #[test]
    fn title_is_movable_and_clamped_on_negative_monitor_origins() {
        let mut s = Shelf::default();
        s.place(
            Request {
                screen: RECT {
                    left: -2200,
                    top: -300,
                    right: -280,
                    bottom: 780,
                },
                scale: 1.5,
                automatic: false,
            },
            POINT { x: -2200, y: 0 },
        );
        assert_eq!(s.hit(50, 20), Some(Button::Title));
        assert_eq!(s.hit(WIDTH - 8, 20), Some(Button::Close));
        s.move_by(-5000, -5000);
        assert_eq!((s.x, s.y), (-2200, -300));
        s.move_by(5000, 5000);
        assert_eq!((s.x + s.px(WIDTH), s.y + s.px(s.height())), (-280, 780));
    }

    #[test]
    #[ignore = "creates a disposable shelf on a private non-input desktop"]
    fn shelf_panel_reuses_its_surface_and_releases_it_on_hide() {
        let _desktop = crate::desktop_tests::Desktop::isolated();
        unsafe {
            OleInitialize(None).unwrap();
        }
        crate::gfx::load_fonts();
        let h = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED,
                w!("STATIC"),
                w!("File shelf test"),
                WS_POPUP,
                0,
                0,
                1,
                1,
                None,
                None,
                GetModuleHandleW(None).unwrap(),
                None,
            )
            .unwrap()
        };
        let screen = RECT {
            left: 0,
            top: 0,
            right: 2560,
            bottom: 1440,
        };
        for scale in [1., 1.25, 1.5, 2.] {
            let mut s = Shelf::default();
            s.place(
                Request {
                    screen,
                    scale,
                    automatic: false,
                },
                POINT { x: 1324, y: 100 },
            );
            s.visible = true;
            s.draw(h);
            assert!(unsafe { IsWindowVisible(h).as_bool() });
            s.merge((0..9).map(item).collect());
            s.first = 0;
            s.draw(h);
            let first = s.surface.as_mut().unwrap().bytes().as_ptr();
            for i in 0..8 {
                s.hover = Some(Button::Item(i % PAGE));
                s.draw(h);
                assert_eq!(s.surface.as_mut().unwrap().bytes().as_ptr(), first);
            }
            s.drag = Some(Button::All);
            s.hide(h);
            assert!(!s.visible && s.surface.is_none() && s.drag.is_none());
            assert_eq!(s.files.len(), 9);
            assert!(!unsafe { IsWindowVisible(h).as_bool() });
        }
        unsafe {
            DestroyWindow(h).unwrap();
            OleUninitialize();
        }
    }

    #[test]
    fn shelf_roundtrips_real_shell_data_across_directories_without_deleting_sources() {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap();
        let dir = std::env::temp_dir().join(format!("macdock-ole-{}-{}", std::process::id(), now.as_nanos()));
        std::fs::create_dir(&dir).unwrap();
        std::fs::create_dir(dir.join("另一个文件夹")).unwrap();
        let a = dir.join("sample 1.txt");
        let b = dir.join("另一个文件夹/示例.txt");
        std::fs::write(&a, b"first").unwrap();
        std::fs::write(&b, b"second").unwrap();
        let mut s = Shelf::default();
        let names = vec![a.to_str().unwrap().to_string(), b.to_str().unwrap().to_string()];
        assert!(s.insert(&names));
        assert!(s.insert(&names[..1]));
        assert_eq!(s.files.len(), 2);
        unsafe {
            OleInitialize(None).unwrap();
        }
        {
            let recent = recent_data(&b).expect("recent Chinese document exports a native OLE object");
            assert_eq!(files_of(&recent), names[1..]);
            assert!(recent_data(&dir.join("不存在的文件.txt")).is_none());
            let paths = s.paths(Button::All).unwrap();
            let data = data_for(&paths).unwrap();
            assert_eq!(files_of(&data), names);
            let target: IDropTarget = Import {
                files: Cell::new(false),
                allowed: Cell::new(false),
            }
            .into();
            let mut e = DROPEFFECT_COPY;
            STATE.with(|v| v.borrow_mut().visible = true);
            unsafe {
                let pos = POINTL { x: -1654, y: 142 };
                let left = MODIFIERKEYS_FLAGS(1);
                let release = MODIFIERKEYS_FLAGS(0);
                target.DragEnter(&recent, left, pos, &mut e).unwrap();
                assert_eq!(e, DROPEFFECT_COPY);
                target.DragOver(left, pos, &mut e).unwrap();
                assert_eq!(e, DROPEFFECT_COPY);
                target.DragLeave().unwrap();
                target.Drop(&recent, release, pos, &mut e).unwrap();
                assert_eq!(e, DROPEFFECT_NONE);
                assert!(STATE.with(|v| v.borrow().files.is_empty()));
                e = DROPEFFECT_MOVE;
                target.DragEnter(&recent, left, pos, &mut e).unwrap();
                assert_eq!(e, DROPEFFECT_NONE);
                e = DROPEFFECT_COPY;
                target.DragOver(left, pos, &mut e).unwrap();
                assert_eq!(e, DROPEFFECT_NONE);
                e = DROPEFFECT_COPY;
                target.Drop(&recent, release, pos, &mut e).unwrap();
                assert_eq!(e, DROPEFFECT_NONE);
                assert!(STATE.with(|v| v.borrow().files.is_empty()));
                e = DROPEFFECT_COPY;
                target.DragEnter(&recent, left, pos, &mut e).unwrap();
                target.DragOver(left, pos, &mut e).unwrap();
                target.Drop(&recent, release, pos, &mut e).unwrap();
                assert_eq!(e, DROPEFFECT_COPY);
                assert_eq!(STATE.with(|v| v.borrow().files[0].path.clone()), names[1]);
                EXPORTING.set(true);
                target.DragEnter(&data, left, pos, &mut e).unwrap();
                assert_eq!(e, DROPEFFECT_NONE);
                target.DragLeave().unwrap();
                EXPORTING.set(false);
                e = DROPEFFECT_COPY;
                target.DragEnter(&data, left, pos, &mut e).unwrap();
                STATE.with(|v| v.borrow_mut().visible = false);
                target.DragOver(left, pos, &mut e).unwrap();
                assert_eq!(e, DROPEFFECT_NONE);
                e = DROPEFFECT_COPY;
                target.Drop(&data, release, pos, &mut e).unwrap();
                assert_eq!(e, DROPEFFECT_NONE);
                assert_eq!(STATE.with(|v| v.borrow().files.len()), 1);
                STATE.with(|v| v.borrow_mut().visible = true);
                e = DROPEFFECT_COPY;
                target.DragEnter(&data, left, pos, &mut e).unwrap();
                target.DragOver(left, pos, &mut e).unwrap();
                assert_eq!(e, DROPEFFECT_COPY);
                target
                    .Drop(&data, MODIFIERKEYS_FLAGS(0), POINTL::default(), &mut e)
                    .unwrap();
            }
            assert_eq!(e, DROPEFFECT_COPY);
            STATE.with(|v| {
                assert_eq!(v.borrow().files.len(), 2);
                *v.borrow_mut() = Shelf::default();
            });
        }
        unsafe {
            OleUninitialize();
        }
        let moved = dir.join("renamed.txt");
        std::fs::rename(&b, &moved).unwrap();
        assert!(s.paths(Button::All).is_none());
        std::fs::write(&b, b"replacement").unwrap();
        assert!(s.paths(Button::All).is_none());
        s.files.clear();
        assert_eq!(std::fs::read(&a).unwrap(), b"first");
        assert_eq!(std::fs::read(&moved).unwrap(), b"second");
        assert_eq!(std::fs::read(&b).unwrap(), b"replacement");
        for p in [a, b, moved] {
            std::fs::remove_file(p).unwrap();
        }
        std::fs::remove_dir(dir.join("另一个文件夹")).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }
}

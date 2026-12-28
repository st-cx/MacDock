//! Genie minimize/restore for explicit Dock actions. Native minimization never
//! starts the 128-row strip mesh. Its fallback is rasterized on the
//! CPU (bilinear, all cores) into a click-through layered overlay. Only the mesh's bounding box is drawn and
//! pushed each frame (UpdateLayeredWindow with a source point), so the cost follows what is on screen.

use std::collections::HashMap;
use std::sync::atomic::{AtomicI32, AtomicIsize, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tiny_skia::{IntSize, Pixmap};
use windows::core::w;
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmGetCompositionTimingInfo, DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS, DWM_TIMING_INFO};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::*;

mod contact;
#[cfg(target_arch = "x86_64")]
mod scanline;
mod group;
mod timeline;
mod archive;
mod source;
mod click;
mod press;
mod switch;
#[cfg(test)]
mod burst_tests;
#[cfg(test)]
mod varied_tests;
#[cfg(test)]
mod comparison;
use timeline::Playhead;
pub(crate) use contact::Contact;
use crate::genie_gpu::{Gpu, Look};
use crate::gfx::Surface;
use crate::{push, shell, Ev};

// Rows of the strip mesh. The GPU draws each strip as two affine triangles, so few rows show as kinks in the
// curved sides and a diagonal shear in the content; 128 keeps both under a pixel and still costs nothing.
pub(crate) const ROWS: usize = 128;
const MAX_SNAPS: usize = 12; // windows still on screen
const MAX_MINIMIZED: usize = 10; // in memory (and SNAP_BYTES_MINIMIZED); older ones are read back from disk
const TIMER_CAPTURE: usize = 1;
const TIMER_PENDING: usize = 2;
const TIMER_COOL: usize = 4;
const TIMER_PRESS: usize = 5;
const TIMER_WARM: usize = 6;
const WM_CAPTURED: u32 = WM_APP + 5;
pub(crate) const WM_HOOK_DOWN: u32 = WM_APP + 6;
const WM_DESKTOP_MENU:u32=WM_APP+8;
pub(crate) const WM_STAGE_UP:u32=WM_APP+11;
pub(crate) fn maintenance(event:&GenieEv)->bool {
    matches!(event,GenieEv::Timer(TIMER_COOL | TIMER_CAPTURE))
}

// Only queried by the existing six-second maintenance timer. Under
// pressure, cool durable frames sooner, without reducing live quality or
// forcing Windows to page running code out of the working set.
fn tight_memory(load:u32, available:u64, commit:u64)->bool{
    load>=90 || available<(2u64<<30) || commit<(2u64<<30)
}
fn under_memory_pressure()->bool{
    use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut s=MEMORYSTATUSEX{dwLength:std::mem::size_of::<MEMORYSTATUSEX>() as u32,..Default::default()};
    unsafe{GlobalMemoryStatusEx(&mut s)}.is_ok() && tight_memory(s.dwMemoryLoad,s.ullAvailPhys,s.ullAvailPageFile)
}

#[test]
fn pressure_only_affects_cold_maintenance(){
    let gb=1u64<<30;
    assert!(!tight_memory(78,4*gb,9*gb));
    assert!(tight_memory(91,4*gb,9*gb));
    assert!(tight_memory(79,gb,9*gb));
    assert!(tight_memory(54,8*gb,gb));
    for id in [TIMER_COOL,TIMER_CAPTURE] {
        assert!(maintenance(&GenieEv::Timer(id)));
    }
    for id in [TIMER_PRESS,TIMER_WARM,TIMER_PENDING] {
        assert!(!maintenance(&GenieEv::Timer(id)));
    }
    assert!(!maintenance(&GenieEv::Captured(1)) && !maintenance(&GenieEv::Display));
}

pub enum GenieEv {
    Timer(usize),
    Captured(usize),
    Display,
}

// ------------------------------------------------------------------ window actions

// Hide uses minimize, but only windows visible before Hide should reappear.
static HIDDEN: Mutex<Vec<(isize, u32)>> = Mutex::new(Vec::new());

pub fn remember_hidden(wins: &[HWND]) {
    if let Ok(mut saved) = HIDDEN.lock() {
        saved.retain(|&(h, pid)| unsafe { IsIconic(hwnd_of(h)).as_bool() } && shell::window_pid(hwnd_of(h)) == pid);
        for &h in wins {
            if !unsafe { IsIconic(h) }.as_bool() {
                let key = (h.0 as isize, shell::window_pid(h));
                if key.1 != 0 && !saved.contains(&key) { saved.push(key); }
            }
        }
    }
}

pub fn take_hidden(wins: &[HWND]) -> Vec<HWND> {
    let Ok(mut saved) = HIDDEN.lock() else { return Vec::new() };
    let mut result = Vec::new();
    for &h in wins {
        if let Some(i) = saved.iter().position(|&(key, _)| key == h.0 as isize) {
            let (_, pid) = saved.swap_remove(i);
            if unsafe { IsIconic(h) }.as_bool() && pid == shell::window_pid(h) {
                result.push(h);
            }
        }
    }
    result
}

#[test]
fn hide_keeps_previously_minimized_windows_out_of_restore() {
    unsafe {
        let make = |style| CreateWindowExW(WINDOW_EX_STYLE::default(), w!("STATIC"), None, style,
            0, 0, 100, 100, None, None, None, None).unwrap();
        let a = make(WS_OVERLAPPEDWINDOW);
        let b = make(WS_OVERLAPPEDWINDOW | WS_MINIMIZE);
        let wins = [a, b];
        remember_hidden(&wins);
        SetWindowLongW(a, GWL_STYLE, (WS_OVERLAPPEDWINDOW | WS_MINIMIZE).0 as i32);
        let result = take_hidden(&wins);
        let again = take_hidden(&wins);
        DestroyWindow(a).unwrap();
        DestroyWindow(b).unwrap();
        assert_eq!(result, [a]);
        assert!(again.is_empty());
    }
}

pub fn minimize_all(wins: &[HWND]) {
    for &w in wins {
        shell::minimize(w);
    }
}

/// `minimized` is front first. They come back from the back, each put on top of the one before, so they
/// stack the way the genie drew them (Windows may refuse to activate a restored window, leaving it behind).
pub fn restore_all(front: HWND, minimized: &[HWND]) {
    let generation = switch::claim();
    restore_windows(front, minimized, || switch::current(generation));
}

fn restore_windows(front: HWND, minimized: &[HWND], current: impl Fn() -> bool) {
    use windows::Win32::UI::WindowsAndMessaging::{SetWindowPos, HWND_TOP, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE};
    for (i, &w) in minimized.iter().enumerate().rev() {
        if !current() {return;}
        if minimized[..i].contains(&w) { continue; }
        shell::restore(w);
        if !current() {return;}
        unsafe {
            let _ = SetWindowPos(w, HWND_TOP, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS);
        }
    }
    if !current() {return;}
    // The first restore may still be queued when we reach the foreground window.
    if minimized.contains(&front) {
        shell::focus_window(front);
    } else {
        shell::activate(front);
    }
}

/// What happens when the overlay is up (`Then` on start) or the motion is over (on done).
#[derive(Clone)]
pub enum Then {
    Nothing,
    Minimize(Vec<HWND>),
    Restore(HWND, Vec<HWND>),
}

impl Then {
    fn run(self, generation: u32) {
        if !switch::current(generation) {return;}
        match self {
            Then::Nothing => {}
            Then::Minimize(w) => minimize_all(&w),
            Then::Restore(f, m) => dispatch_restore(f, m, generation),
        }
    }
}

// Restore requests can outlive a click when a foreign window takes time to
// react. Save process identities before dispatch and drop a superseded focus
// request even if the queued worker has not started yet.
static RESTORE_GENERATION: AtomicU32 = AtomicU32::new(0);

pub(crate) fn supersede_restore() {
    switch::claim();
}

pub fn restore_async(front: HWND, minimized: Vec<HWND>) {
    dispatch_restore(front, minimized, switch::claim());
}

fn dispatch_restore(front: HWND, minimized: Vec<HWND>, generation: u32) {
    if !switch::current(generation) {return;}
    let owner = (front.0 as isize, shell::window_pid(front));
    if owner.1 == 0 {return;}
    let targets: Vec<_> = minimized.iter().map(|&w| (w.0 as isize,shell::window_pid(w))).collect();
    let spawned = std::thread::Builder::new().name("genie-restore".into()).spawn(move || {
        let current = || switch::current(generation);
        let valid = |(k,p)| p != 0 && shell::window_pid(hwnd_of(k)) == p;
        if !current() || !valid(owner) { return; }
        if targets.as_slice() == [owner] {
            switch::restore_single(hwnd_of(owner.0),owner.1,generation);
            return;
        }
        let live: Vec<_> = targets.into_iter().filter(|&t| valid(t)).map(|(k,_)| hwnd_of(k)).collect();
        if current() && !switch::can_focus(generation) {
            switch::background(live);
        } else {
            restore_windows(hwnd_of(owner.0), &live, || switch::can_focus(generation) && valid(owner));
        }
    });
    if spawned.is_err() && switch::current(generation) && shell::window_pid(front)==owner.1 {
        restore_windows(front, &minimized, || switch::current(generation) && shell::window_pid(front)==owner.1);
    }
}

/// After a restore: the snapshot stays up until the real window is out of the dock and has had a moment to
/// paint, then dissolves into it instead of vanishing, which hides whatever changed since the snapshot.
const RESTORE_WAIT_MAX: f64 = 0.6; // give up waiting for the window after this long
const RESTORE_PAINT: f64 = 0.05; // frames for the window to paint once it is shown
const RESTORE_FADE: f64 = 0.12;

// ------------------------------------------------------------------ Windows' own minimize animation

static SAVED_MOTION:AtomicI32=AtomicI32::new(-1);
pub fn recover_motion(){
    let previous=SAVED_MOTION.swap(-1,Ordering::AcqRel);
    if previous>=0{set_min_animate(previous==1);}
}

/// Puts Windows' minimize animation back to the user's saved setting (WindowMetrics\MinAnimate).
pub fn restore_system_animation() {
    set_min_animate(read_min_animate().unwrap_or(true));
}

fn read_min_animate() -> Option<bool> {
    use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_SZ};
    let mut buf = [0u16; 8];
    let mut len = (buf.len() * 2) as u32;
    let r = unsafe {
        RegGetValueW(HKEY_CURRENT_USER, w!("Control Panel\\Desktop\\WindowMetrics"), w!("MinAnimate"), RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr() as *mut _), Some(&mut len))
    };
    if r.is_err() {
        return None;
    }
    Some(buf[0] != '0' as u16)
}

/// Not written to the profile (no SPIF_UPDATEINIFILE), so a reboot undoes it.
pub fn set_min_animate(on: bool) {
    let mut ai = ANIMATIONINFO { cbSize: std::mem::size_of::<ANIMATIONINFO>() as u32, iMinAnimate: on as i32 };
    unsafe {
        let _ = SystemParametersInfoW(SPI_SETANIMATION, ai.cbSize, Some(&mut ai as *mut _ as *mut _), SPIF_SENDCHANGE);
    }
}

// ------------------------------------------------------------------ geometry

#[derive(Clone, Copy, Debug)]
pub struct R {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl R {
    fn blocked(self)->bool{
        crate::game::protected(RECT{left:self.x.floor() as i32,top:self.y.floor() as i32,
            right:self.right().ceil() as i32,bottom:self.bottom().ceil() as i32})
    }

    fn crosses(self,to:R)->bool{
        crate::game::protected(RECT{left:self.x.min(to.x).floor() as i32,top:self.y.min(to.y).floor() as i32,
            right:self.right().max(to.right()).ceil() as i32,bottom:self.bottom().max(to.bottom()).ceil() as i32})
    }

    fn right(&self) -> f64 {
        self.x + self.w
    }
    fn bottom(&self) -> f64 {
        self.y + self.h
    }
    fn grow(&self, m: f64) -> R {
        R { x: self.x - m, y: self.y - m, w: self.w + 2.0 * m, h: self.h + 2.0 * m }
    }
    fn union(&self, o: &R) -> R {
        let (l, t) = (self.x.min(o.x), self.y.min(o.y));
        R { x: l, y: t, w: self.right().max(o.right()) - l, h: self.bottom().max(o.bottom()) - t }
    }
}

fn frame_bounds(icon:R, windows:impl Iterator<Item=(R,f32)>)->R {
    // Leave space for the live target to follow magnification without
    // extending the entire frame by a maximum-DPI shadow on all four sides.
    windows.fold(icon.grow((icon.w*1.35).clamp(40.,240.)),|area,(win,margin)| area.union(&win.grow(margin as f64)))
}

fn surface_size(area: R) -> (u32, u32) {
    ((area.w.ceil() + 2.0) as u32, (area.h.ceil() + 2.0) as u32)
}

/// Windows 11 rounds window corners (build 22000 on); Windows 10 does not.
fn rounded_corners() -> bool {
    crate::platform::features().rounded
}

/// The look of a window at `win` (screen pixels) the way DWM draws it: rounded corners on Windows 11 and a
/// soft shadow, scaled to its monitor's DPI. A maximized window (it fills the work area) has neither.
fn look_of(win: R) -> Look {
    use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
    let rc = RECT { left: win.x as i32, top: win.y as i32, right: win.right() as i32, bottom: win.bottom() as i32 };
    let (mut s, mut maxed) = (1.0f32, false);
    unsafe {
        let mon = MonitorFromRect(&rc, MONITOR_DEFAULTTONEAREST);
        let (mut dx, mut dy) = (0u32, 0u32);
        if GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy).is_ok() && dx > 0 {
            s = dx as f32 / 96.0;
        }
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if GetMonitorInfoW(mon, &mut mi).as_bool() {
            let w = mi.rcWork;
            maxed = rc.left <= w.left + 1 && rc.top <= w.top + 1 && rc.right >= w.right - 1 && rc.bottom >= w.bottom - 1;
        }
    }
    if maxed {
        return Look::flat(win.w, win.h);
    }
    let (sigma, drop) = (SHADOW_SIGMA * s, SHADOW_DROP * s);
    Look {
        w: win.w as f32, h: win.h as f32, margin: (drop + 3.0 * sigma).ceil(),
        radius: if rounded_corners() { CORNER * s } else { 0.0 }, sigma, shadow: SHADOW_ALPHA, drop,
        contact: Contact::default(),
    }
}

/// Windows 11's window corner radius and (roughly) its active-window shadow, at 100% scale.
const CORNER: f32 = 8.0;
const SHADOW_SIGMA: f32 = 10.0;
const SHADOW_DROP: f32 = 4.0;
const SHADOW_ALPHA: f32 = 0.32;
/// The most any look grows a window by (at 300% scale), so the overlay always has room for the shadow.
#[cfg(test)]
const MARGIN_MAX: f64 = 3.0 * (SHADOW_DROP as f64 + 3.0 * SHADOW_SIGMA as f64) + 1.0;

fn smooth(x: f64) -> f64 {
    let x = x.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

fn half_cosine(t: f64) -> f64 {
    if t <= 0.0 { return 0.0; }
    if t >= 1.0 { return 1.0; }
    0.5 - 0.5 * (std::f64::consts::PI * t).cos()
}

// Match the leading edge's arrival to the end of the bend. Geometry and timing
// reference: https://www.raphaelsalaja.com/work/genie
fn phases(win: R, icon: R, p: f64, travel: f64) -> (f64, f64) {
    let gap = icon.y - win.bottom();
    let sides = (win.x - icon.x).abs() + (win.right() - icon.right()).abs();
    let weight = |d: f64| (0.5 * d).ln_1p().max(1.0);
    let bend = weight((sides / 8.0).max(-2.0 * gap));
    let slide = weight(travel);
    let reach = slide * (1.0 - 2.0 * (gap / travel).clamp(0.0, 1.0)).acos() / std::f64::consts::PI;
    // Let the upper edge start moving while the neck forms, even on maximized windows.
    let delay = (bend - reach).max(0.0).min(slide * 0.46);
    let t = p.clamp(0.0, 1.0) * (slide + delay);
    (half_cosine(t / (delay + reach).max(0.001)), half_cosine((t - delay) / slide))
}

/// The display refresh a frame presented now will show at, and the refresh period, both in seconds on the QPC
/// clock. Animation time taken from it advances in exact refresh steps, so the motion stays even however late
/// in the loop the frame is drawn (Instant::now() there jitters by a millisecond or two, which at genie speed
/// is several pixels of stutter). None when DWM gives no timing.
fn next_vblank() -> Option<(f64, f64)> {
    unsafe {
        let mut ti = DWM_TIMING_INFO { cbSize: std::mem::size_of::<DWM_TIMING_INFO>() as u32, ..Default::default() };
        DwmGetCompositionTimingInfo(HWND::default(), &mut ti).ok()?;
        let (mut now, mut freq) = (0i64, 0i64);
        QueryPerformanceCounter(&mut now).ok()?;
        QueryPerformanceFrequency(&mut freq).ok()?;
        let (vb, per) = (ti.qpcVBlank as f64, ti.qpcRefreshPeriod as f64);
        if per <= 0.0 || freq <= 0 || vb <= 0.0 {
            return None;
        }
        // floor, not round: a stale qpcVBlank (DWM not updated it yet) then still lands on the right refresh
        let k = ((now as f64 - vb) / per).floor().max(0.0);
        let f = freq as f64;
        Some(((vb + (k + 1.0) * per) / f, per / f))
    }
}

/// Which way a window pours into its icon.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pour {
    /// A bottom dock, down to the visual centre.
    Down,
    /// A left dock, towards decreasing X.
    Left,
    /// A right dock, towards increasing X.
    Right,
}

/// Turn the icon centre into the mouth of the funnel. Ending at its bounding
/// edge left a visible gap for icons with transparent margins.
fn shaped_pair(win: R, icon: R, pour: Pour) -> (R, R) {
    match pour {
        Pour::Down => (win, R { y: icon.y + icon.h * 0.5, ..icon }),
        Pour::Left => (
            R { x: win.y, y: -(win.x + win.w), w: win.h, h: win.w },
            R { x: icon.y, y: -(icon.x + icon.w * 0.5), w: icon.h, h: 1.0 },
        ),
        Pour::Right => (
            R { x: win.y, y: win.x, w: win.h, h: win.w },
            R { x: icon.y, y: icon.x + icon.w * 0.5, w: icon.h, h: 1.0 },
        ),
    }
}

/// Aspect-preserving alternative with the same destination and reversible playhead.
/// Keep the side dock's row order so the image never flips horizontally.
fn zoom_toward(win:R,icon:R,p:f64,pour:Pour)->[(f64,f64,f64);ROWS+1]{
    let t=smooth(p);
    let scale=1.-t;
    let (x,y)=(win.x*scale+(icon.x+icon.w*0.5)*t,win.y*scale+(icon.y+icon.h*0.5)*t);
    let (w,h)=(win.w*scale,win.h*scale);
    std::array::from_fn(|i|{
        let f=i as f64/ROWS as f64;
        match pour{
            Pour::Down=>(x,x+w,y+h*f),
            Pour::Right=>(y,y+h,x+w*f),
            Pour::Left=>(y,y+h,x+w*(1.-f)),
        }
    })
}

#[test]
fn zoom_is_undistorted_and_lands_at_the_exact_icon_center(){
    let win=R{x:-1200.,y:40.,w:960.,h:540.};
    let icon=R{x:-1000.,y:800.,w:70.,h:70.};
    for side in [Pour::Down,Pour::Left,Pour::Right]{
        let r=zoom_toward(win,icon,0.,side);
        let g=shape_toward(win,icon,0.,side);
        for i in [0,ROWS/2,ROWS]{assert!((r[i].2-g[i].2).abs()<0.0001);}
        for n in 0..=50{
            let t=n as f64/50.;
            let rows=zoom_toward(win,icon,t,side);
            let w=rows[0].1-rows[0].0;
            let h=(rows[ROWS].2-rows[0].2).abs();
            let ratio=if side==Pour::Down{win.w/win.h}else{win.h/win.w};
            assert!((w-h*ratio).abs()<0.00001);
            assert!(rows.iter().all(|&(l,r,_)|l==rows[0].0 && r==rows[0].1));
        }
        let dest=if side==Pour::Down{(-965.,-965.,835.)}else{(835.,835.,-965.)};
        assert!(zoom_toward(win,icon,1.,side).iter().all(|&pt|pt==dest));
    }
}

/// Genie rows in screen pixels. A bottom dock is `(left, right, y)`. A side dock is `(top, bottom, x)`:
/// the funnel runs sideways and finishes at the centre of the icon.
pub fn shape_toward(win: R, icon: R, p: f64, pour: Pour) -> [(f64, f64, f64); ROWS + 1] {
    if pour == Pour::Down {
        return shape(win, shaped_pair(win, icon, pour).1, p);
    }
    let (win_s, icon_s) = shaped_pair(win, icon, pour);
    shape(win_s, icon_s, p)
        .map(|(l, r, y)| {
            let x = if pour == Pour::Left { -y } else { y };
            (l, r, x)
        })
}

/// Genie: first the sides bend into a funnel towards the icon (squeeze), then every row slides down and piles
/// up at the icon centre (slide). p = 0 is the window, p = 1 is fully inside the icon.
/// Returns (left, right, y) per row edge, screen pixels.
fn shape(win: R, icon: R, p: f64) -> [(f64, f64, f64); ROWS + 1] {
    let travel = (icon.y - win.y).max(1.0);
    let (squeeze, slide) = phases(win, icon, p, travel);
    // Preserve the original bottom row on the first frame of an overlapping window.
    let lip = win.y + travel + (win.h - travel).max(0.0) * (1.0 - squeeze);
    // Peak stretch is reached just before mid-travel; the last rows then
    // settle gradually. Keep the row derivative positive in either direction.
    let stretch = 0.325 * 4.0 * slide * (1.-slide) * (1.14 - 0.28*slide);
    // Phase-locked to the playhead, so reversing retraces the same mesh.
    // Accelerate the neck first, then let the shoulder relax as the tail drains.
    let pulse=4.*slide*(1.-slide);
    let recoil=0.089*(std::f64::consts::TAU*slide).sin();
    let waist=(0.415+0.055*(win.w/travel-1.).clamp(0.,1.)+0.025*pulse).min(0.49);
    let taper=waist*(win.w-icon.w).max(0.);
    std::array::from_fn(|i| {
            let v = i as f64 / ROWS as f64;
            // Stretch the leading rows slightly as they drain into the icon. The derivative
            // with respect to v remains positive, so scanlines cannot fold on reversal.
            // The shoulder follows the leading edge, then relaxes into the mouth.
            // Motion within the stream vanishes at both ends of the texture.
            let flow = (stretch + recoil*(2.*v-1.)) * v * (1.0-v);
            let y = (win.y + win.h * (v+flow) + travel * slide).min(lip);
            // Pull the waist in sooner without changing the centre trajectory.
            let f = half_cosine((y - win.y) / travel);
            let bend = (f + (0.18+0.075*pulse)*f*(1.-f)*squeeze) * squeeze;
            // A wider shoulder taper with a narrow, fixed mouth. Bound the inset
            // by the remaining width so short and very wide windows stay ordered.
            // Bound the taper by the unconsumed width, even for ultrawide
            // windows. A slight release follows peak compression.
            let inset = 0.26*icon.w*bend + taper*bend*(1.-bend)*squeeze;
            let l = win.x + (icon.x - win.x) * bend + inset;
            let r = win.right() + (icon.right() - win.right()) * bend - inset;
            // A window can start beyond the destination (mixed-DPI or stacked monitors).
            // Translate the strip as a whole in that case, without folding its scanlines.
            (l, r, y + (icon.y - win.y - travel) * slide)
        })
}

/// Rasterize the strip mesh into `dst` (premultiplied BGRA, `stride` px per row), whose top-left pixel sits at
/// screen (`ox`, `oy`). Scanline by scanline: find the strip, interpolate its edges, sample bilinearly in
/// fixed point (two channels per u32 lane pair). Split into non-overlapping
/// scanline blocks. The GPU path never needs the CPU thread pool.
fn raster(dst: &mut [u8], stride: usize, ox: f64, oy: f64, w: usize, h: usize, rows: &[(f64, f64, f64)], tex: &Pixmap) {
    let (tw,th)=(tex.width() as usize,tex.height() as usize);
    let Some(required)=h.checked_sub(1).and_then(|n|n.checked_mul(stride)).and_then(|n|n.checked_add(w)) else{return};
    if rows.len()<=ROWS || w==0 || w>stride || required>dst.len()/4{return;}
    let td=tex.data().as_chunks::<4>().0;
    let pixels=&mut dst.as_chunks_mut::<4>().0[..required];
    let draw=|(b,chunk):(usize,&mut [[u8;4]])|{
        let mut seg=0;
        for (local,padded) in chunk.chunks_mut(stride).enumerate(){
            let ly=b*BLOCK+local;
            let line=&mut padded[..w];
            line.fill([0;4]);
            let yc = oy + ly as f64 + 0.5;
            let (top, bot) = (rows[0].2, rows[ROWS].2);
            let vc = ((yc - top + 0.5).clamp(0.0, 1.0)) * ((bot - yc + 0.5).clamp(0.0, 1.0));
            if vc <= 0.0 || bot - top < 1e-3 {
                continue; // also: fully collapsed into the icon's edge, nothing left to draw
            }
            let yy = yc.clamp(top, bot - 1e-6);
            while seg + 1 < ROWS && rows[seg + 1].2 <= yy {
                seg += 1;
            }
            while seg > 0 && rows[seg].2 > yy {
                seg -= 1;
            }
            let (a, b2) = (rows[seg], rows[seg + 1]);
            let span = b2.2 - a.2;
            if span <= 1e-6 {
                continue;
            }
            let t = ((yy - a.2) / span).clamp(0.0, 1.0);
            let l = a.0 + (b2.0 - a.0) * t;
            let r = a.1 + (b2.1 - a.1) * t;
            if r - l < 0.01 {
                continue;
            }
            let v = (seg as f64 + t) / ROWS as f64;
            let sy = (v * th as f64 - 0.5).clamp(0.0, (th - 1) as f64);
            let y0t = sy as usize;
            let fy = (sy.fract() * 256.0) as u32;
            let y1t = (y0t + 1).min(th - 1);
            let (row0, row1) = (&td[y0t * tw..y0t * tw + tw], &td[y1t * tw..y1t * tw + tw]);
            let x_from = ((l - ox - 1.0).floor().max(0.0)) as usize;
            let x_to = ((r - ox + 1.0).ceil().max(0.0) as usize).min(w);
            // texture x as a linear function of the output x, 16.16 fixed point
            let ds = tw as f64 / (r - l);
            let s0 = ((ox + x_from as f64 + 0.5 - l) * ds - 0.5) * 65536.0;
            let (s0, ds) = (s0 as i64, (ds * 65536.0) as i64);
            let smax = ((tw - 1) as i64) << 16;
            let vc8 = (vc * 256.0 + 0.5) as u32;
            // interior pixels are fully covered horizontally; only the edge pixels need the slow path
            let in_from = (l - ox + 0.5).ceil().max(0.0) as usize;
            let in_to = ((r - ox - 0.5).floor().max(0.0) as usize).min(w);
            if x_to <= x_from { continue; }
            #[cfg(target_arch = "x86_64")]
            let middle = {
                let mut first = in_from.clamp(x_from, x_to);
                let mut end = in_to.clamp(first, x_to);
                let mut drawn = 0;
                if vc8 == 256 && tw > 1 && end - first >= 8 {
                    // A small restore preview can be magnified. Keep the
                    // clamped margins scalar, not the whole scanline.
                    let mut sx = s0 + (first - x_from) as i64 * ds;
                    if ds > 0 && sx < 0 {
                        let skip = ((-sx - 1) / ds + 1).min((end - first) as i64);
                        first += skip as usize;
                        sx += skip * ds;
                    }
                    if ds > 0 && sx + (end - first).saturating_sub(1) as i64 * ds >= smax {
                        end = first + ((smax - sx).max(0) as u64).div_ceil(ds as u64) as usize;
                    }
                    drawn = scanline::interior(&mut line[first..end], row0, row1, sx, ds, fy);
                }
                first..first + drawn
            };
            #[cfg(not(target_arch = "x86_64"))]
            let middle = x_from..x_from;
            for x in (x_from..middle.start).chain(middle.end..x_to) {
                let cov8 = if x >= in_from && x < in_to {
                    vc8
                } else {
                    let xc = ox + x as f64 + 0.5;
                    let c = (xc - l + 0.5).clamp(0.0, 1.0) * (r - xc + 0.5).clamp(0.0, 1.0) * vc;
                    (c * 256.0 + 0.5) as u32
                };
                if cov8 == 0 {
                    continue;
                }
                let sx = (s0 + (x - x_from) as i64 * ds).clamp(0, smax);
                let x0t = (sx >> 16) as usize;
                let fx = ((sx >> 8) & 0xFF) as u32;
                let x1t = (x0t + 1).min(tw - 1);
                let top = lerp2(u32::from_ne_bytes(row0[x0t]), u32::from_ne_bytes(row0[x1t]), fx);
                let btm = lerp2(u32::from_ne_bytes(row1[x0t]), u32::from_ne_bytes(row1[x1t]), fx);
                let mut c = lerp2(top, btm, fy) & 0x00FF_FFFF;
                if cov8 < 256 {
                    let rb = (((c & 0x00FF_00FF) * cov8) >> 8) & 0x00FF_00FF;
                    let g = (((c & 0x0000_FF00) * cov8) >> 8) & 0x0000_FF00;
                    c = rb | g;
                }
                line[x] = (c | (cov8.min(255) << 24)).to_ne_bytes();
            }
        }
    };
    parallel_rows(pixels,stride,w,h,draw);
}

const BLOCK:usize=24;
fn parallel_rows(pixels:&mut [[u8;4]],stride:usize,w:usize,h:usize,draw:impl Fn((usize,&mut [[u8;4]]))+Sync+Send){
    use rayon::prelude::*;
    static POOL:std::sync::OnceLock<Option<rayon::ThreadPool>>=std::sync::OnceLock::new();
    let chunk=stride.saturating_mul(BLOCK);
    if h>=BLOCK*3 && w.saturating_mul(h)>=100_000 {
        let pool=POOL.get_or_init(||{
            let n=std::thread::available_parallelism().map_or(4,|n|n.get()).min(16);
            if n<2{return None;}
            rayon::ThreadPoolBuilder::new().num_threads(n).stack_size(512*1024)
                .thread_name(|i|format!("dock-raster-{i}")).build().ok()
        });
        if let Some(pool)=pool{
            pool.install(||pixels.par_chunks_mut(chunk).enumerate().for_each(draw));
            return;
        }
    }
    pixels.chunks_mut(chunk).enumerate().for_each(draw);
}

/// Side docks have a horizontal stream. Interpolate a vertical span per
/// destination column and read the source in its original orientation.
/// This also clears transparent pixels left by the previous frame.
#[derive(Default,Clone,Copy)]
struct Column {
    src:usize, frac:u32,
    top:f64,bottom:f64,step:f64,coverage:f64
}

fn raster_side(dst:&mut [u8],stride:usize,ox:f64,oy:f64,w:usize,h:usize,rows:&[(f64,f64,f64)],tex:&Pixmap){
    let Some(required)=h.checked_sub(1).and_then(|n|n.checked_mul(stride)).and_then(|n|n.checked_add(w)) else{return};
    if w==0 || w>stride || rows.len()!=ROWS+1 || required>dst.len()/4{return;}
    let pixels=&mut dst.as_chunks_mut::<4>().0[..required];
    let reverse=rows[0].2>rows[ROWS].2;
    let at=|i:usize|rows[if reverse{ROWS-i}else{i}];
    let (left,right)=(at(0).2,at(ROWS).2);
    if right-left<1e-3{
        for row in pixels.chunks_mut(stride){row[..w].fill([0;4]);}
        return;
    }
    let (tw,th)=(tex.width() as usize,tex.height() as usize);
    let td=tex.data().as_chunks::<4>().0;
    let mut columns=vec![Column::default();w];
    let mut seg=0;
    for (x,c) in columns.iter_mut().enumerate(){
        let xc=ox+x as f64+0.5;
        let coverage=(xc-left+0.5).clamp(0.,1.)*(right-xc+0.5).clamp(0.,1.);
        if coverage<=0.{continue;}
        let xx=xc.clamp(left,right-1e-6);
        while seg+1<ROWS && at(seg+1).2<=xx{seg+=1;}
        let (a,b)=(at(seg),at(seg+1));
        if b.2-a.2<=1e-6{continue;}
        let f=((xx-a.2)/(b.2-a.2)).clamp(0.,1.);
        let top=a.0+f*(b.0-a.0);
        let bottom=a.1+f*(b.1-a.1);
        if bottom-top<0.01{continue;}
        let u=((seg as f64+f)*tw as f64/ROWS as f64-0.5).clamp(0.,(tw-1) as f64);
        *c=Column{src:u as usize,frac:(u.fract()*256.) as u32,top,bottom,step:th as f64/(bottom-top),coverage};
    }
    parallel_rows(pixels,stride,w,h,|(b,chunk)|{
        for (i,row) in chunk.chunks_mut(stride).enumerate(){
            let y=oy+(b*BLOCK+i) as f64+0.5;
            for (pixel,c) in row.iter_mut().zip(&columns){
                let coverage=((y-c.top+0.5).clamp(0.,1.)*(c.bottom-y+0.5).clamp(0.,1.)*c.coverage*256.+0.5) as u32;
                if coverage==0{*pixel=[0;4];continue;}
                let v=((y-c.top)*c.step-0.5).clamp(0.,(th-1) as f64);
                let sample=|y:usize| {
                    let p=y*tw;
                    lerp2(u32::from_ne_bytes(td[p+c.src]),u32::from_ne_bytes(td[p+(c.src+1).min(tw-1)]),c.frac)
                };
                let rgb=lerp2(sample(v as usize),sample((v as usize+1).min(th-1)),(v.fract()*256.) as u32);
                let rb=(((rgb & 0x00FF_00FF)*coverage)>>8)&0x00FF_00FF;
                let g=(((rgb & 0x0000_FF00)*coverage)>>8)&0x0000_FF00;
                *pixel=(rb|g|(coverage.min(255)<<24)).to_ne_bytes();
            }
        }
    });
}

/// Blend two BGRA pixels, f in 0..=256 towards `b`, two channels per masked lane.
#[inline(always)]
fn lerp2(a: u32, b: u32, f: u32) -> u32 {
    let g = 256 - f;
    let rb = ((a & 0x00FF_00FF) * g + (b & 0x00FF_00FF) * f) >> 8 & 0x00FF_00FF;
    let ag = (((a >> 8) & 0x00FF_00FF) * g + ((b >> 8) & 0x00FF_00FF) * f) & 0xFF00_FF00;
    rb | ag
}

// ------------------------------------------------------------------ snapshots

#[derive(Clone)]
struct Snap {
    pid: u32,
    cold: bool,
    // Only the actual minimize endpoint remains valid for a prolonged
    // stay in the Dock. An incidental foreground preview expires.
    minimized: bool,
    img: Arc<Pixmap>,
    rect: R, // screen pixels
    at: Instant,
}

/// Snapshot width limit. The restore ends on the snapshot laid exactly over the real window, so it has to be
/// full resolution: the old 1024 px ones showed as a blurry window that turned sharp when the real one took
/// over (and the other way round as a minimize began). Unscaled is no slower to grab than shrunk (~21 ms for
/// 1920x1040, HALFTONE scaling costs as much as it saves).
const SNAP_W: i32 = 2560;
/// Memory for snapshots of minimized windows (newest first; older ones come back from disk) and for windows
/// still on screen. Keep the newest frame even when a single 4K surface exceeds its budget.
/// Disk publication must finish before reducing the last copy of a minimized window.
const SNAP_BYTES_MINIMIZED: usize = 20 << 20;
const SNAP_BYTES_ON_SCREEN: usize = 6 << 20;
const FALLBACK_PIXELS: f64 = 307_200.; // background preview only, not the explicit click
fn fallback_limit(width: i32, height: i32) -> i32 {
    let (w, h) = (width.max(1) as f64, height.max(1) as f64);
    (w * (FALLBACK_PIXELS / (w * h)).sqrt()).floor().clamp(1., w.min(SNAP_W as f64)) as i32
}

#[test]
fn background_budget_respects_portrait_and_small_monitors() {
    for (w,h) in [(3840,2160),(2560,1408),(1920,1080),(1080,1920),(400,300),(7680,4320)] {
        let dw = fallback_limit(w,h);
        let dh = (h as f64 * dw as f64 / w as f64).round();
        assert!(dw <= w.min(SNAP_W) && dw > 0);
        assert!(dw as f64 * dh <= FALLBACK_PIXELS + dw as f64 / 2.);
        if (w*h) as f64 <= FALLBACK_PIXELS { assert_eq!(w, dw); }
    }
}

fn opaque_copy(source:&[u8])->Vec<u8>{
    source.as_chunks::<4>().0.iter().map(|&[b,g,r,_]|[b,g,r,255]).collect::<Vec<[u8;4]>>().into_flattened()
}

#[test]
fn gdi_copy_keeps_channels_and_does_not_write_back(){
    let frame:Vec<_>=(0..2052).map(|i|(i%251) as u8).collect();
    let mut expected=frame.clone();
    for c in expected.as_chunks_mut::<4>().0{c[3]=255;}
    assert_eq!(opaque_copy(&frame),expected);
    assert_eq!(frame[3],3);
}

/// Copies a window's pixels straight off the screen (the window in front is what's visible there), shrunk to
/// at most `max_w` px wide by GDI (HALFTONE) so no bigger bitmap is ever allocated.
pub(crate) fn grab(r: RECT, max_w: i32) -> Option<Pixmap> {
    if crate::game::protected(r){return None;}
    let (w,h) = (r.right.checked_sub(r.left)?,r.bottom.checked_sub(r.top)?);
    let dw = w.min(max_w);
    if dw <= 0 || h <= 0 { return None; }
    let dh = ((h as f64*dw as f64/w as f64).round() as i32).max(1);
    if dw as i64 * dh as i64 > 12_000_000 { return None; }
    let size = IntSize::from_wh(dw as u32,dh as u32)?;
    let mut sf = Surface::new(size.width(),size.height())?;
    unsafe {
        let screen = GetDC(HWND::default());
        if screen.0.is_null() { return None; }
        let dc = sf.dc();
        let copied = if w == dw {
            BitBlt(dc,0,0,w,h,screen,r.left,r.top,SRCCOPY)
        } else {
            SetStretchBltMode(dc,HALFTONE);
            let _ = SetBrushOrgEx(dc,0,0,None);
            StretchBlt(dc,0,0,dw,dh,screen,r.left,r.top,w,h,SRCCOPY).ok()
        };
        let flushed = GdiFlush();
        ReleaseDC(HWND::default(),screen);
        copied.ok()?;
        if !flushed.as_bool() { return None; }
        // Leave GDI-owned pages read-only. Set opaque alpha as the frame
        // moves into Rust's allocation once, instead of walking the DIB twice.
        Pixmap::from_vec(opaque_copy(sf.bytes()),size)
    }
}

// Only used after the exact PNG is durable. Box average directly into the
// fallback so a 4K image needs no half-size or floating-point scratch frame.
fn cold_frame(src:&Pixmap) -> Option<Pixmap> {
    let (w,h)=(src.width() as usize,src.height() as usize);
    let scale=(384./w as f64).min((110000./(w*h) as f64).sqrt()).min(1.);
    let dw=((w as f64*scale).floor() as usize).max(1);
    let dh=((h as f64*scale).floor() as usize).max(1);
    let mut out=Pixmap::new(dw as u32,dh as u32)?;
    for (y,row) in out.data_mut().chunks_exact_mut(dw*4).enumerate() {
        let (top,bottom)=(y*h/dh,(y+1)*h/dh);
        for (x,px) in row.chunks_exact_mut(4).enumerate() {
            let (l,r)=(x*w/dw,(x+1)*w/dw);
            let n=((bottom-top)*(r-l)) as u32;
            let mut sum=[n/2;4];
            for j in top..bottom {
                for p in src.data()[(j*w+l)*4..(j*w+r)*4].chunks_exact(4) {
                    for c in 0..4 { sum[c]+=p[c] as u32; }
                }
            }
            for c in 0..4 { px[c]=(sum[c]/n) as u8; }
        }
    }
    Some(out)
}

#[test]
fn cold_fallback_bounds_landscape_and_portrait() {
    for (w,h) in [(1921,1081),(703,1601),(770,443)] {
        let mut frame=Pixmap::new(w,h).unwrap();
        frame.fill(tiny_skia::Color::WHITE);
        let small=cold_frame(&frame).unwrap();
        assert!(small.width()<=384 && small.data().len()<=440000);
        assert!(small.data().iter().all(|&v|v==255));
    }
}

pub(crate) fn release_free_heap() -> windows::core::Result<()> {
    use windows::Win32::System::Memory::{GetProcessHeap, HeapOptimizeResources, HeapSetInformation};
    use windows::Win32::System::SystemServices::{
        HEAP_OPTIMIZE_RESOURCES_CURRENT_VERSION, HEAP_OPTIMIZE_RESOURCES_INFORMATION,
    };
    let info = HEAP_OPTIMIZE_RESOURCES_INFORMATION {
        Version: HEAP_OPTIMIZE_RESOURCES_CURRENT_VERSION, Flags: 0,
    };
    unsafe {
        HeapSetInformation(GetProcessHeap()?, HeapOptimizeResources,
            Some(std::ptr::addr_of!(info).cast()), std::mem::size_of_val(&info))
    }
}

#[test]
fn heap_cooling_preserves_live_pixels() {
    let pixels = vec![72u8; 1024 * 1024];
    release_free_heap().unwrap();
    assert!(pixels.iter().all(|&p| p == 72));
}

fn virtual_screen() -> R {
    unsafe {
        R {
            x: GetSystemMetrics(SM_XVIRTUALSCREEN) as f64,
            y: GetSystemMetrics(SM_YVIRTUALSCREEN) as f64,
            w: GetSystemMetrics(SM_CXVIRTUALSCREEN) as f64,
            h: GetSystemMetrics(SM_CYVIRTUALSCREEN) as f64,
        }
    }
}

// A screen StretchBlt can keep the virtual desktop mapped for minutes.
// For periodic reads ask just the foreground window for its pixels. One
// outstanding print at most, with a timed fallback for stuck or black clients.
fn periodic_image(key: isize, pid: u32, rect: RECT, limit: i32, current: impl Fn() -> bool) -> Option<Pixmap> {
    use std::sync::atomic::AtomicBool;
    static PRINTING: AtomicBool = AtomicBool::new(false);
    struct Permit;
    impl Drop for Permit {
        fn drop(&mut self) { PRINTING.store(false, Ordering::Release); }
    }
    let h = hwnd_of(key);
    if !current() || !source::foreground(h, pid, rect) { return None; }
    if !unsafe { IsHungAppWindow(h) }.as_bool()
        && PRINTING.compare_exchange(false,true,Ordering::Acquire,Ordering::Relaxed).is_ok() {
        let permit = Permit;
        let (tx,rx) = std::sync::mpsc::sync_channel(1);
        let _ = std::thread::Builder::new().name("snapshot-print".into()).spawn(move || {
            let _permit = permit;
            let h = hwnd_of(key);
            let image = source::foreground(h, pid, rect).then(|| print_scaled(h, rect, limit)).flatten();
            let _ = tx.send(image);
        });
        if let Ok(Some(image)) = rx.recv_timeout(Duration::from_millis(150)) {
            return source::foreground(h, pid, rect).then_some(image);
        }
    }
    // The foreign print may have timed out after another selection.
    // Do not start a second, screen-based copy for a retired request.
    current().then(|| source::screen(h, pid, rect, limit)).flatten()
}

#[derive(Clone, Copy)]
enum Picture {
    Background(i32),
    #[cfg(test)]
    Animation(i32),
    Rear(usize,Instant),
    Preview(u32),
}

// PrintWindow always needs an outer-window bitmap. Validate before allocating
// it and bound both dimensions of the smaller bitmap that leaves this worker.
fn picture_size(outer: RECT, crop: RECT, kind: Picture) -> Option<(i32, i32)> {
    let ow = outer.right.checked_sub(outer.left)?;
    let oh = outer.bottom.checked_sub(outer.top)?;
    let width = crop.right.checked_sub(crop.left)?;
    let height = crop.bottom.checked_sub(crop.top)?;
    if width <= 0 || height <= 0 || crop.left < outer.left || crop.top < outer.top
        || crop.right > outer.right || crop.bottom > outer.bottom {
        return None;
    }
    let pixels = ow as i64 * oh as i64;
    let scale = match kind {
        Picture::Background(w) if w > 0 && pixels <= 4_300_000 => w as f64 / width as f64,
        #[cfg(test)]
        Picture::Animation(w) if width <= w && pixels <= 9_000_000 => 1.,
        Picture::Rear(count,_) if width<=SNAP_W && pixels<=9_000_000=>{
            let (w,h)=crate::gfx::fit_pixels(width as u32,height as u32,group::pixels(count));
            return Some((w as i32,h as i32))
        }
        // Keep support for a maximized window spanning two 4K displays.
        Picture::Preview(edge) if edge > 0 && pixels <= 18_000_000 =>
            edge.min(1536) as f64 / width.max(height) as f64,
        _ => return None,
    }.min(1.);
    let resize = |n: i32| ((n as f64 * scale).round() as i32).max(1);
    Some((resize(width), resize(height)))
}

#[test]
fn preview_buffers_are_card_sized_and_bounds_checked() {
    let r = |w, h| RECT { left: -3840, top: -200, right: w - 3840, bottom: h - 200 };
    for (w,h,output) in [(7680,2160,(512,144)), (3840,2160,(512,288)),
                         (2160,3840,(288,512)), (320,240,(320,240))] {
        assert_eq!(picture_size(r(w,h),r(w,h),Picture::Preview(512)),Some(output));
    }
    assert_eq!(picture_size(r(2560,1440),r(2560,1440),Picture::Animation(SNAP_W)),Some((2560,1440)));
    assert_eq!(picture_size(r(3840,2160),r(3840,2160),Picture::Background(640)),None);
    let extreme = RECT { left:i32::MIN,top:0,right:i32::MAX,bottom:99 };
    for invalid in [extreme, r(0,100),r(10,0),r(8192,8192)] {
        assert_eq!(picture_size(invalid,invalid,Picture::Preview(480)),None);
    }
    assert_eq!(picture_size(r(1080,720),r(1081,720),Picture::Preview(480)),None);
    assert_eq!(picture_size(r(1080,720),r(300,720),Picture::Preview(0)),None);
}

#[test]
#[ignore = "Creates nine fixtures on a non-input desktop"]
fn nine_window_preview_buffers() {
    let _desktop = crate::desktop_tests::Desktop::isolated();
    let mut frames = Vec::new();
    let mut full_bytes = 0usize;
    let mut card_bytes = 0usize;
    let mut rear_bytes=0usize;
    unsafe {
        unsafe extern "system" fn proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
            if matches!(msg, WM_PRINT | WM_PRINTCLIENT | WM_PAINT) {
                let mut ps = PAINTSTRUCT::default();
                let dc = if msg == WM_PAINT { BeginPaint(h,&mut ps) } else { HDC(wp.0 as _) };
                let _ = PatBlt(dc,0,0,1920,1080,WHITENESS);
                let _ = PatBlt(dc,960,0,960,1080,BLACKNESS);
                if msg==WM_PAINT { let _=EndPaint(h,&ps); }
                return LRESULT(0);
            }
            DefWindowProcW(h,msg,wp,lp)
        }
        let class=w!("MacDock.Test.Preview");
        let wc=WNDCLASSW {
            lpszClassName: class, lpfnWndProc:Some(proc),
            hInstance:GetModuleHandleW(None).unwrap().into(), ..Default::default()
        };
        assert_ne!(RegisterClassW(&wc),0);
        for i in 0..9 {
            let h = CreateWindowExW(WS_EX_TOOLWINDOW, class, w!("Preview fixture"),
                WS_POPUP, 10+i, 10+i, 1920, 1080, HWND::default(),
                HMENU::default(), GetModuleHandleW(None).unwrap(), None).unwrap();
            let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
            let mut r = RECT::default();
            GetWindowRect(h,&mut r).unwrap();
            let _=UpdateWindow(h);
            // DWM can return black on a non-input desktop. Feed the exact
            // two-tone WM_PRINT pixels from this test's own HWND instead.
            let fixture = |dc:HDC| {
                SendMessageW(h,WM_PRINT,WPARAM(dc.0 as usize),LPARAM(0));
                true
            };
            let full = picture_from(h,r,Picture::Animation(SNAP_W),fixture).expect("full frame");
            assert_eq!((full.width(),full.height()),(1920,1080));
            full_bytes+=full.data().len();
            drop(full);
            if i<4 {
                let rear=picture_from(h,r,Picture::Rear(4,Instant::now()+Duration::from_millis(500)),fixture).unwrap();
                rear_bytes+=rear.data().len();
                assert!(rear.data()[4*50]>240 && rear.data()[4*(rear.width() as usize-50)]<16);
                if i==0{
                    let file=format!("{}/target/group-frame.png",env!("CARGO_MANIFEST_DIR"));
                    assert!(crate::gfx::save_png(&file,rear.width(),rear.height(),rear.data()));
                    let smaller=crate::gfx::bounded_image_file(&file,4096,group::pixels(7)).unwrap();
                    assert!(smaller.data().len()<=group::pixels(7)*4);
                    assert_eq!(crate::gfx::image_file(&file,4096).unwrap().data(),rear.data());
                }
            }
            let p = picture_from(h,r,Picture::Preview(580),fixture).unwrap();
            assert_eq!((p.width(),p.height()),(580,326));
            assert!(p.data()[4*50]>240 && p.data()[4*515]<16);
            assert!(p.data().chunks_exact(4).all(|rgba|rgba[3]==255));
            card_bytes+=p.data().len();
            frames.push((h,p));
        }
        for (h,_) in frames { DestroyWindow(h).unwrap(); }
        UnregisterClassW(class,wc.hInstance).unwrap();
    }
    println!("9 1080p previews, 125% scale: {full_bytes} source bytes, {card_bytes} queued bytes");
    assert!(card_bytes*10 < full_bytes);
    println!("4 rear windows at 1920 x 1080, {} original bytes, {rear_bytes} output bytes",4*full_bytes/9);
    assert!(rear_bytes<=16<<20 && rear_bytes>15<<20);
}

#[test]
#[ignore = "private desktop, late synthetic rear-window print, no screen capture"]
fn timed_out_rear_print_discards_its_dib_before_conversion() {
    let _desktop = crate::desktop_tests::Desktop::isolated();
    unsafe {
        let h = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, w!("STATIC"),
            w!("Delayed rear print"), WS_POPUP, 0, 0, 2560, 1440, None, None, None, None).unwrap();
        let mut r = RECT::default();
        GetWindowRect(h, &mut r).unwrap();
        for count in [1, 4] {
            let end = Instant::now() + Duration::from_millis(100);
            let mut printed = false;
            let result = picture_from(h, r, Picture::Rear(count, end), |dc| {
                assert!(PatBlt(dc, 0, 0, 2560, 1440, WHITENESS).as_bool());
                printed = true;
                while Instant::now() < end {
                    std::thread::sleep(end.saturating_duration_since(Instant::now()));
                }
                true
            });
            assert!(printed);
            assert!(result.is_none(), "late print produced {} unused bytes",
                result.map_or(0, |p| p.data().len()));
        }
        DestroyWindow(h).unwrap();
    }
}

fn print_scaled(h: HWND, r: RECT, limit: i32) -> Option<Pixmap> {
    print_picture(h,r,Picture::Background(limit))
}

fn print_picture(h: HWND, r: RECT, kind: Picture) -> Option<Pixmap> {
    use windows::Win32::Storage::Xps::{PrintWindow,PRINT_WINDOW_FLAGS};
    picture_from(h,r,kind,|dc| unsafe { PrintWindow(h,dc,PRINT_WINDOW_FLAGS(2)).as_bool() })
}

fn picture_from(h: HWND, r: RECT, kind: Picture, paint: impl FnOnce(HDC) -> bool) -> Option<Pixmap> {
    if crate::game::protected(r) || crate::game::on_game_display(h){return None;}
    unsafe {
        let mut outer = RECT::default();
        GetWindowRect(h,&mut outer).ok()?;
        let (dw,dh) = picture_size(outer,r,kind)?;
        let (ow,oh) = (outer.right-outer.left, outer.bottom-outer.top);
        let (x,y,w,height) = (r.left-outer.left,r.top-outer.top,r.right-r.left,r.bottom-r.top);
        // A fan timeout does not stop a foreign PrintWindow. Keep its
        // reservation until the actual DIB is gone, even after cancellation.
        let _permit=match kind {
            Picture::Rear(_,until)=>group::claim(ow,oh,until)?,
            Picture::Preview(_) | Picture::Background(_)=>group::preview(ow,oh)?,
            #[cfg(test)]
            Picture::Animation(_)=>group::preview(ow,oh)?,
        };
        let mut src = Surface::new(ow as u32,oh as u32)?;
        if !paint(src.dc()) { return None; }
        // A foreign PrintWindow can return after the group receiver timed
        // out. Drain GDI but never allocate or copy an already unusable image.
        let expired = || matches!(kind, Picture::Rear(_, end) if Instant::now() >= end);
        if w == dw && height == dh {
            // PrintWindow already produced the final resolution. Crop straight
            // into the owned frame, avoiding a second full-size GDI bitmap.
            if !GdiFlush().as_bool() || expired() { return None; }
            let mut image = Pixmap::new(dw as u32,dh as u32)?;
            let mut lit = 0usize;
            for (to,from) in image.data_mut().chunks_exact_mut(dw as usize*4)
                .zip(src.bytes().chunks_exact(ow as usize*4).skip(y as usize)) {
                to.copy_from_slice(&from[x as usize*4..(x+w) as usize*4]);
                for p in to.chunks_exact_mut(4) {
                    lit += ((p[0]|p[1]|p[2]) >= 16) as usize;
                    p[3] = 255;
                }
            }
            return (lit*100 > dw as usize*dh as usize).then_some(image);
        }
        if expired() { let _ = GdiFlush(); return None; }
        let mut dst = Surface::new(dw as u32,dh as u32)?;
        SetStretchBltMode(dst.dc(),HALFTONE);
        let _ = SetBrushOrgEx(dst.dc(),0,0,None);
        if !StretchBlt(dst.dc(),0,0,dw,dh,src.dc(),x,y,w,height,SRCCOPY).as_bool() { return None; }
        if !GdiFlush().as_bool() || expired() { return None; }
        drop(src);
        let mut lit=0usize;
        for p in dst.bytes().chunks_exact_mut(4) {
            if (p[0]|p[1]|p[2]) >= 16 { lit+=1; }
            p[3]=255;
        }
        if lit*100 <= dw as usize*dh as usize { return None; }
        Some(dst.pixmap().to_owned())
    }
}

/// A window's own pixels, read from DWM even where other windows cover it (PrintWindow with
/// PW_RENDERFULLCONTENT), cropped to its visible frame `r`. The screen grab only sees what is in front, so
/// this is what lets several windows animate at once. None if it fails, the window is wider than `max_w`, or
/// it comes back black (some GPU-drawn windows do), so the caller can fall back to the screen.
#[cfg(test)]
fn grab_window(h: HWND, r: RECT, max_w: i32) -> Option<Pixmap> {
    print_picture(h,r,Picture::Animation(max_w))
}

/// Decode or scale close to the display size. Never queue nine full-size
/// RGBA windows on the fan thread while it waits for the slowest client.
pub fn window_picture(h: HWND, edge: u32) -> Option<Pixmap> {
    let edge = edge.clamp(1,1536);
    if unsafe { IsIconic(h) }.as_bool() {
        return minimized_picture(h,shell::window_pid(h),edge);
    }
    if unsafe { IsHungAppWindow(h) }.as_bool() { return None; }
    print_picture(h,window_rect(h)?,Picture::Preview(edge))
}

/// Read a saved image only. A live restore must never turn this job into a
/// blocking PrintWindow call. Validate the owner before and after decoding.
pub(crate) fn minimized_picture(h: HWND, pid: u32, edge:u32) -> Option<Pixmap> {
    let current=||pid!=0 && shell::window_pid(h)==pid && unsafe{IsIconic(h).as_bool()};
    if !current(){return None;}
    let owner=pid.to_string();
    let file=snap_files(h.0 as isize).into_iter().find(|f| {
        f.file_stem().is_some_and(|s| s.to_string_lossy().split('_').nth(1)==Some(owner.as_str()))
    })?;
    let pic=crate::gfx::image_file(&file.to_string_lossy(),edge.clamp(1,1536))?;
    current().then_some(pic)
}

/// grab_window for several windows at once, one thread each (~12-22 ms apiece). Those that fail are left out, and
/// so are those of a hung app or that take longer than GRAB_WAIT: PrintWindow waits for the app to paint, and this
/// runs on the bounded click worker when a window is minimized from the dock.
fn grab_windows(hs: &[isize], request: &click::Request) -> Vec<(isize, Pixmap, R)> {
    // PrintWindow can outlive the receiver's timeout. Bound outstanding
    // work across consecutive requests, not just within a single group.
    static IN_FLIGHT: AtomicU32 = AtomicU32::new(0);
    struct Slot;
    impl Drop for Slot {
        fn drop(&mut self) { IN_FLIGHT.fetch_sub(1, Ordering::Relaxed); }
    }
    // Late windows fall back to a matching snapshot or minimize normally.
    const GRAB_WAIT: std::time::Duration = std::time::Duration::from_millis(52);
    let (tx, rx) = std::sync::mpsc::channel();
    let mut n = 0;
    let end=request.deadline(Instant::now()+GRAB_WAIT);
    let count=hs.len().min(4);
    for &k in hs.iter().take(count) {
        if !request.current() { break; }
        if unsafe { IsHungAppWindow(hwnd_of(k)) }.as_bool() {
            continue;
        }
        if IN_FLIGHT.try_update(Ordering::Relaxed, Ordering::Relaxed, |n| (n < 4).then_some(n + 1)).is_err() { break; }
        let permit = Slot;
        let request = request.clone();
        let tx = tx.clone();
        if std::thread::Builder::new().name("window-grab".into()).spawn(move || {
            let _permit = permit;
            if !request.current() { return; }
            let got = window_rect(hwnd_of(k)).and_then(|r| {
                let img=print_picture(hwnd_of(k),r,Picture::Rear(count,end))?;
                Some((k, img, R { x: r.left as f64, y: r.top as f64, w: (r.right - r.left) as f64, h: (r.bottom - r.top) as f64 }))
            });
            let _ = tx.send(got);
        }).is_ok() { n += 1; }
    }
    drop(tx);
    let mut out = Vec::new();
    for _ in 0..n {
        if !request.current() { break; }
        match rx.recv_timeout(end.saturating_duration_since(std::time::Instant::now())) {
            Ok(Some(g)) => out.push(g),
            Ok(None) => {}
            Err(_) => break,
        }
    }
    out.sort_by_key(|g| hs.iter().position(|&k| k == g.0));
    out
}

/// `wins` sorted by z-order, front first; any not found among the top-level windows go last.
fn front_first(wins: &[HWND]) -> Vec<HWND> {
    if wins.len()<2{return wins.to_vec();}
    let mut order = Vec::with_capacity(wins.len());
    unsafe {
        let mut h = GetTopWindow(HWND::default()).unwrap_or_default();
        while !h.0.is_null() && order.len() < wins.len() {
            if wins.contains(&h) {
                order.push(h);
            }
            h = GetWindow(h, GW_HWNDNEXT).unwrap_or_default();
        }
    }
    for &w in wins {
        if !order.contains(&w) {
            order.push(w);
        }
    }
    order
}

/// The window's visible frame on screen, clipped to all monitors; None if too small to bother.
// A background-only window can minimize before ever exposing a frame. Never
// substitute a screenshot of whatever is behind it. Use a translucent contour
// at its restore bounds, sharing a single small texture across all such windows.
static CONTOUR: std::sync::OnceLock<Arc<Pixmap>> = std::sync::OnceLock::new();

fn is_contour(img: &Arc<Pixmap>) -> bool {
    CONTOUR.get().is_some_and(|p| Arc::ptr_eq(p, img))
}

fn window_contour(h: HWND) -> Option<Snap> {
    let mut wp = WINDOWPLACEMENT { length: std::mem::size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
    unsafe {
        if !IsWindowVisible(h).as_bool() || GetWindowLongW(h, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0 != 0
            || shell::window_pid(h) == std::process::id() { return None; }
        GetWindowPlacement(h, &mut wp).ok()?;
    }
    let mut rc = wp.rcNormalPosition;
    let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    unsafe {
        if !GetMonitorInfoW(MonitorFromRect(&rc, MONITOR_DEFAULTTONEAREST), &mut mi).as_bool() { return None; }
        if wp.flags.0 & WPF_RESTORETOMAXIMIZED.0 != 0 {
            rc = mi.rcWork;
        } else {
            let _ = OffsetRect(&mut rc, mi.rcWork.left-mi.rcMonitor.left, mi.rcWork.top-mi.rcMonitor.top);
        }
    }
    let v = virtual_screen();
    let x = (rc.left as f64).max(v.x);
    let y = (rc.top as f64).max(v.y);
    let w = (rc.right as f64).min(v.right()) - x;
    let height = (rc.bottom as f64).min(v.bottom()) - y;
    if w < 80. || height < 60. || w*height > 16_000_000. { return None; }
    Some(Snap { pid:shell::window_pid(h), img:contour(), rect:R{x,y,w,h:height}, cold:false, minimized:false, at:Instant::now() })
}
fn contour()->Arc<Pixmap>{
    CONTOUR.get_or_init(|| {
        let mut image = Pixmap::new(192, 128).unwrap();
        for (i, px) in image.data_mut().chunks_exact_mut(4).enumerate() {
            let (x,y) = (i%192, i/192);
            let light = if x==0 || x==191 || y==0 || y==127 { 217 }
                else { 63 + ((191-x)*38/191 + (127-y)*48/127) as u8 };
            px.copy_from_slice(&[light+32,light+13,light,255]);
        }
        Arc::new(image)
    }).clone()
}

fn window_rect(h: HWND) -> Option<RECT> {
    let mut r = RECT::default();
    unsafe {
        if DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS, &mut r as *mut _ as *mut _, std::mem::size_of::<RECT>() as u32).is_err() {
            GetWindowRect(h, &mut r).ok()?;
        }
    }
    let v = virtual_screen();
    r.left = r.left.max(v.x as i32);
    r.top = r.top.max(v.y as i32);
    r.right = r.right.min(v.right() as i32);
    r.bottom = r.bottom.min(v.bottom() as i32);
    (r.right.checked_sub(r.left)? >= 80 && r.bottom.checked_sub(r.top)? >= 60).then_some(r)
}

struct WriteJob {
    key: isize,
    pid: u32,
    file: String,
    img: Arc<Pixmap>,
}

// One short-lived encoder. A rapid reversal invalidates the write before
// publication; the window fan can never open a partially encoded PNG.
#[derive(Default)]
struct Writes {
    published:HashMap<isize,std::sync::Weak<Pixmap>>,
    running: bool,
    active: Option<isize>,
    erase:std::collections::VecDeque<isize>,
    pending: std::collections::VecDeque<WriteJob>,
}

impl Writes {
    fn cancel(&mut self, key: isize) {
        if self.active == Some(key) { self.active = None; }
        self.pending.retain(|j| j.key != key);
        self.published.remove(&key);
    }

    fn durable(&self,key:isize,img:&Arc<Pixmap>)->bool{
        self.published.get(&key).is_some_and(|p|std::ptr::eq(p.as_ptr(),Arc::as_ptr(img)))
    }
    fn enqueue(&mut self, job: WriteJob) {
        self.cancel(job.key);
        self.erase.retain(|k|*k!=job.key);
        self.pending.push_back(job);
        while self.pending.len() > 4 || (self.pending.len() > 1 &&
            self.pending.iter().map(|j| j.img.data().len()).sum::<usize>() > 24 << 20) {
            self.pending.pop_front();
        }
    }
}

static WRITES: std::sync::LazyLock<Mutex<Writes>> = std::sync::LazyLock::new(Default::default);

fn queue_write(job: WriteJob) {
    let Ok(mut q) = WRITES.lock() else { return };
    q.enqueue(job);
    run_writer(&mut q);
}

fn run_writer(q:&mut Writes){
    if q.running { return; }
    q.running = true;
    if std::thread::Builder::new().name("persist".into()).spawn(write_snapshots).is_err() {
        *q = Writes::default();
    }
}

fn write_snapshots() {
    let dir = snap_dir();
    let _ = std::fs::create_dir_all(&dir);
    let tmp = std::path::Path::new(&dir).join("encoding.part");
    loop {
        let job = {
            let Ok(mut q) = WRITES.lock() else { return };
            if let Some(key)=q.erase.pop_front(){
                drop(q);
                for path in snap_files(key) {let _=std::fs::remove_file(path);}
                continue;
            }
            let Some(j) = q.pending.pop_front() else { q.running = false; return };
            q.active = Some(j.key);
            j
        };
        let img = &job.img;
        // A superseded encoder used to hold every source pixel until the
        // entire PNG was compressed. Stop between strips, with no lock held
        // during compression, and recheck before the final atomic rename.
        let saved = crate::gfx::write_snapshot(&tmp.to_string_lossy(), img, &|| {
            WRITES.lock().is_ok_and(|q| q.active == Some(job.key))
        });
        let old = if saved { snap_files(job.key) } else { Vec::new() };
        let Ok(mut q) = WRITES.lock() else { return };
        let valid = q.active.take() == Some(job.key) && shell::window_pid(hwnd_of(job.key)) == job.pid;
        if saved && valid && std::fs::rename(&tmp, &job.file).is_ok() {
            q.published.retain(|_,v|v.strong_count()>0);
            q.published.insert(job.key,Arc::downgrade(img));
            drop(q);
            for path in old {
                if path != std::path::Path::new(&job.file) { let _ = std::fs::remove_file(path); }
            }
        } else {
            drop(q);
            let _ = std::fs::remove_file(&tmp);
        }
    }
}

#[test]
fn snapshot_queue_cancels_stale_and_bounds_backlog() {
    let mut q = Writes { active: Some(1), ..Default::default() };
    let img = Arc::new(Pixmap::new(1, 1).unwrap());
    for key in [1, 2, 3, 4, 5, 3] {
        q.enqueue(WriteJob { key, pid: 1, file: String::new(), img: img.clone() });
    }
    assert_eq!(q.active, None);
    assert_eq!(q.pending.iter().map(|j| j.key).collect::<Vec<_>>(), [2, 4, 5, 3]);
    q.published.insert(5,Arc::downgrade(&img));
    assert!(q.durable(5,&img));
    assert!(!q.durable(5,&Arc::new(img.as_ref().clone())));
    q.cancel(5);
    assert!(!q.durable(5,&img));
    assert_eq!(q.pending.len(), 3);
}

fn snap_dir() -> String {
    if cfg!(test) { return format!("{}\\snaps", crate::config::dir()); }
    format!("{}\\MacDock-StCX\\snaps", std::env::var("LOCALAPPDATA").unwrap_or_default())
}

fn snap_files(h: isize) -> Vec<std::path::PathBuf> {
    let prefix = format!("{h}_");
    std::fs::read_dir(snap_dir())
        .map(|d| d.flatten().map(|e| e.path()).filter(|p| p.file_name().is_some_and(|n| {
            let n = n.to_string_lossy();
            n.starts_with(&prefix) && n.strip_suffix(".png").is_some_and(|stem| {
                stem.split('_').count() == 6 && stem.split('_').all(|v| v.parse::<i64>().is_ok())
            })
        })).collect())
        .unwrap_or_default()
}

fn forget(h: isize) {
    let Ok(mut q)=WRITES.lock() else{return;};
    q.cancel(h);
    if !q.erase.contains(&h){q.erase.push_back(h);}
    run_writer(&mut q);
}

/// The release path does no file I/O for successful animation frames.
/// Opt in before starting MacDock to record timing summaries during diagnostics.
fn trace_motion() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(||std::env::var("MACDOCK_TRACE_MOTION").as_deref()==Ok("1"))
}

/// Small diagnostic log of animations that could not play, kept under ~100 KB.
fn log(s: &str) {
    let path = format!("{}\\genie.log", crate::config::dir());
    if std::fs::metadata(&path).map(|m| m.len() > 100_000).unwrap_or(false) {
        let _ = std::fs::remove_file(&path);
    }
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let _ = writeln!(f, "{t} {s}");
    }
}

thread_local! {
    static LOOP: std::cell::Cell<(f64, f64, u32)> = const { std::cell::Cell::new((0.0, 0.0, 0)) };
}

/// Main loop timings (dock frame ms, DwmFlush ms), summed while an animation runs.
pub fn loop_times(dock: f64, flush: f64) {
    LOOP.with(|c| {
        let (d, f, n) = c.get();
        c.set((d + dock, f + flush, n + 1));
    });
}

fn on_battery() -> bool {
    let mut ps = windows::Win32::System::Power::SYSTEM_POWER_STATUS::default();
    unsafe { windows::Win32::System::Power::GetSystemPowerStatus(&mut ps).is_ok() && ps.ACLineStatus == 0 }
}

// ------------------------------------------------------------------ the low-level mouse hook
// Only post hints. No input is held while the overlay prepares its first frame.

static DESKTOP_CLICK: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static OVERLAY: AtomicIsize = AtomicIsize::new(0);

static HOOK_THREAD: AtomicU32 = AtomicU32::new(0);

fn hwnd_of(v: isize) -> HWND {
    HWND(v as *mut _)
}



unsafe extern "system" fn mouse_proc(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code >= 0 {
        let ms = &*(l.0 as *const MSLLHOOKSTRUCT);
        if w.0 == WM_MOUSEMOVE as usize { crate::dock::edge_motion(ms.pt); }
        let ov = hwnd_of(OVERLAY.load(Ordering::Relaxed));
        if ov.is_invalid(){
            let edge=hwnd_of(STAGE_EDGE.load(Ordering::Relaxed));
            if !edge.is_invalid() && matches!(w.0 as u32,WM_LBUTTONDOWN|WM_LBUTTONUP){
                let msg=if w.0 as u32==WM_LBUTTONDOWN{WM_HOOK_DOWN}else{WM_STAGE_UP};
                let _=PostMessageW(edge,msg,WPARAM(ms.pt.x as usize),LPARAM(ms.pt.y as isize));
            }
            return CallNextHookEx(None,code,w,l);
        }
        // Leave normal Explorer context menus alone. Resolve only deliberate
        // Ctrl+right clicks on the desktop, never on other applications.
        if w.0==WM_RBUTTONDOWN as usize {
            DESKTOP_CLICK.store(false,Ordering::Relaxed);
            if !ov.0.is_null() && windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState(17)<0 {
                let root=GetAncestor(WindowFromPoint(ms.pt),GA_ROOT);
                if crate::is_desktop(root) {
                    DESKTOP_CLICK.store(true,Ordering::Relaxed);
                    return LRESULT(1);
                }
            }
        } else if w.0==WM_RBUTTONUP as usize && DESKTOP_CLICK.swap(false,Ordering::Relaxed) {
            if crate::is_desktop(GetAncestor(WindowFromPoint(ms.pt),GA_ROOT)) {
                let _=PostMessageW(ov,WM_DESKTOP_MENU,WPARAM(ms.pt.x as usize),LPARAM(ms.pt.y as isize));
            }
            return LRESULT(1);
        }
        if !crate::stage::active_on_ui_thread() {
            return CallNextHookEx(None, code, w, l);
        }
        if w.0 == WM_LBUTTONDOWN as usize {
            let _ = PostMessageW(ov, WM_HOOK_DOWN, WPARAM(ms.pt.x as u32 as usize), LPARAM(ms.pt.y as isize));
        } else if w.0 == WM_LBUTTONUP as usize {
            let _=PostMessageW(ov,WM_STAGE_UP,WPARAM(ms.pt.x as usize),LPARAM(ms.pt.y as isize));
        }
    }
    CallNextHookEx(None, code, w, l)
}

static STAGE_EDGE:AtomicIsize=AtomicIsize::new(0);
pub fn stage_edge(edge:HWND){
    STAGE_EDGE.store(edge.0 as isize,Ordering::Relaxed);
    if OVERLAY.load(Ordering::Relaxed)==0 {
        if edge.is_invalid(){stop_mouse_hook();}else{start_mouse_hook();}
    }
}
fn start_mouse_hook() {
    if HOOK_THREAD.compare_exchange(0,u32::MAX,Ordering::AcqRel,Ordering::Relaxed).is_err() {
        return;
    }
    if std::thread::Builder::new().name("mouse-hook".into()).spawn(|| unsafe {
        let mut msg=MSG::default();
        let _=PeekMessageW(&mut msg,None,0,0,PM_NOREMOVE);
        if HOOK_THREAD.compare_exchange(u32::MAX,GetCurrentThreadId(),Ordering::AcqRel,Ordering::Relaxed).is_err(){return;}
        let hook = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_proc), HINSTANCE::from(GetModuleHandleW(None).unwrap_or_default()), 0);
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
            DispatchMessageW(&msg);
        }
        if let Ok(h) = hook {
            let _ = UnhookWindowsHookEx(h);
        }
    }).is_err(){HOOK_THREAD.store(0,Ordering::Release);}
}

fn stop_mouse_hook() {
    if STAGE_EDGE.load(Ordering::Relaxed)!=0{return;}
    let tid = HOOK_THREAD.swap(0, Ordering::Relaxed);
    if tid != 0 && tid!=u32::MAX {
        unsafe {
            let _ = PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0));
        }
    }
}

// ------------------------------------------------------------------ overlay window

unsafe extern "system" fn overlay_proc(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_NCHITTEST => return LRESULT(HTTRANSPARENT as isize),
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_TIMER => push(Ev::Genie(GenieEv::Timer(w.0))),
        WM_CAPTURED => push(Ev::Genie(GenieEv::Captured(w.0))),
        WM_STAGE_UP => push(Ev::StageTap(w.0 as i32,l.0 as i32,false)),
        WM_DESKTOP_MENU => push(Ev::DesktopMenu(w.0 as i32,l.0 as i32)),
        WM_HOOK_DOWN => push(Ev::StageTap(w.0 as i32,l.0 as i32,true)),
        WM_DISPLAYCHANGE => push(Ev::Genie(GenieEv::Display)),
        WM_POWERBROADCAST if matches!(w.0, 7 | 18) => {
            push(Ev::Genie(GenieEv::Display));
            return LRESULT(1);
        }
        WM_DPICHANGED => return LRESULT(0), // we place ourselves in pixels
        _ => {}
    }
    DefWindowProcW(h, msg, w, l)
}

fn create_overlay() -> HWND {
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap();
        let wc = WNDCLASSW { lpfnWndProc: Some(overlay_proc), hInstance: hinst.into(), lpszClassName: w!("MacDockGenie"), ..Default::default() };
        RegisterClassW(&wc);
        CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
            w!("MacDockGenie"), w!("MacDock Genie"), WS_POPUP, 0, 0, 1, 1, HWND::default(), HMENU::default(), hinst, None,
        )
        .unwrap()
    }
}

// ------------------------------------------------------------------ the genie

struct Anim {
    head: Playhead,
    detail:Option<archive::Detail>,
    initial_restore: bool,
    /// the windows animating together, back to front (the last one is the window in front)
    items: Vec<Item>,
    looks:Vec<Look>,
    icon: R,
    pour: Pour,
    restore: bool,
    duration: f64, // of one window; the whole set takes `duration` plus the last one's delay
    frame: u32,
    start: Instant,
    /// (first, last) refresh time of the motion on the DWM clock; None falls back to `start`
    vsync: Option<(f64, f64)>,
    started: Then,
    // A covered window may have missed the capture deadline. Reverse the
    // complete minimize operation, including windows without a mesh.
    reverse_windows: Vec<(HWND, u32)>,
    done: Then,
    finished: Option<Instant>,
    /// restore: when the windows were first seen out of the dock
    shown: Option<Instant>,
    landing: switch::Landing,
    stats: Stats,
}

/// One window in an animation: its snapshot, where it sits, and how long after the start it begins to move.
struct Item {
    h: isize,
    pid:u32,
    img: Arc<Pixmap>,
    // A small stand-in remains a preview if a switch interrupts decoding.
    // Only a matching full-size result may clear this flag.
    cold: bool,
    win: R,
    delay: f64,
}

/// Several windows of an app minimizing or restoring together set off one after another by this much, so
/// they pour into the icon (or out of it) in a cascade instead of as one lump.
const STAGGER: f64 = 0.05;

fn stagger_step(count: usize) -> f64 {
    STAGGER.min(0.20 / count.saturating_sub(1).max(1) as f64)
}

#[test]
fn group_latency_is_bounded() {
    assert_eq!(stagger_step(2), STAGGER);
    for n in 2..100 {
        assert!(stagger_step(n) * (n - 1) as f64 <= 0.200001);
    }
}

/// Frame timing of one animation, written to genie.log when it ends.
#[derive(Default)]
struct Stats {
    last: Option<Instant>,
    frames: u32,
    gap_sum: f64,
    gap_max: f64,
    raster: f64,
    present: f64,
}

// Queue identities only. A waiting restore must not consume its snapshot until
// it owns the overlay. Revalidate HWND and process after the wait.
struct WaitingRestore {
    wins: Vec<(HWND,u32)>,
    icon: R,
    pour: Pour,
}

impl WaitingRestore {
    fn live(self) -> Vec<HWND> {
        self.wins.into_iter().filter_map(|(h,pid)|
            (pid!=0 && shell::window_pid(h)==pid && unsafe { IsIconic(h) }.as_bool()).then_some(h)).collect()
    }
}

// A queued Dock click is valid only while the same window remains in front.
struct WaitingMinimize {
    h: HWND, pid: u32, icon: R, pour: Pour, at: Instant, awaiting_restore:bool,
    others: Vec<(HWND,u32)>,
}

pub struct Genie {
    cover: Option<switch::Cover>,
    intent: u32,
    minimizes: std::collections::VecDeque<WaitingMinimize>,
    restores: std::collections::VecDeque<WaitingRestore>,
    last_overlay: Instant,
    heap_cooled: bool,
    heap_pass: Option<Instant>,
    hwnd: HWND,
    snaps: HashMap<isize, Snap>,
    capture: Option<(isize, R, Arc<Mutex<Option<Pixmap>>>)>,
    capture_id: usize,
    capture_pid: u32,
    capture_at: Instant,
    pending: Option<(Instant, isize, u32)>,
    preview_pace: source::PreviewPace,
    anim: Option<Anim>,
    click: Option<click::Click>,
    press: Option<click::Click>,
    read_ahead: Option<archive::ReadAhead>,
    warm: Option<press::Prepared>,
    surface: Option<(Surface, R)>, // CPU path: pixels and where they map on screen
    gpu: Option<Gpu>,
    gpu_area: Option<R>, // GPU path: where the overlay sits on screen
    gpu_tried: bool,
    retry_gpu_at: Option<Instant>,
    original_min_animate: Option<bool>,
    paused: bool,
    stores: u32,
    /// (minimize, restore) length in seconds, from the settings
    pub secs: (f64, f64),
    pub simple_zoom:bool,
    zoom_in_flight:bool,
    /// Stacking of minimized windows, from when they went into the dock: higher was further in front. A
    /// restore brings them back in this order, so the overlay and the real windows agree on what is on top.
    stack: HashMap<isize, u64>,
    stack_seq: u64,
}

impl Genie {
    pub fn new() -> Genie {
        let hwnd = create_overlay();
        OVERLAY.store(hwnd.0 as isize, Ordering::Relaxed);
        Genie {
            preview_pace: source::PreviewPace::default(),
            cover:None, intent:RESTORE_GENERATION.load(Ordering::Acquire),
            minimizes: Default::default(), restores: Default::default(), last_overlay: Instant::now(), heap_cooled: false, heap_pass: None,
            hwnd, snaps: HashMap::new(), capture: None, capture_id:0, capture_pid:0, capture_at:Instant::now(), pending: None, anim: None, click:None, press:None, read_ahead:None, warm:None, surface: None,
            gpu: None, gpu_area: None, gpu_tried: false, retry_gpu_at: None, original_min_animate: None, paused: false, stores: 0,
            simple_zoom:false,zoom_in_flight:false,
            secs: (0.56, 0.5), stack: HashMap::new(), stack_seq: 0,
        }
    }

    pub fn start(&mut self) {
        // Windows' own minimize animation would fight ours
        let previous=read_min_animate().unwrap_or(true);
        self.original_min_animate=Some(previous);
        SAVED_MOTION.store(previous as i32,Ordering::Release);
        set_min_animate(false);
        self.clean_persisted();
        start_mouse_hook();
        unsafe {
            SetTimer(self.hwnd, TIMER_CAPTURE, 6000, None);
        }
    }

    pub fn stop(&mut self) {
        self.reset_overlay();
        OVERLAY.store(0,Ordering::Relaxed);
        stop_mouse_hook();
        if self.original_min_animate.take().is_some(){recover_motion();}
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }

    /// The dock may still be growing or moving as the window descends. Follow its
    /// actual target in the same frame, including a reversal during the animation.
    pub fn track_icon<'a>(&mut self, docks: impl Iterator<Item=&'a crate::dock::Dock>) {
        let Some(anim) = self.anim.as_mut().filter(|a| a.finished.is_none()) else {return};
        let Some(h) = anim.items.last().map(|i| hwnd_of(i.h)) else {return};
        let distance = |b: &R| (anim.icon.x-b.x).abs() + (anim.icon.y-b.y).abs();
        if let Some(r) = docks.filter(|d| d.pour()==anim.pour).filter_map(|d| d.live_target(h))
            .min_by(|a,b| distance(a).total_cmp(&distance(b))) {
            // Do not jump to a copy of the app on a different monitor after unplugging.
            if distance(&r) < (r.w + anim.icon.w).max(80.) * 3. {anim.icon = r;}
        }
    }

    pub fn busy(&self) -> bool {
        self.cover.is_some() || self.click.is_some() || !self.minimizes.is_empty() || !self.restores.is_empty() || self.anim.is_some()
    }

    /// Game mode: no mouse hook in the input path, no screen captures, drop what can be captured again.
    pub fn pause(&mut self, on: bool) {
        if on == self.paused {
            return;
        }
        self.paused = on;
        unsafe {
            if on {
                let _ = KillTimer(self.hwnd, TIMER_CAPTURE);
                stop_mouse_hook();
                self.cancel_for_game();
                self.reset_overlay();
                self.snaps.retain(|&k, _| IsIconic(hwnd_of(k)).as_bool());
                // The overlay and driver resources were released together above.
            } else {
                start_mouse_hook();
                SetTimer(self.hwnd, TIMER_CAPTURE, 6000, None);
            }
        }
    }

    pub(crate) fn screens_changed(&mut self){
        if self.paused || !crate::game::active(){return;}
        if self.cover.is_some(){self.poll_cover();}
        if self.anim.as_ref().is_some_and(|a|a.items.iter().any(|i|i.win.crosses(a.icon))){
            self.cancel_for_game();
            self.reset_overlay();
        }
        if self.click.as_ref().is_some_and(|job|job.blocked()){self.click=None;}
        self.cancel_press();
        self.clear_warm();
        if self.capture.as_ref().is_some_and(|c|c.1.blocked()){self.capture=None;}
        if self.pending.is_some_and(|p|crate::game::on_game_display(hwnd_of(p.1))){self.pending=None;}
        self.snaps.retain(|&k,s|!s.rect.blocked() || unsafe{IsIconic(hwnd_of(k)).as_bool()});
    }

    // -------------------------------------------------------------- snapshots

    /// Capture a smaller fallback only after foreground motion has settled.
    fn capture(&mut self, h: HWND) {
        if self.busy() || crate::stage::animating() || crate::stage::switching() || crate::switcher::active()
            || crate::desktop_slide::active() || crate::is_desktop(h) {return;}
        unsafe {
            if self.paused || h.0.is_null() || self.capture.is_some() || !IsWindowVisible(h).as_bool() || IsIconic(h).as_bool() {
                return;
            }
        }
        if shell::window_pid(h) == std::process::id() {
            return;
        }
        let Some(r) = window_rect(h) else { return };
        if crate::game::protected(r){return;}
        let rect = R { x: r.left as f64, y: r.top as f64, w: (r.right - r.left) as f64, h: (r.bottom - r.top) as f64 };
        let pid=shell::window_pid(h);
        if pid==0{return;}
        if self.snaps.get(&(h.0 as isize)).is_some_and(|s|
            s.pid==pid && !s.cold && (s.rect.x,s.rect.y,s.rect.w,s.rect.h)==(rect.x,rect.y,rect.w,rect.h)
                && s.at.elapsed()<source::REAR_LIMIT) {return;}
        let retired = self.retire_before_capture(h, pid, Instant::now(), source::REAR_LIMIT);
        let slot = Arc::new(Mutex::new(None));
        let out = Arc::downgrade(&slot);
        self.capture_id = self.capture_id.wrapping_add(1);
        let id = self.capture_id;
        self.capture_pid = pid;
        self.capture_at = Instant::now();
        let ov = self.hwnd.0 as isize;
        let rr = (r.left, r.top, r.right, r.bottom);
        let key = h.0 as isize;
        if std::thread::Builder::new()
            .name("snapshot".into())
            .spawn(move || {
                drop(retired);
                // Only the background fallback is bounded by area. Dock
                // captures still use the full SNAP_W budget.
                let limit = fallback_limit(rr.2 - rr.0, rr.3 - rr.1);
                let img = periodic_image(key, pid, RECT { left: rr.0, top: rr.1, right: rr.2, bottom: rr.3 },
                    limit, || out.strong_count() != 0);
                let Some(out) = out.upgrade() else { return };
                if let Ok(mut g) = out.lock() {
                    *g = img;
                }
                unsafe {
                    let _ = PostMessageW(hwnd_of(ov), WM_CAPTURED, WPARAM(id), LPARAM(0));
                }
            })
            .is_ok()
        {
            self.capture = Some((h.0 as isize, rect, slot));
        }
    }

    fn captured(&mut self, id:usize) {
        if id != self.capture_id { return; }
        let Some((h, rect, slot)) = self.capture.take() else { return };
        if rect.blocked() || self.capture_at.elapsed() > source::CAPTURE_LIMIT ||
            !window_rect(hwnd_of(h)).is_some_and(|r| click::matches(rect, r) && source::foreground(hwnd_of(h), self.capture_pid, r)) ||
            self.snaps.get(&h).is_some_and(|s|s.at >= self.capture_at) { return; }
        // A newer synchronous capture may already have started a pour.
        // A late background grab must never replace its restore image.
        if self.busy() || crate::stage::animating() || crate::stage::switching() || crate::desktop_slide::active() || crate::switcher::active() || unsafe { IsIconic(hwnd_of(h)) }.as_bool() || unsafe { GetForegroundWindow() } != hwnd_of(h) {
            return;
        }
        let img = slot.lock().ok().and_then(|mut g| g.take());
        if let Some(img) = img.filter(|img| source::proportional(img,rect)) {
            self.store(h, img, rect);
        }
    }

    fn store(&mut self, h: isize, img: Pixmap, rect: R) {
        if self.paused {
            return;
        }
        self.snaps.insert(h, Snap { pid:shell::window_pid(hwnd_of(h)), cold:false, minimized:false, img: Arc::new(img), rect, at: Instant::now() });
        self.stack.retain(|&key, _| unsafe { IsWindow(hwnd_of(key)).as_bool() });
        self.stores += 1;
        self.prune();
    }

    /// A minimized window can't be captured again, so its snapshot is the only way to animate it back: keep
    /// those (the newest in memory, all on disk) and evict only snapshots of windows still on screen.
    fn prune(&mut self) {
        let gone: Vec<isize> = self.snaps.iter().filter_map(|(&k,s)| (s.pid==0 || shell::window_pid(hwnd_of(k))!=s.pid).then_some(k)).collect();
        for k in gone {
            self.snaps.remove(&k);
            forget(k);
        }
        for want_iconic in [false, true] {
            let mut v: Vec<(isize, Instant)> = self
                .snaps
                .iter()
                .filter(|(&k, _)| unsafe { IsIconic(hwnd_of(k)) }.as_bool() == want_iconic)
                .map(|(&k, s)| (k, s.at))
                .collect();
            let (max, budget) = if want_iconic { (MAX_MINIMIZED, SNAP_BYTES_MINIMIZED) } else { (MAX_SNAPS, SNAP_BYTES_ON_SCREEN) };
            v.sort_by_key(|x| std::cmp::Reverse(x.1)); // newest first
            // Never shrink full-size images on the frame path. A visible
            // window can be captured again. Idle maintenance cools disk-backed frames.
            let mut used = 0usize;
            for (i, (k, _)) in v.iter().enumerate() {
                let Some(snap) = self.snaps.get(k) else { continue };
                let bytes = snap.img.data().len();
                // A pending PNG writer owns the same Arc, so dropping it here
                // would save nothing and could lose the only restore image.
                let pending = want_iconic && !is_contour(&snap.img) && Arc::strong_count(&snap.img) > 1;
                if !pending && i > 0 && (i >= max || used + bytes > budget) {
                    self.snaps.remove(k);
                } else {
                    used += bytes;
                }
            }
        }
    }

    // ---------- snapshots on disk, so minimized windows still animate back after a restart (same files as C#)

    fn persist(&self, h: HWND, s: &Snap) {
        if is_contour(&s.img) { return; }
        let pid = shell::window_pid(h);
        if pid==0 || s.pid!=pid{return;}
        let hv = h.0 as isize;
        let file = archive::snapshot_path(hv, pid, s.rect);
        queue_write(WriteJob { key: hv, pid, file, img: s.img.clone() });
    }

    /// On start: delete snapshots of windows that are gone or no longer minimized.
    fn clean_persisted(&self) {
        let Ok(dir) = std::fs::read_dir(snap_dir()) else { return };
        for f in dir.flatten() {
            let name = f.file_name().to_string_lossy().into_owned();
            if name == "encoding.part" { let _ = std::fs::remove_file(f.path()); continue; }
            if !name.ends_with(".png") { continue; }
            let p: Vec<&str> = name.trim_end_matches(".png").split('_').collect();
            if p.len() != 6 || !p.iter().all(|s| s.parse::<i64>().is_ok()) { continue; }
            let keep = p.len() == 6
                && match (p[0].parse::<isize>(), p[1].parse::<u32>()) {
                    (Ok(h), Ok(pid)) => {
                        let live = unsafe { IsWindow(hwnd_of(h)).as_bool() && IsIconic(hwnd_of(h)).as_bool() };
                        live && shell::window_pid(hwnd_of(h)) == pid
                    }
                    _ => false,
                };
            if !keep {
                let _ = std::fs::remove_file(f.path());
            }
        }
    }

    // -------------------------------------------------------------- playing

    /// Make sure the surface covers `area` (screen pixels).
    fn ensure_surface(&mut self, area: R) {
        let area = area.grow(2.0); // real shadow extents are already included
        let (w,h) = surface_size(area);
        let a = R { x: area.x.floor(), y: area.y.floor(), w: f64::from(w), h: f64::from(h) };
        self.prepare_renderer();
        if let Some(g) = self.gpu.as_mut() {
            if let Some(r) = &self.gpu_area {
                if r.x <= area.x && r.y <= area.y && r.right() >= area.right() && r.bottom() >= area.bottom() {
                    return;
                }
            }
            match g.set_area(a.x as i32, a.y as i32, w, h) {
                Ok(()) => {
                    self.gpu_area = Some(a);
                    return;
                }
                Err(e) => self.gpu_failed(&e),
            }
        }
        if let Some((_, r)) = &self.surface {
            if r.x <= area.x && r.y <= area.y && r.right() >= area.right() && r.bottom() >= area.bottom() {
                return;
            }
        }
        self.surface = Surface::new(w,h).map(|s| (s, a));
    }

    /// Render the mesh at progress p and push only its bounding box to the overlay.
    // Avoid retrying inside a gesture or repeatedly loading a broken driver.
    fn defer_gpu_retry(&mut self) {
        self.retry_gpu_at = Some(Instant::now()+Duration::from_secs(60));
        crate::gfx::release_idle_device();
    }

    /// Finish the current gesture on the CPU after device loss.
    fn gpu_failed(&mut self, e: &windows::core::Error) {
        log(&format!("GPU genie failed, falling back to the CPU: {e}"));
        let visible = self.gpu.as_ref().is_some_and(|g| unsafe { IsWindowVisible(g.hwnd).as_bool() });
        self.gpu = None;
        self.defer_gpu_retry();
        if let Some(a) = self.gpu_area.take() {
            self.surface = Surface::new(a.w as u32, a.h as u32).map(|s| (s, a));
        }
        if visible { crate::overlay::show_below_dock(self.hwnd); }
    }

    /// The window that shows the animation: the GPU overlay when that path works, else the layered one.
    fn overlay(&self) -> HWND {
        self.gpu.as_ref().map_or(self.hwnd, |g| g.hwnd)
    }

    /// Draw several windows at their own progress, back to front, all faded by `alpha`. The CPU fallback only
    /// draws the last (front) one: its rasterizer owns whole lines.
    fn draw_set(&mut self, set: &[(&Arc<Pixmap>, R, f64)], looks:&[Look], icon: R, alpha: f64, pour: Pour) -> (f64, f64) {
        let Some(&(img, win, p)) = set.last() else { return (0.0, 0.0) };
        let alpha = if set.len()==1 && is_contour(img) { alpha * (0.20 + 0.42*p) } else { alpha };
        let mesh_for=if self.zoom_in_flight {zoom_toward}else{shape_toward};
        if let (Some(g), Some(a)) = (self.gpu.as_mut(), self.gpu_area) {
            let t0 = Instant::now();
            let submitted = if set.len() == 1 {
                let k = looks[0].with_contact(icon, p);
                let mesh = mesh_for(win.grow(k.margin as f64), icon, p, pour);
                g.draw_many(&[(img, mesh.as_slice(), k)], (a.x,a.y), alpha as f32, pour != Pour::Down)
            } else {
                let looks: Vec<Look> = set.iter().zip(looks).map(|(&(_,_,p),k)| k.with_contact(icon, p)).collect();
                let rows: Vec<_> =
                    set.iter().zip(&looks).map(|(&(_, w, p), k)| mesh_for(w.grow(k.margin as f64), icon, p, pour)).collect();
                let meshes: Vec<(&Arc<Pixmap>, &[(f64, f64, f64)], Look)> =
                    set.iter().zip(&rows).zip(&looks).map(|((&(i, _, _), r), &k)| (i, r.as_slice(), k)).collect();
                g.draw_many(&meshes, (a.x, a.y), alpha as f32, pour != Pour::Down)
            };
            match submitted {
                Ok(()) => return (0.0, t0.elapsed().as_secs_f64() * 1e3),
                Err(e) => self.gpu_failed(&e),
            }
        }
        let rows = mesh_for(win, icon, p, pour);
        let Some((sf, area)) = self.surface.as_mut() else { return (0.0, 0.0) };
        let (mut l, mut r, mut t, mut b) = (f64::MAX, f64::MIN, f64::MAX, f64::MIN);
        if pour == Pour::Down {
            for &(a, c, _) in &rows {
                l = l.min(a);
                r = r.max(c);
            }
            (t, b) = (rows[0].2, rows[ROWS].2);
        } else {
            for &(top, bot, x) in &rows {
                t = t.min(top);
                b = b.max(bot);
                l = l.min(x);
                r = r.max(x);
            }
        }
        // bounding box in surface pixels, one pixel of slack for the antialiased edges
        let x0 = ((l - area.x).floor() as i32 - 1).clamp(0, sf.w as i32);
        let y0 = ((t - area.y).floor() as i32 - 1).clamp(0, sf.h as i32);
        let x1 = ((r - area.x).ceil() as i32 + 1).clamp(0, sf.w as i32);
        let y1 = ((b - area.y).ceil() as i32 + 1).clamp(0, sf.h as i32);
        let (bw, bh) = ((x1 - x0).max(1), (y1 - y0).max(1));
        let stride = sf.w as usize;
        let start = (y0 as usize * stride + x0 as usize) * 4;
        let bytes = sf.bytes();
        let t0 = Instant::now();
        if start < bytes.len() && pour == Pour::Down {
            raster(&mut bytes[start..], stride, area.x + x0 as f64, area.y + y0 as f64, bw as usize, bh as usize, &rows, img);
        } else if start<bytes.len() {
            raster_side(&mut bytes[start..],stride,area.x+x0 as f64,area.y+y0 as f64,bw as usize,bh as usize,&rows,img);
        }
        if let Some(region) = bytes.get_mut(start..) {
            Contact::new(icon, p).apply(region, stride, (area.x + x0 as f64, area.y + y0 as f64), bw as usize, bh as usize);
        }
        let t1 = Instant::now();
        let a8 = (alpha.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
        sf.present_part_alpha(self.hwnd, ((area.x as i32) + x0, (area.y as i32) + y0), (x0, y0), bw, bh, a8);
        ((t1 - t0).as_secs_f64() * 1e3, t1.elapsed().as_secs_f64() * 1e3)
    }

    fn arrive(&mut self, a: &mut Anim) {
        a.detail=None;
        a.finished = Some(Instant::now());
        if a.restore {
            if !a.initial_restore {
                a.prepare_undo();
            }
            self.complete_restore(a);
        } else {
            // Publish only once the animation actually reaches the Dock. A
            // quick reversal neither encodes a PNG nor contends with the UI.
            for it in &a.items {
                if it.pid==0 || shell::window_pid(hwnd_of(it.h))!=it.pid {continue;}
                let snap = Snap { pid:it.pid, cold:it.cold, minimized:true, img: it.img.clone(), rect: it.win, at: Instant::now() };
                // Reversing a restore never sampled a new window. Its original
                // PNG (or active encoder) is still authoritative, even when a
                // rear mesh was decoded at a smaller size for a group.
                if !a.initial_restore && !it.cold {
                    self.persist(hwnd_of(it.h), &snap);
                }
                self.snaps.insert(it.h, snap);
            }
            self.prune();
        }
    }

    fn reset_overlay(&mut self) {
        self.cancel_press();
        self.clear_warm();
        self.capture = None;
        self.click=None;
        self.pending=None;
        self.minimizes.clear();
        self.retry_gpu_at = None;
        unsafe {
            let _ = KillTimer(self.hwnd,TIMER_PENDING);
        }
        if let Some(mut a) = self.anim.take() {
            if a.finished.is_none() {
                self.start_operation(&mut a);
                self.arrive(&mut a);
            }
        }
        while let Some(job) = self.restores.pop_front() {
            if !switch::current(self.intent) { self.restores.clear(); break; }
            let wins = job.live();
            if let Some(&front) = wins.first() {
                self.intent=switch::claim();
                dispatch_restore(front,wins,self.intent);
            }
        }
        self.hide_overlay();
        unsafe { let _ = KillTimer(self.hwnd,TIMER_COOL); }
        self.gpu = None;
        self.gpu_tried = false;
        crate::gfx::release_idle_device();
    }

    fn hide_cover(&self) {
        unsafe {
            if !IsWindowVisible(self.hwnd).as_bool() { return; }
            let _ = ShowWindow(self.hwnd, SW_HIDE);
            // SW_HIDE retains the layered window's backing bitmap. Replace it
            // only after the compositor has taken over or the gesture ended.
            if let Some(mut blank) = Surface::new(1,1) {
                blank.bytes().fill(0);
                blank.present_alpha(self.hwnd,0,0,0);
            }
        }
    }

    fn hide_overlay(&mut self) {
        self.cover = None;
        self.last_overlay = Instant::now();
        self.hide_cover();
        unsafe {
            if let Some(g) = self.gpu.as_mut() {
                let _ = ShowWindow(g.hwnd, SW_HIDE);
                g.release_texture();
                g.release_buffers();
                SetTimer(self.hwnd,TIMER_COOL,710,None);
            }
        }
        self.gpu_area = None; // set_area rebuilds the buffers for the next animation
        self.surface = None;
    }

    /// One window; both rects in screen pixels. False if the overlay is busy.
    #[cfg(test)]
    fn play(&mut self, key: isize, img: Arc<Pixmap>, win: R, icon: R, restore: bool, started: Then, done: Then, pour: Pour) -> bool {
        self.play_set(vec![Item { h: key, pid:shell::window_pid(hwnd_of(key)), img, cold:false, win, delay: 0.0 }], icon, restore, started, done, pour)
    }

    /// Several windows, back to front. Minimizing, the front one leaves first; restoring, it arrives last, so
    /// it ends up on top.
    fn play_set(&mut self, mut items: Vec<Item>, icon: R, restore: bool, started: Then, done: Then, pour: Pour) -> bool {
        if self.paused || items.is_empty() || (crate::game::active() && items.iter().any(|i|i.win.crosses(icon))) {
            return false;
        }
        if self.cover.is_some() { self.hide_overlay(); }
        if self.anim.as_ref().is_some_and(|a| a.finished.is_some()) {
            // the last one is only dissolving into its window: cut that short rather than skip this one
            self.finish_dissolve(None);
        }
        if self.anim.is_some() {
            return false;
        }
        let n = items.len();
        let step = stagger_step(n);
        for (i, it) in items.iter_mut().enumerate() {
            it.delay = step * if restore { i } else { n - 1 - i } as f64;
        }
        if self.retry_gpu_at.is_some_and(|at|Instant::now()>=at) {
            self.retry_gpu_at = None;
            self.gpu_tried = false;
        }
        // Adapt the v49.8 per-window bounds to a moving Dock target. Query
        // DPI, work area and corner style once, even for a 240 Hz gesture.
        let looks:Vec<_>=items.iter().map(|it|look_of(it.win)).collect();
        let area = frame_bounds(icon,items.iter().zip(&looks).map(|(it,k)|(it.win,k.margin)));
        unsafe{let _=KillTimer(self.hwnd,TIMER_COOL);}
        self.ensure_surface(area);
        self.zoom_in_flight=self.simple_zoom;
        let duration=if restore {self.secs.1}else{self.secs.0};
        let mut head=Playhead::new();
        let timing=next_vblank();
        let period=timing.map_or(1./60.,|(_,p)|p.clamp(1./500.,1./30.));
        head.frame=period;
        // A restore has no real window to cover. Its first image already
        // emerges from the icon. A minimize starts with one opaque cover.
        if restore {head.time=period.min(duration*0.12);}
        let set:Vec<_>=items.iter().map(|it|{
            let p=if restore{1.-((head.time-it.delay)/duration).clamp(0.,1.)}else{0.};
            (&it.img,it.win,p)
        }).collect();
        self.draw_set(&set,&looks,icon,1.,pour);
        crate::overlay::show_below_dock(self.overlay());
        self.anim = Some(Anim {
            head, initial_restore: restore, detail:None,
            reverse_windows: match &started {
                Then::Minimize(wins) => wins.iter().copied()
                    .filter(|&h| !unsafe { IsIconic(h) }.as_bool())
                    .map(|h| (h, shell::window_pid(h))).collect(),
                _ => match &done {
                    Then::Restore(_,wins)=>wins.iter().copied().map(|h|(h,shell::window_pid(h))).collect(),
                    _=>Vec::new()
                },
            },
            items, looks, icon, pour, restore, duration, frame: 0, landing:Default::default(),
            start: Instant::now(), vsync: next_vblank().map(|(v,_)|(v,v)), started, done, finished: None, shown: None, stats: Stats::default(),
        });
        true
    }

    fn finish_dissolve(&mut self, target: Option<isize>) {
        let Some(mut a) = self.anim.take() else { return };
        a.detail = None;
        // A cancelled restore may still be holding the only valid image of an
        // iconic HWND. Return its existing Arc to the bounded minimized cache.
        // No replay, PNG write, resample or foreground request on this path.
        let mut keep_front = a.restore;
        for it in a.items.into_iter().rev() {
            let h = hwnd_of(it.h);
            if it.pid == 0 || shell::window_pid(h) != it.pid { continue; }
            let minimized = unsafe { IsIconic(h).as_bool() };
            // The renderer can finish before a slow owner accepts Restore.
            // Preserve its saved pixels until the real window is out of the Dock.
            if a.restore && a.finished.is_some() && !minimized && unsafe { IsWindowVisible(h).as_bool() } {
                forget(it.h);
            }
            if is_contour(&it.img) { continue; }
            if !minimized {
                if !keep_front || target.is_some_and(|k| k != it.h) { continue; }
                keep_front = false;
            }
            self.snaps.insert(it.h, Snap {
                pid: it.pid, cold: it.cold, minimized, img: it.img, rect: it.win, at: Instant::now(),
            });
        }
        if self.cover.is_none() { self.hide_overlay(); }
        self.prune();
    }

    pub fn reverse_click(&mut self, wins: &[HWND]) -> bool {
        if self.busy() && !switch::current(self.intent) {
            self.cancel_obsolete();
            return false;
        }
        if let Some(job)=self.click.take(){
            if job.matches(wins){return true;}
        }
        if let Some(n) = self.minimizes.iter().position(|j| wins.contains(&j.h)) {
            self.minimizes.remove(n);
            return true;
        }
        // A second toggle while waiting cancels that request, not the active window.
        if let Some(n) = self.restores.iter().position(|j| j.wins.iter().any(|(h,_)| wins.contains(h))) {
            self.restores.remove(n);
            return true;
        }
        let Some(a) = self.anim.as_mut() else { return false };
        let Some(target)=a.items.iter().rev().find(|it| wins.contains(&hwnd_of(it.h)) &&
            ((cfg!(test) && it.h==0) || (it.pid!=0 && shell::window_pid(hwnd_of(it.h))==it.pid))) else {return false;};
        if a.restore && !self.restores.is_empty() {
            // A -> B -> A reselects the visible endpoint. It must neither
            // reverse A into the Dock nor let the cancelled B take focus.
            self.restores.clear();
            self.minimizes.clear();
            if a.finished.is_some() && !matches!(a.done, Then::Restore(..)) {
                let h = hwnd_of(target.h);
                self.yield_to_switch(h);
                dispatch_restore(h, vec![h], self.intent);
            }
            return true;
        }
        if a.finished.is_some() {
            // A click during the dissolve belongs to the newly visible window.
            // Keep its image for the next minimize, even before foreground capture.
            if a.restore {
                if !a.initial_restore && matches!(a.done, Then::Restore(..)) {
                    // The original minimize is still queued. A third click
                    // cancels only its pending undo, not another window.
                    self.finish_dissolve(None);
                    return true;
                }
                let h=hwnd_of(target.h);
                if target.pid!=0 && unsafe { IsIconic(h).as_bool() || GetForegroundWindow()!=h } {
                    // The application may take a few more compositor ticks to
                    // acknowledge Restore. Remember one toggle only, never
                    // minimize a different app if the user has switched again.
                    self.minimizes.clear();
                    self.minimizes.push_back(WaitingMinimize{h,pid:target.pid,others:Vec::new(),
                        icon:a.icon,pour:a.pour,at:Instant::now(),awaiting_restore:true});
                    return true;
                }
                self.finish_dissolve(None);
            }
            return false;
        }
        a.head.reverse();
        a.restore = !a.restore;
        // The real windows stay minimized until a restore reaches its endpoint.
        // If a click cancels a minimize before it even starts, leave the real windows alone.
        if a.restore && matches!(a.started, Then::Minimize(_)) {
            self.anim = None;
            self.hide_overlay();
        }
        true
    }

    fn request_overlay(&mut self) {
        if let Some(a)=self.anim.as_mut().filter(|a|a.finished.is_none()) {
            let delay=a.items.iter().map(|it|it.delay).fold(0.,f64::max);
            a.head.finish_soon(a.duration+delay);
        }
    }

    fn defer_minimize(&mut self, h: HWND, members: &[HWND], icon: R, pour: Pour) -> bool {
        let pid = shell::window_pid(h);
        if pid == 0 || self.paused { return false; }
        if members == [h] && self.minimizes.iter().any(|j| j.h == h && j.pid == pid && j.others.is_empty()) {return true;}
        let others = members.iter().copied().filter(|w| *w != h)
            .map(|w| (w,shell::window_pid(w))).filter(|&(_,p)|p!=0).collect();
        // Only one foreground window can still be eligible when we take
        // the next frame. Never replay a stale minimize after cycling back.
        self.minimizes.clear();
        self.request_overlay();
        self.minimizes.push_back(WaitingMinimize { h, pid, icon, pour, others, at: Instant::now(),awaiting_restore:false });
        true
    }

    /// The first image is already submitted by play_set. Do not enqueue
    /// duplicate full-screen frames while waiting for the first compositor tick.
    pub fn frame(&mut self) {
        if self.cover.is_some() { self.poll_cover(); return; }
        if self.busy() && !switch::current(self.intent) {
            self.cancel_obsolete();
            return;
        }
        self.accept_click();
        if !self.restores.is_empty() && self.wait_for_backing_window() {
            return;
        }
        if !self.minimizes.is_empty() && self.anim.as_ref().is_none_or(|a| a.finished.is_some()) {
            while let Some(job) = self.minimizes.pop_front() {
                let h = job.h;
                if shell::window_pid(h) != job.pid { continue; }
                let iconic = unsafe { IsIconic(h) }.as_bool();
                if self.paused || job.icon.blocked() || crate::game::on_game_display(h){continue;}
                if iconic || unsafe { GetForegroundWindow() } != h {
                    if job.awaiting_restore && job.at.elapsed().as_secs_f64()<RESTORE_WAIT_MAX
                        && self.anim.as_ref().is_some_and(|a|a.restore && a.shown.is_none_or(|t|t.elapsed().as_millis()<100)){
                        self.minimizes.push_front(job);
                        break;
                    }
                    continue;
                }
                if job.at.elapsed() > Duration::from_secs_f64((self.secs.0.max(self.secs.1)*4.+0.5).clamp(2.5,5.)) { continue; }
                let mut wins = vec![h];
                wins.extend(job.others.into_iter().filter_map(|(w,pid)|
                    (pid!=0 && shell::window_pid(w)==pid && unsafe { IsWindowVisible(w).as_bool() && !IsIconic(w).as_bool() }
                        && !crate::game::on_game_display(w)).then_some(w)));
                self.minimize_from_dock(h, wins, job.icon, job.pour);
                break;
            }
        }
        let Some(mut a) = self.anim.take() else { return };
        if let Some(f) = a.finished {
            if !a.restore {
                self.hide_overlay(); // already inside the icon
                return;
            }
            // wait (without blocking) until the window is out of the dock, let it paint, then dissolve
            if matches!(a.done, Then::Restore(..)) && !self.complete_restore(&mut a) {
                self.anim = Some(a);
                return;
            }
            let fade = a.reveal_phase(f, false);
            if fade >= RESTORE_FADE {
                self.anim = Some(a);
                self.finish_dissolve(None);
                return;
            }
            if fade > 0.0 {
                let set: Vec<(&Arc<Pixmap>, R, f64)> = a.items.iter().map(|it| (&it.img, it.win, 0.0)).collect();
                self.draw_set(&set, &a.looks, a.icon, 1.0 - smooth(fade / RESTORE_FADE), a.pour);
            }
            self.anim = Some(a);
            return;
        }
        if let Some(detail)=&a.detail{detail.update(&mut a.items);}
        a.frame += 1;
        if a.frame==1 {
            LOOP.with(|c| c.set((0.0, 0.0, 0)));
            self.anim=Some(a);
            return;
        }
        if a.frame==2 {
            // The owner loop has now submitted and awaited a composition tick.
            if self.gpu.is_some(){self.hide_cover();}
            self.start_operation(&mut a);
        }
        let elapsed = if let Some((first,last))=a.vsync {
            if let Some((v,per))=next_vblank(){
                let v=if v < last+per*0.5 {last+per}else{v};
                a.vsync=Some((first,v));
                v-first
            }else{
                a.vsync=None;
                a.start.elapsed().as_secs_f64()
            }
        }else{a.start.elapsed().as_secs_f64()};
        let last = a.items.iter().map(|it| it.delay).fold(0.0, f64::max);
        let arrived = a.head.present(elapsed, a.duration + last);
        let elapsed = a.head.time;
        let mut frames = a.items.iter().map(|it| {
            let ti = ((elapsed-it.delay)/a.duration).clamp(0.,1.);
            (&it.img,it.win,if a.initial_restore {1.-ti} else {ti})
        });
        let (rt,pt) = if a.items.len() == 1 {
            self.draw_set(&[frames.next().unwrap()],&a.looks,a.icon,1.,a.pour)
        } else {
            self.draw_set(&frames.collect::<Vec<_>>(),&a.looks,a.icon,1.,a.pour)
        };
        if trace_motion() {
            let st = &mut a.stats;
            let now = Instant::now();
            if let Some(l) = st.last {
                let g = (now - l).as_secs_f64() * 1e3;
                st.frames += 1;
                st.gap_sum += g;
                st.gap_max = st.gap_max.max(g);
            }
            st.last = Some(now);
            st.raster += rt;
            st.present += pt;
        }
        if arrived {
            self.arrive(&mut a);
            let st = &a.stats;
            if st.frames > 0 && trace_motion() {
                let n = st.frames as f64;
                let avg = st.gap_sum / n;
                log(&format!(
                    "{} {}x {:.0}x{:.0}: {} frames, interval avg {avg:.1} ms max {:.1} ms, raster {:.2} ms, present {:.2} ms, dock {:.2} ms, flush {:.2} ms, on battery {}",
                    if a.restore { "restore" } else { "minimize" }, a.items.len(), a.items.last().map_or(0.0, |i| i.win.w), a.items.last().map_or(0.0, |i| i.win.h), st.frames, st.gap_max,
                    st.raster / (n + 1.0), st.present / (n + 1.0), LOOP.with(|c| { let (d, _, k) = c.get(); d / k.max(1) as f64 }), LOOP.with(|c| { let (_, f, k) = c.get(); f / k.max(1) as f64 }), on_battery()
                ));
            }
        }
        self.anim = Some(a);
    }

    /// Minimize started by the dock: put the fresh snapshot on screen first, then minimize under it.
    /// Every open window of the app gets its own genie: the front one from the screen, the others (covered,
    /// at least in part) read from DWM with PrintWindow. A window that cannot be read just minimizes.
    pub fn minimize_from_dock(&mut self, h: HWND, wins: Vec<HWND>, icon: R, pour: Pour) {
        self.new_intent();
        if self.paused || icon.blocked() || wins.iter().copied().any(crate::game::on_game_display) ||
            !wins.contains(&h) || unsafe { IsIconic(h) }.as_bool() {
            minimize_all(&wins);
            return;
        }
        if self.anim.as_ref().is_some_and(|a| a.finished.is_some()) {
            self.finish_dissolve(Some(h.0 as isize));
        }
        if self.anim.is_some() && self.defer_minimize(h, &wins, icon, pour) {
            return;
        }
        self.warm_device();
        if self.prepare_click(h,&wins,icon,pour){
            self.accept_click();
            return;
        }
        self.begin_minimize(h,wins,icon,pour,Vec::new());
    }

    fn begin_minimize(&mut self,h:HWND,wins:Vec<HWND>,icon:R,pour:Pour,pictures:Vec<(isize,Pixmap,R)>){
        let open: Vec<HWND> = wins.iter().copied().filter(|&w| unsafe { IsWindowVisible(w).as_bool() && !IsIconic(w).as_bool() }).collect();
        let others: Vec<isize> = open.iter().filter(|&&w| w != h).map(|w| w.0 as isize).collect();
        let mut got: HashMap<isize, (Arc<Pixmap>, R)> = HashMap::new();
        for (k,img,rect) in pictures{got.insert(k,(Arc::new(img),rect));}
        // A cached frame is useful only as a short fallback, never as a
        // replacement for an unrelated or much older foreground.
        if !got.contains_key(&(h.0 as isize)) {
            if let Some(s) = self.snaps.get(&(h.0 as isize)).filter(|s| source::reusable(s,h,true)) {
                got.insert(h.0 as isize,(s.img.clone(),s.rect));
            }
        }
        // a window DWM could not give back (covered Chrome draws nothing): the snapshot from when it was last
        // in front, if it has not moved since
        for &k in &others {
            if got.contains_key(&k) {
                continue;
            }
            if let Some(s) = self.snaps.get(&k).filter(|s| source::reusable(s,hwnd_of(k),false)) {
                got.insert(k, (s.img.clone(), s.rect));
            }
        }
        // back to front, the window in front last
        let z_order=front_first(&open);
        let mut order = z_order.clone();
        order.retain(|&w| w != h);
        order.reverse();
        order.push(h);
        let mut items = Vec::new();
        for w in order {
            let k = w.0 as isize;
            if let Some((img, rect)) = got.remove(&k) {
                let snap = Snap { pid:shell::window_pid(w), cold:false, minimized:false, img: img.clone(), rect, at: Instant::now() };
                let pid=snap.pid;
                self.snaps.insert(k, snap);
                items.push(Item { h: k, pid, img, cold:false, win: rect, delay: 0.0 });
            } else {
                // An invalid old source must not come back on the next restore.
                self.snaps.remove(&k);
                forget(k);
            }
        }
        for w in z_order.into_iter().rev() {
            self.stack_seq += 1;
            self.stack.insert(w.0 as isize, self.stack_seq);
        }
        self.prune();
        if !self.play_set(items, icon, false, Then::Minimize(open.clone()), Then::Nothing, pour) {
            minimize_all(&open);
        }
    }

    /// Plays the window coming out of the dock, then restores it. Restores at once if there is no snapshot.
    /// Every minimized window of the app comes out with its own genie, the front one last (on top).
    pub fn restore(&mut self, front: HWND, minimized: Vec<HWND>, icon: R, pour: Pour) {
        self.click=None;
        if self.paused || icon.blocked() || crate::game::on_game_display(front) ||
            minimized.iter().copied().any(crate::game::on_game_display){
            self.new_intent();
            dispatch_restore(front,minimized,self.intent);
            return;
        }
        if self.cover.is_some() && switch::current(self.intent) {
            // A previous switch is still covering a slow client. Transfer
            // its remaining budget without a blank frame or a new deadline.
            self.yield_to_switch(front);
            dispatch_restore(front,minimized,self.intent);
            return;
        }
        // A finished mesh is not proof that its owner has processed Restore.
        // Keep that worker alive to provide a backing window for the next mesh.
        let landing = switch::current(self.intent)
            && self.anim.as_ref().is_some_and(|a| a.restore && a.finished.is_some());
        if !landing { self.new_intent(); }
        if let Some(a) = self.anim.as_ref().filter(|a| landing || a.finished.is_none()) {
            let requested = if minimized.is_empty() { std::slice::from_ref(&front) } else { &minimized };
            if requested.len()==1 && a.items.len()==1 && a.items[0].h==requested[0].0 as isize {
                if !a.restore { self.reverse_click(requested); }
                return;
            }
            self.restores.retain(|job|job.wins.iter().any(|&(win,pid)|shell::window_pid(win)==pid));
            let wins: Vec<_> = requested.iter().copied()
                .filter(|h| !self.restores.iter().any(|j| j.wins.iter().any(|entry| entry.0==*h)))
                .map(|h| (h,shell::window_pid(h))).filter(|v| v.1!=0).collect();
            if !wins.is_empty() {
                if landing { switch::backing_only(self.intent); }
                self.minimizes.clear();
                // One next visual transition, regardless of click rate.
                // Honour earlier distinct restore actions without enqueuing
                // more half-second overlays or a late foreground request.
                while let Some(old)=self.restores.pop_front(){
                    switch::background(old.live());
                }
                self.restores.push_back(WaitingRestore { wins,icon,pour });
                self.request_overlay();
            }
            return;
        }
        self.warm_device();
        self.minimizes.retain(|j| j.h != front && !minimized.contains(&j.h));
        // back to front as they went into the dock (unknown ones at the back); the front one returns last and
        // gets the focus. restore_all brings them back in this same order, each on top of the one before.
        let mut order: Vec<HWND> = minimized.clone();
        if order.is_empty() {
            order.push(front);
        }
        order.sort_by_key(|w| (self.stack.get(&(w.0 as isize)).copied().unwrap_or(0), *w==front));
        for w in &order {
            self.stack.remove(&(w.0 as isize));
        }
        let front = *order.last().unwrap();
        let then = Then::Restore(front, order.iter().rev().copied().collect());
        let rear_limit=group::pixels(order.len().saturating_sub(1));
        let ready = if order.len() == 1 {
            self.take_pressed_detail(front)
        } else { None };
        let mut jobs=Vec::new();
        let mut items = Vec::new();
        for w in order {
            let key = w.0 as isize;
            let limit=if w==front {usize::MAX}else{rear_limit};
            let mut snap=self.snaps.remove(&key).filter(|s|source::restorable(s,w));
            if ready.is_none() && snap.as_ref().is_none_or(|s|s.cold) {
                if let Some(record)=archive::Record::lookup(w,limit,snap.as_ref()){
                    if snap.is_none(){snap=Some(record.preview());}
                    jobs.push(record);
                }
            }
            if let Some(s)=snap{
                items.push(Item{h:key,pid:s.pid,img:s.img,cold:s.cold,win:s.rect,delay:0.});
            }
        }
        if items.is_empty() && !self.paused {
            if let Some(s) = window_contour(front) {
                items.push(Item { h:front.0 as isize, pid:s.pid, img:s.img, cold:s.cold, win:s.rect, delay:0.0 });
            }
        }
        if self.paused || items.is_empty() || (crate::game::active() && items.iter().any(|i| i.win.crosses(icon))) {
            then.run(self.intent);
            return;
        }
        // Overlap PNG decode with surface setup and the first tiny frame.
        // A rejected transition drops the receiver and cancels pending reads.
        // A completed press already has the pixels. Avoid allocating and
        // uploading a temporary texture for just the first presentation.
        if let Some(detail) = &ready { detail.update(&mut items); }
        let detail = ready.or_else(|| {
            archive::Detail::start(jobs, || self.retire_before_pixels(Instant::now(), None))
        });
        if !self.play_set(items, icon, true, Then::Nothing, then.clone(), pour) {
            log("restore could not start after admission");
            then.run(self.intent);
        }else if let Some(a)=&mut self.anim{
            a.detail=detail;
        }
    }

    pub fn on_foreground_or_moved(&mut self, h: HWND) {
        if self.paused || h.0.is_null() || crate::is_desktop(h) || crate::game::on_game_display(h) { return; }
        // A restore doesn't move the window. Reuse its existing snapshot until
        // the regular refresh, but do capture new clients once motion settles.
        // Explorer may foreground several clients before returning to the
        // original one. Their existing previews stay valid during this switch.
        if crate::desktop_slide::active() && crate::desktop_slide::participant(h) {return;}
        // During Alt+Tab and Stage transitions only the final foreground
        // window is useful. Keep one intent, without a list or extra workers.
        let pid=shell::window_pid(h);
        if pid==0 || pid==std::process::id(){return;}
        let now = Instant::now();
        let due = self.preview_pace.deadline(now);
        self.pending = Some((due, h.0 as isize, pid));
        unsafe { SetTimer(self.hwnd, TIMER_PENDING, (due-now).as_millis() as u32, None); }
    }

    pub fn handle(&mut self, e: GenieEv) {
        match e {
            GenieEv::Timer(TIMER_PRESS) => self.cancel_press(),
            GenieEv::Timer(TIMER_WARM) => self.clear_warm(),
            GenieEv::Timer(TIMER_CAPTURE) => {
                if self.paused { return; }
                // A lost completion message must not block all future captures.
                if self.capture.is_some() && self.capture_at.elapsed().as_secs() >= 6 {
                    self.capture = None;
                }
                use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
                let mut input = LASTINPUTINFO { cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32, ..Default::default() };
                let h = unsafe { GetForegroundWindow() };
                let idle = unsafe {
                    GetLastInputInfo(&mut input).as_bool()
                        && windows::Win32::System::SystemInformation::GetTickCount().wrapping_sub(input.dwTime) > 8_000
                };
                if !idle { self.heap_cooled = false; }
                if !self.busy() && self.press.is_none() && self.read_ahead.is_none() && self.last_overlay.elapsed() > Duration::from_secs(5) {
                    if self.gpu.take().is_some() {
                        self.gpu_tried = false;
                        self.gpu_area = None;
                        crate::gfx::release_idle_device();
                    }
                    let pressure=under_memory_pressure();
                    // Typing in a restored window must not pin a full-size image indefinitely.
                    self.sweep_previews(h, Instant::now(), idle, pressure);
                    // Revisit completed asynchronous writes even if no further
                    // windows have been minimized since the previous animation.
                    if self.snaps.len() > 1 { self.prune(); }
                    // Only reduce a frame whose exact full-size PNG was published.
                    // Retain a fallback for external deletion or read failure.
                    for (&key,snap) in self.snaps.iter_mut() {
                        if hwnd_of(key)==h || snap.cold || snap.at.elapsed().as_secs() < (if pressure || idle { 4 } else { 8 }) ||
                            snap.img.data().len()<640*1024 || Arc::strong_count(&snap.img)!=1 {continue;}
                        let Ok(mut writes)=WRITES.try_lock() else {break};
                        if !writes.durable(key,&snap.img){continue;}
                        writes.published.remove(&key);
                        drop(writes);
                        if let Some(img)=cold_frame(&snap.img) {
                            snap.img=Arc::new(img);
                            snap.cold=true;
                        }
                        break;
                    }
                    // Large scratch buffers can be idle even as the user types in
                    // another app. Compact only free spans and rate-limit this work.
                    // Never evict live pages or set a working set limit.
                    if !self.heap_cooled && self.capture.is_none() && !crate::switcher::active()
                        && self.heap_pass.is_none_or(|t| t.elapsed().as_secs() >= if idle { 15 } else { 24 })
                    {
                        self.heap_cooled = idle;
                        self.heap_pass = Some(Instant::now());
                        crate::dock::release_unused_icons();
                        crate::gfx::release_idle_caches();
                        // Let COM retire servers reporting no live objects. Preserve its
                        // delay for multi-threaded servers and never unload DLLs by hand.
                        unsafe { windows::Win32::System::Com::CoFreeUnusedLibrariesEx(30_000,0); }
                        let _ = release_free_heap();
                    }
                }
                // One fallback per settled foreground, plus an exact capture
                // on a deliberate click. Never poll a busy client for pixels.
            }
            GenieEv::Timer(TIMER_PENDING) => {
                unsafe{let _=KillTimer(self.hwnd,TIMER_PENDING);}
                let Some((due,key,pid))=self.pending.take() else{return;};
                let h=hwnd_of(key);
                if self.paused || unsafe{GetForegroundWindow()}!=h || shell::window_pid(h)!=pid {return;}
                if crate::desktop_slide::active() && crate::desktop_slide::participant(h){return;}
                if self.busy() || self.press.is_some() || self.capture.is_some() || crate::stage::animating() || crate::stage::switching() ||
                    crate::desktop_slide::active() || crate::switcher::active() || Instant::now()<due {
                    self.pending=Some((due,key,pid));
                    unsafe{SetTimer(self.hwnd,TIMER_PENDING,190,None);}
                }else{
                    self.capture(h);
                }
            }
            GenieEv::Timer(TIMER_COOL) => {
                if !self.busy() && self.last_overlay.elapsed() < Duration::from_millis(4200) {
                    if let Some(g)=self.gpu.as_mut(){g.trim_idle();}
                    self.gpu_area=None;
                    unsafe{SetTimer(self.hwnd,TIMER_COOL,3600,None);}
                    return;
                }
                unsafe { let _ = KillTimer(self.hwnd,TIMER_COOL); }
                if !self.busy() && self.gpu.take().is_some() {
                    self.gpu_tried = false;
                    self.gpu_area = None;
                    crate::gfx::release_idle_device();
                }
            }
            GenieEv::Timer(_) => {}
            GenieEv::Captured(id) => self.captured(id),
            GenieEv::Display => self.reset_overlay(),
        }
    }
}

#[cfg(test)]
mod shape_tests {
    use super::*;
    #[test]
    #[ignore]
    fn hidden_peak_probe() {
        #[link(name="psapi")]
        unsafe extern "system" {
            fn GetProcessMemoryInfo(h: isize, buf: *mut usize, size: u32) -> i32;
        }
        fn sample(stage: &str) {
            let mut m = [0usize; 10]; // x64 PROCESS_MEMORY_COUNTERS_EX
            assert_ne!(unsafe { GetProcessMemoryInfo(-1, m.as_mut_ptr(), 80) },0);
            println!("{stage} WS {:.2} peak {:.2} private {:.2}",m[2] as f64/1048576.,m[1] as f64/1048576.,m[9] as f64/1048576.);
        }
        sample("base");
        let mut pix = Pixmap::new(1920,978).unwrap();
        pix.fill(tiny_skia::Color::WHITE);
        let img = Arc::new(pix);
        let win = R{x:0.,y:0.,w:1920.,h:978.};
        let icon = R{x:1200.,y:1000.,w:50.,h:50.};
        sample("snapshot");
        let mut g = Gpu::new().unwrap();
        sample("device");
        for _ in 0..2 {
            g.set_area(0,0,1920,1050).unwrap();
            sample("buffers");
            for i in 0..45 {
                g.draw(&img,&shape(win,icon,i as f64/45.),(0.,0.),1.).unwrap();
            }
            sample("draw");
            g.release_texture();
            g.release_buffers();
            sample("hidden");
        }
        drop(g);
        drop(img);
        crate::gfx::release_idle_device();
        std::thread::sleep(Duration::from_millis(300));
        sample("idle");
    }

    #[test]
    #[ignore = "interactive display only: samples green test pixels via GetPixel"]
    fn minimize_underlay_live() {
        // A solid layered tile behind the overlay must appear once and never
        // disappear again as the window starts moving. Do not touch user windows.
        unsafe {
            let mut g=Genie::new();
            let tile=create_overlay();
            let mut back=Surface::new(160,120).unwrap();
            back.pixmap().fill(tiny_skia::Color::from_rgba8(20,220,20,255));
            back.present(tile,180,160);
            let _=ShowWindow(tile,SW_SHOWNOACTIVATE);
            let flush=||windows::Win32::Graphics::Dwm::DwmFlush().unwrap();
            let visible=||{
                let dc=GetDC(HWND::default());
                let rgb=GetPixel(dc,250,198).0;
                ReleaseDC(HWND::default(),dc);
                ((rgb>>8)&255)>185 && (rgb&255)<60
            };
            flush();
            assert!(visible());
            let win=R{x:140.,y:130.,w:260.,h:190.};
            let icon=R{x:330.,y:470.,w:40.,h:40.};
            let mut image=Pixmap::new(260,190).unwrap();
            image.fill(tiny_skia::Color::from_rgba8(60,60,220,255));
            let img=Arc::new(image);
            for pass in 0..2 {
                assert!(g.play(0,img.clone(),win,icon,false,Then::Nothing,Then::Nothing,Pour::Down));
                assert!(IsWindowVisible(g.overlay()).as_bool());
                let mut revealed=false;
                let mut frames=0;
                while g.busy() && frames<300 {
                    g.frame();
                    flush();
                    let now=visible();
                    if frames<3 {assert!(!now,"exposed before motion");}
                    assert!(!revealed || now,"tile flashed on frame {frames}");
                    revealed|=now;
                    frames+=1;
                }
                assert!(revealed && !g.busy());
                eprintln!("underlay pass={pass} frames={frames} gpu={}",g.gpu.is_some());
            }
            g.reset_overlay();
            let _=DestroyWindow(tile);
            let _=DestroyWindow(g.hwnd);
        }
    }

    #[test]
    #[ignore = "isolated test windows and compositor"]
    fn overlapping_minimize_live() {
        let _desktop = crate::desktop_tests::Desktop::isolated();
        unsafe {
            let mut g = Genie::new();
            let h = CreateWindowExW(WS_EX_TOOLWINDOW,w!("STATIC"),w!("Queue probe"),WS_POPUP,
                50,50,300,200,HWND::default(),HMENU::default(),GetModuleHandleW(None).unwrap(),None).unwrap();
            let _ = ShowWindow(h,SW_SHOWMINNOACTIVE);
            let key = h.0 as isize;
            let win = R{x:50.,y:50.,w:300.,h:200.};
            let icon = R{x:250.,y:450.,w:44.,h:44.};
            let img = Pixmap::new(300,200).unwrap();
            g.store(key,img.clone(),win);
            for _ in 0..100 { assert!(g.defer_minimize(h,&[h],icon,Pour::Down)); }
            assert_eq!(g.minimizes.len(),1);
            // A native minimize (e.g. after losing focus) invalidates a
            // pending Dock action instead of replaying it on the desktop.
            g.frame();
            assert!(!g.busy());
            assert!(g.defer_minimize(h,&[h],icon,Pour::Down));
            assert!(g.reverse_click(&[h]) && g.minimizes.is_empty());
            assert!(g.defer_minimize(h,&[h],icon,Pour::Down));
            let _ = DestroyWindow(h);
            g.frame();
            assert!(!g.busy());
            forget(key);
            let _ = DestroyWindow(g.hwnd);
        }
    }

    #[test]
    #[ignore = "synthetic restore target and DWM on a private desktop"]
    fn queued_restore_keeps_snapshot() {
        let _desktop=crate::desktop_tests::Desktop::isolated();
        unsafe {
            let mut g=Genie::new();
            let h=CreateWindowExW(WS_EX_TOOLWINDOW,w!("STATIC"),w!("Restore test"),WS_POPUP,
                50,50,300,200,HWND::default(),HMENU::default(),GetModuleHandleW(None).unwrap(),None).unwrap();
            let _=ShowWindow(h,SW_SHOWMINNOACTIVE);
            assert!(IsIconic(h).as_bool());
            let key=h.0 as isize;
            let win=R{x:50.,y:50.,w:300.,h:200.};
            let icon=R{x:250.,y:450.,w:44.,h:44.};
            g.store(key,Pixmap::new(300,200).unwrap(),win);
            assert!(g.play(0,Arc::new(Pixmap::new(300,200).unwrap()),win,icon,false,Then::Nothing,Then::Nothing,Pour::Down));
            for _ in 0..100 {g.restore(h,vec![h],icon,Pour::Down);}
            assert_eq!(g.restores.len(),1);
            assert!(g.snaps.contains_key(&key));
            g.anim.as_mut().unwrap().finished=Some(Instant::now());
            g.frame();
            let a=g.anim.as_ref().unwrap();
            assert!(a.restore && a.items[0].h==key && g.restores.is_empty());
            assert!(g.reverse_click(&[h]));
            g.restore(h,vec![h],icon,Pour::Down);
            assert!(g.anim.as_ref().unwrap().restore);
            g.anim=None;
            g.hide_overlay();
            let _=DestroyWindow(h);
            let _=DestroyWindow(g.hwnd);
        }
    }

    #[test]
    #[ignore = "synthetic pair on an isolated desktop"]
    fn restore_pair_live(){
        let _desktop=crate::desktop_tests::Desktop::isolated();
        unsafe{
            let mut g=Genie::new();
            let icon=R{x:320.,y:540.,w:44.,h:44.};
            let windows=[80,460].map(|x|CreateWindowExW(WS_EX_TOOLWINDOW,w!("STATIC"),w!("Restore probe"),
                WS_OVERLAPPEDWINDOW,x,120,320,220,HWND::default(),HMENU::default(),GetModuleHandleW(None).unwrap(),None).unwrap());
            for round in 0..3 {
                for (i,h) in windows.into_iter().enumerate() {
                    let _=ShowWindow(h,SW_SHOWMINNOACTIVE);
                    assert!(IsIconic(h).as_bool());
                    let mut img=Pixmap::new(320,220).unwrap();
                    img.fill(tiny_skia::Color::from_rgba8(204,132,54,255));
                    g.store(h.0 as isize,img,R{x:80.+380.*i as f64,y:120.,w:320.,h:220.});
                    for _ in 0..20 {g.restore(h,vec![h],icon,Pour::Down);}
                }
                assert_eq!(g.restores.len(),1);
                let start=Instant::now();
                let mut frames=[0,0];
                let mut last=[None,None];
                let mut worst=[0u128;2];
                while g.busy() && start.elapsed()<Duration::from_secs(6) {
                    let mut m=MSG::default();
                    while PeekMessageW(&mut m,HWND::default(),0,0,PM_REMOVE).as_bool(){
                        let _=TranslateMessage(&m);
                        DispatchMessageW(&m);
                    }
                    g.frame();
                    if let Some(a)=&g.anim {
                        if a.restore && a.finished.is_none(){
                            let i=windows.iter().position(|h|h.0 as isize==a.items[0].h).unwrap();
                            let now = Instant::now();
                            if let Some(prev) = last[i].replace(now) {
                                worst[i] = worst[i].max(now.duration_since(prev).as_micros());
                            }
                            frames[i]+=1;
                        }
                    }
                    let _=windows::Win32::Graphics::Dwm::DwmFlush();
                }
                println!("round {round} frames {frames:?}, max gaps us {worst:?}, {:?}",start.elapsed());
                assert!(!g.busy() && frames.iter().all(|n|*n>=4));
                assert!(windows.iter().all(|h|!IsIconic(*h).as_bool() && IsWindowVisible(*h).as_bool()));
                assert!(!IsWindowVisible(g.hwnd).as_bool());
            }
            for h in windows {let _=DestroyWindow(h);}
            let _=DestroyWindow(g.hwnd);
        }
    }
    #[test]
    fn reverse_preserves_position_and_velocity() {
        for hz in [60, 120, 144, 240, 300] {
            let mut h = Playhead::new();
            assert!(!h.advance(0.24, 0.5));
            h.backwards = true;
            assert!(!h.advance(0.24, 0.5));
            assert_eq!((h.time, h.speed), (0.24, 1.0));
            let mut ended = false;
            for i in 1..=hz {
                if h.advance(0.24 + i as f64 / hz as f64, 0.5) { ended = true; break; }
            }
            assert!(ended && h.time == 0.0);
        }
    }

    #[test]
    fn delayed_present_does_not_skip_or_repay_frames() {
        let mut h = Playhead::new();
        for i in 1..=30 { h.present(i as f64 / 300.0, 0.5); }
        h.present(0.20, 0.5);
        assert!((h.time - 0.109).abs() < 1e-8);
        h.present(0.204, 0.5);
        assert!((h.time - 0.113).abs() < 1e-8);
        h.backwards = true;
        for i in 1..=100 { h.present(0.204 + i as f64 * 0.004, 0.5); }
        assert_eq!(h.time, 0.0);
    }

    #[test]
    fn animated_workday_with_stalls_and_reversals() {
        for hz in [60, 90, 120, 144, 165, 240] {
            for n in 0..2000 {
                let mut head = Playhead::new();
                let mut now = 0.0;
                let mut done = false;
                for i in 1..=hz*2 {
                    now += if i == hz / 5 { 0.150 } else { 1.0 / hz as f64 };
                    if i == hz / 4 || (n % 2 == 0 && i == hz / 4 + 2) { head.backwards = !head.backwards; }
                    let before = head.time;
                    done = head.present(now, 0.5);
                    assert!((head.time - before).abs() <= 0.04001);
                    if done { break; }
                }
                assert!(done);
                assert_eq!(head.time, if n % 2 == 0 { 0.5 } else { 0.0 });
            }
        }
    }

    #[test]
    fn rapid_clicks_settle_at_last_target() {
        for n in [10000, 10001] {
            let mut h = Playhead::new();
            h.advance(0.25, 0.5);
            for _ in 0..n {
                h.backwards = !h.backwards;
                let old = h.time;
                h.advance(h.last + 0.004, 0.5);
                assert!((h.time - old).abs() < 0.00401);
            }
            assert!(h.advance(h.last + 1.0, 0.5));
            assert_eq!(h.time, if n % 2 == 1 { 0.0 } else { 0.5 });
        }
    }

    #[test]
    fn mesh_survives_overlap_and_negative_monitor_origins() {
        let icon = R { x: -760.0, y: 960.0, w: 44.0, h: 44.0 };
        for height in [1.0, 350.0, 860.0, 940.0] {
            let win = R { x: -1900.0, y: 100.0, w: 1100.0, h: height };
            let first = shape(win, icon, 0.0);
            assert_eq!(first[ROWS], (win.x, win.right(), win.bottom()));
            for frame in 0..=150 {
                let rows = shape(win, icon, frame as f64 / 150.0);
                assert!(rows.windows(2).all(|r| r[0].2 <= r[1].2));
                assert!(rows.iter().all(|&(l,r,y)| l <= r && y.is_finite()));
                if frame == 150 {
                    let (l, r, y) = rows[0];
                    assert_eq!(y, icon.y);
                    assert!((l + r - icon.x - icon.right()).abs() < 1e-6);
                    assert!((r - l - 0.48 * icon.w).abs() < 1e-6);
                }
            }
        }
    }

    #[test]
    fn reversible_stream_has_no_pinches() {
        let icon=R{x:-628.,y:980.,w:42.,h:42.};
        for (w,h) in [(3800.,160.),(500.,1150.),(2100.,900.),(48.,44.)] {
            let win=R{x:-2200.,y:14.,w,h};
            let mut prev=shape(win,icon,0.);
            for frame in 1..=240 {
                let p=frame as f64/240.;
                let mesh=shape(win,icon,p);
                let back=shape(win,icon,1.-(1.-p));
                for (k,&(l,r,y)) in mesh.iter().enumerate(){
                    assert!(r-l>=0.48*icon.w-1e-6);
                    assert!((l-back[k].0).abs()<1e-7 && (y-back[k].2).abs()<1e-7);
                    assert!((l-prev[k].0).abs()<0.045*w+45.);
                }
                prev=mesh;
            }
        }
    }

    #[test]
    fn neck_meets_the_icon_without_a_wide_cut() {
        let icon = R { x: 1350., y: 1000., w: 44., h: 44. };
        for h in [60.,400.,850.,899.] {
            let win = R {x:50.,y:100.,w:1600.,h};
            let (l,r,_) = (0..=180).map(|i| shape(win,icon,i as f64/180.)[ROWS])
                .find(|row| row.2>=icon.y).unwrap();
            assert!((r-l-0.48*icon.w).abs()<1e-5);
        }
    }

    #[test]
    fn all_edges_end_at_the_visual_center_at_fractional_dpi() {
        for dpi in [1.,1.25,1.5,1.75,2.,2.5] {
            for w in [16.,38.,87.,128.] {
                let icon = R{x:-693.5*dpi,y:802.25*dpi,w:w*dpi,h:w*dpi};
                for pour in [Pour::Down, Pour::Left, Pour::Right] {
                    for win in [R{x:90.,y:30.,w:811.,h:710.}, R{x:-1820.,y:2210.,w:100.,h:78.}] {
                        for (l,r,out) in shape_toward(win,icon,1.,pour) {
                            let (x,y) = if pour == Pour::Down {((l+r)*0.5,out)} else {(out,(l+r)*0.5)};
                            assert!((x-icon.x-icon.w*0.5).abs()<1e-6);
                            assert!((y-icon.y-icon.h*0.5).abs()<1e-6);
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod bench {
    use super::*;

    #[test]
    fn side_docks_preserve_window_orientation_and_clear_previous_pixels(){
        let (w,h)=(128usize,64usize);
        let mut tex=Pixmap::new(w as u32,h as u32).unwrap();
        for (i,p) in tex.data_mut().chunks_exact_mut(4).enumerate(){p.copy_from_slice(&[(i%w) as u8,(i/w) as u8,165,255]);}
        let win=R{x:-20.,y:30.,w:w as f64,h:h as f64};
        for pour in [Pour::Left,Pour::Right]{
            let icon=R{x:if pour==Pour::Left{-80.}else{150.},y:53.,w:32.,h:32.};
            let mut buf=vec![0u8;w*h*4];
            raster_side(&mut buf,w,win.x,win.y,w,h,&shape_toward(win,icon,0.,pour),&tex);
            assert!(buf==tex.data(),"{pour:?} flipped or rotated");
            raster_side(&mut buf,w,win.x,win.y,w,h,&shape_toward(win,icon,1.,pour),&tex);
            assert!(buf.iter().all(|b|*b==0));
        }
    }

    // Frozen CPU raster fixture. Nontrivial texture, fractional edges, padding
    // and negative monitor origins exercise all of the bilinear code.
    #[test]
    fn cpu_pixel_reference(){
        let mut tex=Pixmap::new(173,109).unwrap();
        for (i,c) in tex.data_mut().chunks_exact_mut(4).enumerate(){
            c.copy_from_slice(&[(i*43) as u8,(i/173*13) as u8,(i/17*67) as u8,255]);
        }
        for (width,height) in [(124usize,70usize),(1024,586)]{
            let stride=width+6;
            let mut buf=vec![71u8;stride*height*4];
            let mut rows=[(0.,0.,0.);ROWS+1];
            for (i,row) in rows.iter_mut().enumerate(){
                let p=i as f64/ROWS as f64;
                *row=(-237.25+p*p*90.,width as f64-205.8-p*40.,(height as f64-1.5)*p-52.9);
            }
            raster(&mut buf,stride,-230.25,-55.4,width,height,&rows,&tex);
            assert!(buf.chunks_exact(stride*4).all(|row|row[width*4..].iter().all(|&b|b==71)));
            let sum=buf.iter().fold(14695981039346656037u64,|a,&b|(a^b as u64).wrapping_mul(1099511628211));
            assert_eq!(sum,if width==124{9752885224788129673}else{8299832210601330591});
        }
    }


    /// cargo test --release genie_bench -- --ignored --nocapture
    #[test]
    #[ignore]
    fn genie_bench() {
        let tex = Pixmap::new(1024, 640).unwrap();
        let win = R { x: 200.0, y: 100.0, w: 1800.0, h: 1100.0 };
        let icon = R { x: 1200.0, y: 1500.0, w: 64.0, h: 64.0 };
        let area = win.union(&icon);
        let (w, h) = (area.w as usize + 2, area.h as usize + 2);
        let mut buf = vec![0u8; w * h * 4];
        let frames = 60;
        let mut worst = 0.0f64;
        let t0 = Instant::now();
        for f in 0..frames {
            let p = f as f64 / (frames - 1) as f64;
            let rows = shape_toward(win, icon, p, Pour::Down);
            let s = Instant::now();
            raster(&mut buf, w, area.x, area.y, w, h, &rows, &tex);
            Contact::new(icon, p).apply(&mut buf, w, (area.x, area.y), w, h);
            worst = worst.max(s.elapsed().as_secs_f64() * 1000.0);
        }
        let avg = t0.elapsed().as_secs_f64() * 1000.0 / frames as f64;
        println!("raster avg {avg:.2} ms, worst {worst:.2} ms");
    }

    /// Cost of a shrunk and a full snapshot of a 1920x1040 area. cargo test --release grab_bench -- --ignored --nocapture
    #[test]
    #[ignore]
    fn grab_bench() {
        let r = RECT { left: 0, top: 0, right: 1920, bottom: 1040 };
        for w in [1024, SNAP_W] {
            let _ = grab(r, w);
            let t = Instant::now();
            let n = 10;
            let mut px = 0;
            for _ in 0..n {
                px = grab(r, w).unwrap().width();
            }
            println!("max {w}: {px} px wide, {:.1} ms", t.elapsed().as_secs_f64() * 1e3 / n as f64);
        }
    }

    /// PrintWindow snapshots of every Windows Terminal window, covered or not; saves them to $OUT_DIR_SNAPS.
    /// cargo test --release window_grab -- --ignored --nocapture
    #[test]
    #[ignore]
    fn window_grab() {
        let out = std::env::var("OUT_DIR_SNAPS").unwrap_or(".".into());
        let mut wins: Vec<HWND> = Vec::new();
        unsafe extern "system" fn each(h: HWND, l: LPARAM) -> windows::Win32::Foundation::BOOL {
            let v = &mut *(l.0 as *mut Vec<HWND>);
            let mut c = [0u16; 64];
            let n = GetClassNameW(h, &mut c);
            if IsWindowVisible(h).as_bool() && String::from_utf16_lossy(&c[..n as usize]) == "CASCADIA_HOSTING_WINDOW_CLASS" {
                v.push(h);
            }
            true.into()
        }
        unsafe {
            let _ = EnumWindows(Some(each), LPARAM(&mut wins as *mut _ as isize));
        }
        for (i, h) in wins.iter().enumerate() {
            let Some(r) = window_rect(*h) else { continue };
            let t = Instant::now();
            let img = grab_window(*h, r, SNAP_W);
            let ms = t.elapsed().as_secs_f64() * 1e3;
            match img {
                Some(p) => {
                    let f = format!("{out}/term{i}.png");
                    crate::gfx::save_png(&f, p.width(), p.height(), p.data());
                    println!("{i}: {}x{} in {ms:.1} ms -> {f}", p.width(), p.height());
                }
                None => println!("{i}: no image ({ms:.1} ms)"),
            }
        }
    }

    /// Several real Windows Terminal windows mid-genie in one GPU frame (as a dock minimize of the app draws
    /// them), shown for a moment and grabbed off the screen to $SHOT.
    /// cargo test --release multi_shot -- --ignored --nocapture
    #[test]
    #[ignore]
    fn multi_shot() {
        let mut wins: Vec<HWND> = Vec::new();
        unsafe extern "system" fn each(h: HWND, l: LPARAM) -> windows::Win32::Foundation::BOOL {
            let v = &mut *(l.0 as *mut Vec<HWND>);
            let mut c = [0u16; 64];
            let n = GetClassNameW(h, &mut c);
            if IsWindowVisible(h).as_bool() && !IsIconic(h).as_bool() && String::from_utf16_lossy(&c[..n as usize]) == "CASCADIA_HOSTING_WINDOW_CLASS" {
                v.push(h);
            }
            true.into()
        }
        unsafe {
            let _ = EnumWindows(Some(each), LPARAM(&mut wins as *mut _ as isize));
        }
        let order: Vec<isize> = front_first(&wins).iter().rev().map(|h| h.0 as isize).collect();
        let owner = Arc::new(());
        let got = grab_windows(&order, &click::Request::new(&owner, Instant::now()));
        let items: Vec<(Arc<Pixmap>, R)> = order
            .iter()
            .filter_map(|k| got.iter().find(|g| g.0 == *k).map(|g| (Arc::new(g.1.clone()), g.2)))
            .collect();
        println!("{} windows grabbed", items.len());
        let icon = R { x: 900.0, y: 1000.0, w: 64.0, h: 64.0 };
        let area = items.iter().fold(icon, |a, it| a.union(&it.1)).grow(MARGIN_MAX);
        let mut g = Gpu::new().expect("gpu");
        g.set_area(area.x as i32, area.y as i32, area.w as u32 + 2, area.h as u32 + 2).unwrap();
        let ps = [0.15, 0.4, 0.65];
        let ps = std::env::var("PS").ok().and_then(|v| v.parse::<f64>().ok()).map_or(ps, |v| [v; 3]);
        let looks: Vec<Look> = items.iter().map(|it| look_of(it.1)).collect();
        let rows: Vec<_> =
            items.iter().zip(&looks).enumerate().map(|(i, (it, k))| shape(it.1.grow(k.margin as f64), icon, ps[i % 3])).collect();
        let meshes: Vec<(&Arc<Pixmap>, &[(f64, f64, f64)], Look)> =
            items.iter().zip(&rows).zip(&looks).map(|((it, r), &k)| (&it.0, r.as_slice(), k)).collect();
        let t = Instant::now();
        while t.elapsed() < Duration::from_millis(400) {
            g.draw_many(&meshes, (area.x, area.y), 1.0, false).unwrap();
            unsafe {
                let _ = ShowWindow(g.hwnd, SW_SHOWNOACTIVATE);
                let _ = windows::Win32::Graphics::Dwm::DwmFlush();
            }
        }
        let rc = RECT { left: area.x as i32, top: area.y as i32, right: area.right() as i32, bottom: area.bottom() as i32 };
        let shot = grab(rc, 4096).unwrap();
        let out = std::env::var("SHOT").unwrap_or("multi_shot.png".into());
        crate::gfx::save_png(&out, shot.width(), shot.height(), shot.data());
        println!("{}x{} -> {out}", shot.width(), shot.height());
    }

    /// A white window with a grey 1 px border over a light backdrop, dressed (corners, shadow) at progress
    /// $PS, grabbed off the screen to $SHOT, to look at the corners and the shadow up close.
    #[test]
    #[ignore]
    fn look_shot() {
        let solid = |w: u32, h: u32, c: u8, border: bool| {
            let mut pm = Pixmap::new(w, h).unwrap();
            let d = pm.data_mut();
            for y in 0..h {
                for x in 0..w {
                    let e = border && (x == 0 || y == 0 || x == w - 1 || y == h - 1);
                    let v = if e { 150 } else { c };
                    let i = ((y * w + x) * 4) as usize;
                    d[i..i + 4].copy_from_slice(&[v, v, v, 255]);
                }
            }
            Arc::new(pm)
        };
        let win = R { x: 400.0, y: 200.0, w: 800.0, h: 500.0 };
        let icon = R { x: 760.0, y: 1000.0, w: 64.0, h: 64.0 };
        let area = win.union(&icon).grow(MARGIN_MAX);
        let (bg, img) = (solid(area.w as u32, area.h as u32, 225, false), solid(800, 500, 255, true));
        let p = std::env::var("PS").ok().and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0);
        let k = look_of(win);
        println!("{k:?}");
        let back = vec![(area.x, area.right(), area.y), (area.x, area.right(), area.bottom())];
        let rows = shape(win.grow(k.margin as f64), icon, p);
        let mut g = Gpu::new().expect("gpu");
        g.set_area(area.x as i32, area.y as i32, area.w as u32, area.h as u32).unwrap();
        let t = Instant::now();
        while t.elapsed() < Duration::from_millis(400) {
            g.draw_many(&[(&bg, &back, Look::flat(area.w, area.h)), (&img, &rows, k)], (area.x, area.y), 1.0, false).unwrap();
            unsafe {
                let _ = ShowWindow(g.hwnd, SW_SHOWNOACTIVATE);
                let _ = windows::Win32::Graphics::Dwm::DwmFlush();
            }
        }
        let rc = RECT { left: area.x as i32, top: area.y as i32, right: area.right() as i32, bottom: area.bottom() as i32 };
        let shot = grab(rc, 4096).unwrap();
        let out = std::env::var("SHOT").unwrap_or("look_shot.png".into());
        crate::gfx::save_png(&out, shot.width(), shot.height(), shot.data());
        println!("{}x{} -> {out}", shot.width(), shot.height());
    }

    /// Frame steps of the DWM refresh clock against Instant::now(), both sampled after DwmFlush plus some
    /// uneven work, as the main loop does. cargo test --release vblank_steps -- --ignored --nocapture
    #[test]
    #[ignore]
    fn vblank_steps() {
        let (mut vs, mut is) = (Vec::new(), Vec::new());
        for i in 0..240 {
            unsafe {
                let _ = windows::Win32::Graphics::Dwm::DwmFlush();
            }
            let spin = Instant::now();
            while spin.elapsed() < Duration::from_micros((i * 7919 % 2500) as u64) {}
            vs.push(next_vblank().unwrap().0);
            is.push(Instant::now());
        }
        let per = next_vblank().unwrap().1 * 1e3;
        let dev = |d: Vec<f64>| {
            let m = d.iter().map(|x| (x - per).abs()).fold(0.0, f64::max);
            let skips = d.iter().filter(|x| **x > per * 1.5).count();
            (m, skips)
        };
        let v = dev(vs.windows(2).map(|w| (w[1] - w[0]) * 1e3).collect());
        let i = dev(is.windows(2).map(|w| (w[1] - w[0]).as_secs_f64() * 1e3).collect());
        println!("refresh {per:.3} ms; vblank clock: max step error {:.3} ms ({} skips); Instant: {:.3} ms ({} skips)", v.0, v.1, i.0, i.1);
    }

    /// Puts a GPU genie frame (p = 0.35) on screen for a moment and saves a screen grab of it.
    /// cargo test --release gpu_shot -- --ignored --nocapture
    #[test]
    #[ignore]
    fn gpu_shot() {
        let mut tex = Pixmap::new(512, 320).unwrap();
        for (i, px) in tex.data_mut().chunks_mut(4).enumerate() {
            let (x, y) = (i % 512, i / 512);
            let check = ((x / 32 + y / 32) % 2) as u8 * 120;
            px.copy_from_slice(&[(x / 2) as u8, check + 60, (y * 255 / 320) as u8, 255]);
        }
        let img = Arc::new(match std::env::var("SNAP") {
            Ok(f) => unsafe {
                let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED);
                crate::gfx::image_file(&f, 4096).unwrap()
            },
            Err(_) => tex,
        });
        let win = R { x: 0.0, y: 29.0, w: 2560.0, h: 1473.0 };
        let icon = R { x: 1100.0, y: 1500.0, w: 80.0, h: 80.0 };
        let area = win.union(&icon);
        let mut g = Gpu::new().expect("gpu");
        g.set_area(area.x as i32, area.y as i32, area.w as u32 + 2, area.h as u32 + 2).unwrap();
        let t = Instant::now();
        let mut n = 0;
        while t.elapsed() < Duration::from_millis(400) {
            g.draw(&img, &shape(win, icon, 0.35), (area.x, area.y), 1.0).unwrap();
            unsafe {
                let _ = ShowWindow(g.hwnd, SW_SHOWNOACTIVATE);
                let _ = windows::Win32::Graphics::Dwm::DwmFlush();
            }
            n += 1;
        }
        println!("{n} frames in 400 ms");
        let rc = RECT { left: area.x as i32, top: area.y as i32, right: area.right() as i32, bottom: area.bottom() as i32 };
        let shot = grab(rc, 4096).unwrap();
        let out = std::env::var("SHOT").unwrap_or("gpu_shot.png".into());
        std::fs::write(&out, shot.data()).unwrap();
        println!("{}x{}", shot.width(), shot.height());
        println!("saved {out}");
    }

    /// At p = 0 the mesh is the window itself: output must match the texture scaled 1:1.
    #[test]
    fn identity_matches_texture() {
        let mut tex = Pixmap::new(64, 32).unwrap();
        for (i, px) in tex.data_mut().chunks_mut(4).enumerate() {
            px.copy_from_slice(&[(i % 64 * 4) as u8, (i / 64 * 8) as u8, 77, 255]);
        }
        let win = R { x: 10.0, y: 20.0, w: 64.0, h: 32.0 };
        let icon = R { x: 30.0, y: 200.0, w: 16.0, h: 16.0 };
        let rows = shape(win, icon, 0.0);
        let (w, h) = (100usize, 80usize);
        let mut buf = vec![0u8; w * h * 4];
        raster(&mut buf, w, 0.0, 0.0, w, h, &rows, &tex);
        for (x, y) in [(10usize, 20usize), (40, 30), (73, 51), (20, 45)] {
            let o = (y * w + x) * 4;
            let t = ((y - 20) * 64 + (x - 10)) * 4;
            for c in 0..4 {
                assert!((buf[o + c] as i32 - tex.data()[t + c] as i32).abs() <= 1, "({x},{y}) c{c}: {} vs {}", buf[o + c], tex.data()[t + c]);
            }
        }
        assert_eq!(&buf[(19 * w + 40) * 4..(19 * w + 40) * 4 + 4], &[0, 0, 0, 0]);
    }
}

#[cfg(test)]
mod restore_guard {
    use super::*;

    #[test]
    #[ignore = "interactive Windows desktop"]
    fn mixed_placement() {
        fn flush() {
            unsafe {
                let mut msg = MSG::default();
                while PeekMessageW(&mut msg, HWND::default(), 0, 0, PM_REMOVE).as_bool() {
                    let _ = DispatchMessageW(&msg);
                }
            }
        }
        unsafe {
            let [a, b] = [80, 470].map(|x| {
                CreateWindowExW(
                    WS_EX_TOOLWINDOW,
                    w!("STATIC"),
                    w!("Placement test"),
                    WS_OVERLAPPEDWINDOW,
                    x,
                    120,
                    340,
                    240,
                    HWND::default(),
                    HMENU::default(),
                    GetModuleHandleW(None).unwrap(),
                    None,
                )
                .unwrap()
            });
            let _ = ShowWindow(a, SW_MAXIMIZE);
            let _ = ShowWindow(b, SW_SHOW);
            let _ = ShowWindow(b, SW_MINIMIZE);
            let _ = ShowWindow(a, SW_MINIMIZE);
            assert!(IsIconic(a).as_bool() && IsIconic(b).as_bool());
            shell::take_restore_counts();
            restore_all(a, &[a, b]);
            flush();
            let counts = shell::take_restore_counts();
            assert!(IsZoomed(a).as_bool(), "calls, commands: {counts:?}");
            assert!(!IsIconic(b).as_bool() && !IsZoomed(b).as_bool());
            let _ = ShowWindow(a, SW_RESTORE);
            let mut before = RECT::default();
            GetWindowRect(a, &mut before).unwrap();
            let _ = ShowWindow(b, SW_MINIMIZE);
            restore_all(a, &[b]);
            flush();
            assert_eq!(shell::take_restore_counts(), (2, 1));
            assert!(!IsIconic(b).as_bool());
            let _ = ShowWindow(a, SW_MINIMIZE);
            restore_all(a, &[a]);
            flush();
            let mut after = RECT::default();
            GetWindowRect(a, &mut after).unwrap();
            assert_eq!(before, after);
            for h in [a, b] {
                let _ = DestroyWindow(h);
            }
            assert_eq!(counts, (2, 2));
        }
    }
}

#[cfg(test)]
#[test]
#[ignore = "fullscreen test window on a private Win32 desktop"]
fn only_dock_click_starts_minimize_on_private_desktop() {
    let _desktop=crate::desktop_tests::Desktop::isolated();
    // No system setting changes, real hooks, user pixels or D3D devices.
    let mut g=Genie::new();
    g.gpu_tried=true;
    let h=unsafe {
        CreateWindowExW(WS_EX_TOOLWINDOW,w!("STATIC"),w!("MacDock fullscreen test"),
            WS_POPUP|WS_VISIBLE,0,0,GetSystemMetrics(SM_CXSCREEN),GetSystemMetrics(SM_CYSCREEN),
            None,None,None,None).unwrap()
    };
    let key=h.0 as isize;
    let icon=R{x:180.,y:315.,w:44.,h:44.};
    let rect=R{x:16.,y:16.,w:240.,h:160.};
    let mut tile=Pixmap::new(240,160).unwrap();
    tile.fill(tiny_skia::Color::from_rgba8(60,128,245,255));
    // Even a warm snapshot cannot create an overlay when an application
    // minimizes itself before or after the foreground change.
    g.store(key,tile,rect);
    for late in [false,true] {
        g.paused=true;
        unsafe { let _=ShowWindow(h,SW_SHOWMINNOACTIVE); }
        assert!(unsafe{IsIconic(h)}.as_bool());
        if late {g.paused=false;}
        crate::EVENTS.with_borrow_mut(Vec::clear);
        for i in 0..100 {
            unsafe { crate::on_win_event(Default::default(),0x16,h,0,0,0,i*17); }
        }
        assert!(crate::EVENTS.with_borrow(Vec::is_empty));
        g.paused=false;
        g.frame();
        assert!(!g.busy() && !unsafe{IsWindowVisible(g.overlay())}.as_bool());
        unsafe {let _=ShowWindow(h,SW_RESTORE);}
    }
    assert!(!unsafe{IsIconic(h)}.as_bool());
    // After leaving fullscreen, an old capture at a different size must
    // not be stretched across the desktop. Give the real, now-windowed HWND
    // a fresh synthetic capture of its current bounds.
    unsafe {SetWindowPos(h,HWND::default(),16,16,240,160,SWP_NOACTIVATE|SWP_NOZORDER).unwrap();}
    let r=window_rect(h).unwrap();
    let (w,hgt)=(r.right-r.left,r.bottom-r.top);
    let mut current=Pixmap::new(w as u32,hgt as u32).unwrap();
    current.fill(tiny_skia::Color::from_rgba8(60,128,245,255));
    g.store(key,current,R{x:r.left as f64,y:r.top as f64,w:w as f64,h:hgt as f64});
    assert!(source::reusable(&g.snaps[&key],h,false));
    // Keep production's new foreground guard intact. The private desktop is
    // intentionally never the input desktop, so it cannot own OS foreground.
    source::CACHE_FOREGROUND.set(Some(h));
    g.minimize_from_dock(h,vec![h],icon,Pour::Down);
    source::CACHE_FOREGROUND.set(None);
    let a=g.anim.as_ref().expect("Dock click must still start an animation");
    assert!(!a.restore && a.items.len()==1 && a.items[0].h==key);
    assert!(unsafe {IsWindowVisible(g.hwnd)}.as_bool());
    assert!(g.reverse_click(&[h]));
    assert!(!g.busy() && !unsafe{IsWindowVisible(g.hwnd)}.as_bool());
    g.stop();
    forget(key);
    unsafe { DestroyWindow(h).unwrap(); }
    println!("200 native events before/after leaving fullscreen, zero overlays. Explicit Dock click and reversal OK");
}

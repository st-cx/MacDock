//! Show Desktop: Explorer owns the actual minimize/restore set. The animated
//! view is temporary. Only window identities and geometry survive at idle.
use crate::{display, shell};
use std::{cell::RefCell,time::{Instant,Duration}};
use crate::stage::{Submission, Landing};
mod band;
use windows::core::w;
use windows::Win32::{Foundation::{HWND,RECT,POINT},Graphics::Dwm::*,
    System::LibraryLoader::GetModuleHandleW,UI::WindowsAndMessaging::*};

#[derive(Clone,Copy)]
struct Route { hwnd:HWND, pid:u32, bounds:RECT, screen:RECT, dx:i32, dy:i32 }
struct Image { id:isize, route:Route }
impl Drop for Image {
    fn drop(&mut self){unsafe{let _=DwmUnregisterThumbnail(self.id);}}
}
// A live DWM thumbnail can lose its backing pixels on the very first
// restore frame. Copy the settled composition once to a non-activating
// click-through layer. Blit straight into its redirection surface, no staging DIB.
struct Hold {
    hwnd: HWND,
    // Physical screen coordinates of the actual copy, before translation.
    bounds: RECT,
}
impl Drop for Hold {
    fn drop(&mut self){unsafe{let _=DestroyWindow(self.hwnd);}}
}
impl Hold {
    fn take(r:RECT)->Option<Self>{
        Self::paint(r,|target,_,_| Self::copy_screen(target,0,0,r))
    }
    fn copy_screen(target:windows::Win32::Graphics::Gdi::HDC,x:i32,y:i32,r:RECT)->bool{
        use windows::Win32::Graphics::Gdi::*;
        unsafe{
            let screen=GetDC(HWND::default());
            if screen.is_invalid(){return false;}
            let ok=BitBlt(target,x,y,width(r),height(r),screen,r.left,r.top,SRCCOPY|CAPTUREBLT).is_ok();
            ReleaseDC(HWND::default(),screen);
            ok
        }
    }
    fn paint(r:RECT, draw:impl FnOnce(windows::Win32::Graphics::Gdi::HDC,i32,i32)->bool)->Option<Self>{
        Self::paint_window(r, |_,dc,w,h| draw(dc,w,h))
    }
    fn paint_window(r:RECT, draw:impl FnOnce(HWND,windows::Win32::Graphics::Gdi::HDC,i32,i32)->bool)->Option<Self>{
        use windows::Win32::{Graphics::Gdi::*,Foundation::COLORREF};
        let (w,h)=(width(r),height(r));
        if w<=0 || h<=0 || w as i64*h as i64>10_000_000 {return None;}
        unsafe{
            let hwnd=CreateWindowExW(WS_EX_NOACTIVATE|WS_EX_TOOLWINDOW|WS_EX_TRANSPARENT|WS_EX_TOPMOST|WS_EX_LAYERED,
                crate::overlay::surface_class()?,w!("Dock transition"),WS_POPUP,r.left,r.top,w,h,HWND::default(),HMENU::default(),
                GetModuleHandleW(None).ok()?,None).ok()?;
            let layer=Self{hwnd,bounds:r};
            SetLayeredWindowAttributes(hwnd,COLORREF(0),0,LWA_ALPHA).ok()?;
            crate::overlay::show_below_dock(hwnd);
            let _=UpdateWindow(hwnd);
            let target=GetDC(hwnd);
            let ok=!target.is_invalid() && draw(hwnd,target,w,h) && GdiFlush().as_bool();
            if !target.is_invalid(){ReleaseDC(hwnd,target);}
            if !ok{return None;}
            SetLayeredWindowAttributes(hwnd,COLORREF(0),255,LWA_ALPHA).ok()?;
            Some(layer)
        }
    }
    fn fade(&self,alpha:u8){
        unsafe{let _=SetLayeredWindowAttributes(self.hwnd,windows::Win32::Foundation::COLORREF(0),alpha,LWA_ALPHA);}
    }
}
// During Win+D Chromium and other GPU clients can replace their visible
// pixels with a blank surface even before Explorer has minimized them.
// Only the current foreground owns a travelling patch. It is a redirected
// window, not a second CPU bitmap, and never survives an idle desktop.
struct Departing { layer:Hold, route:Route }
impl Departing {
    fn take(r:Route)->Option<Self>{
        unsafe {
            // Do not let a moving cover escape onto a neighbouring display.
            if GetSystemMetrics(SM_CMONITORS)!=1 || GetForegroundWindow()!=r.hwnd ||
                shell::window_pid(r.hwnd)!=r.pid || IsIconic(r.hwnd).as_bool() ||
                !(IsZoomed(r.hwnd).as_bool() || shell::composited_client(r.hwnd)) ||
                crate::game::protected(r.bounds) || crate::game::on_game_display(r.hwnd) {return None;}
            let mut b=r.bounds;
            let _=DwmGetWindowAttribute(r.hwnd,DWMWA_EXTENDED_FRAME_BOUNDS,
                &mut b as *mut _ as *mut _,std::mem::size_of::<RECT>() as u32);
            b.left=b.left.max(r.screen.left);
            b.top=b.top.max(r.screen.top);
            b.right=b.right.min(r.screen.right);
            b.bottom=b.bottom.min(r.screen.bottom);
            b=crate::overlay::above_docks(b);
            if width(b)<96 || height(b)<64 {return None;}
            let layer=Hold::take(b)?;
            if GetForegroundWindow()!=r.hwnd || shell::window_pid(r.hwnd)!=r.pid{return None;}
            Some(Self{layer,route:r})
        }
    }
    fn paint(&self,pos:f32){
        let (x,y)=translated(self.route,self.layer.bounds,pos);
        unsafe {let _=SetWindowPos(self.layer.hwnd, HWND::default(), x,y,0,0,
            SWP_NOSIZE|SWP_NOZORDER|SWP_NOACTIVATE|SWP_NOOWNERZORDER);}
    }
    fn back_at_origin(&self, front: Route, needed: RECT) -> bool {
        let mut actual = RECT::default();
        self.route.hwnd == front.hwnd && self.route.pid == front.pid
            && self.route.bounds == front.bounds && self.route.screen == front.screen
            && covers(self.layer.bounds, needed, front.screen)
            && unsafe { GetWindowRect(self.layer.hwnd, &mut actual) }.is_ok()
            && actual == self.layer.bounds
    }
}
fn translated(r:Route,visible:RECT,pos:f32)->(i32,i32){
    let next=place(r,pos);
    (visible.left+next.left+r.screen.left-r.bounds.left,
     visible.top+next.top+r.screen.top-r.bounds.top)
}

struct Plane { hwnd:HWND, images:Vec<Image>, hold:Option<Hold>, departing:Option<Departing>, edge:band::Edge }
impl Drop for Plane {
    fn drop(&mut self){ self.images.clear(); unsafe{let _=DestroyWindow(self.hwnd);} }
}
struct Flight {
    planes:Vec<Plane>, pos:f32, outward:bool, last:Instant, began:Instant,
    phase: Phase, outgoing_start:bool, pause_pending:bool, again:bool, input:Option<u32>,
}
enum Phase {
    Waiting(HWND,u32),
    Prime(Submission, HWND),
    Moving,
    Endpoint(Submission),
    Shield(Submission),
    Restoring(Recovery),
}

struct Recovery {
    at:Instant,
    landing:Option<(Landing,RECT)>,
    fade:Option<Instant>,
    resumed:bool,
}
impl Recovery {
    fn new()->Self{
        let at=Instant::now();
        let target=RETURN.with(|routes|{
            let all=routes.borrow();
            let route=FRONT.get().and_then(|c|all.iter().find(|r|r.hwnd==c.hwnd && r.pid==c.pid))
                .or_else(||all.first())?;
            Some((Landing::desktop(route.hwnd,route.pid),route.screen))
        });
        Self{at,landing:target,fade:None,resumed:false}
    }

    // Begin resampling while the cover is still opaque. Explorer may
    // activate another group member before it restores the expected one.
    // Do not sample a different foreground on the way to a focus repair.
    fn resume_glass(&mut self, visible_member:bool, intended:bool, reversing:bool)->bool{
        if self.resumed || reversing || !visible_member || !intended && self.fade.is_none(){return false;}
        self.resumed=true;
        true
    }

    // Explorer may report activation before the first usable presentation.
    // Start the entire fade *after* readiness, including on a late tick.
    fn alpha(&mut self,now:Instant,desktop:bool)->Option<u8>{
        let elapsed=now.saturating_duration_since(self.at);
        if self.fade.is_none(){
            let clean=!desktop && self.landing.as_mut().is_none_or(|(gate,screen)|gate.desktop_ready(*screen));
            if !begin_fade(elapsed,clean){return Some(255);}
            self.fade=Some(now);
            self.landing=None;
        }
        opacity(now.saturating_duration_since(self.fade?))
    }
}
fn begin_fade(elapsed:Duration,clean:bool)->bool{
    (clean && elapsed>=Duration::from_millis(130)) || elapsed>=Duration::from_millis(900)
}
fn opacity(since:Duration)->Option<u8>{
    let t=since.as_secs_f32()/0.092;
    (t<1.).then(||((1.-t*t*(3.-2.*t))*255.).round() as u8)
}

thread_local! {
    static FRONT:std::cell::Cell<Option<Client>>=const{std::cell::Cell::new(None)};
    static FLIGHT:RefCell<Option<Flight>>=const{RefCell::new(None)};
    static RETURN:RefCell<Vec<Route>>=const{RefCell::new(Vec::new())};
    static LAST_SWITCH:std::cell::Cell<Option<Instant>>=const{std::cell::Cell::new(None)};
}
// Explorer restores a group in Z order and may activate a different member.
// Keep identity, never title or pixels. Only an unmodified Dock round trip
// may correct the selection, once, before the existing fade finishes.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
struct Client { hwnd:HWND, pid:u32, thread:u32 }
impl Client {
    fn read(hwnd:HWND)->Option<Self>{
        if hwnd.0.is_null(){return None;}
        let mut pid=0;
        let thread=unsafe{GetWindowThreadProcessId(hwnd,Some(&mut pid))};
        (thread!=0 && pid!=0 && pid!=std::process::id()).then_some(Self{hwnd,pid,thread})
    }
    fn present(self,routes:&[Route])->bool {
        routes.iter().any(|r|r.hwnd==self.hwnd && r.pid==self.pid)
    }
}
fn input_stamp()->Option<u32>{
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo,LASTINPUTINFO};
    let mut info=LASTINPUTINFO{cbSize:std::mem::size_of::<LASTINPUTINFO>() as u32,..Default::default()};
    unsafe{GetLastInputInfo(&mut info).as_bool().then_some(info.dwTime)}
}

fn may_correct(original:Client, live:Option<Client>, current:Client, members:&[Route],
               before:Option<u32>, after:Option<u32>)->bool{
    before.is_some() && before==after && live==Some(original) && current!=original
        && original.present(members) && current.present(members)
}
fn restore_selection(before:Option<u32>){
    let Some(original)=FRONT.take() else{return};
    unsafe{
        let Some(current)=Client::read(GetForegroundWindow()) else{return};
        if !RETURN.with(|r|may_correct(original,Client::read(original.hwnd),current,&r.borrow(),before,input_stamp())){return;}
        let h=original.hwnd;
        if IsIconic(h).as_bool() || !IsWindowVisible(h).as_bool() || !windows::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled(h).as_bool()
            || IsHungAppWindow(h).as_bool(){return;}
        let mut hidden=0u32;
        if DwmGetWindowAttribute(h,DWMWA_CLOAKED,&mut hidden as *mut _ as *mut _,4).is_err() || hidden!=0 {return;}
        // No synthetic Alt keystroke, forced topmost or cross-thread input attachment.
        if GetForegroundWindow()==current.hwnd && input_stamp()==before {let _=SetForegroundWindow(h);}
    }
}

#[test]
fn focus_correction_only_for_untouched_original_group(){
    let client=|i:u32|Client{hwnd:HWND(i as usize as *mut _),pid:i,thread:i};
    let a=client(1);let b=client(2);
    let members=[a,b].map(|c|Route{hwnd:c.hwnd,pid:c.pid,bounds:RECT::default(),screen:RECT::default(),dx:0,dy:0});
    let ok=|live,current,stamp|may_correct(a,live,current,&members,Some(17),stamp);
    assert!(ok(Some(a),b,Some(17)));
    assert!(!ok(Some(a),b,Some(18)));
    assert!(!ok(Some(a),client(3),Some(17)));
    assert!(!ok(None,b,Some(17)));
    assert!(!ok(Some(Client{thread:5,..a}),b,Some(17)));
    assert!(!ok(Some(a),a,Some(17)));
    assert!(!ok(Some(a),b,None));
}

fn width(r:RECT)->i32 {r.right-r.left}
fn height(r:RECT)->i32 {r.bottom-r.top}

// Off-centre windows follow the ray through their centre. Fan out the
// near-concentric ones so stacked maximized windows do not travel as a block.
fn vector(r:RECT,s:RECT,index:usize)->(i32,i32){
    let x=(r.left+r.right-s.left-s.right) as f32/width(s) as f32;
    let y=(r.top+r.bottom-s.top-s.bottom) as f32/height(s) as f32;
    let (u,v)=if x.abs().max(y.abs())<0.18 {
        [(1.,-0.16),(-1.,0.21),(-0.24,-1.),(0.28,1.)][index%4]
    }else{(x,y)};
    let reach=|d:f32,lo:i32,hi:i32|if d.abs()<0.0001 {f32::INFINITY}
        else{(if d<0. {lo}else{hi}) as f32/d.abs()};
    let t=reach(u,r.right-s.left+3,s.right-r.left+3)
        .min(reach(v,r.bottom-s.top+3,s.bottom-r.top+3));
    ((u*t).round() as i32,(v*t).round() as i32)
}
fn place(route:Route,p:f32)->RECT{
    let r=route.bounds;
    let k=p*p*(3.-2.*p);
    let x=(route.dx as f32*k).round() as i32-route.screen.left;
    let y=(route.dy as f32*k).round() as i32-route.screen.top;
    RECT{left:r.left+x,top:r.top+y,right:r.right+x,bottom:r.bottom+y}
}
fn routes()->Vec<Route>{
    let mut result:Vec<Route>=Vec::new();
    for app in shell::Shell::overview_windows(false) {
        let h=app.hwnd;
        let mut r=RECT::default();
        unsafe {
            if IsIconic(h).as_bool() || GetWindowRect(h,&mut r).is_err(){continue;}
        }
        if width(r)<24 || height(r)<24 {continue;}
        let s=display::at_point(POINT{x:(r.left+r.right)/2,y:(r.top+r.bottom)/2}).rect;
        if r.right<=s.left || r.left>=s.right || r.bottom<=s.top || r.top>=s.bottom {continue;}
        let (dx,dy)=vector(r,s,result.iter().filter(|a|a.screen==s).count());
        result.push(Route{hwnd:h,pid:app.pid,bounds:r,screen:s,dx,dy});
    }
    result
}
impl Plane {
    fn new(screen:RECT,all:&[Route])->Option<Self>{
        let (x,y,w,h)=(screen.left,screen.top,width(screen),height(screen));
        if w<=0 || h<=0 || w as i64*h as i64>10_000_000 {return None;}
        unsafe {
            let hwnd=CreateWindowExW(WS_EX_NOREDIRECTIONBITMAP|WS_EX_LAYERED|WS_EX_NOACTIVATE|WS_EX_TOOLWINDOW|WS_EX_TRANSPARENT|WS_EX_TOPMOST,
                crate::overlay::surface_class()?,w!("Dock desktop slide"),WS_POPUP,x,y,w,h,HWND::default(),HMENU::default(),
                GetModuleHandleW(None).ok()?,None).ok()?;
            let mut plane=Self{hwnd,images:Vec::new(),hold:None,departing:None,edge:Default::default()};
            for &route in all.iter().rev().filter(|r|r.screen==screen) {
                if shell::window_pid(route.hwnd)!=route.pid {continue;}
                if let Ok(id)=DwmRegisterThumbnail(hwnd,route.hwnd) {plane.images.push(Image{id,route});}
            }
            if plane.images.is_empty(){return None;}
            // DWM owns all pixels. No redirection surface or screen-sized CPU bitmap.
            SetLayeredWindowAttributes(hwnd,windows::Win32::Foundation::COLORREF(0),255,LWA_ALPHA).ok()?;
            Some(plane)
        }
    }
    // A maximized client may briefly lose its live image during restore.
    // Retire only fully occluded thumbnails before handing control to Explorer.
    fn retire_covered(&mut self){
        let mut i=self.images.len();
        while i>0 {
            i-=1;
            let r=self.images[i].route;
            if self.images[i+1..].iter().any(|other| {
                let a=other.route;
                covers(a.bounds,r.bounds,r.screen) && unsafe {
                    GetWindowLongW(a.hwnd,GWL_EXSTYLE) as u32 & (WS_EX_LAYERED|WS_EX_NOREDIRECTIONBITMAP).0==0
                }
            }) {self.images.remove(i);}
        }
    }

    fn bounds(&self) -> Option<RECT> {
        let front=self.images.last()?;
        let s=front.route.screen;
        let mut r=front.route.bounds;
        for image in &self.images {
            let b=image.route.bounds;
            r.left=r.left.min(b.left);r.top=r.top.min(b.top);
            r.right=r.right.max(b.right);r.bottom=r.bottom.max(b.bottom);
        }
        r.left=r.left.max(s.left);r.top=r.top.max(s.top);
        r.right=r.right.min(s.right);r.bottom=r.bottom.min(s.bottom);
        (width(r)>0 && height(r)>0).then_some(r)
    }
    fn prepare_edge(&mut self) {
        if let Some(area)=self.bounds() {
            self.edge.prepare(area,&self.images);
        }
    }
    fn bridge_with(&mut self, masks:&[band::Mask],
        mut copy:impl FnMut(windows::Win32::Graphics::Gdi::HDC,i32,i32,RECT)->bool){
        let Some(area)=self.bounds() else{return};
        let Some(front)=self.images.last() else{return};
        // CAPTUREBLT also sees topmost windows. A fresh cover is drawn in
        // one invisible layer, then presented atomically below the real Dock.
        let clean=crate::overlay::above_docks(area);
        if width(clean)<=0 || height(clean)<=0 {return;}
        let reuse=self.departing.as_ref().is_some_and(|p| p.back_at_origin(front.route, clean));
        let patch=self.edge.compose(area,clean,&self.images,masks,reuse,&mut copy);
        self.hold=if reuse {
            // A quick reversal already has the upper surface. It is never
            // copied again. Only this case needs a separate edge layer.
            self.edge.attach(patch);
            self.departing.take().map(|p|p.layer)
        } else {
            patch.or_else(||Hold::paint(clean,|dc,_,_|copy(dc,0,0,clean)))
        };
    }
    fn retire_live(&mut self){
        self.departing=None;
        self.retire_covered();
        if let Some(layer) = &self.hold {
            // A cropped still cannot replace the pixels behind the real Dock.
            // Keep only mirrors that reach into the uncovered strip. They
            // sample application windows directly, so cannot contain the Dock.
            let covered = self.edge.coverage().unwrap_or(layer.bounds);
            self.images.retain(|i| !covers(covered, i.route.bounds, i.route.screen));
            if let Some(i)=self.images.first(){
                self.edge.clip_live(self.hwnd,i.route.screen,covered);
            } else {
                unsafe{let _=ShowWindow(self.hwnd,SW_HIDE);}
            }
        }
    }
    // Fall back to live thumbnails when capture isn't available.
    fn fade(&self,opacity:u8){
        if let Some(layer)=&self.hold {layer.fade(opacity);}
        self.edge.fade(opacity);
        for image in &self.images {
            let props=DWM_THUMBNAIL_PROPERTIES{dwFlags:4,opacity,..Default::default()};
            unsafe{let _=DwmUpdateThumbnailProperties(image.id,&props);}
        }
    }


    fn paint(&self,pos:f32){
        if let Some(patch)=&self.departing{patch.paint(pos);}
        for item in &self.images {
            let r=place(item.route,pos);
            let props=DWM_THUMBNAIL_PROPERTIES{dwFlags:13,rcDestination:r,opacity:255,
                fVisible:(pos<1.).into(),..Default::default()};
            unsafe{let _=DwmUpdateThumbnailProperties(item.id,&props);}
        }
    }
}
fn covers(a:RECT,b:RECT,s:RECT)->bool {
    a.left<=b.left.max(s.left) && a.top<=b.top.max(s.top)
        && a.right>=b.right.min(s.right) && a.bottom>=b.bottom.min(s.bottom)
}

#[test]
fn handoff_keeps_partially_visible_clients(){
    let s=RECT{left:-1920,top:0,right:0,bottom:1080};
    let r=RECT{left:-1600,top:10,right:-20,bottom:1090};
    assert!(covers(s,r,s));
    assert!(!covers(RECT{left:-1599,..s},r,s));
    assert!(!covers(r,s,s));
}

pub fn recent()->bool {
    LAST_SWITCH.get().is_some_and(|t|t.elapsed().as_millis()<1800)
}

#[cfg(test)]
mod restore_tests;
pub fn active()->bool {FLIGHT.with(|v|v.try_borrow().is_ok_and(|f|f.is_some()))}
// Match the actual pre-Win+D windows, including events arriving before
// Explorer has switched foreground. Never suppress an unrelated window.
pub fn participant(h:HWND)->bool {
    RETURN.with(|routes|routes.try_borrow().is_ok_and(|routes|
        routes.iter().any(|r|r.hwnd==h && r.pid==shell::window_pid(h))))
}
pub fn cancel(){FLIGHT.take();RETURN.take();FRONT.take();}
// A different application opened from the desktop ends the round trip.
pub fn foreground_changed(h:HWND){
    if !active() && !h.0.is_null() && !crate::is_desktop(h) && FRONT.get().is_some(){
        FRONT.take();
        RETURN.take();
    }
}
pub fn toggle(){
    LAST_SWITCH.set(Some(Instant::now()));
    let mut old=FLIGHT.take();
    if let Some(f)=old.as_mut(){
        match &f.phase {
            // No system operation has been sent. A second press cancels it.
            Phase::Waiting(..) | Phase::Prime(..)=>{forget_trip();return;}
            Phase::Moving | Phase::Endpoint(_)=>{
                f.outward = !f.outward;
                for plane in &mut f.planes {
                    if f.outward {plane.edge=Default::default();} else {plane.prepare_edge();}
                }
                f.phase=Phase::Moving;
                f.last=Instant::now();
            }
            // Do not submit multiple Win+D commands while restoring.
            Phase::Shield(_) | Phase::Restoring(_)=>f.again = !f.again,
        }
        FLIGHT.set(old);
        return;
    }
    if let Some((h,pid))=crate::stage::desktop_target(){
        let now=Instant::now();
        FLIGHT.set(Some(Flight{
            planes:Vec::new(),pos:0.,outward:true,last:now,began:now,phase:Phase::Waiting(h,pid),
            outgoing_start:true,pause_pending:true,again:false,input:None,
        }));
        return;
    }
    let foreground=unsafe{GetForegroundWindow()};
    let desktop=crate::is_desktop(foreground);
    let saved=RETURN.take();
    let returning=desktop && !saved.is_empty();
    if desktop && !returning {
        FRONT.take();
        crate::system_desktop();
        return;
    }
    let all=if returning {
        saved.into_iter().filter(|r| shell::Shell::desktop_restore_target(r.hwnd, r.pid)).collect()
    }else{routes()};
    if !returning {
        FRONT.set(Client::read(foreground).filter(|c|c.present(&all)));
    }
    let mut planes=Vec::new();
    let mut displays=Vec::new();
    for r in all.iter().filter(|_|crate::flyout::motion()) {
        if displays.contains(&r.screen) {continue;}
        displays.push(r.screen);
        if let Some(plane)=Plane::new(r.screen,&all){planes.push(plane);}
    }
    let direct=planes.is_empty();
    let pos=if returning {1.}else{0.};
    for p in &planes {
        p.paint(pos);
        crate::overlay::show_below_dock(p.hwnd);
    }
    if returning {
        for plane in &mut planes {plane.prepare_edge();}
    } else {
        for plane in &mut planes {
            if let Some(r)=plane.images.iter().find(|i|i.route.hwnd==foreground).map(|i|i.route){
                plane.departing=Departing::take(r);
            }
        }
    }
    RETURN.set(all);
    let phase=if direct || (!returning && !participant(foreground)) {
        if !crate::system_desktop(){forget_trip();return;}
        if !returning{return;}
        Phase::Restoring(Recovery::new())
    }else if returning {Phase::Moving}else{Phase::Prime(Submission::mark(),foreground)};
    let now=Instant::now();
    FLIGHT.set(Some(Flight{planes,pos,outward:!returning,last:now,began:now,phase,
        outgoing_start:!returning,pause_pending:!returning,again:false,input:input_stamp()}));
}
fn forget_trip(){
    RETURN.take();
    FRONT.take();
}

// A reversal can reach the return endpoint on the very first confirmed
// desktop frame. A single pass must perform both jobs for every monitor.
pub(crate) fn moving_docks<'a>(
    docks: impl Iterator<Item = &'a mut crate::dock::Dock>,
    pause_pending: &mut bool,
    arriving: bool,
    mut remember: impl FnMut(band::Mask),
) {
    let pause = std::mem::take(pause_pending);
    if !pause && !arriving { return; }
    for d in docks {
        if pause { d.desktop_covered(); }
        if arriving {
            if let Some(mask) = band::Mask::read(d) { remember(mask); }
        }
    }
}

pub fn frame<'a>(interrupted:bool,docks:impl Iterator<Item=&'a mut crate::dock::Dock>){
    let Some(mut f)=FLIGHT.take() else{return};
    if interrupted {forget_trip();return;}
    let now=Instant::now();
    let foreground=unsafe{GetForegroundWindow()};
    let desktop=crate::is_desktop(foreground);
    match &mut f.phase {
        Phase::Waiting(h,pid)=>{
            if now.saturating_duration_since(f.began)>Duration::from_millis(950)
                || *pid==0 || shell::window_pid(*h)!=*pid {forget_trip();return;}
            if crate::stage::desktop_target().is_none(){
                if *h==foreground {toggle();}else{forget_trip();}
                return;
            }
        }
        Phase::Prime(submission,original)=>{
            if foreground!=*original || !participant(*original) {forget_trip();return;}
            if submission.presented(){
                if !crate::system_desktop(){forget_trip();return;}
                f.last=Instant::now();
                f.began=f.last;
                f.phase=Phase::Moving;
            }
        }
        Phase::Moving=>{
            // Wait for Explorer to cover the real windows before exposing
            // the first strip behind the moving previews. Abort if a new
            // application was opened instead.
            if !desktop {
                if !f.outgoing_start || now.saturating_duration_since(f.began)>Duration::from_millis(650)
                    || (!foreground.is_invalid() && !participant(foreground) && now.saturating_duration_since(f.began)>Duration::from_millis(110)) {
                    forget_trip();
                    return;
                }
                f.last=now;
            }else{
                // Prime can still be cancelled. Only a confirmed desktop
                // retires WGC, once per outward trip even on rapid reversals.
                let dt=now.saturating_duration_since(f.last).as_secs_f32().min(0.045);
                f.last=now;
                f.pos=(f.pos+if f.outward {dt/0.365}else{-dt/0.345}).clamp(0.,1.);
                for p in &f.planes {p.paint(f.pos);}
                let arriving = !f.outward && f.pos <= 0.;
                moving_docks(docks, &mut f.pause_pending, arriving, |mask| {
                    if let Some(p) = f.planes.iter_mut().find(|p| p.edge.matches(&mask)) {
                        p.edge.remember(mask);
                    }
                });
                if f.outward && f.pos>=1. {return;}
                if arriving {
                    f.phase=Phase::Endpoint(Submission::mark());
                }
            }
        }
        Phase::Endpoint(submission)=>{
            if !desktop {forget_trip();return;}
            if submission.presented() && (!f.outgoing_start ||
                now.saturating_duration_since(f.began)>=Duration::from_millis(470)){
                let mut docks=docks.collect::<Vec<_>>();
                let masks=docks.iter_mut().filter_map(|d|band::Mask::read(d)).collect::<Vec<_>>();
                for plane in &mut f.planes {
                    plane.bridge_with(&masks,Hold::copy_screen);
                    // The verified pre-restore strip already contains the
                    // background and never our controls. Consume it here,
                    // before presenting the shield, without another capture.
                    if let Some((r,patch))=plane.edge.take_underlay() {
                        for d in &mut docks {d.desktop_underlay(r,&patch.image,&patch.holes);}
                    }
                }
                f.phase=Phase::Shield(Submission::mark());
            }
        }
        Phase::Shield(submission)=>{
            if !desktop {forget_trip();return;}
            if submission.presented(){
                for p in &mut f.planes {p.retire_live();}
                if !crate::system_desktop(){forget_trip();return;}
                f.input=input_stamp();
                f.phase=Phase::Restoring(Recovery::new());
            }
        }
        Phase::Restoring(gate)=>{
            if f.again || f.input!=input_stamp(){FRONT.take();}
            let member=!desktop && !foreground.is_invalid() && participant(foreground);
            if !desktop && !foreground.is_invalid() && !member && now.saturating_duration_since(gate.at)>Duration::from_millis(110){
                forget_trip();
                return;
            }
            let elapsed=now.saturating_duration_since(gate.at).as_millis();
            if (120..350).contains(&elapsed) && !desktop &&
                FRONT.get().is_some_and(|c|!unsafe{IsIconic(c.hwnd)}.as_bool()){
                restore_selection(f.input);
            }
            let mut docks=docks;
            if !gate.resumed && member {
                let intended=FRONT.get().is_none_or(|c|c.hwnd==foreground);
                let visible=unsafe{IsWindowVisible(foreground).as_bool() && !IsIconic(foreground).as_bool()};
                if gate.resume_glass(visible,intended,f.again) {
                    for d in docks.by_ref() {d.desktop_restoring();}
                }
            }
            match gate.alpha(now,desktop) {
                Some(255)=>{}
                Some(a)=>for p in &f.planes {p.fade(a);},
                None=>{
                    forget_trip();
                    if f.again && !desktop {
                        // A queued reversal can span two flights without
                        // an inactive tick. Re-arm a previously resumed Dock.
                        drop(f);
                        toggle();
                        if active(){for d in docks {d.desktop_restart();}}
                    }
                    return;
                }
            }
        }
    }
    FLIGHT.set(Some(f));
}

#[test]
#[ignore]
fn slide_plane_live(){
    use windows::Win32::Graphics::Gdi::*;
    unsafe{
        let hwnd=CreateWindowExW(WS_EX_LAYERED|WS_EX_NOACTIVATE|WS_EX_TOOLWINDOW|WS_EX_TOPMOST,
            w!("STATIC"),w!("Slide source"),WS_POPUP|WINDOW_STYLE(6),90,120,160,110,HWND::default(),HMENU::default(),
            GetModuleHandleW(None).unwrap(),None).unwrap();
        let mut sf=crate::gfx::Surface::new(160,110).unwrap();
        sf.pixmap().fill(tiny_skia::Color::from_rgba8(77,201,88,255));
        sf.present(hwnd,90,120);
        let _=ShowWindow(hwnd,SW_SHOWNOACTIVATE);
        DwmFlush().unwrap();
        let dc=GetDC(HWND::default());
        let at=|x|GetPixel(dc,x,155).0;
        let under=at(430);
        let r=Route{hwnd,pid:std::process::id(),bounds:RECT{left:90,top:120,right:250,bottom:230},
            screen:display::Display::primary().rect,dx:300,dy:0};
        let plane=Plane::new(r.screen,&[r]).unwrap();
        plane.paint(0.5);
        let _=ShowWindow(plane.hwnd,SW_SHOWNOACTIVATE);
        for _ in 0..5 {let _=DwmFlush();}
        let (source,copy,back)=(at(110),at(320),at(430));
        let hit=WindowFromPoint(POINT{x:320,y:155})==plane.hwnd;
        let layer=Hold::take(RECT{left:245,top:120,right:390,bottom:230}).unwrap();
        plane.paint(1.);
        for _ in 0..4 {let _=DwmFlush();}
        let held=at(320);
        let blocked=WindowFromPoint(POINT{x:320,y:155})==layer.hwnd;
        layer.fade(128);
        drop(layer);
        println!("source {source:x} copy {copy:x} background {under:x} -> {back:x} intercepted={hit}");
        ReleaseDC(HWND::default(),dc);
        drop(plane);
        let _=DestroyWindow(hwnd);
        assert_eq!(source,copy);
        assert_eq!(held,copy);
        assert!(!blocked);
        assert_eq!(under,back);
        assert!(!hit);
    }
}

#[test]
fn slides_are_reversible_and_clear_each_monitor(){
    for origin in [-1920,0,1920] {
        let s=RECT{left:origin,top:-120,right:origin+1920,bottom:960};
        for (n,(x,y)) in [(0,0),(0,0),(0,0),(0,0),(-600,80),(600,50),(0,300),(10,-300)].into_iter().enumerate(){
            let r=RECT{left:origin+300+x,right:origin+1620+x,top:40+y,bottom:800+y};
            let (dx,dy)=vector(r,s,n);
            let route=Route{hwnd:HWND::default(),pid:1,bounds:r,screen:s,dx,dy};
            let end=place(route,1.);
            assert!(end.left>=1920 || end.right<=0 || end.top>=1080 || end.bottom<=0);
            assert_eq!(place(route,0.).left,r.left-origin);
            for i in 0..=64 {
                let t=i as f32/64.;
                assert_eq!(place(route,t),place(route,1.-(1.-t)));
                assert_eq!(width(place(route,t)),width(r));
            }
        }
    }
}

#[test]
fn first_eligible_foreground_resumes_glass_before_the_cover_fades(){
    let now=Instant::now();
    let gate=||Recovery{at:now,landing:None,fade:None,resumed:false};
    let mut g=gate();
    assert!(!g.resume_glass(false,true,false),"a missing window is not a colour source");
    assert!(!g.resume_glass(true,false,false),"Explorer can briefly select the wrong client");
    assert!(!g.resume_glass(true,true,true),"a queued reversal must stay frozen");
    assert!(g.resume_glass(true,true,false));
    assert_eq!(g.alpha(now+Duration::from_millis(10),false),Some(255));
    assert!(!g.resume_glass(true,true,false),"no duplicate requests");
    let mut other=gate();
    assert_eq!(other.alpha(now+Duration::from_millis(135),false),Some(255));
    assert!(other.resume_glass(true,false,false),"bounded fallback when focus is not repaired");
}

#[test]
fn desktop_fade_has_a_clean_interval_and_a_deadline(){
    let ms=Duration::from_millis;
    for t in [0,22,129] {assert!(!begin_fade(ms(t),true));}
    for t in [130,210,350,540,899] {
        assert!(!begin_fade(ms(t),false));
        assert!(begin_fade(ms(t),true));
    }
    assert!(begin_fade(ms(900),false));
    let now=Instant::now();
    let mut gate=Recovery{at:now,landing:None,fade:None,resumed:false};
    for t in [45,125,220,650] {assert_eq!(gate.alpha(now+ms(t),true),Some(255));}
    assert_eq!(gate.alpha(now+ms(670),false),Some(255));
    let fades:Vec<_>=(0..92).map(|x|gate.alpha(now+ms(670+x),false).unwrap()).collect();
    assert!(fades.windows(2).all(|p|p[0]>=p[1]));
    assert_eq!(gate.alpha(now+ms(762),false),None);
}

#[test]
fn rapid_desktop_clicks_cancel_or_reverse_without_double_dispatch(){
    let now=Instant::now();
    let make=|phase|Flight{
        planes:vec![],pos:0.42,outward:true,last:now,began:now,phase,
        outgoing_start:true,pause_pending:true,again:false,input:None,
    };
    FLIGHT.set(Some(make(Phase::Prime(Submission::mark(),HWND::default()))));
    toggle();
    assert!(!active());
    for phase in [Phase::Moving,Phase::Endpoint(Submission::mark())] {
        FLIGHT.set(Some(make(phase)));
        toggle();
        let f=FLIGHT.take().unwrap();
        assert!(!f.outward && matches!(f.phase,Phase::Moving) && f.pos==0.42);
    }
    for phase in [Phase::Shield(Submission::mark()),Phase::Restoring(Recovery::new())] {
        FLIGHT.set(Some(make(phase)));
        toggle();
        assert!(FLIGHT.with_borrow(|f|f.as_ref().unwrap().again));
        toggle();
        assert!(!FLIGHT.take().unwrap().again);
    }
    LAST_SWITCH.set(None);
}

#[test]
fn desktop_frozen_patch_and_thumbnail_have_identical_translation(){
    for origin in [-2560,0,2560] {
        let screen=RECT{left:origin,top:0,right:origin+2560,bottom:1440};
        let bounds=RECT{left:origin-10,top:26,right:origin+2570,bottom:1450};
        let visible=RECT{left:origin,top:36,right:origin+2560,bottom:1240};
        for i in 0..4 {
            let (dx,dy)=vector(bounds,screen,i);
            let route=Route{hwnd:HWND::default(),pid:0,screen,bounds,dx,dy};
            for n in 0..=100 {
                let t=n as f32/100.;
                let b=place(route,t);
                assert_eq!(translated(route,visible,t),(b.left+origin+10,b.top+10));
            }
        }
    }
}

#[test]
#[ignore="synthetic solid patch, private desktop, no screen capture or Win+D"]
fn desktop_cover_survives_native_repaints_and_releases(){
    use windows::Win32::Graphics::Gdi::*;
    use windows::Win32::Foundation::{COLORREF,WPARAM,LPARAM};
    let _desk=crate::desktop_tests::Desktop::isolated();
    unsafe {
        let r=RECT{left:20,top:30,right:466,bottom:299};
        let color=COLORREF(0x00994c17);
        for _ in 0..12 {
            let layer=Hold::paint(r,|dst,w,h|{
                let brush=CreateSolidBrush(color);
                let ok=FillRect(dst,&RECT{left:0,top:0,right:w,bottom:h},brush)!=0;
                let _=DeleteObject(brush);
                ok
            }).unwrap();
            let raw=layer.hwnd;
            for alpha in [255,236,182,40] {
                layer.fade(alpha);
                let dc=GetDC(raw);
                assert!(!dc.is_invalid());
                SendMessageW(raw,WM_ERASEBKGND,WPARAM(dc.0 as usize),LPARAM(0));
                let _=InvalidateRect(raw,None,true);
                let _=UpdateWindow(raw);
                let value=GetPixel(dc,41,87);
                ReleaseDC(raw,dc);
                assert_eq!(value,color);
            }
            drop(layer);
            assert!(!IsWindow(raw).as_bool());
        }
        assert!(Hold::paint(r,|_,_,_|false).is_none());
    }
}

//! Explicit opt-in Windows UI regressions. These tests never switch the input
//! desktop or synthesize user input. All actions target windows created here.
use crate::shell;
use std::time::{Duration, Instant};
use windows::{
    core::{w, PCWSTR, PWSTR},
    Win32::{
        Foundation::{CloseHandle, BOOL, HWND, LPARAM, WAIT_OBJECT_0, WPARAM},
        System::{LibraryLoader::GetModuleHandleW, StationsAndDesktops::*, Threading::*},
        UI::WindowsAndMessaging::*,
    },
};

/// Resident set, private commit and private resident set, in KiB on x64.
pub(crate) fn footprint() -> (usize, usize, usize) {
    #[link(name = "psapi")]
    unsafe extern "system" {
        fn GetProcessMemoryInfo(h: isize, ptr: *mut usize, len: u32) -> i32;
    }
    let mut counters = [0usize; 12];
    let len = std::mem::size_of_val(&counters) as u32;
    assert_ne!(unsafe {GetProcessMemoryInfo(-1,counters.as_mut_ptr(),len)},0);
    (counters[2]>>10,counters[9]>>10,counters[10]>>10)
}

/// GetGuiResources is per process, even on an isolated desktop. Keep other
/// tests and their worker threads out of the delta without relaxing the limit.
/// The child executes this same test with the same cycle count and assertions.
pub(crate) fn resource_test(name: &str, run: impl FnOnce()) {
    const CHILD: &str = "MACDOCK_RESOURCE_TEST_CHILD";
    if let Some(marker) = std::env::var_os(CHILD) {
        assert_eq!(marker, name);
        run();
        println!("isolated resource check complete: {name}");
        return;
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name, "--ignored", "--nocapture", "--test-threads=1"])
        .env(CHILD, name)
        .output()
        .expect("launch isolated resource test");
    let log = String::from_utf8_lossy(&output.stdout);
    print!("{log}");
    assert!(
        output.status.success()
            && log.contains(&format!("isolated resource check complete: {name}")),
        "{name} did not finish successfully ({})\n{}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
}

pub(crate) struct Desktop {
    previous: HDESK,
    handle: HDESK,
    name: Vec<u16>,
}
impl Desktop {
    pub(crate) fn isolated() -> Self {
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let seq = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let name = shell::wide(&format!("MacDock-Test-{}-{seq}", std::process::id()));
        unsafe {
            let previous = GetThreadDesktop(GetCurrentThreadId()).unwrap();
            let handle = CreateDesktopW(
                PCWSTR(name.as_ptr()),
                None,
                None,
                DESKTOP_CONTROL_FLAGS(0),
                0x10000000,
                None,
            )
            .unwrap();
            assert_ne!(previous, handle);
            let desktop = Self { previous, handle, name };
            SetThreadDesktop(handle).unwrap();
            assert_eq!(GetThreadDesktop(GetCurrentThreadId()).unwrap(), handle);
            desktop
        }
    }
}
impl Drop for Desktop {
    fn drop(&mut self) {
        unsafe {
            let _ = SetThreadDesktop(self.previous);
            let _ = CloseDesktop(self.handle);
        }
    }
}

fn wait_for(timeout: u64, mut done: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    loop {
        unsafe {
            let mut m = MSG::default();
            while PeekMessageW(&mut m, HWND::default(), 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        }
        if done() {
            return true;
        }
        if start.elapsed() > Duration::from_millis(timeout) {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

unsafe fn exercise(h: HWND, maximized: bool, rounds: usize) {
    assert!(IsWindowVisible(h).as_bool());
    for _ in 0..rounds {
        assert_eq!(IsZoomed(h).as_bool(), maximized);
        assert!(
            crate::fullscreen_rect(h).is_none(),
            "a normal/maximized window is not full screen"
        );
        shell::observe_placement(h);
        // The minimize request comes from outside the Dock, as on a title bar.
        PostMessageW(h, WM_SYSCOMMAND, WPARAM(SC_MINIMIZE as usize), LPARAM(0)).unwrap();
        assert!(wait_for(3500, || IsIconic(h).as_bool()), "did not minimize");
        shell::take_restore_counts();
        shell::restore(h);
        assert_eq!(shell::take_restore_counts(), (1, 1));
        assert!(
            wait_for(4000, || !IsIconic(h).as_bool() && IsZoomed(h).as_bool() == maximized),
            "incorrect size on restore"
        );
        // A second restore or an asynchronous placement change must not
        // drop the window out of maximized state after the first frame.
        wait_for(220, || false);
        assert_eq!(IsZoomed(h).as_bool(), maximized);
    }
}

#[test]
#[ignore = "isolated native test desktop"]
fn native_placement_and_fullscreen() {
    let _desktop = Desktop::isolated();
    unsafe {
        let h = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            w!("STATIC"),
            w!("MacDock native placement"),
            WS_OVERLAPPEDWINDOW,
            140,
            90,
            540,
            460,
            HWND::default(),
            HMENU::default(),
            GetModuleHandleW(None).unwrap(),
            None,
        )
        .unwrap();
        let _ = ShowWindow(h, SW_SHOWNORMAL);
        exercise(h, false, 2);
        let _ = ShowWindow(h, SW_SHOWMAXIMIZED);
        exercise(h, true, 3);
        let _ = ShowWindow(h, SW_RESTORE);
        exercise(h, false, 2);
        let area = crate::window_monitor(h).unwrap();
        SetWindowLongW(h, GWL_STYLE, (WS_POPUP | WS_VISIBLE).0 as i32);
        SetWindowPos(
            h,
            HWND::default(),
            area.left,
            area.top,
            area.right - area.left,
            area.bottom - area.top,
            SWP_FRAMECHANGED | SWP_NOZORDER | SWP_NOACTIVATE,
        )
        .unwrap();
        assert_eq!(crate::fullscreen_rect(h), Some(area));
        SetWindowPos(
            h,
            HWND::default(),
            area.left,
            area.top,
            area.right - area.left,
            area.bottom - area.top - 50,
            SWP_NOZORDER | SWP_NOACTIVATE,
        )
        .unwrap();
        assert_eq!(crate::fullscreen_rect(h), None);
        DestroyWindow(h).unwrap();
    }
}

struct TestBrowser {
    process: PROCESS_INFORMATION,
    desktop: HDESK,
}
impl TestBrowser {
    unsafe fn new(desktop: &mut Desktop, mode: &str) -> Self {
        let exe = std::env::var_os("MACDOCK_TEST_CHROME").expect("set MACDOCK_TEST_CHROME to the path to chrome.exe");
        let exe = std::path::PathBuf::from(exe).canonicalize().unwrap();
        assert!(exe.is_file());
        let data = std::path::PathBuf::from(crate::config::dir()).join(mode);
        std::fs::create_dir_all(data.parent().unwrap()).unwrap();
        std::fs::create_dir(&data).unwrap();
        let mut cmd = shell::wide(&format!(
            r#""{}" --user-data-dir="{}" --no-first-run --no-default-browser-check --disable-background-networking --disable-sync --disable-extensions --disable-background-mode --new-window --{} about:blank"#,
            exe.display(),
            data.display(),
            mode
        ));
        let si = STARTUPINFOW {
            cb: size_of::<STARTUPINFOW>() as u32,
            lpDesktop: PWSTR(desktop.name.as_mut_ptr()),
            ..Default::default()
        };
        let mut process = PROCESS_INFORMATION::default();
        CreateProcessW(
            PCWSTR(shell::wide(&exe.to_string_lossy()).as_ptr()),
            PWSTR(cmd.as_mut_ptr()),
            None,
            None,
            false,
            PROCESS_CREATION_FLAGS(0),
            None,
            None,
            &si,
            &mut process,
        )
        .unwrap();
        Self {
            process,
            desktop: desktop.handle,
        }
    }
    fn windows(&self) -> Vec<HWND> {
        struct Scan {
            pid: u32,
            windows: Vec<HWND>,
        }
        unsafe extern "system" fn visit(h: HWND, l: LPARAM) -> BOOL {
            let ctx = &mut *(l.0 as *mut Scan);
            if shell::window_pid(h) == ctx.pid && IsWindowVisible(h).as_bool() {
                let mut class = [0u16; 80];
                let n = GetClassNameW(h, &mut class) as usize;
                if String::from_utf16_lossy(&class[..n]).starts_with("Chrome_WidgetWin_") {
                    ctx.windows.push(h);
                }
            }
            true.into()
        }
        let mut ctx = Scan {
            pid: self.process.dwProcessId,
            windows: Vec::new(),
        };
        unsafe {
            let _ = EnumDesktopWindows(self.desktop, Some(visit), LPARAM(&mut ctx as *mut _ as isize));
        }
        ctx.windows
    }
}
impl Drop for TestBrowser {
    fn drop(&mut self) {
        unsafe {
            for h in self.windows() {
                if shell::window_pid(h) == self.process.dwProcessId {
                    let _ = PostMessageW(h, WM_CLOSE, WPARAM(0), LPARAM(0));
                }
            }
            // Only the fresh process owned by this test. No global name lookup.
            if WaitForSingleObject(self.process.hProcess, 6000) != WAIT_OBJECT_0 {
                let _ = TerminateProcess(self.process.hProcess, 1);
                let _ = WaitForSingleObject(self.process.hProcess, 1500);
            }
            let _ = CloseHandle(self.process.hThread);
            let _ = CloseHandle(self.process.hProcess);
        }
    }
}

#[test]
#[ignore = "starts a new Chrome process on a private test desktop with an empty profile"]
fn chrome_on_private_desktop() {
    let mut desktop = Desktop::isolated();
    for mode in ["start-maximized", "start-fullscreen"] {
        unsafe {
            let browser = TestBrowser::new(&mut desktop, mode);
            assert!(
                wait_for(15000, || !browser.windows().is_empty()),
                "Chrome did not make a private window"
            );
            wait_for(1200, || false);
            let mut windows = browser.windows();
            // Chrome displays a transient "exit full screen" bubble in
            // a separate top-level window. The document is the large one.
            windows.retain(|&h| {
                let mut r = windows::Win32::Foundation::RECT::default();
                let _ = GetWindowRect(h, &mut r);
                println!(
                    "Chrome frame {mode} style={:08x} ex={:08x} rect={r:?}",
                    GetWindowLongW(h, GWL_STYLE),
                    GetWindowLongW(h, GWL_EXSTYLE)
                );
                r.bottom - r.top > 240
                    && r.right - r.left > 320
                    && GetWindowLongW(h, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0 == 0
            });
            assert_eq!(windows.len(), 1);
            let h = windows[0];
            println!(
                "{mode} zoomed={} style={:08x} fullscreen={}",
                IsZoomed(h).as_bool(),
                GetWindowLongW(h, GWL_STYLE),
                crate::fullscreen_rect(h).is_some()
            );
            if mode == "start-maximized" {
                crate::stage::preview_private_client(h);
                exercise(h, true, 4);
                PostMessageW(h, WM_SYSCOMMAND, WPARAM(SC_RESTORE as usize), LPARAM(0)).unwrap();
                assert!(wait_for(4000, || !IsZoomed(h).as_bool()));
                exercise(h, false, 2);
            } else {
                assert_eq!(crate::fullscreen_rect(h), crate::window_monitor(h));
            }
        }
    }
}

#[test]
#[ignore = "context menu on a private, non-input desktop only"]
fn apps_context_private_desktop() {
    use crate::menu::{apps_popup, Anchor, Entry, APP_PROBE};
    let _desktop = Desktop::isolated();
    crate::gfx::load_fonts();
    unsafe {
        let owner = CreateWindowExW(
            WINDOW_EX_STYLE::default(), w!("STATIC"), w!("Demo library"), WS_POPUP,
            52, 60, 640, 520, HWND::default(), HMENU::default(), GetModuleHandleW(None).unwrap(), None
        ).unwrap();
        let _ = ShowWindow(owner, SW_SHOWNORMAL);
        let entries = [Entry::item("Keep in Dock"),Entry::item("Automatic Category")];
        for scale in [1.,1.25,1.5,2.] {
            for action in [1,2,4,3] {
                crate::EVENTS.with(|q| q.borrow_mut().clear());
                APP_PROBE.set(action);
                let chosen = apps_popup(owner,&entries,Anchor::Point(340,170),scale);
                let closed = crate::EVENTS.with(|q| q.borrow().iter().any(|e|
                    matches!(e,crate::Ev::Fly(h,crate::flyout::FlyEv::MenuOutside) if *h==owner.0 as isize)));
                assert_eq!(chosen, (action == 1).then_some(0), "scale={scale} action={action}");
                assert_eq!(closed, action == 3, "scale={scale} action={action}");
                assert!(IsWindowVisible(owner).as_bool());
                assert!(windows::Win32::UI::Input::KeyboardAndMouse::GetCapture().0.is_null());
            }
        }
        DestroyWindow(owner).unwrap();
    }
    println!("Private apps menu: 16 choices, owner clicks, Esc and outside clicks passed");
}

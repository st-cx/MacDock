//! Owned DWM image for overview and Dock previews. Windows can retain
//! the full last frame of an iconic window even when there is no Dock
//! snapshot (e.g. Stage Manager, Show Desktop, or a native minimize).
use crate::shell;
use windows::Win32::{Foundation::HWND, Graphics::Dwm::*, UI::WindowsAndMessaging::*};

pub(crate) struct Picture {
    id: isize,
    pub size: (i32, i32),
}

impl Drop for Picture {
    fn drop(&mut self) {
        if self.id != 0 {
            unsafe {
                let _ = DwmUnregisterThumbnail(self.id);
            }
        }
    }
}

fn usable(w: i32, h: i32, iconic: bool) -> bool {
    // Some theme/driver combinations only offer an icon or title-bar
    // stub. Do not stretch that over a valid saved image.
    (1..=65535).contains(&w)
        && (1..=65535).contains(&h)
        && (!iconic || (h >= 48 && w >= 48 && w.max(h) >= 96))
}

impl Picture {
    pub fn bind(host: HWND, source: HWND, pid: u32) -> Option<Self> {
        if pid == 0
            || source.is_invalid()
            || host.is_invalid()
            || source == host
            || shell::window_pid(source) != pid
        {
            return None;
        }
        unsafe {
            let id = DwmRegisterThumbnail(host, source)
                .ok()
                .filter(|id| *id != 0)?;
            let mut picture = Self { id, size: (0, 0) };
            let sz = DwmQueryThumbnailSourceSize(id).ok()?;
            if !usable(sz.cx, sz.cy, IsIconic(source).as_bool()) || shell::window_pid(source) != pid
            {
                return None;
            }
            if !picture.update(&DWM_THUMBNAIL_PROPERTIES {
                dwFlags: 8,
                fVisible: false.into(),
                ..Default::default()
            }) {
                return None;
            }
            picture.size = (sz.cx, sz.cy);
            Some(picture)
        }
    }

    pub fn update(&self, props: &DWM_THUMBNAIL_PROPERTIES) -> bool {
        unsafe { DwmUpdateThumbnailProperties(self.id, props) }.is_ok()
    }

    #[cfg(test)]
    pub fn fixture() -> Self {
        Self {
            id: 0,
            size: (640, 480),
        }
    }
}

#[cfg(test)]
pub(crate) fn fixtures(n: usize, minimized: usize, test: impl FnOnce(HWND, &[HWND])) {
    use windows::core::w;
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    let _desktop = crate::desktop_tests::Desktop::isolated();
    crate::gfx::load_fonts();
    unsafe {
        let inst = GetModuleHandleW(None).unwrap();
        let host = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
            w!("STATIC"),
            w!("Private preview"),
            WS_POPUP,
            0,
            0,
            1600,
            1000,
            None,
            None,
            inst,
            None,
        )
        .unwrap();
        let sources: Vec<_> = (0..n)
            .map(|i| {
                let h = CreateWindowExW(
                    WS_EX_NOACTIVATE,
                    w!("STATIC"),
                    w!("Fixture"),
                    WS_OVERLAPPEDWINDOW,
                    20,
                    20,
                    640 + i as i32,
                    400,
                    None,
                    None,
                    inst,
                    None,
                )
                .unwrap();
                let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
                if i < minimized {
                    let _ = ShowWindow(h, SW_SHOWMINNOACTIVE);
                }
                h
            })
            .collect();
        test(host, &sources);
        for (i, source) in sources.into_iter().enumerate() {
            assert_eq!(IsIconic(source).as_bool(), i < minimized);
            DestroyWindow(source).unwrap();
        }
        DestroyWindow(host).unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::core::w;
    use windows::Win32::{Foundation::RECT, System::LibraryLoader::GetModuleHandleW};

    #[test]
    fn reject_only_invalid_sources_and_iconic_stubs() {
        for (w, h) in [(0, 500), (-1, 42), (620, 0), (80, 70000)] {
            assert!(!usable(w, h, false));
        }
        for (w, h) in [(160, 28), (32, 32), (64, 64)] {
            assert!(!usable(w, h, true));
            assert!(usable(w, h, false));
        }
        for (w, h) in [(640, 480), (384, 900), (1920, 1080)] {
            assert!(usable(w, h, true));
        }
    }

    #[test]
    #[ignore = "synthetic iconic windows on a private Win32 desktop"]
    fn native_minimize_keeps_a_compositor_preview() {
        let _desktop = crate::desktop_tests::Desktop::isolated();
        unsafe {
            let make = |style| {
                CreateWindowExW(
                    WS_EX_NOACTIVATE,
                    w!("STATIC"),
                    w!("Preview fixture"),
                    style,
                    24,
                    18,
                    704,
                    412,
                    None,
                    None,
                    GetModuleHandleW(None).unwrap(),
                    None,
                )
                .unwrap()
            };
            let host = make(WS_POPUP);
            let src = make(WS_OVERLAPPEDWINDOW);
            let pid = std::process::id();
            let _ = ShowWindow(src, SW_SHOWNOACTIVATE);
            let _ = ShowWindow(host, SW_SHOWNOACTIVATE);
            assert!(Picture::bind(host, src, pid.wrapping_add(1)).is_none());
            assert!(Picture::bind(src, src, pid).is_none());
            let props = DWM_THUMBNAIL_PROPERTIES {
                dwFlags: 13,
                opacity: 255,
                fVisible: true.into(),
                rcDestination: RECT {
                    left: 0,
                    top: 0,
                    right: 260,
                    bottom: 160,
                },
                ..Default::default()
            };
            for iteration in 0..24 {
                if iteration == 1 {
                    let _ = ShowWindow(src, SW_SHOWMINNOACTIVE);
                }
                let pic = Picture::bind(host, src, pid).expect("full-size compositor source");
                if iteration < 2 {
                    println!("preview {iteration} source {:?}", pic.size);
                }
                assert!(pic.update(&props));
                assert_eq!(IsIconic(src).as_bool(), iteration != 0);
                let id = pic.id;
                drop(pic);
                assert!(DwmQueryThumbnailSourceSize(id).is_err());
            }
            DestroyWindow(src).unwrap();
            assert!(Picture::bind(host, src, pid).is_none());
            DestroyWindow(host).unwrap();
        }
    }
}

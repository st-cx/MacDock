//! Build-dependent Desktop features. Keep ordinary window switching and the
//! wallpaper renderer available even when modern shell interfaces are absent.
use std::sync::OnceLock;
use windows::Win32::System::SystemInformation::OSVERSIONINFOW;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Capabilities {
    pub build: u32,
    pub rounded: bool,
    pub live_glass: bool,
    pub spaces: bool,
    pub symbols: &'static str,
}

impl Capabilities {
    fn for_build(build: u32) -> Self {
        let eleven = build >= 22000;
        Self {
            build,
            rounded: eleven,
            live_glass: build >= 20348,
            // These private desktop interface IDs only match this shell series.
            spaces: (26100..27000).contains(&build),
            symbols: if eleven {
                "Segoe Fluent Icons"
            } else {
                "Segoe MDL2 Assets"
            },
        }
    }
}

pub fn features() -> &'static Capabilities {
    static SYSTEM: OnceLock<Capabilities> = OnceLock::new();
    SYSTEM.get_or_init(|| {
        #[link(name = "ntdll")]
        extern "system" {
            fn RtlGetVersion(info: *mut OSVERSIONINFOW) -> i32;
        }
        let mut version = OSVERSIONINFOW {
            dwOSVersionInfoSize: size_of::<OSVERSIONINFOW>() as u32,
            ..Default::default()
        };
        let build = if unsafe { RtlGetVersion(&mut version) } == 0 {
            version.dwBuildNumber
        } else {
            0
        };
        Capabilities::for_build(build)
    })
}

/// Offline packaging check. Never creates windows, changes shell settings,
/// reads user profiles or installs hooks. Designed for redirected stdout.
pub fn self_test() -> bool {
    let f = features();
    let fonts = crate::gfx::font_status();
    let icons = crate::gfx::text_ex(
        "\u{E995}\u{E721}",
        crate::gfx::Font {
            face: f.symbols,
            px: 20,
            weight: 400,
        },
        (255, 255, 255),
    )
    .is_some_and(|pm| pm.data().chunks_exact(4).any(|px| px[3] > 0));
    let mut pixmap = tiny_skia::Pixmap::new(96, 48).expect("fixed size");
    pixmap.fill(tiny_skia::Color::from_rgba8(90, 140, 205, 255));
    crate::gfx::blur(&mut pixmap, 8.);
    let glass = crate::gfx::dock_glass(&pixmap, 4., 4., 88., 40., 12., 6., (0., 0.), (0., 0.)).is_some();
    let passed = icons && glass && fonts.iter().all(|v| *v);
    let status = serde_json::json!({
        "ok":passed, "version":crate::update::VERSION, "arch":std::env::consts::ARCH,
        "windows_build":f.build,"symbols":f.symbols,"icon_raster":icons,
        "fonts_loaded":fonts, "glass_render":glass,"borderless_capture_api":f.live_glass,
        "extended_spaces":f.spaces,
    });
    use std::io::Write;
    let _ = writeln!(std::io::stdout(), "{status}");
    passed
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn windows_ten_and_unknown_use_conservative_paths() {
        for n in [0, 18362, 19041, 19045] {
            let f = Capabilities::for_build(n);
            assert!(!f.live_glass && !f.rounded && !f.spaces);
            assert_eq!(f.symbols, "Segoe MDL2 Assets");
        }
        for n in [22000, 22621, 26100, 26200, 28000] {
            let f = Capabilities::for_build(n);
            assert!(f.live_glass && f.rounded);
            assert_eq!(f.spaces, n == 26100 || n == 26200);
        }
        assert!(features().build > 0);
    }
}

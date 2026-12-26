//! Optional Dock artwork, independent of the shared, auto-saved config.json.
//! Legacy rules are immutable. In-app edits override them, keyed by launch target.
use serde_json::Value;
use std::{collections::HashMap, path::{Path, PathBuf}, sync::OnceLock};
use tiny_skia::Pixmap;

#[derive(Debug)]
struct Rule {
    image: Option<PathBuf>,
    size: Option<u8>,
}

type Rules = HashMap<String, Rule>;

fn parse(dir: &Path, json: &str) -> Rules {
    let mut rules = Rules::new();
    let Ok(Value::Array(items)) = serde_json::from_str(json.trim_start_matches('\u{feff}')) else {
        return rules;
    };
    for item in items {
        let Some(target) = item["Target"].as_str().filter(|s| !s.is_empty()) else { continue };
        // Only the local PNG copies created by the tool. Never load an executable or a remote path.
        let image = item["Image"].as_str().filter(|name| {
            name.strip_suffix(".png").is_some_and(|stem| {
                stem.len() == 32 && stem.bytes().all(|b| b.is_ascii_hexdigit())
            })
        }).map(|name| dir.join(name));
        let size = item["Size"].as_u64().filter(|n| (50..=100).contains(n)).map(|n| n as u8);
        if image.is_some() || size.is_some() {
            rules.insert(target.to_lowercase(), Rule { image, size });
        }
    }
    rules
}

fn lookup<'a>(rules: &'a Rules, spec: &str, exe: Option<&str>) -> Option<&'a Rule> {
    if rules.is_empty() { return None; }
    rules.get(&spec.to_lowercase()).or_else(|| rules.get(&exe?.to_lowercase()))
}

fn apply(rule: &Rule, px: u32, native: impl FnOnce() -> Option<Pixmap>) -> Option<Pixmap> {
    let image = rule.image.as_ref()
        .and_then(|p| crate::gfx::image_file(p.to_str()?, 256))
        .filter(|p| p.pixels().iter().any(|b| b.alpha() >= 16));
    let raw = image.or_else(native)?;
    Some(crate::tile::native_sized(raw, px, rule.size))
}

pub fn render(spec: &str, exe: Option<&str>, px: u32) -> Option<Pixmap> {
    static RULES: OnceLock<Rules> = OnceLock::new();
    let rules = RULES.get_or_init(|| {
        let dir = PathBuf::from(crate::config::dir()).join("icon-adjustments");
        let Ok(text) = std::fs::read_to_string(dir.join("icons.json")) else { return Rules::new() };
        parse(&dir, &text)
    });
    let rule = lookup(rules, spec, exe)?;
    apply(rule, px, || crate::shell::icon(spec, px.max(128))
        .or_else(|| crate::shell::icon(exe?, px.max(128))))
}

pub fn key(spec:&str)->String{format!("pin:{}",spec.to_lowercase())}

/// Use the launch target for both unpinned and pinned instances. Older
/// versions stored the original per-item key or a direct path.
pub fn setting<'a>(cfg:&'a crate::config::Config,item:&str,spec:&str)->Option<&'a Value>{
    cfg.icon_overrides.get(&key(spec)).or_else(||cfg.icon_overrides.get(item))
}
pub fn size(value:&Value)->Option<u8>{value["Size"].as_u64().filter(|n|(50..=100).contains(n)).map(|n|n as u8)}
fn local_image(value:&Value)->Option<&str>{
    let file=value["Image"].as_str()?;
    let stem=file.strip_suffix(".png")?;
    (stem.len()==32 && stem.bytes().all(|b|b.is_ascii_hexdigit())).then_some(file)
}
fn read_image(path:&str,px:u32)->Option<Pixmap>{
    let ext=Path::new(path).extension().and_then(|s|s.to_str()).unwrap_or("").to_ascii_lowercase();
    let raw=match ext.as_str(){
        "lnk"|"exe"|"dll"=>crate::shell::icon(path,px),
        _=>crate::gfx::image_file(path,px)
    }?;
    raw.pixels().iter().any(|p|p.alpha()>=16).then_some(raw)
}
pub fn source(value:&Value,px:u32)->Option<Pixmap>{
    if let Some(leaf)=local_image(value){
        let path=PathBuf::from(crate::config::dir()).join("icon-adjustments").join(leaf);
        return read_image(path.to_str()?,px);
    }
    // Read legacy string-based choices without writing paths to new entries.
    read_image(value.as_str()?,px)
}
pub fn choose(owner:windows::Win32::Foundation::HWND)->Option<String>{
    let path=crate::shell::pick_icon_file(owner)?;
    let dir=PathBuf::from(crate::config::dir()).join("icon-adjustments");
    let ok=(||{
        let raw=read_image(&path,512)?;
        std::fs::create_dir_all(&dir).ok()?;
        let name=format!("{:032x}.png",unsafe{windows::Win32::System::Com::CoCreateGuid()}.ok()?.to_u128());
        let out=dir.join(&name);
        crate::gfx::save_icon(out.to_str()?,&raw).then_some(name)
    })();
    if ok.is_none(){
        let msg=crate::shell::wide(crate::i18n::t("Choose a readable image or app icon."));
        use windows::Win32::UI::WindowsAndMessaging::*;
        unsafe{MessageBoxW(owner,windows::core::PCWSTR(msg.as_ptr()),windows::core::w!("MacDock"),MB_OK|MB_ICONWARNING);}
    }
    ok
}
pub const SIZES:[u8;7]=[50,60,70,80,85,90,100];

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn customization_survives_pinning_and_rejects_untrusted_paths(){
        let spec=r"C:\工具\Photos.exe";
        let mut cfg=crate::config::Config::default();
        let key=key(spec);
        cfg.icon_overrides.insert(key.clone(),serde_json::json!({"Size":85,"Image":"12345678901234567890123456789012.png"}));
        let val=setting(&cfg,"running:1",spec).unwrap();
        assert_eq!(setting(&cfg,&key,&spec.to_lowercase()),Some(val));
        assert_eq!(size(val),Some(85));
        assert!(local_image(val).is_some());
        for file in ["../local.png","a.dll","\\\\server\\share\\test.png",""]{
            let val=serde_json::json!({"Size":170,"Image":file});
            assert_eq!(local_image(&val),None);assert_eq!(size(&val),None);
        }
    }

    #[test]
    fn exact_pin_wins_over_exe_and_unrelated_apps_stay_native() {
        let rules = parse(Path::new("icons"), r#"[
            {"Target":"C:\\办公\\App.exe","Size":88},
            {"Target":"shell:AppsFolder\\Editor","Size":62},
            {"Target":"pin.lnk","Image":"0123456789abcdef0123456789abcdef.png","Size":0}
        ]"#);
        let exe = Some(r"c:\办公\app.EXE");
        assert_eq!(lookup(&rules, r"shell:AppsFolder\EDITOR", exe).unwrap().size, Some(62));
        assert_eq!(lookup(&rules, "other.lnk", exe).unwrap().size, Some(88));
        assert!(lookup(&rules, r"d:\办公\app.exe", None).is_none());
        let pin = lookup(&rules, "PIN.LNK", exe).unwrap();
        assert!(pin.image.as_ref().unwrap().starts_with("icons"));
        assert!(pin.size.is_none());
    }

    #[test]
    fn corrupt_file_invalid_scales_and_nonlocal_images_are_ignored() {
        for bad in ["{", "null", r#"[{"Target":"a","Size":49,"Image":"../a.png"},
            {"Target":"b","Size":101,"Image":"file.exe"},{"Size":90}]"#] {
            assert!(parse(Path::new("."), bad).is_empty());
        }
    }

    #[test]
    fn missing_png_falls_back_and_size_keeps_the_slot_unchanged() {
        let rule = Rule { image: Some("not-found.png".into()), size: Some(60) };
        let result = apply(&rule, 100, || {
            let mut p = Pixmap::new(50, 50)?;
            p.fill(tiny_skia::Color::WHITE);
            Some(p)
        }).unwrap();
        assert_eq!(result.width(), 100);
        assert_eq!(result.pixels()[5000..5100].iter().filter(|p| p.alpha() >= 128).count(), 60);
        assert!(apply(&rule, 100, || None).is_none());
    }
}

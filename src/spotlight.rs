//! Spotlight, as on macOS 26: a Liquid Glass capsule in the upper part of the screen that grows downward
//! with the results as you type: a sum worked out, apps (the same list the Apps window shows, the ones opened
//! lately first), Windows settings pages (English and Indonesian words find them), recently opened files and
//! folders, then a web search. Opens from the menu bar's magnifier or Alt+Space.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Instant;

use tiny_skia::Pixmap;

use crate::flyout::{white, Cmd, Content, ItemPointer, Ui, ACCENT, MARGIN};
use windows::Win32::Foundation::RECT;
use crate::i18n::t;
use crate::launchpad::{ease_out, notify, rank, refresh, App, BLINK_MS, CATALOG, NOTIFY, RESULTS_IN_MS};

const W: f32 = 660.0;
const PAD: (f32, f32) = (16.0, 0.0);
/// the capsule: its height is twice the glass corner radius, so the ends are round
const BAR: f32 = 52.0;
const ROW: f32 = 40.0;
/// result rows above the web row
const MAX_ROWS: usize = 8;
const LIST_TOP: f32 = BAR + 7.0;
const LIST_PAD: f32 = 9.0;
/// the tallest it gets: every result row plus the web row
const MAX_H: f32 = LIST_TOP + (MAX_ROWS + 1) as f32 * ROW + LIST_PAD;
/// where the capsule's top sits, as a fraction of the screen height (macOS keeps it above the middle)
const TOP: f32 = 0.22;

const ID_FIELD: u32 = 1;
const ID_ROW: u32 = 10;

/// A row under the field.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Hit {
    /// the query is a sum: its result
    Calc,
    App(usize),
    Setting(usize),
    File(usize),
    Window(usize),
    Web,
}

/// A Windows settings page: its name (English, shown through `t`), its ms-settings: address, and more words
/// that find it (English and Indonesian, lower case).
struct Page {
    name: &'static str,
    uri: &'static str,
    words: &'static str,
}

const PAGES: &[Page] = &[
    Page { name: "Wi-Fi", uri: "ms-settings:network-wifi", words: "wifi wireless internet jaringan nirkabel 无线网络 无线网" },
    Page { name: "Bluetooth & devices", uri: "ms-settings:bluetooth", words: "bluetooth devices perangkat headset earbuds 蓝牙 耳机 设备" },
    Page { name: "Network & internet", uri: "ms-settings:network-status", words: "network internet jaringan ethernet lan 以太网 网络 互联网" },
    Page { name: "VPN", uri: "ms-settings:network-vpn", words: "vpn 虚拟专用网络" },
    Page { name: "Mobile hotspot", uri: "ms-settings:network-mobilehotspot", words: "hotspot tethering 热点 网络共享" },
    Page { name: "Airplane mode", uri: "ms-settings:network-airplanemode", words: "airplane flight pesawat 飞行" },
    Page { name: "Proxy", uri: "ms-settings:network-proxy", words: "proxy 代理服务器" },
    Page { name: "Display", uri: "ms-settings:display", words: "display screen monitor resolution brightness scale layar resolusi kecerahan skala 显示 屏幕 亮度 分辨率 缩放" },
    Page { name: "Night light", uri: "ms-settings:nightlight", words: "night light blue cahaya malam 护眼 夜间 蓝光" },
    Page { name: "Graphics", uri: "ms-settings:display-advancedgraphics", words: "graphics gpu grafis 显卡 图形设置" },
    Page { name: "Sound", uri: "ms-settings:sound", words: "sound audio volume speaker microphone suara 音频 声音 扬声器" },
    Page { name: "Volume mixer", uri: "ms-settings:apps-volume", words: "volume mixer 音量 混音器" },
    Page { name: "Notifications", uri: "ms-settings:notifications", words: "notifications notifikasi pemberitahuan focus fokus 消息 通知 专注" },
    Page { name: "Power & battery", uri: "ms-settings:powersleep", words: "power battery sleep energy daya baterai tidur hemat 睡眠 电源 电池 节电" },
    Page { name: "Storage", uri: "ms-settings:storagesense", words: "storage disk space penyimpanan ruang 磁盘 空间 存储" },
    Page { name: "Multitasking", uri: "ms-settings:multitasking", words: "multitasking snap multitugas 分屏 贴靠" },
    Page { name: "Clipboard", uri: "ms-settings:clipboard", words: "clipboard papan klip 复制 粘贴 剪贴板" },
    Page { name: "Remote Desktop", uri: "ms-settings:remotedesktop", words: "remote rdp jarak jauh 远程桌面" },
    Page { name: "Activation", uri: "ms-settings:activation", words: "activation license aktivasi lisensi 许可证 激活" },
    Page { name: "Recovery", uri: "ms-settings:recovery", words: "recovery reset pemulihan 重置 恢复" },
    Page { name: "Troubleshoot", uri: "ms-settings:troubleshoot", words: "troubleshoot fix masalah 排障 故障排除" },
    Page { name: "About", uri: "ms-settings:about", words: "about specs pc name tentang spesifikasi 硬件配置 关于 电脑名称" },
    Page { name: "Personalization", uri: "ms-settings:personalization", words: "personalization personalisasi tampilan 个性化 外观" },
    Page { name: "Background", uri: "ms-settings:personalization-background", words: "background wallpaper latar 壁纸 桌面背景" },
    Page { name: "Colors", uri: "ms-settings:colors", words: "colors dark mode light accent warna gelap terang 深色模式 浅色模式 主题色 强调色" },
    Page { name: "Themes", uri: "ms-settings:themes", words: "themes tema 主题" },
    Page { name: "Lock screen", uri: "ms-settings:lockscreen", words: "lock screen kunci 锁屏" },
    Page { name: "Taskbar", uri: "ms-settings:taskbar", words: "taskbar bilah tugas 任务栏" },
    Page { name: "Fonts", uri: "ms-settings:fonts", words: "fonts huruf 字体" },
    Page { name: "Installed apps", uri: "ms-settings:appsfeatures", words: "apps uninstall programs aplikasi hapus copot 卸载 应用程序" },
    Page { name: "Default apps", uri: "ms-settings:defaultapps", words: "default apps browser bawaan 浏览器 默认应用" },
    Page { name: "Startup apps", uri: "ms-settings:startupapps", words: "startup boot login 开机启动 启动项" },
    Page { name: "Optional features", uri: "ms-settings:optionalfeatures", words: "optional features fitur 可选功能" },
    Page { name: "Your info", uri: "ms-settings:yourinfo", words: "account profile akun 账号 账户 个人资料" },
    Page { name: "Sign-in options", uri: "ms-settings:signinoptions", words: "sign password pin hello fingerprint sandi masuk 密码 指纹 登录" },
    Page { name: "Date & time", uri: "ms-settings:dateandtime", words: "date time clock timezone tanggal waktu jam zona 时间 时区 时钟" },
    Page { name: "Language & region", uri: "ms-settings:regionlanguage", words: "language region bahasa wilayah 地区 语言" },
    Page { name: "Keyboard", uri: "ms-settings:keyboard", words: "keyboard typing papan ketik 键盘 输入 打字" },
    Page { name: "Mouse", uri: "ms-settings:mousetouchpad", words: "mouse cursor pointer kursor 鼠标 光标 指针" },
    Page { name: "Touchpad", uri: "ms-settings:devices-touchpad", words: "touchpad trackpad gestures gestur 触控板 手势" },
    Page { name: "Printers & scanners", uri: "ms-settings:printers", words: "printers scanners printer pemindai cetak 打印 扫描" },
    Page { name: "Game Mode", uri: "ms-settings:gaming-gamemode", words: "game gaming permainan 游戏" },
    Page { name: "Accessibility", uri: "ms-settings:easeofaccess", words: "accessibility aksesibilitas 无障碍" },
    Page { name: "Text size", uri: "ms-settings:easeofaccess-display", words: "text size font ukuran teks 字号 字体大小" },
    Page { name: "Privacy & security", uri: "ms-settings:privacy", words: "privacy security privasi keamanan 隐私 安全" },
    Page { name: "Camera", uri: "ms-settings:privacy-webcam", words: "camera webcam kamera 摄像头 相机" },
    Page { name: "Microphone", uri: "ms-settings:privacy-microphone", words: "microphone mic mikrofon 麦克风 话筒" },
    Page { name: "Location", uri: "ms-settings:privacy-location", words: "location gps lokasi 定位 位置" },
    Page { name: "Windows Update", uri: "ms-settings:windowsupdate", words: "update upgrade pembaruan 系统更新 升级" },
];

/// A file or folder from the Recent list Windows keeps (%APPDATA%\Microsoft\Windows\Recent).
#[derive(Clone)]
pub(crate) struct Recent {
    /// as Windows names it: "report.docx", "Downloads"
    name: String,
    /// the .lnk in the Recent folder, which opening goes through
    link: String,
    folder: bool,
}

static RECENT: Mutex<Vec<Recent>> = Mutex::new(Vec::new());
static RECENT_LOADING: AtomicBool = AtomicBool::new(false);
/// file icons by link (None: not found, or still being looked up)
static FILE_ICONS: LazyLock<Mutex<HashMap<String, Option<Arc<Pixmap>>>>> = LazyLock::new(Default::default);
static ICONS_BUSY: AtomicBool = AtomicBool::new(false);

/// A name with a short extension reads as a file ("report.docx"), one without as a folder ("Downloads").
fn looks_like_file(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(stem, ext)| !stem.is_empty() && (1..=5).contains(&ext.len()) && ext.chars().all(|c| c.is_ascii_alphanumeric()))
}

fn local_document(name:&str)->bool{
    if name.starts_with(['.','~']) {return false;}
    let Some((_,ext))=name.rsplit_once('.') else{return false};
    matches!(ext.to_ascii_lowercase().as_str(),"pdf"|"doc"|"docx"|"xlsx"|"xls"|"ppt"|"pptx"|"txt"|"md"|"csv"|"png"|"jpg"|"jpeg"|"webp"|"mp4"|"mov"|"mp3"|"wav"|"rs"|"cpp"|"py"|"json")
}
#[test]
fn local_search_excludes_transient_files(){
    for s in ["~$report.docx","file.pdf.exe","setup.msi","test.lnk","a.tmp",".hidden.txt"]{assert!(!local_document(s));}
    for s in ["安装说明.pdf","报告.DOCX","图像.png"]{assert!(local_document(s));}
}
/// Reads the Recent folder on a worker, newest first, and tells the open panel.
fn load_recent() {
    if RECENT_LOADING.swap(true, Ordering::AcqRel) {
        return;
    }
    let ok = std::thread::Builder::new().name("recent".into()).spawn(|| {
        let dir = std::env::var_os("APPDATA").map(|a| std::path::PathBuf::from(a).join(r"Microsoft\Windows\Recent"));
        let mut list: Vec<(std::time::SystemTime, Recent)> = dir
            .and_then(|d| std::fs::read_dir(d).ok())
            .map(|rd| {
                rd.flatten()
                    .filter_map(|e| {
                        let p = e.path();
                        if !p.extension().is_some_and(|x| x.eq_ignore_ascii_case("lnk")) {
                            return None;
                        }
                        let when = e.metadata().ok()?.modified().ok()?;
                        let name = p.file_stem()?.to_string_lossy().into_owned();
                        // Keep ordinary documents, including notes about installers.
                        let lower = name.to_lowercase();
                        if lower.starts_with("~$") || lower.starts_with(".~") ||
                            [".dmp",".bak",".tmp",".crdownload",".partial",".opdownload",".download",".part",".msi",".msix",".msp",".appx",".msixbundle",".appxbundle"]
                                .iter().any(|ext|lower.ends_with(ext)){return None;}
                        if !crate::apps::non_transient("", &name) && (!looks_like_file(&name)
                            || [".exe", ".msi", ".msix", ".msixbundle", ".appx", ".appxbundle", ".msp", ".tmp", ".crdownload", ".part", ".partial", ".download", ".opdownload"]
                                .iter().any(|ext| lower.ends_with(ext))) { return None; }
                        Some((when, Recent { folder: !looks_like_file(&name), name, link: p.to_string_lossy().into_owned() }))
                    })
                    .collect()
            })
            .unwrap_or_default();
        list.sort_by(|a, b| b.0.cmp(&a.0));
        list.truncate(300);
        // Bounded, non-recursive scan on the existing worker. Never open contents.
        if let Some(home)=std::env::var_os("USERPROFILE") {
            let root=std::path::PathBuf::from(home);
            for folder in ["Desktop","Documents","Downloads"] {
                let dir=root.join(folder);
                let Ok(entries)=std::fs::read_dir(dir) else {continue};
                let mut local=Vec::new();
                for e in entries.flatten().take(512) {
                    use std::os::windows::fs::MetadataExt;
                    let name=e.file_name().to_string_lossy().into_owned();
                    if !local_document(&name){continue;}
                    let Ok(m)=e.metadata() else{continue};
                    if !m.is_file() || m.file_attributes() & (2|4|0x400|0x1000)!=0 {continue;}
                    let Ok(when)=m.modified() else{continue};
                    local.push((when,Recent{name,folder:false,link:e.path().to_string_lossy().into_owned()}));
                }
                local.sort_by(|a,b|b.0.cmp(&a.0));
                list.extend(local.into_iter().take(100));
            }
        }
        *RECENT.lock().unwrap_or_else(|e| e.into_inner()) = list.into_iter().map(|r| r.1).collect();
        RECENT_LOADING.store(false, Ordering::Release);
        notify();
    });
    if ok.is_err() {
        RECENT_LOADING.store(false, Ordering::Release);
    }
}

/// Looks up the icons of these links' targets on a worker (the target's own icon, without the shortcut arrow),
/// then tells the open panel. Links already looked up are skipped.
fn want_icons(links: Vec<String>) {
    let todo: Vec<String> = {
        let mut m = FILE_ICONS.lock().unwrap_or_else(|e| e.into_inner());
        if m.len() > 200 {
            m.clear();
        }
        links.into_iter().filter(|l| !m.contains_key(l)).collect()
    };
    if todo.is_empty() || ICONS_BUSY.swap(true, Ordering::AcqRel) {
        return;
    }
    let ok = std::thread::Builder::new().name("recent icons".into()).spawn(move || {
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED);
        }
        for link in todo {
            let target = if link.ends_with(".lnk"){crate::shell::link_target(&link).unwrap_or_else(||link.clone())}else{link.clone()};
            let pm = crate::shell::icon(&target, 64).map(Arc::new);
            FILE_ICONS.lock().unwrap_or_else(|e| e.into_inner()).insert(link, pm);
        }
        ICONS_BUSY.store(false, Ordering::Release);
        notify();
    });
    if ok.is_err() {
        ICONS_BUSY.store(false, Ordering::Release);
    }
}

fn file_icon(link: &str) -> Option<Arc<Pixmap>> {
    FILE_ICONS.lock().ok()?.get(link).cloned().flatten()
}

// ------------------------------------------------------------------ calculator

/// The query worked out as a sum: numbers, + - * / (x and × and ÷ too), ^, postfix %, brackets. None unless it
/// is one, with at least one operation in it (a bare number is not a sum).
pub(crate) fn calc(q: &str) -> Option<f64> {
    let q = q.trim().trim_start_matches('=');
    let mut p = Calc { s: q.chars().filter(|c| !c.is_whitespace()).collect(), i: 0, ops: 0 };
    if p.s.is_empty() || !p.s.iter().any(|c| c.is_ascii_digit()) {
        return None;
    }
    let v = p.sum()?;
    (p.i == p.s.len() && p.ops > 0 && v.is_finite()).then_some(v)
}

struct Calc {
    s: Vec<char>,
    i: usize,
    ops: usize,
}

impl Calc {
    fn peek(&self) -> Option<char> {
        self.s.get(self.i).copied()
    }

    fn sum(&mut self) -> Option<f64> {
        let mut v = self.product()?;
        while let Some(c @ ('+' | '-')) = self.peek() {
            self.i += 1;
            self.ops += 1;
            let r = self.product()?;
            v = if c == '+' { v + r } else { v - r };
        }
        Some(v)
    }

    fn product(&mut self) -> Option<f64> {
        let mut v = self.power()?;
        while let Some(c @ ('*' | '/' | 'x' | 'X' | '×' | '÷')) = self.peek() {
            self.i += 1;
            self.ops += 1;
            let r = self.power()?;
            v = if matches!(c, '/' | '÷') { v / r } else { v * r };
        }
        Some(v)
    }

    fn power(&mut self) -> Option<f64> {
        let base = self.unary()?;
        if self.peek() == Some('^') {
            self.i += 1;
            self.ops += 1;
            let e = self.power()?; // right to left: 2^3^2 = 2^9
            return Some(base.powf(e));
        }
        Some(base)
    }

    fn unary(&mut self) -> Option<f64> {
        match self.peek()? {
            '-' => {
                self.i += 1;
                Some(-self.unary()?)
            }
            '+' => {
                self.i += 1;
                self.unary()
            }
            _ => self.percent(),
        }
    }

    fn percent(&mut self) -> Option<f64> {
        let mut v = self.atom()?;
        while self.peek() == Some('%') {
            self.i += 1;
            self.ops += 1;
            v /= 100.0;
        }
        Some(v)
    }

    fn atom(&mut self) -> Option<f64> {
        if self.peek()? == '(' {
            self.i += 1;
            let v = self.sum()?;
            if self.peek() == Some(')') {
                self.i += 1;
            } else if self.i < self.s.len() {
                return None;
            } // an unclosed bracket at the end is fine while typing
            return Some(v);
        }
        let start = self.i;
        while self.peek().is_some_and(|c| c.is_ascii_digit() || c == '.') {
            self.i += 1;
        }
        if self.i == start {
            return None;
        }
        self.s[start..self.i].iter().collect::<String>().parse().ok()
    }
}

/// A result as it is shown and copied: plain digits, at most 10 decimals, no trailing zeros.
fn convert_units(query: &str) -> Option<String> {
    let (left, right) = query.split_once(" to ").or_else(|| query.split_once('转'))?;
    let left = left.trim();
    let pos = left.find(|c: char| c.is_alphabetic() || c == '°')?;
    let n = left[..pos].trim().parse::<f64>().ok()?;
    let unit = |s: &str| Some(match s.trim() {
        "km" | "公里" => (0, 1000., 0.), "m" | "米" => (0, 1., 0.),
        "cm" | "厘米" => (0, 0.01, 0.), "mm" | "毫米" => (0, 0.001, 0.),
        "in" | "英寸" => (0, 0.0254, 0.), "ft" | "英尺" => (0, 0.3048, 0.),
        "mi" | "英里" => (0, 1609.344, 0.),
        "kg" | "公斤" | "千克" => (1, 1., 0.), "g" | "克" => (1, 0.001, 0.),
        "lb" | "磅" => (1, 0.45359237, 0.), "斤" => (1, 0.5, 0.),
        "c" | "°c" | "摄氏度" => (2, 1., 0.), "f" | "°f" | "华氏度" => (2, 5./9., 32.),
        "s" | "秒" => (3, 1., 0.), "min" | "分钟" => (3, 60., 0.), "h" | "小时" => (3, 3600., 0.),
        "mib" => (4, 1048576., 0.), "gib" => (4, 1073741824., 0.),
        "mb" => (4, 1e6, 0.), "gb" => (4, 1e9, 0.),
        _ => return None,
    });
    let (a, scale, offset) = unit(&left[pos..])?;
    let (b, to, base) = unit(right)?;
    let v = (n - offset) * scale / to + base;
    (a == b && v.is_finite()).then(|| format!("{} {}", format_number(v), right.trim()))
}

#[test]
fn unit_queries() {
    for (q, want) in [("1英寸转厘米", "2.54 厘米"), ("32 f to c", "0 c"), ("1gib to mib", "1024 mib"), ("-40摄氏度转华氏度", "-40 华氏度")] {
        assert_eq!(convert_units(q).as_deref(), Some(want));
    }
    for q in ["1m to kg", "2+3", "file to folder", "1米转", "1e999m to km"] {
        assert!(convert_units(q).is_none());
    }
}

pub(crate) fn format_number(v: f64) -> String {
    if v != 0.0 && (v.abs() >= 1e15 || v.abs() < 1e-9) {
        return format!("{v:e}");
    }
    let s = format!("{v:.10}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" { "0".into() } else { s.to_string() }
}

// ------------------------------------------------------------------ the panel

pub struct Spotlight {
    apps: Vec<App>,
    recent: Vec<Recent>,
    /// apps opened from here or the Apps window, newest first (their specs)
    used: Vec<String>,
    allow_windows: bool,
    only_windows: bool,
    windows: Option<Vec<crate::window_search::Entry>>,
    first: usize,
    wheel_delta: i32,
    pressed: Option<Hit>,
    window_area: Option<(RECT, f64)>,
    query: String,
    /// the rows under the field, top first (the web row last)
    hits: Vec<Hit>,
    /// the query worked out, when it is a sum
    sum: Option<String>,
    sel: usize,
    /// the content height on screen, easing to `want_h()`
    h: f32,
    blink: Instant,
    changed: Option<Instant>,
    last_tick: Option<Instant>,
    motion: bool,
}

/// %-encode a search for a URL.
fn encode(q: &str) -> String {
    let mut out = String::new();
    for b in q.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// How well a settings page matches: as an app name would (its English or shown name), or 1 when each word of
/// the search starts one of its words ("dark mode", "layar").
fn page_rank(p: &Page, q: &str) -> Option<u8> {
    let by_name = [rank(p.name, q), rank(t(p.name), q)].into_iter().flatten().min().filter(|&r| r <= 3);
    let by_word = (q.chars().count() >= 2 && q.split_whitespace().all(|qw| p.words.split(' ').any(|w| w.starts_with(qw)))).then_some(1);
    [by_name, by_word].into_iter().flatten().min()
}

// Keep the active end of a long query visible. Window titles can be 511
// UTF-16 units: avoid measuring every truncated prefix on every paint.
fn query_tail(query: &str, fits: impl Fn(&str) -> bool) -> &str {
    if fits(query) { return query; }
    let starts: Vec<_> = query.char_indices().map(|(i, _)| i).collect();
    let cut = starts.partition_point(|&i| !fits(&query[i..]));
    starts.get(cut).map_or("", |&i| &query[i..])
}

fn window_title(title: &str, fits: impl Fn(&str) -> bool) -> std::borrow::Cow<'_, str> {
    if fits(title) { return title.into(); }
    let starts: Vec<_> = title.char_indices().map(|(i, _)| i).collect();
    let cut = starts.partition_point(|&i| fits(&format!("{}…", &title[..i])));
    if cut == 0 { return "".into(); }
    format!("{}…", &title[..starts[cut - 1]]).into()
}

fn fit_search_scale(work: RECT, requested: f64) -> f64 {
    let w = f64::from(work.right - work.left);
    let h = f64::from(work.bottom - work.top);
    if w < 1. || h < 1. { return requested; }
    requested.min(w / f64::from(W + 2. * MARGIN)).min(h / f64::from(MAX_H + 2. * MARGIN))
}

impl Spotlight {
    pub fn new(motion: bool) -> Spotlight {
        let mut s = Spotlight::empty(Vec::new(), motion);
        s.used = crate::apps::load_recents();
        s.pick_up();
        refresh();
        load_recent();
        s
    }

    pub fn with_window_search(mut self,on:bool)->Self{
        self.allow_windows=on;
        self
    }

    pub fn windows(motion: bool) -> Self {
        let mut s = Self::empty(Vec::new(), motion).with_window_search(true);
        s.only_windows = true;
        // Keep the same work area for the entire search, even if the pointer
        // crosses onto another display while a query is being typed.
        let (work, scale) = crate::display::cursor_work_area();
        s.window_area = Some((work, fit_search_scale(work, scale)));
        s.set_query("/".into());
        s
    }

    fn empty(apps: Vec<App>, motion: bool) -> Spotlight {
        Spotlight {
            apps,
            recent: Vec::new(),
            used: Vec::new(),
            allow_windows: false,
            only_windows: false,
            windows: None,
            first: 0,
            wheel_delta: 0,
            pressed: None,
            window_area: None,
            query: String::new(),
            hits: Vec::new(),
            sum: None,
            sel: 0,
            h: BAR,
            blink: Instant::now(),
            changed: None,
            last_tick: None,
            motion,
        }
    }

    fn pick_up(&mut self) {
        self.apps = CATALOG.lock().map(|c| c.clone()).unwrap_or_default();
        self.recent = RECENT.lock().map(|r| r.clone()).unwrap_or_default();
        self.filter();
    }

    fn filter(&mut self) {
        if let Some(q) = self.query.trim().strip_prefix('/').filter(|_| self.allow_windows) {
            let items = self.windows.get_or_insert_with(crate::window_search::snapshot);
            self.hits = crate::window_search::ranked(items, q).into_iter().map(Hit::Window).collect();
            self.sum = None;
            self.sel = self.sel.min(self.hits.len().saturating_sub(1));
            self.reveal();
            return;
        }
        if self.windows.take().is_some() { crate::gfx::clear_panel_text(); }
        let raw = self.query.trim().to_lowercase();
        let (scope, q) = match raw.split_once([':', '：']) {
            Some(("app" | "应用", q)) => (1, q.trim()),
            Some(("file" | "文件" | "最近", q)) => (2, q.trim()),
            Some(("settings" | "设置", q)) => (3, q.trim()),
            _ => (0, raw.as_str()),
        };
        let keep = self.hits.get(self.sel).copied();
        self.hits.clear();
        self.sum = None;
        if q.is_empty() {
            self.sel = 0;
            return;
        }
        let (q,ext) = if scope == 2 {
            match q.split_once(' ') {
                Some((suffix,rest)) if suffix.starts_with('.') => (rest.trim(),Some(suffix)),
                None if q.starts_with('.') => ("",Some(q)),
                _ => (q,None),
            }
        } else { (q,None) };
        if scope == 0 { self.sum = convert_units(q).or_else(|| calc(q).map(format_number)); }
        let used = |spec: &str| self.used.iter().position(|u| u == spec).unwrap_or(usize::MAX);
        let mut apps: Vec<(u8, usize, usize, usize)> = self
            .apps
            .iter()
            .enumerate()
            .take(if scope==0 || scope==1 {usize::MAX} else {0})
            .filter_map(|(i, a)| a.search_rank(&q).map(|r| (r, used(&a.spec), a.name.len(), i)))
            .collect();

        apps.sort();
        let mut pages: Vec<(u8, usize, usize)> =
            PAGES.iter().take(if scope==0 || scope==3 {PAGES.len()} else {0}).enumerate().filter_map(|(i, p)| page_rank(p, &q).map(|r| (r, t(p.name).len(), i))).collect();

        pages.sort();
        // files: newest first among equals; a loose in-order match would be noise here
        let mut files: Vec<(u8, usize)> =
            self.recent.iter().take(if scope==0 || scope==2 {self.recent.len()} else {0})
            .enumerate().filter_map(|(i,f)| {
                if (raw.starts_with("最近:") || raw.starts_with("最近：")) && !f.link.to_ascii_lowercase().ends_with(".lnk"){return None;}
                if ext.is_some_and(|e| f.folder || !f.name.to_lowercase().ends_with(e)) { return None; }
                if q.is_empty() { return Some((0,i)); }
                rank(&f.name,q).filter(|&r| r<=3).map(|r|(r,i))
            }).collect();
        files.sort();

        // groups in the order of their best match (apps first on a tie), each sure of a few rows, the rest
        // shared out in that order
        let mut groups: Vec<(u8, usize, Vec<Hit>)> = vec![
            (apps.first().map_or(u8::MAX, |a| a.0), 5, apps.iter().map(|a| Hit::App(a.3)).collect()),
            (pages.first().map_or(u8::MAX, |p| p.0), 2, pages.iter().map(|p| Hit::Setting(p.2)).collect()),
            (files.first().map_or(u8::MAX, |f| f.0), 2, files.iter().map(|f| Hit::File(f.1)).collect()),
        ];
        groups.sort_by_key(|g| g.0);
        let mut left = MAX_ROWS - usize::from(self.sum.is_some());
        let mut take = [0usize; 3];
        for (gi, g) in groups.iter().enumerate() {
            take[gi] = g.2.len().min(g.1).min(left);
            left -= take[gi];
        }
        for (gi, g) in groups.iter().enumerate() {
            let more = (g.2.len() - take[gi]).min(left);
            take[gi] += more;
            left -= more;
        }
        if self.sum.is_some() {
            self.hits.push(Hit::Calc);
        }
        for (gi, g) in groups.iter().enumerate() {
            self.hits.extend(g.2.iter().take(take[gi]));
        }
        if scope == 0 { self.hits.push(Hit::Web); }
        let links: Vec<String> = self.hits.iter().filter_map(|h| if let Hit::File(i) = h { Some(self.recent[*i].link.clone()) } else { None }).collect();
        if !links.is_empty() {
            want_icons(links);
        }
        // new data under the same query keeps the row the user is on
        self.sel = keep.and_then(|k| self.hits.iter().position(|&h| h == k)).unwrap_or(0).min(self.rows().saturating_sub(1));
    }

    /// Rows under the field (none while the field is empty).
    fn rows(&self) -> usize {
        self.hits.len().min(MAX_ROWS+1)
    }

    fn reveal(&mut self) {
        let rows = self.rows();
        if rows == 0 {
            self.first = 0;
            self.sel = 0;
            return;
        }
        self.sel = self.sel.min(self.hits.len() - 1);
        self.first = self.first.min(self.sel).min(self.hits.len() - rows);
        if self.sel >= self.first + rows { self.first = self.sel + 1 - rows; }
    }

    fn visible_row(&self, id: u32) -> Option<usize> {
        let row = id.checked_sub(ID_ROW)? as usize;
        (self.first..self.first + self.rows()).contains(&row).then_some(row)
    }

    fn want_h(&self) -> f32 {
        match self.rows() {
            0 => BAR,
            n => LIST_TOP + n as f32 * ROW + LIST_PAD,
        }
    }

    fn set_query(&mut self, q: String) {
        if self.only_windows && !q.starts_with('/') { return; }
        self.first = 0;
        self.wheel_delta = 0;
        self.pressed = None;
        self.query = q;
        self.hits.clear();
        self.sel = 0;
        self.blink = Instant::now();
        self.filter();
        if self.motion {
            self.changed = Some(Instant::now());
        } else {
            self.h = self.want_h();
        }
    }

    fn open(&self, row: usize) -> Cmd {
        match self.hits.get(row) {
            Some(&Hit::Window(i)) => self.windows.as_ref().and_then(|w| w.get(i))
                .map_or(Cmd::None,|w| Cmd::ActivateWindow(w.hwnd,w.pid)),
            Some(Hit::Calc) => self.sum.clone().map_or(Cmd::None, Cmd::Copy),
            Some(&Hit::App(ai)) => {
                let spec = self.apps[ai].spec.clone();
                if spec == "macdock:settings" {
                    return Cmd::Settings;
                }
                crate::apps::remember(&self.apps[ai].name, &spec);
                Cmd::Launch(spec)
            }
            Some(&Hit::Setting(pi)) => Cmd::Launch(PAGES[pi].uri.to_string()),
            Some(&Hit::File(fi)) => Cmd::Launch(self.recent[fi].link.clone()),
            Some(Hit::Web) => Cmd::Launch(format!("https://www.google.com/search?q={}", encode(self.query.trim()))),
            None => Cmd::None,
        }
    }

    fn draw_field(&mut self, ui: &mut Ui) {
        let cw = ui.w;
        let my = BAR / 2.0;
        // the magnifier
        let c = white(0xC8);
        ui.outline(2.0, my - 9.0, 14.0, 14.0, 7.0, 1.9, c);
        ui.line(13.6, my + 2.6, 18.5, my + 7.5, 2.1, c);
        ui.hit(ID_FIELD, 0.0, 0.0, cw, BAR);
        let tx = 30.0;
        let max = cw - tx - 8.0;
        // The leading slash is a scope marker, not editable text in a
        // dedicated window search. Use the same origin for preedit and caret.
        let query = if self.only_windows { self.query.strip_prefix('/').unwrap_or(&self.query) } else { &self.query };
        if ui.composing_search(query, tx, my, max, 21., white(0xF5)) { return; }
        let caret_on = (self.blink.elapsed().as_millis() / BLINK_MS) % 2 == 0;
        let caret = (ACCENT.0, ACCENT.1, ACCENT.2, 255);
        let mut available = max;
        if self.windows.is_some() {
            let hint = if self.hits.is_empty() {
                t("No matching windows").to_owned()
            } else {
                format!("{} / {}", self.sel + 1, self.hits.len())
            };
            let w = ui.smooth_label_width(&hint, 13.);
            ui.smooth_label_mid(cw - w - 8., my, &hint, 13., white(192), None);
            available -= w + 16.;
        }
        let end = if self.query.is_empty() {
            ui.text_mid(tx, my, t("Spotlight Search"), 21.0, 400, white(0x8C), max);
            0.0
        } else if self.windows.is_some() {
            let visible = query_tail(query, |s| ui.smooth_label_width(s, 21.) <= available - 2.);
            let end = ui.smooth_label_mid(tx, my, visible, 21., white(0xF5), None);
            if self.query.trim() == "/" {
                let pad = if query.is_empty() { 5. } else { 12. };
                ui.smooth_label_mid(tx + end + pad, my, t("Window title, pinyin or initials"), 16.,
                    white(184), Some(available - end - pad));
            }
            end
        } else {
            ui.text_mid(tx, my, &self.query, 21.0, 400, white(0xF5), max)
        };
        ui.search_caret(tx + end.min(max) + if end > 0.0 { 1.0 } else { -1.5 },my-11.0,22.0);
        if caret_on {
            ui.fill(tx + end.min(max) + if end > 0.0 { 1.0 } else { -1.5 }, my - 11.0, 1.6, 22.0, 0.0, caret);
        }
    }

    fn draw_rows(&mut self, ui: &mut Ui) {
        let cw = ui.w;
        let n = self.rows();
        if n == 0 || self.h <= BAR + 1.0 {
            return;
        }
        let a = match self.changed {
            Some(c) => ease_out(c.elapsed().as_secs_f32() * 1000.0 / RESULTS_IN_MS),
            None => 1.0,
        };
        let view = self.h - BAR;
        let windows = &self.windows;
        let first = self.first;
        let total = self.hits.len();
        let (hits, sel, q) = (&self.hits[first..first+n], self.sel, self.query.trim());
        let (apps, recent, sum) = (&self.apps, &self.recent, self.sum.as_deref().unwrap_or(""));
        ui.layer(-PAD.0, BAR, cw + 2.0 * PAD.0, view, 1.0, 1.0, [0.0, 0.0, 0.0, 0.0], |ui| {
            ui.line(0.0, BAR + 0.5, cw, BAR + 0.5, 1.0, white(0x1F));
            let rise = (1.0 - a) * 6.0;
            if windows.is_some() && total > n {
                let track = ROW * n as f32 - 10.;
                let thumb = (track * n as f32 / total as f32).max(18.);
                let y = LIST_TOP + 5. + (track - thumb) * first as f32 / (total - n) as f32;
                ui.fill(cw + 10., y, 3., thumb, 1.5, white((155. * a) as u8));
            }
            for (r, hit) in hits.iter().enumerate() {
                let y = LIST_TOP + r as f32 * ROW + rise;
                let id = ID_ROW + (first+r) as u32;
                let visible = (BAR + view - y).min(ROW);
                if visible <= 0. { break; }
                let hov = ui.hit(id, -8.0, y, cw + 16.0, visible);
                let on = first+r == sel;
                if on {
                    ui.fill(-8.0, y + 1.0, cw + 16.0, ROW - 2.0, 11.0, (ACCENT.0, ACCENT.1, ACCENT.2, (0xC8 as f32 * a) as u8));
                } else if hov {
                    ui.fill(-8.0, y + 1.0, cw + 16.0, ROW - 2.0, 11.0, white((0x1A as f32 * a) as u8));
                }
                let ty = y + ROW / 2.0;
                let fade = |c: u8| (c as f32 * a) as u8;
                // a square tile in place of an icon, with a symbol on it (settings, the sum)
                let tile = |ui: &mut Ui, g: char, bg: (u8, u8, u8, u8)| {
                    ui.fill(0.0, ty - 14.0, 28.0, 28.0, 7.0, (bg.0, bg.1, bg.2, fade(bg.3)));
                    ui.glyph(14.0, ty, g, 15.0, white(fade(0xF5)));
                };
                let (name, kind): (String, &str) = match *hit {
                    Hit::Window(i) => {
                        let Some(w) = windows.as_ref().and_then(|w| w.get(i)) else { continue };
                        tile(ui, '\u{E737}', if on { (22, 75, 167, 205) } else { (46, 118, 214, 255) });
                        let kw = ui.smooth_label_width(&w.status, 12.) + 12.;
                        let name = window_title(&w.title, |s| ui.smooth_label_width(s, 14.5) <= cw - 48. - kw);
                        ui.smooth_label_mid(40., ty, &name, 14.5, white(fade(248)), None);
                        ui.smooth_label_mid(cw - kw + 4., ty, &w.status, 12.,
                            white(fade(if on { 238 } else { 191 })), None);
                        continue;
                    }
                    Hit::Calc => {
                        tile(ui, '\u{E8EF}', (0xFF, 0x9F, 0x0A, 0xFF));
                        (format!("= {sum}"), t("Calculator"))
                    }
                    Hit::App(ai) => {
                        let app = &apps[ai];
                        if app.icon.is_none(){crate::launchpad::want_icon(&app.spec);}
                        match &app.icon {
                            Some(img) => ui.image(img, 0.0, ty - 14.0, 28.0, 28.0),
                            None => ui.fill(2.0, ty - 12.0, 24.0, 24.0, 6.0, white(0x22)),
                        }
                        (app.display_name().to_owned(), t("Application"))
                    }
                    Hit::Setting(pi) => {
                        tile(ui, '\u{E713}', (0x8E, 0x8E, 0x93, 0xFF));
                        (t(PAGES[pi].name).to_string(), t("System Settings"))
                    }
                    Hit::File(fi) => {
                        let f = &recent[fi];
                        match file_icon(&f.link) {
                            Some(img) => ui.image(&img, 0.0, ty - 14.0, 28.0, 28.0),
                            None => ui.glyph(14.0, ty, if f.folder { '\u{E8B7}' } else { '\u{E8A5}' }, 18.0, white(fade(0xE0))),
                        }
                        let source=if f.folder {t("Folder")} else if f.link.to_ascii_lowercase().ends_with(".lnk"){t("Document")}
                            else {match std::path::Path::new(&f.link).parent().and_then(|p|p.file_name()).and_then(|p|p.to_str()){
                                Some("Desktop")=>"桌面",Some("Downloads")=>"下载",Some("Documents")=>"文档",_=>t("Document")}};
                        (f.name.clone(),source)
                    }
                    Hit::Web => {
                        ui.glyph(14.0, ty, '\u{E774}', 17.0, white(fade(0xE0)));
                        (format!("{} \u{201C}{q}\u{201D}", t("Search the Web for")), "")
                    }
                };
                let kw = if kind.is_empty() { 0.0 } else { ui.text_w(kind, 12.0, 400) + 12.0 };
                ui.text_mid(40.0, ty, &name, 14.5, if on || *hit == Hit::Calc { 500 } else { 400 }, white(fade(0xF5)), cw - 48.0 - kw);
                if !kind.is_empty() {
                    ui.text_mid(cw - kw + 4.0, ty, kind, 12.0, 400, white(fade(if on { 0xE0 } else { 0x8C })), 0.0);
                }
            }
        });
    }
}

impl Content for Spotlight {
    fn width(&self) -> f32 {
        W + 2.0 * MARGIN
    }

    fn padding(&self) -> (f32, f32) {
        PAD
    }

    fn glass(&self) -> Option<f32> {
        Some(self.h)
    }

    fn centered_work_area(&self) -> Option<(RECT, f64)> {
        self.window_area
    }

    fn glass_top(&self) -> Option<(f32, f32)> {
        Some((TOP, MAX_H))
    }

    fn motion(&self) -> bool {
        self.motion
    }

    fn animating(&self) -> bool {
        (self.h - self.want_h()).abs() > 0.25 || self.changed.is_some()
    }

    fn period_ms(&self) -> u32 {
        BLINK_MS as u32 / 2
    }

    fn tick(&mut self) {
        let now = Instant::now();
        let dt = self.last_tick.map_or(0.016, |t| (now - t).as_secs_f32()).min(0.05);
        self.last_tick = Some(now);
        let goal = self.want_h();
        // a quick spring-like ease, the way the capsule opens into the list on macOS
        self.h = if !self.motion || (self.h - goal).abs() <= 0.25 { goal } else { goal + (self.h - goal) * (-dt * 18.0).exp() };
        if self.changed.is_some_and(|c| c.elapsed().as_secs_f32() * 1000.0 > RESULTS_IN_MS) {
            self.changed = None;
        }
    }

    fn opened(&mut self, hwnd: isize) {
        if !self.only_windows{NOTIFY.store(hwnd, Ordering::Relaxed);}
    }

    fn closing(&mut self) {
        if !self.only_windows { crate::launchpad::close_catalog(); }
        if self.windows.take().is_some() {
            // The glyph cache also owns copies of the query and window titles.
            crate::gfx::clear_panel_text();
            self.hits.clear();
            self.query.clear();
            self.first = 0;
            self.sel = 0;
            self.wheel_delta = 0;
            self.pressed = None;
        }
    }

    fn data(&mut self) {
        if !self.only_windows{self.pick_up();}
    }

    fn draw(&mut self, ui: &mut Ui) -> f32 {
        self.draw_field(ui);
        self.draw_rows(ui);
        self.h
    }

    fn redraw_on_move(&self) -> bool {
        false
    }

    fn hover(&mut self, id: Option<u32>) {
        if let Some(r) = id.and_then(|i| self.visible_row(i)) { self.sel = r; }
    }

    fn item_pointer(&mut self, event: ItemPointer) -> Option<Cmd> {
        // A result can move while the button is down (typing, async catalog
        // refresh, wheel). Never open the replacement at the same row index.
        match event {
            ItemPointer::Down(id, _) => {
                self.pressed = self.visible_row(id).map(|i| self.hits[i]);
            }
            ItemPointer::Up(_, over) => {
                let pressed = self.pressed.take();
                if let Some(i) = over.and_then(|id| self.visible_row(id)) {
                    if pressed != Some(self.hits[i]) { return Some(Cmd::None); }
                }
            }
            ItemPointer::Cancel => {
                self.pressed = None;
                return Some(Cmd::None);
            }
            ItemPointer::Move(_) => {}
        }
        None
    }

    fn click(&mut self, id: u32, _fx: f32) -> Cmd {
        if let Some(r) = self.visible_row(id) { return self.open(r); }
        self.blink = Instant::now();
        Cmd::None
    }

    fn right_click(&mut self, id: u32) -> Cmd {
        match self.visible_row(id).map(|i| self.hits[i]) {
            Some(Hit::App(ai)) => {
                if self.apps[ai].spec == "macdock:settings" {
                    Cmd::Settings
                } else {
                    Cmd::Pin(self.apps[ai].spec.clone())
                }
            }
            _ => Cmd::None,
        }
    }

    fn char(&mut self, c: char) -> Cmd {
        match c {
            '\u{8}' => {
                let mut q = self.query.clone();
                q.pop();
                self.set_query(q);
            }
            '\r' if self.windows.is_some() && crate::ime::inline::pending().is_some() => {}
            '\r' => return self.open(self.sel),
            '\t' => {}
            c if !c.is_control() && self.query.chars().count() < 60 => {
                let q = format!("{}{c}", self.query);
                self.set_query(q);
            }
            _ => {}
        }
        Cmd::None
    }

    fn wheel(&mut self, delta: i32) {
        let rows = self.rows();
        if self.windows.is_none() || self.hits.len() <= rows { return; }
        // Precision trackpads can send several fractional notches per frame.
        self.wheel_delta = self.wheel_delta.saturating_add(delta);
        let steps = self.wheel_delta / 120;
        self.wheel_delta %= 120;
        let offset = self.sel - self.first;
        self.first = self.first.saturating_add_signed(-steps as isize).min(self.hits.len() - rows);
        self.sel = self.first + offset;
    }

    fn key(&mut self, vk: u32) -> Cmd {
        let n = self.hits.len();
        match vk {
            0x26 if n > 0 => self.sel = (self.sel + n - 1) % n,
            0x28 if n > 0 => self.sel = (self.sel + 1) % n,
            0x21 if self.windows.is_some() => self.sel = self.sel.saturating_sub(self.rows()),
            0x22 if self.windows.is_some() => self.sel = (self.sel + self.rows()).min(n.saturating_sub(1)),
            0x24 if self.windows.is_some() => self.sel = 0,
            0x23 if self.windows.is_some() => self.sel = n.saturating_sub(1),
            _ => return Cmd::None,
        }
        self.wheel_delta = 0;
        self.reveal();
        Cmd::None
    }

    fn escape(&mut self) -> Cmd {
        if self.query.is_empty() || self.only_windows {
            Cmd::Close
        } else {
            self.set_query(String::new());
            Cmd::None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spot(names: &[&str]) -> Spotlight {
        let list = names.iter().map(|n| App { name: n.to_string(), spec: format!("shell:AppsFolder\\{n}"), icon: None }).collect();
        let mut s = Spotlight::empty(list, false);
        s.filter();
        s
    }

    fn typed(s: &mut Spotlight, q: &str) {
        s.set_query(String::new());
        for c in q.chars() {
            s.char(c);
        }
    }

    fn app_names(s: &Spotlight) -> Vec<&str> {
        s.hits.iter().filter_map(|h| if let Hit::App(i) = h { Some(s.apps[*i].name.as_str()) } else { None }).collect()
    }

    fn window_panel(names: &[&str]) -> Spotlight {
        let mut s = Spotlight::empty(Vec::new(), false).with_window_search(true);
        s.only_windows = true;
        s.windows = Some(names.iter().enumerate().map(|(i, &title)| {
            crate::window_search::Entry::new(title.into(), 100 + i as isize, 200 + i as u32)
        }).collect());
        s.set_query("/".into());
        s
    }

    #[test]
    fn window_text_never_closes_or_launches_and_releases_state() {
        let mut s = window_panel(&["文件", "文青期刊", "草稿🧩"]);
        for c in ['w', 'q'] {
            assert!(matches!(s.key(c.to_ascii_uppercase() as u32), Cmd::None));
            assert!(matches!(s.char(c), Cmd::None));
        }
        assert_eq!(s.query, "/wq");
        assert!(matches!(s.char('\r'), Cmd::ActivateWindow(101, 201)));
        s.set_query("/".into());
        let h = windows::Win32::Foundation::HWND::default();
        for unit in "草稿🧩".encode_utf16() {
            if let Some(ch) = crate::ime::character(h, unit as usize) {
                assert!(matches!(s.char(ch), Cmd::None));
            }
        }
        assert_eq!(s.query, "/草稿🧩");
        assert!(matches!(s.char('\r'), Cmd::ActivateWindow(102, 202)));
        s.set_query("/app:Chrome".into());
        s.data();
        assert!(s.apps.is_empty() && s.recent.is_empty() && s.hits.is_empty());
        assert!(matches!(s.char('\r'), Cmd::None));
        assert!(matches!(s.escape(), Cmd::Close));
        s.closing();
        assert!(s.windows.is_none() && s.hits.is_empty() && s.query.is_empty());
    }

    #[test]
    fn window_slash_scope_exits_without_reusing_previous_results() {
        let mut s = window_panel(&["窗口甲", "窗口乙"]);
        s.only_windows = false;
        s.set_query("/ck".into());
        assert_eq!(s.hits.len(), 2);
        assert!(matches!(s.escape(), Cmd::None));
        assert!(s.windows.is_none() && s.query.is_empty() && s.hits.is_empty());
        assert!(matches!(s.click(ID_ROW, 0.), Cmd::None));
        assert!(matches!(s.escape(), Cmd::Close));
    }

    #[test]
    fn window_wheel_and_hit_testing_follow_the_visible_page() {
        let mut s = window_panel(&["一"; 40]);
        s.hover(Some(ID_ROW + 4));
        for _ in 0..3 { s.wheel(-30); }
        assert_eq!((s.first, s.sel), (0, 4));
        s.wheel(-270);
        assert_eq!((s.first, s.sel), (3, 7));
        s.hover(Some(ID_ROW));
        assert_eq!(s.sel, 7);
        assert!(matches!(s.click(ID_ROW, 0.), Cmd::None));
        assert!(matches!(s.click(ID_ROW + 7, 0.), Cmd::ActivateWindow(107, 207)));
        for (key, index) in [(0x23,39), (0x21,30), (0x24,0), (0x22,9)] {
            s.key(key);
            assert_eq!(s.sel, index);
            assert_eq!(s.visible_row(ID_ROW + index as u32), Some(index));
        }
        for delta in [i32::MAX, i32::MIN, 1, -1] {
            s.wheel(delta);
            assert!(s.first <= s.sel && s.sel < s.first + s.rows() && s.first + s.rows() <= s.hits.len());
        }
        s.set_query("/absent".into());
        for key in [0x26,0x28,0x21,0x22,0x23,0x24] { s.key(key); }
        assert_eq!((s.first, s.sel), (0, 0));
    }

    #[test]
    fn window_results_cannot_change_under_a_held_pointer() {
        let mut s = window_panel(&["文档", "文件"]);
        let point = (0., LIST_TOP + 10.);
        s.item_pointer(ItemPointer::Down(ID_ROW, point));
        s.char('j');
        assert!(matches!(s.item_pointer(ItemPointer::Up(point, Some(ID_ROW))), Some(Cmd::None)));
        s.item_pointer(ItemPointer::Down(ID_ROW, point));
        assert!(matches!(s.item_pointer(ItemPointer::Cancel), Some(Cmd::None)));
        assert!(s.pressed.is_none());
        s.item_pointer(ItemPointer::Down(ID_ROW, point));
        assert!(s.item_pointer(ItemPointer::Up(point, Some(ID_ROW))).is_none());
        assert!(matches!(s.click(ID_ROW, 0.), Cmd::ActivateWindow(101, 201)));
    }

    #[test]
    fn window_layout_keeps_text_and_search_inside_rotated_work_areas() {
        for (w,h,dpi) in [(1080,1920,2.),(1920,1080,1.5),(1024,600,2.),(2560,1440,3.)] {
            let work = RECT { left: -w, right: 0, top: -80, bottom: h - 80 };
            let scale = fit_search_scale(work, dpi);
            assert!(scale <= dpi && scale > 0.);
            assert!((W + MARGIN * 2.) as f64 * scale <= w as f64 + 0.0001);
            assert!((MAX_H + MARGIN * 2.) as f64 * scale <= h as f64 + 0.0001);
        }
        let fit = |s: &str| s.chars().count() <= 5;
        assert_eq!(query_tail("文件1234🌙", fit), "1234🌙");
        assert_eq!(window_title("文件1234🌙", fit), "文件12…");
        assert_eq!(window_title("文件123", fit), "文件123");
        assert_eq!(query_tail("A", |_| false), "");
    }

    #[test]
    #[ignore = "offscreen synthetic window search and hit regions"]
    fn window_panel_render() {
        let old = crate::i18n::lang();
        crate::i18n::set("zh-CN");
        crate::gfx::load_fonts();
        let mut s = window_panel(&[
            "项目文件 · 文件资源管理器", "设计文件交接 · 编辑器", "文件归档与整理 · 备忘录",
            "排版预览 · 阅读器", "参考文件 · 浏览器", "窗口协作 · 白板",
            "发布清单 · 编辑器", "文件传输 · 消息", "插画工作区 · 画板",
            "归档记录 · 备忘录", "演示文稿 · 播放器", "会议纪要 · 编辑器",
        ]);
        for (i, w) in s.windows.as_mut().unwrap().iter_mut().enumerate() {
            w.status = ["主屏", "副屏 1", "主屏 · 已最小化", "副屏 1 · 已最小化"][i % 4].to_string();
        }
        for (query, file) in [("/", "window-search"), ("/wj", "window-search-pinyin")] {
            s.set_query(query.to_owned());
            s.key(0x28);
            for scale in [1., 1.25, 1.5, 1.75, 2., 2.5] {
                let (pm, spots) = crate::flyout::control_preview(&mut s, scale);
                assert_eq!(spots.len(), s.rows() + 1);
                for (i, spot) in spots.iter().skip(1).enumerate() {
                    assert_eq!(spot.id, ID_ROW + i as u32);
                    assert!(spot.y >= BAR && spot.y + spot.h <= s.h);
                    assert!(spot.x >= -PAD.0 && spot.x + spot.w <= W);
                }
                assert!(pm.data().as_chunks::<4>().0.iter().any(|p| p[0] > 180 && p[0] > p[2].saturating_add(75)));
            }
            s.blink = Instant::now();
            let (w,h,pixels) = crate::flyout::snapshot_glass(&mut s, 1.5);
            let path = std::env::temp_dir().join(format!("macdock-{file}.png"));
            assert!(crate::gfx::save_png(path.to_str().unwrap(), w, h, &pixels));
            println!("synthetic {file}: {w}x{h}, {} visible rows", s.rows());
        }
        // During the opening motion, rows below the current glass surface
        // cannot be clicked before they have appeared.
        s.h = LIST_TOP + ROW + 8.;
        let (_, spots) = crate::flyout::control_preview(&mut s, 1.);
        assert_eq!(spots.len(), 3);
        assert_eq!(spots.last().unwrap().h, 8.);
        crate::i18n::set(match old {
            crate::i18n::Lang::En => "en", crate::i18n::Lang::ZhCn => "zh-CN", crate::i18n::Lang::Id => "id"
        });
    }

    #[test]
    fn window_results_are_local_and_keyboard_accessible_beyond_first_page(){
        let mut s=spot(&[]).with_window_search(true);
        s.only_windows=true;
        s.windows=Some((1..=30).map(|i|crate::window_search::Entry::new(format!("微信 {i}"),i,i as u32)).collect());
        s.set_query("/wx".into());
        assert_eq!(s.hits.len(),30);
        assert_eq!(s.rows(),9);
        s.key(0x26);
        assert_eq!((s.first,s.sel),(21,29));
        assert!(matches!(s.open(s.sel), Cmd::ActivateWindow(30,30)));
        s.key(0x28);
        assert_eq!((s.first,s.sel),(0,0));
        s.wheel(-120);
        assert_eq!((s.first,s.sel),(1,1));
        s.set_query("/missing".into());
        assert!(s.hits.is_empty());
        assert!(matches!(s.open(0), Cmd::None));
        s.set_query("/".into());
        s.char(char::from(8));
        assert_eq!(s.query,"/");
        assert!(matches!(s.escape(),Cmd::Close));
    }

    #[test]
    fn local_scopes_stay_local() {
        let mut s = spot(&["Calendar", "Code"]);
        s.set_query("应用：Code".into());
        assert_eq!(s.hits, [Hit::App(1)]);
        s.set_query("file:code".into());
        assert!(s.hits.is_empty());
        s.set_query("settings:wifi".into());
        assert!(matches!(s.hits.first(), Some(Hit::Setting(_))));
        assert!(!s.hits.contains(&Hit::Web));
        s.set_query("app:".into());
        assert!(s.hits.is_empty());
    }

    #[test]
    fn results_rank_and_end_with_the_web() {
        let mut s = spot(&["Visual Studio Code", "Code Writer", "Calculator", "Chrome"]);
        assert_eq!(s.rows(), 0);
        assert_eq!(s.want_h(), BAR);
        typed(&mut s, "code");
        assert_eq!(app_names(&s), ["Code Writer", "Visual Studio Code"]);
        assert_eq!(s.rows(), 3);
        assert_eq!(s.h, s.want_h()); // no motion: it jumps
        s.key(0x26); // up from the first wraps to the web row
        match s.char('\r') {
            Cmd::Launch(u) => assert_eq!(u, "https://www.google.com/search?q=code"),
            _ => panic!("enter on the web row should search"),
        }
        assert!(matches!(s.escape(), Cmd::None));
        assert!(s.query.is_empty());
        assert!(matches!(s.escape(), Cmd::Close));
        assert_eq!(encode("a b&c"), "a+b%26c");
    }

    #[test]
    fn apps_opened_lately_come_first_among_equals() {
        let mut s = spot(&["Calendar", "Calculator", "Camera"]);
        s.used = vec!["shell:AppsFolder\\Camera".into()];
        typed(&mut s, "ca");
        assert_eq!(app_names(&s), ["Camera", "Calendar", "Calculator"]);
    }

    #[test]
    fn sums_are_worked_out_and_copied() {
        assert_eq!(calc("2+3*4"), Some(14.0));
        assert_eq!(calc("(1+2) * 3"), Some(9.0));
        assert_eq!(calc("2^3^2"), Some(512.0));
        assert_eq!(calc("200*10%"), Some(20.0));
        assert_eq!(calc("3x4"), Some(12.0));
        assert_eq!(calc("10 / 4"), Some(2.5));
        assert_eq!(calc("-2+5"), Some(3.0));
        assert_eq!(calc("(2+3"), Some(5.0)); // still typing
        assert_eq!(calc("=7-10"), Some(-3.0));
        for not in ["12", "-5", "abc", "1/0", "2+", "c++", "1..2+1", "", "()"] {
            assert_eq!(calc(not), None, "{not:?}");
        }
        assert_eq!(format_number(14.0), "14");
        assert_eq!(format_number(2.5), "2.5");
        assert_eq!(format_number(1.0 / 3.0), "0.3333333333");
        assert_eq!(format_number(-0.0), "0");
        assert_eq!(format_number(1e20), "1e20");

        let mut s = spot(&["Calculator"]);
        typed(&mut s, "12*12");
        assert_eq!(s.hits.first(), Some(&Hit::Calc));
        match s.char('\r') {
            Cmd::Copy(v) => assert_eq!(v, "144"),
            _ => panic!("enter on the sum should copy it"),
        }
    }

    #[test]
    fn settings_pages_answer_to_multilingual_queries() {
        let mut s = spot(&["Bluetooth LE Explorer"]);
        let page = |s: &Spotlight| s.hits.iter().find_map(|h| if let Hit::Setting(i) = h { Some(PAGES[*i].uri) } else { None });
        typed(&mut s, "壁纸");
        assert_eq!(page(&s), Some("ms-settings:personalization-background"));
        typed(&mut s, "分辨率");
        assert_eq!(page(&s), Some("ms-settings:display"));
        typed(&mut s, "layar");
        assert_eq!(page(&s), Some("ms-settings:display"));
        typed(&mut s, "dark mode");
        assert_eq!(page(&s), Some("ms-settings:colors"));
        typed(&mut s, "mode gelap");
        assert_eq!(page(&s), Some("ms-settings:colors"));
        typed(&mut s, "wallpaper");
        assert_eq!(page(&s), Some("ms-settings:personalization-background"));
        // an app that starts with the search goes above a page found by one of its words
        typed(&mut s, "bluetooth");
        assert_eq!(s.hits[0], Hit::App(0));
        assert_eq!(page(&s), Some("ms-settings:bluetooth"));
        match s.open(s.hits.iter().position(|h| matches!(h, Hit::Setting(_))).unwrap()) {
            Cmd::Launch(u) => assert_eq!(u, "ms-settings:bluetooth"),
            _ => panic!("a page opens its ms-settings: address"),
        }
    }

    #[test]
    fn scoped_file_suffix_matches_recent_documents() {
        let mut s=spot(&["PDF Reader"]);
        for name in ["report.PDF","other.pdf","report.docx"] {
            s.recent.push(Recent {name:name.into(),link:String::new(),folder:false});
        }
        typed(&mut s,"文件：.pdf report");
        assert_eq!(s.hits,vec![Hit::File(0)]);
        typed(&mut s,"file:.pdf");
        assert_eq!(s.hits.len(),2);
    }

    #[test]
    fn recent_files_are_found_and_rows_are_shared_out() {
        let mut s = spot(&["Report Builder", "Remote Desktop Connection", "Registry Editor", "Reader", "Recorder", "Resource Monitor"]);
        s.recent = ["report.docx", "Reports", "notes.txt", "rent.xlsx"]
            .iter()
            .map(|n| Recent { name: n.to_string(), link: format!("C:\\Recent\\{n}.lnk"), folder: !looks_like_file(n) })
            .collect();
        typed(&mut s, "re");
        assert_eq!(s.rows(), MAX_ROWS + 1, "full, plus the web row");
        let files: Vec<&str> = s.hits.iter().filter_map(|h| if let Hit::File(i) = h { Some(s.recent[*i].name.as_str()) } else { None }).collect();
        assert!(!files.is_empty() && files[0] == "report.docx", "{files:?}");
        assert_eq!(app_names(&s).len(), 5);
        assert_eq!(s.hits.iter().filter(|h| matches!(h, Hit::Setting(_))).count(), 2);
        assert!(s.recent[1].folder && !s.recent[0].folder);
        typed(&mut s, "notes");
        assert!(matches!(s.open(0), Cmd::Launch(l) if l == "C:\\Recent\\notes.txt.lnk"));
        assert!(looks_like_file("a.tar") && !looks_like_file("Downloads") && !looks_like_file(".git") && !looks_like_file("v1.longext"));
    }

    /// Spotlight with a search typed, on the real app list: target/spotlight.png (and spotlight_calc.png)
    #[test]
    #[ignore]
    fn spotlight_snapshot() {
        use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        crate::launchpad::load_now();
        for (q, file) in [("co", "spotlight"), ("12*12", "spotlight_calc"), ("display", "spotlight_settings")] {
            let mut s = Spotlight::empty(Vec::new(), false);
            s.pick_up();
            s.recent = vec![Recent { name: "contract.pdf".into(), link: "C:\\x.lnk".into(), folder: false }, Recent { name: "Code".into(), link: "C:\\y.lnk".into(), folder: true }];
            typed(&mut s, q);
            s.blink = Instant::now();
            let (w, h, px) = crate::flyout::snapshot_glass(&mut s, 1.25);
            let path = format!(r"{}\target\{file}.png", env!("CARGO_MANIFEST_DIR"));
            assert!(crate::gfx::save_png(&path, w, h, &px));
        }
    }
}

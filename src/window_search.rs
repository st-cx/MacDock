//! Local-only search. Window and tray labels share a scorer. Only focused
//! search fields get input from the normal IME. No keyboard hook is involved.
use pinyin::ToPinyin;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};
use windows::Win32::UI::{
    Shell::{IVirtualDesktopManager, VirtualDesktopManager},
    WindowsAndMessaging::*,
};

#[derive(Debug)]
pub(crate) struct Entry {
    pub(crate) title: String,
    pub(crate) hwnd: isize,
    pub(crate) pid: u32,
    pub(crate) status: String,
    index: SearchKey,
}

/// The caller owns the original label. Do not duplicate it for substring
/// and transliteration matches, or retain a window handle in a tray index.
#[derive(Debug)]
pub(crate) struct SearchKey {
    key: String,
    // Latin-only titles share their normalised key for all three matches.
    chinese: Option<(String, String)>,
}

fn compact(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

impl Entry {
    pub(crate) fn new(title: String, hwnd: isize, pid: u32) -> Self {
        let title = if title.chars().any(char::is_control) {
            title.replace(char::is_control, " ")
        } else {
            title
        };
        let index = SearchKey::new(&title);
        Self {
            title,
            hwnd,
            pid,
            status: String::new(),
            index,
        }
    }
}

impl SearchKey {
    pub(crate) fn new(label: &str) -> Self {
        let key = compact(label);
        let mut chinese = None;
        for (offset, ch) in key.char_indices() {
            if let Some(py) = ch.to_pinyin() {
                let (pinyin, initials) = chinese.get_or_insert_with(|| {
                    let prefix = &key[..offset];
                    (prefix.to_owned(), prefix.to_owned())
                });
                pinyin.push_str(py.plain());
                if let Some(first) = py.plain().chars().next() {
                    initials.push(first);
                }
            } else if let Some((pinyin, initials)) = &mut chinese {
                pinyin.push(ch);
                initials.push(ch);
            }
        }
        Self { key, chinese }
    }

    fn score(&self, label: &str, q: &str, literal: bool) -> Option<u32> {
        fn rank(s: &str, q: &str) -> Option<u32> {
            s.find(q).map(|at| {
                if s == q {
                    0
                } else if at == 0 {
                    1
                } else {
                    2
                }
            })
        }
        if literal {
            return rank(&label.to_lowercase(), q);
        }
        rank(&self.key, q).or_else(|| {
            let (pinyin, initials) = self.chinese.as_ref()?;
            rank(pinyin, q)
                .map(|r| r + 3)
                .or_else(|| rank(initials, q).map(|r| r + 6))
        })
    }
}

pub(crate) struct Query(Vec<(String, bool)>);

impl Query {
    pub(crate) fn new(query: &str) -> Self {
        // Preserve meaningful punctuation (C++, C#, .rs, emoji), including when
        // combined with a second pinyin term. Never fall back to a web search.
        let terms: Vec<_> = query
            .split_whitespace()
            .map(|word| {
                // Pinyin is often typed as xi'an or wei-xin. Ignore those
                // separators only in words, while still allowing a literal "-".
                let literal = word
                    .chars()
                    .any(|c| !c.is_alphanumeric() && !matches!(c, '-' | '_' | '\'' | '’'))
                    || !word.chars().any(char::is_alphanumeric);
                (
                    if literal {
                        word.to_lowercase()
                    } else {
                        compact(word)
                    },
                    literal,
                )
            })
            .collect();
        Self(terms)
    }

    /// Every term must match. An app may have one localised name and
    /// another tray label, so terms can span either field.
    pub(crate) fn score(&self, fields: &[(&SearchKey, &str)]) -> Option<u32> {
        self.0
            .iter()
            .map(|(q, literal)| {
                fields
                    .iter()
                    .filter_map(|(index, label)| index.score(label, q, *literal))
                    .min()
            })
            .sum()
    }
}

pub(crate) fn ranked(items: &[Entry], query: &str) -> Vec<usize> {
    let terms = Query::new(query);
    if terms.0.is_empty() {
        return (0..items.len()).collect();
    }
    let mut hits: Vec<_> = items
        .iter()
        .enumerate()
        .filter_map(|(i, item)| {
            let score = terms.score(&[(&item.index, &item.title)])?;
            Some((score, i))
        })
        .collect();
    // Keep foreground order for tied results.
    hits.sort_unstable();
    hits.into_iter().map(|(_, i)| i).collect()
}

fn desktop_match(vdm: Option<&IVirtualDesktopManager>, h: HWND) -> bool {
    vdm.is_none_or(|v| unsafe { v.IsWindowOnCurrentVirtualDesktop(h) }.is_ok_and(|b| b.as_bool()))
}

pub(crate) fn snapshot() -> Vec<Entry> {
    let vdm: Option<IVirtualDesktopManager> =
        unsafe { CoCreateInstance(&VirtualDesktopManager, None, CLSCTX_ALL) }.ok();
    let monitors: Vec<_> = std::iter::once(crate::display::Display::primary())
        .chain(crate::display::secondary())
        .collect();
    crate::shell::Shell::overview_windows(false)
        .into_iter()
        .filter(|w| w.pid != 0 && desktop_match(vdm.as_ref(), w.hwnd))
        .take(512)
        .map(|w| {
            use crate::i18n::t;
            let mut row = Entry::new(w.title, w.hwnd.0 as isize, w.pid);
            let screen = crate::window_monitor(w.hwnd).and_then(|r| monitors.iter().position(|d| d.rect == r));
            row.status = match screen {
                Some(0) => t("Main display").to_owned(),
                Some(i) => format!("{} {}", t("Secondary display"), i),
                None => t("Window").to_owned(),
            };
            if unsafe { IsIconic(w.hwnd) }.as_bool() {
                row.status = format!("{} · {}", row.status, t("Minimized"));
            }
            row
        })
        .collect()
}

fn live_window(h: HWND, pid: u32) -> bool {
    !h.is_invalid() && pid != 0 && crate::shell::window_pid(h) == pid && unsafe { IsWindowVisible(h) }.as_bool()
}

fn may_activate(current: bool, cloaked: Option<u32>, has_manager: bool) -> bool {
    current && cloaked.map_or(has_manager, |mask| mask == 0)
}

pub(crate) fn activate(raw: isize, pid: u32) {
    let h = HWND(raw as *mut _);
    if !live_window(h, pid) {
        return;
    }
    // Revalidate at selection time. A desktop switch can cloak a window
    // without clearing WS_VISIBLE, even while the desktop broker is down.
    let vdm: Option<IVirtualDesktopManager> =
        unsafe { CoCreateInstance(&VirtualDesktopManager, None, CLSCTX_ALL) }.ok();
    let current = desktop_match(vdm.as_ref(), h);
    let mut mask = 0u32;
    let cloaked = unsafe { DwmGetWindowAttribute(h, DWMWA_CLOAKED, &mut mask as *mut u32 as *mut _, 4) }
        .ok()
        .map(|_| mask);
    if !may_activate(current, cloaked, vdm.is_some()) || !live_window(h, pid) {
        return;
    }
    if !crate::stage::activate_parked(h) {
        crate::shell::activate(h);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn multiple_local_labels_share_the_same_ranking() {
        let primary = SearchKey::new("微信");
        let alias = SearchKey::new("WeChat");
        let labels = [(&primary, "微信"), (&alias, "WeChat")];
        for (q, score) in [
            ("微信", 0),
            ("WECH", 1),
            ("weixin", 3),
            ("wx", 6),
            ("wei-xin chat", 5),
        ] {
            assert_eq!(Query::new(q).score(&labels), Some(score));
        }
        assert!(Query::new("wx mail").score(&labels).is_none());
    }

    #[test]
    fn punctuation_and_unicode_stay_distinct_with_pinyin() {
        let rows = [
            "C++\n编译器",
            "Chrome 讨论",
            "C# 编译器",
            "编译器🧩",
            "lib.RS",
            "lib.rs.old",
            "Code + Notes",
        ]
        .map(|t| Entry::new(t.to_string(), 0, 0));
        assert_eq!(rows[0].title, "C++ 编译器");
        assert!(rows[4].index.chinese.is_none());
        for (q, expected) in [
            ("C++ byq", 0),
            ("c# 编译", 2),
            ("🧩 bianyi", 3),
            ("讨论 chrome", 1),
        ] {
            assert_eq!(ranked(&rows, q), [expected]);
        }
        assert_eq!(ranked(&rows, ".rs"), [4, 5]);
        assert_eq!(ranked(&rows, "+"), [0, 6]);
        assert_eq!(ranked(&rows, "   "), (0..rows.len()).collect::<Vec<_>>());
        assert!(ranked(&rows, "C++ 文档").is_empty());
        let joined = Entry::new("西安 - 微信".into(), 0, 0);
        for q in ["xi'an", "wei-xin", "西安_微信", "-"] {
            assert_eq!(ranked(std::slice::from_ref(&joined), q), [0]);
        }
    }

    #[test]
    fn recheck_virtual_desktop_without_trusting_visible_style_alone() {
        for manager in [true, false] {
            assert!(may_activate(true, Some(0), manager));
            assert!(!may_activate(false, Some(0), manager));
            for mask in [1, 2, 4, 6] {
                assert!(!may_activate(true, Some(mask), manager));
            }
        }
        assert!(!may_activate(true, None, false));
        assert!(!may_activate(false, None, true));
        assert!(may_activate(true, None, true));
        assert!(!live_window(HWND::default(), 42));
    }

    #[test]
    #[ignore = "private desktop, synthetic HWND only"]
    fn stale_or_hidden_search_results_are_ignored() {
        let _desktop = crate::desktop_tests::Desktop::isolated();
        unsafe {
            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                windows::core::w!("STATIC"),
                windows::core::w!("合成窗口"),
                WS_POPUP,
                0,
                0,
                100,
                60,
                HWND::default(),
                HMENU::default(),
                None,
                None,
            )
            .unwrap();
            let pid = std::process::id();
            assert!(!live_window(hwnd, pid));
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            assert!(live_window(hwnd, pid));
            assert!(!live_window(hwnd, pid + 1));
            let _ = ShowWindow(hwnd, SW_HIDE);
            assert!(!live_window(hwnd, pid));
            DestroyWindow(hwnd).unwrap();
            assert!(!live_window(hwnd, pid));
        }
    }

    #[test]
    fn title_pinyin_initials_and_mixed_queries() {
        let list = [
            "微信 - 文件传输助手",
            "课程 - 文件资源管理器",
            "微信",
            "Chrome 2026 - 教学视频",
            "文档 - WeChat",
        ]
        .map(|s| Entry::new(s.into(), 0, 0));
        for q in ["微信", "weiXin", "wx"] {
            assert_eq!(ranked(&list, q), [2, 0], "{q}");
        }
        for q in ["WJZYGLQ", "ke cheng ziyuan", "资源 课程"] {
            assert_eq!(ranked(&list, q), [1], "{q}");
        }
        assert_eq!(ranked(&list, "2026 jxsp"), [3]);
        assert_eq!(ranked(&list, "weCHAT"), [4]);
        assert_eq!(ranked(&list, ""), [0, 1, 2, 3, 4]);
        assert!(ranked(&list, "不存在").is_empty());
    }
}

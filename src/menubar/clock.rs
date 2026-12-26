//! Token-based clock formatting. Unknown characters (including CJK) stay literal.
use crate::i18n::Lang;
use std::fmt::Write;
use windows::Win32::Foundation::SYSTEMTIME;
use windows::Win32::System::SystemInformation::GetLocalTime;

pub(crate) fn now(format: &str, pattern: &str) -> String {
    render(
        &unsafe { GetLocalTime() },
        format,
        pattern,
        crate::i18n::lang(),
    )
}

fn render(t: &SYSTEMTIME, format: &str, pattern: &str, lang: Lang) -> String {
    let wd = t.wDayOfWeek as usize % 7;
    let day = match lang {
        Lang::ZhCn => ["周日", "周一", "周二", "周三", "周四", "周五", "周六"][wd],
        Lang::En => ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"][wd],
        Lang::Id => ["Min", "Sen", "Sel", "Rab", "Kam", "Jum", "Sab"][wd],
    };
    let mut fmt = match format {
        "24h" => "HH:mm",
        "seconds" => "HH:mm:ss",
        "12h" if lang == Lang::ZhCn => "tt hh:mm",
        "12h" => "hh:mm tt",
        "date" => "yyyy-MM-dd ddd  HH:mm",
        "custom" if !pattern.trim().is_empty() => pattern,
        _ => {
            let hm = crate::i18n::hm(t.wHour, t.wMinute);
            if lang == Lang::ZhCn {
                return format!("{}月{}日 {day}   {hm}", t.wMonth, t.wDay);
            }
            let months = if lang == Lang::Id {
                [
                    "Jan", "Feb", "Mar", "Apr", "Mei", "Jun", "Jul", "Agu", "Sep", "Okt", "Nov",
                    "Des",
                ]
            } else {
                [
                    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov",
                    "Dec",
                ]
            };
            return format!(
                "{day} {} {}   {hm}",
                t.wDay,
                months[(t.wMonth as usize + 11) % 12]
            );
        }
    };
    let mut out = String::with_capacity(fmt.len() + 12);
    while !fmt.is_empty() {
        let mut consumed = 2;
        match fmt.as_bytes() {
            [b'y', b'y', b'y', b'y', ..] => {
                consumed = 4;
                let _ = write!(out, "{:04}", t.wYear);
            }
            [b'd', b'd', b'd', ..] => {
                consumed = 3;
                out.push_str(day);
            }
            [b't', b't', ..] => {
                out.push_str(match (lang == Lang::ZhCn, t.wHour < 12) {
                    (true, true) => "上午",
                    (true, false) => "下午",
                    (false, true) => "AM",
                    (false, false) => "PM",
                });
            }
            _ => {
                let value = match fmt.as_bytes() {
                    [b'M', b'M', ..] => t.wMonth,
                    [b'd', b'd', ..] => t.wDay,
                    [b'H', b'H', ..] => t.wHour,
                    [b'h', b'h', ..] => 1 + (t.wHour % 24 + 11) % 12,
                    [b'm', b'm', ..] => t.wMinute,
                    [b's', b's', ..] => t.wSecond,
                    _ => {
                        let first = fmt.chars().next().unwrap();
                        out.push(first);
                        fmt = &fmt[first.len_utf8()..];
                        continue;
                    }
                };
                let _ = write!(out, "{value:02}");
            }
        }
        fmt = &fmt[consumed..];
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn custom_and_presets_are_utf8_safe() {
        let mut t = SYSTEMTIME {
            wYear: 2026,
            wMonth: 3,
            wDay: 9,
            wDayOfWeek: 1,
            wHour: 0,
            wMinute: 7,
            wSecond: 4,
            ..Default::default()
        };
        let s = |t: &_, f| render(t, f, "yyyy年MM月dd日 ddd tt hh:mm:ss ★", Lang::ZhCn);
        assert_eq!(s(&t, "custom"), "2026年03月09日 周一 上午 12:07:04 ★");
        assert_eq!(s(&t, "24h"), "00:07");
        assert_eq!(s(&t, "seconds"), "00:07:04");
        t.wHour = 12;
        assert_eq!(s(&t, "12h"), "下午 12:07");
        t.wHour = 23;
        assert_eq!(render(&t, "12h", "", Lang::En), "11:07 PM");
        assert_eq!(render(&t, "date", "", Lang::Id), "2026-03-09 Sen  23:07");
        assert_eq!(
            render(&t, "custom", "🕑HH时mm分 · ddd", Lang::ZhCn),
            "🕑23时07分 · 周一"
        );
    }
}

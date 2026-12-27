//! Chinese festival dates, independent of workday and time-off schedules.
//! Outside 2020–2050 we only show fixed Gregorian observances.
//!
//! Derived from Hong Kong Observatory Gregorian–lunar conversion tables
//! https://www.hko.gov.hk/en/gts/time/conversion.htm
//! Annual source https://www.hko.gov.hk/en/gts/time/calendar/text/files/T2026e.txt
//! Use lunar 1/1, 1/15, 5/5, 7/7, 8/15 and 9/9 in the first (non-leap)
//! occurrence of their month. Qingming and winter solstice use the listed
//! solar term dates. Columns are Gregorian MMDD, in the order of NAMES.

use super::{ordinal, Date};

const FIRST: i32 = 2020;
const NAMES: [&str; 8] = [
    "春节",
    "元宵节",
    "清明节",
    "端午节",
    "七夕",
    "中秋节",
    "重阳节",
    "冬至",
];
#[rustfmt::skip]
const DATES: [[u16; NAMES.len()]; 31] = [
    [125, 208, 404, 625, 825, 1001, 1025, 1221], // 2020
    [212, 226, 404, 614, 814,  921, 1014, 1221], // 2021
    [201, 215, 405, 603, 804,  910, 1004, 1222], // 2022
    [122, 205, 405, 622, 822,  929, 1023, 1222], // 2023
    [210, 224, 404, 610, 810,  917, 1011, 1221], // 2024
    [129, 212, 404, 531, 829, 1006, 1029, 1221], // 2025
    [217, 303, 405, 619, 819,  925, 1018, 1222], // 2026
    [206, 220, 405, 609, 808,  915, 1008, 1222], // 2027
    [126, 209, 404, 528, 826, 1003, 1026, 1221], // 2028
    [213, 227, 404, 616, 816,  922, 1016, 1221], // 2029
    [203, 217, 405, 605, 805,  912, 1005, 1222], // 2030
    [123, 206, 405, 624, 824, 1001, 1024, 1222], // 2031
    [211, 225, 404, 612, 812,  919, 1012, 1221], // 2032
    [131, 214, 404, 601, 801,  908, 1001, 1221], // 2033
    [219, 305, 405, 620, 820,  927, 1020, 1222], // 2034
    [208, 222, 405, 610, 810,  916, 1009, 1222], // 2035
    [128, 211, 404, 530, 828, 1004, 1027, 1221], // 2036
    [215, 301, 404, 618, 817,  924, 1017, 1221], // 2037
    [204, 218, 405, 607, 807,  913, 1007, 1222], // 2038
    [124, 207, 405, 527, 826, 1002, 1026, 1222], // 2039
    [212, 226, 404, 614, 814,  920, 1014, 1221], // 2040
    [201, 215, 404, 603, 803,  910, 1003, 1221], // 2041
    [122, 205, 404, 622, 822,  928, 1022, 1222], // 2042
    [210, 224, 405, 611, 811,  917, 1011, 1222], // 2043
    [130, 213, 404, 531, 731, 1005, 1029, 1221], // 2044
    [217, 303, 404, 619, 819,  925, 1018, 1221], // 2045
    [206, 220, 404, 608, 808,  915, 1008, 1222], // 2046
    [126, 209, 405, 529, 827, 1004, 1027, 1222], // 2047
    [214, 228, 404, 615, 816,  922, 1016, 1221], // 2048
    [202, 216, 404, 604, 805,  911, 1005, 1221], // 2049
    [123, 206, 404, 623, 823,  930, 1024, 1222], // 2050
];

fn events(year: i32, christmas: bool) -> impl Iterator<Item = (u16, &'static str)> {
    let variable = DATES
        .get((year - FIRST) as usize)
        .into_iter()
        .flat_map(|row| row.iter().copied().zip(NAMES));
    [(101, "元旦"), (501, "劳动节"), (1001, "国庆节")]
        .into_iter()
        .chain(variable)
        .chain(christmas.then_some((1225, "圣诞节")))
}

pub(super) fn on((year, month, day): Date, christmas: bool) -> Option<&'static str> {
    let md = (month * 100 + day) as u16;
    let mut matches = events(year, christmas).filter_map(|(when, name)| (when == md).then_some(name));
    // Two festivals can share a date. Preserve both in the detail line.
    let first = matches.next()?;
    Some(match (first, matches.next()) {
        ("国庆节", Some("中秋节")) => "国庆节、中秋节",
        ("国庆节", Some("重阳节")) => "国庆节、重阳节",
        _ => first,
    })
}

fn next((year, month, day): Date, christmas: bool) -> Date {
    let md = (month * 100 + day) as u16;
    // January 1 is always the first festival of the next year.
    events(year, christmas)
        .map(|(date, _)| date)
        .filter(|&date| date >= md)
        .min()
        .map_or((year + 1, 1, 1), |date| {
            (year, i32::from(date / 100), i32::from(date % 100))
        })
}

pub(super) fn countdown(today: Date, christmas: bool) -> String {
    let target = next(today, christmas);
    let Some(name) = on(target, christmas) else {
        return "今天".into();
    };
    match ordinal(target) - ordinal(today) {
        0 => format!("今天是{name}"),
        days => format!("距{name}还有 {days} 天"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fly_cal::days_in;

    #[test]
    fn issue_32_rolls_to_new_year_with_and_without_christmas_theme() {
        for christmas in [false, true] {
            assert_eq!(countdown((2026, 12, 26), christmas), "距元旦还有 6 天");
            assert_eq!(countdown((2026, 12, 31), christmas), "距元旦还有 1 天");
            assert_eq!(countdown((2027, 1, 1), christmas), "今天是元旦");
            assert_eq!(countdown((2027, 1, 2), christmas), "距春节还有 35 天");
        }
        assert_eq!(countdown((2026, 12, 24), true), "距圣诞节还有 1 天");
        assert_eq!(countdown((2026, 12, 25), true), "今天是圣诞节");
        assert_eq!(countdown((2026, 12, 25), false), "距元旦还有 7 天");
    }

    #[test]
    fn holidays_follow_lunar_dates_and_solar_terms_not_shifted_weekends() {
        for (m, d, name) in [
            (1, 1, "元旦"),
            (2, 17, "春节"),
            (3, 3, "元宵节"),
            (4, 5, "清明节"),
            (5, 1, "劳动节"),
            (6, 19, "端午节"),
            (8, 19, "七夕"),
            (9, 25, "中秋节"),
            (10, 1, "国庆节"),
            (10, 18, "重阳节"),
            (12, 22, "冬至"),
        ] {
            assert_eq!(on((2026, m, d), false), Some(name));
        }
        for date in [(2026, 4, 4), (2026, 4, 6), (2026, 10, 7), (2028, 6, 27)] {
            assert_eq!(on(date, false), None);
        }
        assert_eq!(on((2028, 5, 28), false), Some("端午节")); // leap fifth month
        assert_eq!(on((2044, 7, 31), false), Some("七夕")); // leap seventh month
        assert_eq!(on((2024, 4, 4), false), Some("清明节"));
        assert_eq!(countdown((2024, 2, 28), false), "距清明节还有 36 天");
        assert_eq!(on((2020, 10, 1), false), Some("国庆节、中秋节"));
        assert_eq!(on((2033, 10, 1), false), Some("国庆节、重阳节"));
    }

    #[test]
    fn every_countdown_lands_on_the_first_marked_day() {
        for christmas in [true, false] {
            let mut nearest = (2052, 1, 1);
            for y in (2019..=2051).rev() {
                for (date, _) in events(y, christmas) {
                    let (m, d) = (i32::from(date / 100), i32::from(date % 100));
                    assert!((1..=12).contains(&m) && (1..=days_in(y, m)).contains(&d));
                }
                for m in (1..=12).rev() {
                    for d in (1..=days_in(y, m)).rev() {
                        let date = (y, m, d);
                        if on(date, christmas).is_some() {
                            nearest = date;
                        }
                        assert_eq!(next(date, christmas), nearest, "{date:?}");
                    }
                }
            }
        }
        for y in [1, 2019, 2051, 9999] {
            assert_eq!(events(y, false).count(), 3);
            assert_eq!(on((y, 10, 1), false), Some("国庆节"));
        }
    }
}

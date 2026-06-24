//! 极简 UTC 时间格式化（不引日期依赖）。
//!
//! 用 `SystemTime` 取 Unix 秒，再用 Howard Hinnant 的 civil-from-days 算法
//! 还原年月日，输出 `YYYY-MM-DD HH:MM:SS UTC`。仅用于 `last_checked` 展示。

use std::time::{SystemTime, UNIX_EPOCH};

/// 当前 Unix 时间戳（秒）。系统时间早于 1970 时返回 None。
pub fn now_unix_secs() -> Option<u64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|d| d.as_secs())
}

/// 当前时间的 `YYYY-MM-DD HH:MM:SS UTC` 字符串。
pub fn now_utc_string() -> Option<String> {
    now_unix_secs().map(format_unix_secs)
}

/// 把 Unix 秒格式化为 `YYYY-MM-DD HH:MM:SS UTC`（UTC，不含时区换算）。
pub fn format_unix_secs(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let (h, mi, s) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    let (y, mo, d) = civil_from_days(days);
    format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02} UTC")
}

/// 把「自 1970-01-01 起的天数」还原成 (年, 月, 日)。
/// 算法来自 Howard Hinnant 的 chrono 公历算法（适用所有 Gregorian 日期）。
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365; // [0, 399]
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32; // [1, 31]
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32; // [1, 12]
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// `civil_from_days` 的逆：(年, 月, 日) → 自 1970-01-01 起的天数。
/// 同样来自 Howard Hinnant 的公历算法。
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = (if y >= 0 { y } else { y - 399 }) / 400;
    let yoe = y - era * 400; // [0, 399]
    let m = m as i64;
    let d = d as i64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1; // [0, 365]
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy; // [0, 146096]
    era * 146_097 + doe - 719_468
}

/// 解析本模块产出的 `YYYY-MM-DD HH:MM:SS UTC` 串回 Unix 秒。格式不符返回 None。
pub fn parse_utc_string(s: &str) -> Option<u64> {
    // 形如 "2026-06-22 14:30:00 UTC"：先剥掉尾部 " UTC"，再拆日期/时间。
    let s = s.strip_suffix(" UTC").unwrap_or(s);
    let (date, time) = s.split_once(' ')?;
    let mut dp = date.split('-');
    let y: i64 = dp.next()?.parse().ok()?;
    let mo: u32 = dp.next()?.parse().ok()?;
    let d: u32 = dp.next()?.parse().ok()?;
    let mut tp = time.split(':');
    let h: u64 = tp.next()?.parse().ok()?;
    let mi: u64 = tp.next()?.parse().ok()?;
    let se: u64 = tp.next()?.parse().ok()?;
    let days = days_from_civil(y, mo, d);
    Some((days as u64) * 86_400 + h * 3600 + mi * 60 + se)
}

/// 把一个过去的 Unix 秒相对「现在」格式化为中文相对时间（对齐 `my.html`：
/// 「刚刚 / N 分钟前 / N 小时前 / 昨天 / N 天前」；超过约一个月回落到绝对日期 `YYYY-MM-DD`）。
pub fn relative_from_now(past_secs: u64) -> String {
    let Some(now) = now_unix_secs() else {
        return format_unix_secs(past_secs);
    };
    // 未来时间（时钟漂移等）按「刚刚」处理。
    let diff = now.saturating_sub(past_secs);
    match diff {
        0..=59 => "刚刚".to_string(),
        60..=3599 => format!("{} 分钟前", diff / 60),
        3600..=86_399 => format!("{} 小时前", diff / 3600),
        86_400..=172_799 => "昨天".to_string(),
        172_800..=2_591_999 => format!("{} 天前", diff / 86_400),
        _ => {
            let (y, mo, d) = civil_from_days((past_secs / 86_400) as i64);
            format!("{y:04}-{mo:02}-{d:02}")
        }
    }
}

/// 把 `last_checked`（`YYYY-MM-DD HH:MM:SS UTC` 串）转成相对时间展示。
/// 解析失败时原样返回（不丢信息）。
pub fn relative_from_utc_string(s: &str) -> String {
    match parse_utc_string(s) {
        Some(secs) => relative_from_now(secs),
        None => s.to_string(),
    }
}

/// 把 UTC Unix 秒按给定分钟偏移（东正西负）格式化为本地串 `YYYY-MM-DD HH:MM`。
/// 不含秒、不含时区后缀；负偏移/跨日由 div_euclid/rem_euclid 正确处理。
pub fn format_unix_secs_offset(secs: u64, offset_min: i32) -> String {
    let total = secs as i64 + (offset_min as i64) * 60;
    let days = total.div_euclid(86_400);
    let rem = total.rem_euclid(86_400);
    let (h, mi) = (rem / 3600, (rem % 3600) / 60);
    let (y, mo, d) = civil_from_days(days);
    format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}")
}

/// 把本模块产出的 UTC 串按分钟偏移转成「本地时间 + 时区标签」展示，
/// 如 `2026-06-23 18:09 UTC+08:00`。解析失败时原样返回。
pub fn local_from_utc_string(s: &str, offset_min: i32) -> String {
    match parse_utc_string(s) {
        Some(secs) => format!(
            "{} {}",
            format_unix_secs_offset(secs, offset_min),
            offset_label(offset_min)
        ),
        None => s.to_string(),
    }
}

/// 分钟偏移 → `UTC±HH:MM` 标签（西用 U+2212 减号，与 my.html 时区列表一致）。
pub fn offset_label(offset_min: i32) -> String {
    let sign = if offset_min < 0 { '−' } else { '+' };
    let a = offset_min.unsigned_abs();
    format!("UTC{sign}{:02}:{:02}", a / 60, a % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn epoch_is_1970() {
        assert_eq!(format_unix_secs(0), "1970-01-01 00:00:00 UTC");
    }

    #[test]
    fn known_timestamp() {
        // 1700000000 = 2023-11-14 22:13:20 UTC
        assert_eq!(format_unix_secs(1_700_000_000), "2023-11-14 22:13:20 UTC");
    }

    #[test]
    fn leap_day() {
        // 1582934400 = 2020-02-29 00:00:00 UTC（闰日）
        assert_eq!(format_unix_secs(1_582_934_400), "2020-02-29 00:00:00 UTC");
    }

    #[test]
    fn parse_roundtrips_format() {
        // format → parse 应还原原始秒（含闰日、任意时分秒）。
        for secs in [0u64, 1_700_000_000, 1_582_934_400, 1_750_000_123] {
            assert_eq!(parse_utc_string(&format_unix_secs(secs)), Some(secs));
        }
    }

    #[test]
    fn parse_rejects_bad_input() {
        assert_eq!(parse_utc_string("not a date"), None);
        assert_eq!(parse_utc_string("2026-06-22"), None);
    }

    #[test]
    fn relative_buckets() {
        // 用「现在」减去固定差值构造过去时间，断言落入正确的相对文案桶。
        let now = now_unix_secs().expect("system clock after 1970");
        assert_eq!(relative_from_now(now), "刚刚");
        assert_eq!(relative_from_now(now - 30), "刚刚");
        assert_eq!(relative_from_now(now - 5 * 60), "5 分钟前");
        assert_eq!(relative_from_now(now - 3 * 3600), "3 小时前");
        assert_eq!(relative_from_now(now - 86_400), "昨天");
        assert_eq!(relative_from_now(now - 3 * 86_400), "3 天前");
        // 未来时间（时钟漂移）按「刚刚」兜底。
        assert_eq!(relative_from_now(now + 1000), "刚刚");
    }

    #[test]
    fn relative_from_utc_string_passthrough_on_bad() {
        // 不可解析时原样返回，不丢信息。
        assert_eq!(relative_from_utc_string("手动设置"), "手动设置");
    }

    #[test]
    fn offset_formatting() {
        // 1700000000 = 2023-11-14 22:13:20 UTC；+480 分钟（UTC+8）→ 次日 06:13。
        assert_eq!(
            format_unix_secs_offset(1_700_000_000, 480),
            "2023-11-15 06:13"
        );
        // 负偏移跨回前一日：UTC−05:00 → 17:13。
        assert_eq!(
            format_unix_secs_offset(1_700_000_000, -300),
            "2023-11-14 17:13"
        );
        // 标签格式。
        assert_eq!(offset_label(480), "UTC+08:00");
        assert_eq!(offset_label(-330), "UTC−05:30");
        assert_eq!(offset_label(0), "UTC+00:00");
        // 完整串：UTC 串 + 偏移。
        assert_eq!(
            local_from_utc_string("2023-11-14 22:13:20 UTC", 480),
            "2023-11-15 06:13 UTC+08:00"
        );
        // 不可解析原样返回。
        assert_eq!(local_from_utc_string("手动", 480), "手动");
    }
}

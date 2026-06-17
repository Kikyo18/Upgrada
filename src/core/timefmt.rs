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
}

//! 版本比较：尽量按 semver，退化时按字符串。

use semver::Version;

/// 去掉常见的 'v'/'V' 前缀后解析 semver。
pub fn parse_semver(tag: &str) -> Option<Version> {
    let t = tag.trim().trim_start_matches(['v', 'V']);
    Version::parse(t).ok()
}

/// 归一化版本字符串（去前缀），用于展示与存储。
pub fn normalize(tag: &str) -> String {
    tag.trim().trim_start_matches(['v', 'V']).to_string()
}

/// 判断 `current` 是否已经是最新（即 current >= latest）。
///
/// - 两者都能解析为 semver 时，按语义版本比较；
/// - 否则退化为去前缀后的字符串相等比较；
/// - `current` 为 None（从未安装）时视为「不是最新」。
pub fn is_up_to_date(current: Option<&str>, latest: &str) -> bool {
    let Some(current) = current else {
        return false;
    };
    match (parse_semver(current), parse_semver(latest)) {
        (Some(c), Some(l)) => c >= l,
        _ => normalize(current) == normalize(latest),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_with_v_prefix() {
        assert!(is_up_to_date(Some("v1.2.3"), "v1.2.3"));
        assert!(is_up_to_date(Some("1.2.3"), "v1.2.3"));
        assert!(is_up_to_date(Some("v1.3.0"), "1.2.3"));
    }

    #[test]
    fn outdated_detected() {
        assert!(!is_up_to_date(Some("v1.2.0"), "v1.2.3"));
        assert!(!is_up_to_date(None, "v0.0.1"));
    }

    #[test]
    fn non_semver_falls_back_to_string() {
        assert!(is_up_to_date(Some("2024-01-01"), "2024-01-01"));
        assert!(!is_up_to_date(Some("2024-01-01"), "2024-02-02"));
        // 前缀差异应被归一化吸收
        assert!(is_up_to_date(Some("vbuild-7"), "build-7"));
    }
}

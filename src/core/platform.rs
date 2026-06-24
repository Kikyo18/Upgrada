//! 平台探测：算出运行平台画像（os 短码 / os_display / arch / GOAMD64 微架构等级）。
//!
//! 本轮只负责「探测 + 存」。`os` 短码取编译期 `std::env::consts::OS`（给 select_asset
//! 选包用）；`os_display`/`arch` 用 `os_info` 探测机器真实信息（仅展示）；`amd64_level`
//! 用标准库 `is_x86_feature_detected!` 运行时查 CPUID 反推 GOAMD64 等级（v1..v4）。
//!
//! `select_asset` 如何消费 `amd64_level` 是后续 TODO，这里不涉及。

use crate::core::models::PlatformProfile;

/// 探测当前运行平台，产出完整画像。
///
/// `os_info::get()` 只调一次，`os_display` 与 `arch` 共用其结果，避免重复探测。
pub fn detect() -> PlatformProfile {
    let info = os_info::get();
    PlatformProfile {
        os: std::env::consts::OS.to_string(),
        os_display: os_display(&info),
        arch: info
            .architecture()
            .map(str::to_string)
            // os_info 拿不到时回落到编译期常量。
            .unwrap_or_else(|| std::env::consts::ARCH.to_string()),
        amd64_level: detect_amd64_level(),
    }
}

/// 操作系统友好展示串：基于 `os_info`（方案 D）+ Windows 注册表补 `DisplayVersion`。
///
/// Windows 下 os_info 内部已处理「Win11 build≥22000」坑；Linux 给发行版名（如
/// Ubuntu 22.04）；macOS 给 macOS 版本。三字段常重叠（Windows: type="Windows" /
/// version="10.0.26100" / edition="Windows 11 IoTEnterpriseS"）：edition 若已点名 OS
/// 就以它为主名，再补 build 号；否则用「类型 版本」。拿不到时回落到 OS 短码。
///
/// `DisplayVersion`（如 24H2）只在注册表里，os_info 给不到——故 Windows 上额外读一次，
/// 拼成 `Windows 11 IoTEnterpriseS 24H2 (26100)`。读不到则跳过该段，不影响其余。
fn os_display(info: &os_info::Info) -> String {
    let ty = info.os_type().to_string();
    let ver = info.version().to_string();
    let edition = info.edition().unwrap_or("").trim();

    // 从 version 末段取 build 号（如 "10.0.26100" → "26100"）。
    let build = ver.rsplit('.').next().filter(|s| !s.is_empty());

    let mut base = if !edition.is_empty() && edition.to_lowercase().contains(&ty.to_lowercase()) {
        // edition 已含 OS 名（如 "Windows 11 …"），直接用它。
        edition.to_string()
    } else if !edition.is_empty() {
        format!("{ty} {edition}")
    } else if !ver.is_empty() && ver != "Unknown" {
        format!("{ty} {ver}")
    } else {
        ty
    };

    // Windows：在主名后补功能更新代号（24H2）。
    if let Some(dv) = windows_display_version()
        && !dv.is_empty()
        && !base.contains(&dv)
    {
        base = format!("{base} {dv}");
    }

    let s = match build {
        Some(b) if !base.contains(b) => format!("{base} ({b})"),
        _ => base,
    };

    if s.trim().is_empty() || s.contains("Unknown") {
        return std::env::consts::OS.to_string();
    }
    s
}

/// 读 Windows 注册表的 `DisplayVersion`（功能更新代号，如 "24H2"）。
///
/// 非 Windows 恒返回 `None`；读失败（键缺失/无权限）也返回 `None`，让调用方静默跳过。
fn windows_display_version() -> Option<String> {
    #[cfg(windows)]
    {
        windows_registry::LOCAL_MACHINE
            .open(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion")
            .ok()?
            .get_string("DisplayVersion")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// 系统当前 UTC 偏移（分钟，东正西负；如中国标准时区返回 +480）。
///
/// Windows 走 Win32 `GetTimeZoneInformation`：UTC = 本地 + Bias（分钟），故偏移为
/// `-(Bias + 当前生效的 Standard/Daylight Bias)`。返回值 2 表示当前处于夏令时，取
/// DaylightBias；其余取 StandardBias。非 Windows 暂回落 0（UTC）——「跟随系统」在该平台等同 UTC。
pub fn system_utc_offset_minutes() -> i32 {
    #[cfg(windows)]
    {
        #[repr(C)]
        struct SystemTime {
            _w: [u16; 8],
        }
        #[repr(C)]
        struct TimeZoneInformation {
            bias: i32,
            standard_name: [u16; 32],
            standard_date: SystemTime,
            standard_bias: i32,
            daylight_name: [u16; 32],
            daylight_date: SystemTime,
            daylight_bias: i32,
        }
        // kernel32 在 msvc 目标默认链接，直接声明即可。
        unsafe extern "system" {
            fn GetTimeZoneInformation(lp: *mut TimeZoneInformation) -> u32;
        }
        const TIME_ZONE_ID_INVALID: u32 = 0xFFFF_FFFF;
        const TIME_ZONE_ID_DAYLIGHT: u32 = 2;

        // SAFETY: 传入合法可写指针，结构体布局按 Win32 TIME_ZONE_INFORMATION #[repr(C)] 对齐。
        let mut tz = TimeZoneInformation {
            bias: 0,
            standard_name: [0; 32],
            standard_date: SystemTime { _w: [0; 8] },
            standard_bias: 0,
            daylight_name: [0; 32],
            daylight_date: SystemTime { _w: [0; 8] },
            daylight_bias: 0,
        };
        let rc = unsafe { GetTimeZoneInformation(&mut tz) };
        if rc == TIME_ZONE_ID_INVALID {
            return 0;
        }
        let extra = if rc == TIME_ZONE_ID_DAYLIGHT {
            tz.daylight_bias
        } else {
            tz.standard_bias
        };
        -(tz.bias + extra)
    }
    #[cfg(not(windows))]
    {
        0
    }
}

/// GOAMD64 微架构等级：仅 x86_64 有意义，用 CPUID 探测 CPU 支持的指令集反推。
///
/// 等级定义（每级在前一级基础上叠加）：
/// - v2：cmpxchg16b / popcnt / sse3 / ssse3 / sse4.1 / sse4.2
/// - v3：avx / avx2 / bmi1 / bmi2 / f16c / fma / lzcnt / movbe（+ osxsave/abm）
/// - v4：avx512f / avx512bw / avx512cd / avx512dq / avx512vl
///
/// 返回「CPU 最高支持的等级」。其它架构返回 `None`（本轮不分微架构）。
fn detect_amd64_level() -> Option<u8> {
    #[cfg(target_arch = "x86_64")]
    {
        // 注意：is_x86_feature_detected! 是标准库宏，运行时查 CPUID，stable 可用。
        let v2 = is_x86_feature_detected!("sse3")
            && is_x86_feature_detected!("ssse3")
            && is_x86_feature_detected!("sse4.1")
            && is_x86_feature_detected!("sse4.2")
            && is_x86_feature_detected!("popcnt")
            && is_x86_feature_detected!("cmpxchg16b");

        let v3 = v2
            && is_x86_feature_detected!("avx")
            && is_x86_feature_detected!("avx2")
            && is_x86_feature_detected!("bmi1")
            && is_x86_feature_detected!("bmi2")
            && is_x86_feature_detected!("f16c")
            && is_x86_feature_detected!("fma")
            && is_x86_feature_detected!("lzcnt")
            && is_x86_feature_detected!("movbe");

        let v4 = v3
            && is_x86_feature_detected!("avx512f")
            && is_x86_feature_detected!("avx512bw")
            && is_x86_feature_detected!("avx512cd")
            && is_x86_feature_detected!("avx512dq")
            && is_x86_feature_detected!("avx512vl");

        Some(if v4 {
            4
        } else if v3 {
            3
        } else if v2 {
            2
        } else {
            1
        })
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detect_fills_os_and_arch() {
        let p = detect();
        // 这台机器在编译时已确定，至少 os/arch 非空。
        assert!(!p.os.is_empty());
        assert!(!p.arch.is_empty());
    }

    #[test]
    fn os_display_is_populated() {
        let p = detect();
        // os_info 探测应给出非空展示串，且不含 "Unknown"。
        assert!(!p.os_display.is_empty());
        assert!(!p.os_display.contains("Unknown"));
    }

    #[test]
    fn amd64_level_present_on_x86_64() {
        let p = detect();
        if p.arch == "x86_64" {
            // x86_64 上必有等级，且落在 1..=4。
            let lvl = p.amd64_level.expect("x86_64 应探测出微架构等级");
            assert!((1..=4).contains(&lvl));
        } else {
            assert!(p.amd64_level.is_none());
        }
    }
}

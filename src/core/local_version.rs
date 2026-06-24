//! 本地版本探测。两层兜底，优先 L1（零副作用）→ 失败再 L2（执行，有副作用）。
//!
//! 目标不是产出「漂亮的 semver」，而是产出**能和 release tag 对齐**的版本串
//! （下游 `version::is_up_to_date` 拿它跟 tag 比）。所以全程保真优先、只做无损归一化。
//!
//! # L1：读 PE（Windows）的 `VS_VERSIONINFO` 资源
//!
//! `VS_VERSIONINFO` 里有四个版本值，但它们不是四个独立来源，而是同一次构建写入的
//! 同一真值的不同编码。取用规则（被 version_test/ 五个真实样本验证）：
//! - **字符串组 ProductVersion → FileVersion** 为主：保真，离 tag 最近，`rc1` 等后缀都在。
//! - **数值组 PRODUCTVERSION → FILEVERSION** 为副：定长四段纯数字，只用来校验主干
//!   （前三段）+ 字符串组缺失时兜底；它结构上塞不下 `rc1`，故不参与后缀判断。
//! - 尾部连续的 `0` 段裁掉（`2.52.0.0`→`2.52.0`），但非 0 第四段保留（`2.52.0.1` 原样）。
//! - 预发布 `rc/beta/...` 保留（规整 `-rc1`）；平台尾巴 `windows/amd64/...` 及其序号剥离。
//!
//! # L2：执行 `<exe> <flag>` 解析输出（兜底，有副作用，opt-in）
//!
//! L1 读不到时（PE 无版本资源，如多数 Go 二进制）才走这层。它会**真的运行那个 exe**，
//! 故只在用户主动触发时调用，且层层设防（被 version_test/ 六个真实样本验证）：
//! - **GUI 先挡**：spawn 前读 PE header 的 Subsystem 字段，`WINDOWS_GUI` 直接放弃（不执行），
//!   根治「传错 flag → 弹窗」。CONSOLE 才允许跑。
//! - **flag 顺序按「误启动风险从低到高」**：`--version`→`-V`→`--help`(仅探测)→`version`→`-v`→`-version`，
//!   首个能抓到版本 token 的即停，危险 flag 大概率轮不到。
//! - **短超时 + 进程树强杀**：每次执行套 ~2.5s 超时；超时即用 `taskkill /T /F` 杀**整棵进程树**
//!   （server 可能 fork，单 `kill` 杀不净）。正常打印版本是毫秒级退出。
//! - **启动标志早判**：输出里出现 `Listening on`/`Server started` 等且无版本 token → 判定误启动，
//!   立即杀、跳过该 flag，不傻等满超时。
//! - **忽略退出码**：只看输出里有无版本 token（cli-proxy-api 给错 flag 时 `exit=2` 仍打印版本）。
//! - 不过 shell（`Command` 直接 spawn，无注入）、cwd 设 install_dir、stdin 给 null。
//!
//! 纯逻辑（`parse_string_version` / `decide` / `extract_exec_version` / `looks_like_startup`）
//! 跨平台、可单测；仅 `read_pe` / `read_subsystem` / 执行是 `#[cfg(windows)]`。

use std::path::{Path, PathBuf};

/// PE 数值组：两个 4 段版本（各来自一对 DWORD 的高低 16 位）。
#[derive(Debug, Clone)]
pub struct NumericVer {
    /// PRODUCTVERSION 四段。
    pub product: [u16; 4],
    /// FILEVERSION 四段。
    pub file: [u16; 4],
}

/// 从 PE 资源读出的原始四值（未加工）。
#[derive(Debug, Clone, Default)]
pub struct PeRaw {
    /// 数值组（`VS_FIXEDFILEINFO`）；signature 不符或缺失时为 `None`。
    pub numeric: Option<NumericVer>,
    /// 字符串组 `ProductVersion`（自由文本）。
    pub str_product: Option<String>,
    /// 字符串组 `FileVersion`（自由文本）。
    pub str_file: Option<String>,
}

/// 探测结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeVersion {
    /// 归一化后的版本串（如 `2.50.0-rc1`）。
    pub version: String,
    /// 字符串组与数值组主干冲突、退而信数值组时为 true（值存疑）。
    pub low_confidence: bool,
}

/// 一次本地探测成功后采用的方式。持久化到 `TrackedTool`，下次**先按它直达**、失败再走全流程。
///
/// `Pe` = L1 读到；`ExecFlag` = L2 用某个 flag 执行拿到（记下具体 flag，下次直接用它而不再逐个试）。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DetectMethod {
    /// L1：PE 版本资源。
    Pe,
    /// L2：执行该 flag 得到（如 `--version` / `version`）。
    ExecFlag { flag: String },
}

/// 完整本地探测的产出：版本 + 用的方式（供持久化复用）+ 是否存疑。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Detected {
    pub version: String,
    pub method: DetectMethod,
    pub low_confidence: bool,
}

/// L2 候选 flag，按「误启动风险从低到高 / 通用度从高到低」排序。
///
/// `--version`/`-V` 是绝大多数 arg 解析库的标准项，不认识也多半报错退出而非启动；
/// `version` 子命令（Go 系，如 caddy）放中段；`-v`（常被当 `--verbose`）、`-version` 垫底。
/// `--help` 不在此列：它单独用作「先探测支持哪些 flag」，本身不抓版本。
pub const EXEC_FLAGS: &[&str] = &["--version", "-V", "version", "-v", "-version"];

/// 从一段程序输出里提取第一个像版本号的 token（忽略退出码，stdout+stderr 都喂进来）。
///
/// 执行输出是程序自报告，通常已是**规范 SemVer**（`1.2.0-rc1` 用连字符），故与 PE 的点分
/// 格式不同：这里**保真原样返回**主干 + 连字符预发布，不走 `parse_string_version`（那是为
/// PE 的 `2.50.0.rc1.windows.1` 点分写法设计的，会在 `0-rc1` 处截断）。
/// 天然跳过 commit hash（无点）、时间戳（短横非点分数字）、base64（无点分数字结构）。
/// caddy 的 `v2.11.4 h1:XKxk...`、cli-proxy 的 `Version: 7.2.20, Commit: 041a065b` 都只取版本段。
pub fn extract_exec_version(output: &str) -> Option<String> {
    for raw_tok in
        output.split(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | '(' | ')' | '"' | '\''))
    {
        if let Some(v) = version_like(raw_tok.trim()) {
            return Some(v);
        }
    }
    None
}

/// 判断 token 是否像规范版本号，是则去 `v` 前缀后保真返回。
///
/// 主体（首个 `-`/`+` 前）须是「数字.数字」至少两段；连字符后的预发布原样保留，
/// `+build` 元数据丢弃（对齐 tag 无意义）。
fn version_like(tok: &str) -> Option<String> {
    let t = tok.trim().trim_start_matches(['v', 'V']);
    if t.is_empty() {
        return None;
    }
    // 丢弃 `+build` 元数据；保留 `-prerelease`。
    let t = t.split('+').next().unwrap_or(t);
    let body = t.split('-').next().unwrap_or(t);
    let segs: Vec<&str> = body.split('.').collect();
    if segs.len() < 2 {
        return None; // 排除纯整数 "2026"、无点 hash "041a065b"。
    }
    if segs
        .iter()
        .any(|s| s.is_empty() || !s.chars().all(|c| c.is_ascii_digit()))
    {
        return None; // 任一段非纯数字 → 不是版本（如 "041a065b" 含字母）。
    }
    Some(t.to_string())
}

/// 留作 PE 路径外的占位（当前未用）。
#[allow(dead_code)]
fn looks_like_version(tok: &str) -> bool {
    let bytes = tok.as_bytes();
    if bytes.first().is_none_or(|b| !b.is_ascii_digit()) {
        return false;
    }
    let chars: Vec<char> = tok.chars().collect();
    chars
        .windows(3)
        .any(|w| w[0].is_ascii_digit() && w[1] == '.' && w[2].is_ascii_digit())
}

/// 输出是否带「服务/交互已启动」特征（用来在没抓到版本时早判误启动，立即杀进程）。
pub fn looks_like_startup(output: &str) -> bool {
    const MARKERS: &[&str] = &[
        "listening on",
        "server started",
        "server is running",
        "started server",
        "press ctrl+c",
        "press ctrl-c",
        "press any key",
        "now listening",
        "running on",
        "serving on",
        "bound to",
        "waiting for connections",
    ];
    let low = output.to_lowercase();
    MARKERS.iter().any(|m| low.contains(m))
}

/// 字符串组解析的中间结果。
struct ParsedVer {
    /// 主干的数字段（未裁尾 0；保真，供交叉校验取前缀）。
    main: Vec<u64>,
    /// 预发布后缀（已小写、已合并如 `rc1`），无则 `None`。
    prerelease: Option<String>,
}

/// 平台/架构 token：出现即视为「平台尾巴」起点，它及其后全部剥离。
fn is_platform_token(tok: &str) -> bool {
    const P: &[&str] = &[
        "windows", "win", "win32", "win64", "linux", "macos", "darwin", "osx", "mac", "x86_64",
        "x64", "amd64", "arm64", "aarch64", "x86", "i686", "i386", "386", "armv7", "arm", "musl",
        "gnu", "msvc",
    ];
    P.contains(&tok)
}

/// 预发布 token：以这些关键字打头（如 `rc`/`rc1`/`beta2`/`alpha`）。
fn is_prerelease_token(tok: &str) -> bool {
    const KW: &[&str] = &[
        "rc", "alpha", "beta", "pre", "preview", "dev", "snapshot", "nightly",
    ];
    KW.iter().any(|k| tok.starts_with(k))
}

/// 解析字符串组的自由文本版本：保真、剥平台尾、留预发布。
///
/// 步骤：去 `v` 前缀、逗号转点（吃 `.NET` 的 `"1, 0, 4, 0"`）、按 `.` 分段后逐 token 归类：
/// - 纯数字 → 主干（若预发布已开始则并入后缀，如 `rc.1`→`rc1`）；
/// - 平台 token → 停止（尾巴剥离）；
/// - 预发布 token → 记后缀；
/// - 其余未知 token → 保守停止，避免污染。
fn parse_string_version(raw: &str) -> Option<ParsedVer> {
    let s = raw.trim().replace(',', ".").replace(' ', "");
    let s = s.trim_start_matches(['v', 'V']);
    if s.is_empty() {
        return None;
    }

    let mut main: Vec<u64> = Vec::new();
    let mut prerelease: Option<String> = None;

    for tok in s.split('.').filter(|t| !t.is_empty()) {
        let low = tok.to_lowercase();
        if is_platform_token(&low) {
            break;
        }
        if let Ok(n) = tok.parse::<u64>() {
            match &mut prerelease {
                None => main.push(n),
                Some(p) => p.push_str(&n.to_string()),
            }
        } else if is_prerelease_token(&low) {
            match &mut prerelease {
                None => prerelease = Some(low),
                Some(p) => p.push_str(&low),
            }
        } else {
            // 未知非数字 token：停止，不让它污染版本。
            break;
        }
    }

    if main.is_empty() {
        None
    } else {
        Some(ParsedVer { main, prerelease })
    }
}

/// 把主干段 + 可选预发布拼成版本串：裁掉尾部连续 0（但至少保留 3 段）。
fn format_version(main: &[u64], prerelease: Option<&str>) -> String {
    let mut segs = main.to_vec();
    while segs.len() > 3 && *segs.last().unwrap() == 0 {
        segs.pop();
    }
    let core = segs
        .iter()
        .map(|n| n.to_string())
        .collect::<Vec<_>>()
        .join(".");
    match prerelease {
        Some(pr) => format!("{core}-{pr}"),
        None => core,
    }
}

/// 数值组四段转 `Vec<u64>`；全 0 视为「无效」返回 `None`。
fn numeric_main(n: &[u16; 4]) -> Option<Vec<u64>> {
    if n.iter().any(|&x| x != 0) {
        Some(n.iter().map(|&x| x as u64).collect())
    } else {
        None
    }
}

/// 决策：从四个原始值产出最终版本（核心逻辑，跨平台可单测）。
pub fn decide(raw: &PeRaw) -> Option<PeVersion> {
    // 数值组：PRODUCTVERSION 优先，全 0 退 FILEVERSION。
    let numeric = raw
        .numeric
        .as_ref()
        .and_then(|nv| numeric_main(&nv.product).or_else(|| numeric_main(&nv.file)));

    // 字符串组：ProductVersion 优先，空退 FileVersion。
    let string_parsed = raw
        .str_product
        .as_deref()
        .and_then(parse_string_version)
        .or_else(|| raw.str_file.as_deref().and_then(parse_string_version));

    match (string_parsed, numeric) {
        // 两组都有：交叉校验主干（取两者较短长度、上限 3 段的前缀）。
        (Some(sp), Some(num)) => {
            let k = sp.main.len().min(num.len()).min(3);
            let agree = k > 0 && sp.main[..k] == num[..k];
            if agree {
                Some(PeVersion {
                    version: format_version(&sp.main, sp.prerelease.as_deref()),
                    low_confidence: false,
                })
            } else {
                // 主干冲突：信数值组主干、丢字符串组后缀、标存疑。
                Some(PeVersion {
                    version: format_version(&num, None),
                    low_confidence: true,
                })
            }
        }
        (Some(sp), None) => Some(PeVersion {
            version: format_version(&sp.main, sp.prerelease.as_deref()),
            low_confidence: false,
        }),
        (None, Some(num)) => Some(PeVersion {
            version: format_version(&num, None),
            low_confidence: false,
        }),
        (None, None) => None,
    }
}

/// 读 exe 的 PE 版本资源并决策出版本。非 Windows 恒返回 `None`。
#[cfg(windows)]
pub fn read_version(path: &Path) -> Option<PeVersion> {
    let raw = win::read_pe(path)?;
    decide(&raw)
}

#[cfg(not(windows))]
pub fn read_version(_path: &Path) -> Option<PeVersion> {
    None
}

// ───────────────────────── L2：执行 --version 兜底 ─────────────────────────
//
// 仅当 L1（PE 资源）读不到时才走。执行下载来的二进制有副作用风险，故：
// - GUI 程序（PE Subsystem=WINDOWS_GUI）直接跳过，绝不执行（防弹窗）；
// - 先 `--help` 探测它实际支持哪个版本 flag，命中则只跑那一个；
// - `--help` 无果再按通用性降序逐个试，首个抓到版本即停（危险 flag 大概率轮不到）；
// - 每次执行套短超时 + 进程树强杀，server/TUI 误启动也只活 2 秒、无残留；
// - 输出里出现「启动标志」（监听/服务就绪等）立即判负、跳过该 flag。

/// 从 `--help` 文本里挑出它实际支持的版本 flag。
///
/// 在帮助文本中按 `EXEC_FLAGS` 顺序找首个被提及的（用词边界匹配）。**大小写敏感**：
/// `-V`(version) 与 `-v`(verbose) 仅靠大小写区分，小写化会让它俩混淆，故全程不转小写。
/// **`-v` 不参与 help 探测**：它在 help 里即便出现也几乎总是 `--verbose`，无法据此
/// 确认是版本 flag；它只保留在 fallback 逐个试序列末尾兜底。命中则后续只跑这一个，最稳。
pub fn pick_flag_from_help(help: &str) -> Option<&'static str> {
    for &flag in EXEC_FLAGS {
        if flag == "-v" {
            continue; // 歧义太大（多为 verbose），不靠 help 确认。
        }
        if help_mentions_flag(help, flag) {
            return Some(flag);
        }
    }
    None
}

/// 帮助文本是否以「独立 flag」的形式提到 `flag`（前后是非 flag-字符边界）。
/// 大小写敏感，故 `-V` 不会命中 `-v, --verbose`。
fn help_mentions_flag(help: &str, flag: &str) -> bool {
    let bytes = help.as_bytes();
    let fb = flag.as_bytes();
    let mut i = 0;
    while let Some(pos) = help[i..].find(flag) {
        let start = i + pos;
        let end = start + fb.len();
        let before_ok = start == 0 || !is_flag_char(bytes[start - 1]);
        let after_ok = end >= bytes.len() || !is_flag_char(bytes[end]);
        if before_ok && after_ok {
            return true;
        }
        i = start + 1;
    }
    false
}

/// flag 词边界判定：字母/数字/`-` 都算 flag 字符（故 `-v` 不会匹配进 `-version`/`--verbose`）。
fn is_flag_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'-'
}

#[cfg(windows)]
mod win {
    use super::{NumericVer, PeRaw};
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;

    #[link(name = "version")]
    unsafe extern "system" {
        fn GetFileVersionInfoSizeW(filename: *const u16, handle: *mut u32) -> u32;
        fn GetFileVersionInfoW(
            filename: *const u16,
            handle: u32,
            len: u32,
            data: *mut c_void,
        ) -> i32;
        fn VerQueryValueW(
            block: *const c_void,
            sub_block: *const u16,
            buffer: *mut *mut c_void,
            len: *mut u32,
        ) -> i32;
    }

    /// `VS_FIXEDFILEINFO`（数值组），只读取所需字段。
    #[repr(C)]
    struct VsFixedFileInfo {
        signature: u32,
        struc_version: u32,
        file_version_ms: u32,
        file_version_ls: u32,
        product_version_ms: u32,
        product_version_ls: u32,
        file_flags_mask: u32,
        file_flags: u32,
        file_os: u32,
        file_type: u32,
        file_subtype: u32,
        file_date_ms: u32,
        file_date_ls: u32,
    }

    fn wide(s: &str) -> Vec<u16> {
        std::ffi::OsStr::new(s)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    /// 一对 (MS, LS) DWORD → 四段 u16。
    fn split_dword_pair(ms: u32, ls: u32) -> [u16; 4] {
        [
            (ms >> 16) as u16,
            (ms & 0xFFFF) as u16,
            (ls >> 16) as u16,
            (ls & 0xFFFF) as u16,
        ]
    }

    pub fn read_pe(path: &Path) -> Option<PeRaw> {
        let wpath = wide(&path.to_string_lossy());

        // ① 资源大小 → 分配 → 读进 buffer。
        let size = unsafe { GetFileVersionInfoSizeW(wpath.as_ptr(), std::ptr::null_mut()) };
        if size == 0 {
            return None;
        }
        let mut buf = vec![0u8; size as usize];
        let ok = unsafe {
            GetFileVersionInfoW(wpath.as_ptr(), 0, size, buf.as_mut_ptr() as *mut c_void)
        };
        if ok == 0 {
            return None;
        }
        let block = buf.as_ptr() as *const c_void;

        // ② 数值组：子块 "\" → VS_FIXEDFILEINFO（校验 signature）。
        let numeric = unsafe {
            let mut p: *mut c_void = std::ptr::null_mut();
            let mut len: u32 = 0;
            let sub = wide("\\");
            if VerQueryValueW(block, sub.as_ptr(), &mut p, &mut len) != 0
                && !p.is_null()
                && (len as usize) >= std::mem::size_of::<VsFixedFileInfo>()
            {
                let info = &*(p as *const VsFixedFileInfo);
                if info.signature == 0xFEEF04BD {
                    Some(NumericVer {
                        product: split_dword_pair(info.product_version_ms, info.product_version_ls),
                        file: split_dword_pair(info.file_version_ms, info.file_version_ls),
                    })
                } else {
                    None
                }
            } else {
                None
            }
        };

        // ③ 翻译表 → 拼 lang+codepage 前缀（必须查，不能写死）。
        let langcp = unsafe {
            let mut p: *mut c_void = std::ptr::null_mut();
            let mut len: u32 = 0;
            let sub = wide("\\VarFileInfo\\Translation");
            if VerQueryValueW(block, sub.as_ptr(), &mut p, &mut len) != 0
                && !p.is_null()
                && len >= 4
            {
                let lang = *(p as *const u16);
                let cp = *((p as *const u16).add(1));
                format!("{lang:04x}{cp:04x}")
            } else {
                "040904b0".to_string()
            }
        };

        // ④ 字符串组：用前缀拼路径取自由文本。
        let query_str = |key: &str| -> Option<String> {
            unsafe {
                let sub = wide(&format!("\\StringFileInfo\\{langcp}\\{key}"));
                let mut p: *mut c_void = std::ptr::null_mut();
                let mut len: u32 = 0;
                if VerQueryValueW(block, sub.as_ptr(), &mut p, &mut len) != 0
                    && !p.is_null()
                    && len > 0
                {
                    let slice = std::slice::from_raw_parts(p as *const u16, len as usize);
                    let s = String::from_utf16_lossy(slice);
                    let s = s.trim_end_matches('\0').trim().to_string();
                    if s.is_empty() { None } else { Some(s) }
                } else {
                    None
                }
            }
        };

        Some(PeRaw {
            numeric,
            str_product: query_str("ProductVersion"),
            str_file: query_str("FileVersion"),
        })
    }

    /// 读 PE header 的 Subsystem 字段，判断是否 GUI 程序。
    ///
    /// 用于 L2 执行前预检：GUI 程序传错 flag 常直接弹窗/启动，故直接跳过、不执行。
    /// 偏移说明：`e_lfanew`(@0x3C) → PE 签名(4B) → COFF header(20B) → Optional Header；
    /// Subsystem 在 Optional Header 内偏移 68，**PE32 与 PE32+ 都成立**（PE32+ 起始字段
    /// 因 64 位 ImageBase 等的增减正好抵消），故无需区分两种格式。
    /// 读不到（非 PE / 文件过短 / IO 错）时返回 `None`（调用方按「未知，谨慎放行」处理）。
    pub fn read_subsystem(path: &Path) -> Option<u16> {
        use std::io::{Read, Seek, SeekFrom};
        let mut f = std::fs::File::open(path).ok()?;

        // DOS header: e_lfanew @ 0x3C（4 字节 LE）指向 PE 签名。
        let mut buf4 = [0u8; 4];
        f.seek(SeekFrom::Start(0x3C)).ok()?;
        f.read_exact(&mut buf4).ok()?;
        let e_lfanew = u32::from_le_bytes(buf4) as u64;

        // PE 签名校验 "PE\0\0"。
        f.seek(SeekFrom::Start(e_lfanew)).ok()?;
        f.read_exact(&mut buf4).ok()?;
        if &buf4 != b"PE\0\0" {
            return None;
        }

        // Subsystem @ PE签名(4) + COFF(20) + OptionalHeader 内偏移 68 = e_lfanew + 92。
        let mut buf2 = [0u8; 2];
        f.seek(SeekFrom::Start(e_lfanew + 92)).ok()?;
        f.read_exact(&mut buf2).ok()?;
        Some(u16::from_le_bytes(buf2))
    }

    /// `IMAGE_SUBSYSTEM_WINDOWS_GUI` = 2。
    pub const SUBSYSTEM_GUI: u16 = 2;

    /// 是否 GUI 程序（Subsystem == 2）。读不到 Subsystem 时返回 false（谨慎放行去执行）。
    pub fn is_gui(path: &Path) -> bool {
        read_subsystem(path) == Some(SUBSYSTEM_GUI)
    }

    /// 执行一次 `<exe> <flag>`，带超时强杀 + 进程树清理 + 启动标志早判。
    ///
    /// 返回 `Ok(output)`：进程在超时内退出，output 是 stdout+stderr 合并文本。
    /// 返回 `Err(())`：超时强杀，或识别到启动标志提前杀掉（调用方据此判该 flag 不可用）。
    /// 安全要点：不过 shell（`Command` 直接 spawn，无注入）、cwd=install_dir、
    /// stdin 置 null（TUI 等输入立即 EOF）、超时 / 启动标志命中均整树强杀。
    pub fn run_flag(
        exe: &Path,
        flag: &str,
        cwd: &Path,
        timeout: std::time::Duration,
    ) -> Result<String, ()> {
        use std::io::Read;
        use std::process::{Command, Stdio};
        use std::sync::mpsc;
        use std::time::Instant;

        let mut child = Command::new(exe)
            .arg(flag)
            .current_dir(cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|_| ())?;

        // 后台线程把 stdout+stderr 抽干（避免管道写满阻塞子进程），分块回报供早判。
        let (tx, rx) = mpsc::channel::<String>();
        for pipe in [
            child.stdout.take().map(Pipe::Out),
            child.stderr.take().map(Pipe::Err),
        ]
        .into_iter()
        .flatten()
        {
            let tx = tx.clone();
            std::thread::spawn(move || {
                let mut buf = [0u8; 4096];
                let mut reader = pipe.into_read();
                loop {
                    match reader.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            let s = String::from_utf8_lossy(&buf[..n]).into_owned();
                            if tx.send(s).is_err() {
                                break;
                            }
                        }
                    }
                }
            });
        }
        drop(tx);

        let deadline = Instant::now() + timeout;
        let mut collected = String::new();
        loop {
            // 子进程已退出？收尾剩余输出后正常返回。
            if let Ok(Some(_status)) = child.try_wait() {
                while let Ok(s) = rx.try_recv() {
                    collected.push_str(&s);
                }
                return Ok(collected);
            }
            // 超时 → 整树强杀，判负。
            let now = Instant::now();
            if now >= deadline {
                kill_tree(&mut child);
                return Err(());
            }
            // 取一小段输出，做启动标志早判。
            if let Ok(s) = rx.recv_timeout(std::time::Duration::from_millis(100)) {
                collected.push_str(&s);
                if super::looks_like_startup(&collected) {
                    kill_tree(&mut child);
                    return Err(());
                }
                // 已经抓到版本 token：无需再等，收尾返回（提早结束，少冒启动风险）。
                if super::extract_exec_version(&collected).is_some() {
                    // 给它一点点时间自行退出；没退则整树杀（已拿到想要的）。
                    std::thread::sleep(std::time::Duration::from_millis(50));
                    if let Ok(Some(_)) = child.try_wait() {
                    } else {
                        kill_tree(&mut child);
                    }
                    while let Ok(s) = rx.try_recv() {
                        collected.push_str(&s);
                    }
                    return Ok(collected);
                }
            }
        }
    }

    /// stdout / stderr 管道的统一封装（让抽干线程能泛型处理两者）。
    enum Pipe {
        Out(std::process::ChildStdout),
        Err(std::process::ChildStderr),
    }
    impl Pipe {
        fn into_read(self) -> Box<dyn std::io::Read + Send> {
            match self {
                Pipe::Out(o) => Box::new(o),
                Pipe::Err(e) => Box::new(e),
            }
        }
    }

    /// 整棵进程树强杀，避免 server fork 的子/孙进程残留。
    ///
    /// 先 `child.kill()` 杀直接子进程，再 `taskkill /T /F` 按 PID 杀整树（兜住孙进程），
    /// 最后 `wait` 回收僵尸。taskkill 自身隐藏输出，失败（进程已退）忽略。
    fn kill_tree(child: &mut std::process::Child) {
        let pid = child.id();
        let _ = child.kill();
        let _ = std::process::Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
        let _ = child.wait();
    }

    /// 单次超时常量：正常打印版本是毫秒级，2.5s 足够区分「打印后退出」与「启动了」。
    const RUN_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(2500);
    /// `--help` 探测的超时（帮助文本可能略长，给宽一点）。
    const HELP_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(3000);

    /// L2：执行兜底。对单个 `exe` 跑版本 flag，拿到版本则回 `(版本, 命中的 flag)`。
    ///
    /// 流程（对应既定 7 点设计）：
    /// 1. Subsystem 预检：GUI 程序直接 `None`，绝不执行（防弹窗/启动）。
    /// 2. 先 `--help` 探测它真正支持哪个版本 flag；命中则只跑这一个（最稳）。
    /// 3. `--help` 无果 → 按 `EXEC_FLAGS` 通用性顺序逐个试。
    /// 4. 每次执行带超时强杀 + 启动标志早判（见 `run_flag`）。
    ///
    /// 首个抓到版本 token 的 flag 即返回，后续危险 flag 不再轮到。
    pub fn detect_by_exec(exe: &Path, cwd: &Path) -> Option<(String, String)> {
        // ① GUI 预检。
        if is_gui(exe) {
            log::info!("L2 跳过 GUI 程序（防弹窗/启动）: {}", exe.display());
            return None;
        }

        // ② --help 探测支持哪个 flag。
        let from_help = run_flag(exe, "--help", cwd, HELP_TIMEOUT)
            .ok()
            .and_then(|h| super::pick_flag_from_help(&h));

        // 待试 flag 序列：help 命中的优先且唯一；否则走通用顺序全表。
        let candidates: Vec<&str> = match from_help {
            Some(f) => vec![f],
            None => super::EXEC_FLAGS.to_vec(),
        };

        for flag in candidates {
            if let Ok(out) = run_flag(exe, flag, cwd, RUN_TIMEOUT)
                && let Some(ver) = super::extract_exec_version(&out)
            {
                return Some((ver, flag.to_string()));
            }
        }
        None
    }
}

// ───────────────────────── 入口 exe 解析（目录 → 单个目标） ─────────────────────────
//
// 配置里锚定的是「路径」，但用户既可能选**文件**（直接锁定），也可能选**目录**
// （里面可能躺着多个 exe）。`detect` 需要单个 exe，故先经这层把「路径 → 目标 exe」解析出来：
// - 选文件 → 就是它；
// - 选目录 → 向下扫一层，排除卸载/安装/更新类，剩 1 个直接用、多个交 GUI 让用户选。
// 解析结果（用户最终选定的那个 exe）持久化到配置，下次直接用，无需重扫。

/// 入口路径解析结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EntryResolution {
    /// 已锁定单个目标 exe（选了文件、或目录里过滤后只剩一个）。
    Single(PathBuf),
    /// 目录里有多个候选，需用户在 GUI 里选一个（已按文件名排序）。
    Multiple(Vec<PathBuf>),
    /// 没有可执行文件（空目录 / 全被过滤 / 路径不存在）。
    None,
}

/// 文件名里含这些词的 exe 视为「明显不是主程序」，直接排除（小写匹配，中英都覆盖）。
fn is_excluded_exe(file_stem_lower: &str) -> bool {
    const WORDS: &[&str] = &[
        // 英文
        "uninstall",
        "uninst",
        "unins",
        "setup",
        "install",
        "update",
        "updater",
        "helper",
        "crashpad",
        "vc_redist",
        "vcredist",
        "redist",
        // 中文
        "卸载",
        "安装",
        "更新",
    ];
    WORDS.iter().any(|w| file_stem_lower.contains(w))
}

/// 是否可执行文件（Windows 看扩展名 `.exe`；其他平台暂同样看 `.exe`，因目标是 PE 工具）。
fn is_exe(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
}

/// 把目录里扫到的 exe 列表按「过滤 + 计数」规则归约成解析结果（纯逻辑，可单测）。
///
/// 规则（对应既定设计）：先逐个排除卸载/安装/更新类；
/// 剩 0 个 → `None`；剩 1 个 → `Single`；剩多个 → `Multiple`（交 GUI）。
/// 若全部都被排除了，则回退到「未过滤的原始列表」让用户在其中选（避免把唯一的工具也滤没）。
pub fn classify_exes(mut exes: Vec<PathBuf>) -> EntryResolution {
    exes.sort();
    let kept: Vec<PathBuf> = exes
        .iter()
        .filter(|p| {
            p.file_stem()
                .and_then(|s| s.to_str())
                .map(|s| !is_excluded_exe(&s.to_lowercase()))
                .unwrap_or(false)
        })
        .cloned()
        .collect();

    // 过滤后空了但原列表非空 → 别把唯一工具滤没，退回原列表让用户选。
    let pool = if kept.is_empty() { exes } else { kept };

    match pool.len() {
        0 => EntryResolution::None,
        1 => EntryResolution::Single(pool.into_iter().next().unwrap()),
        _ => EntryResolution::Multiple(pool),
    }
}

/// 解析用户配置的入口路径为目标 exe。
///
/// - `path` 是**文件** → 直接 `Single`（用户已明确锁定，不再扫描、不做排除）。
/// - `path` 是**目录** → 向下扫**一层**（仅直接子项，不递归），收集 `.exe`，交 `classify_exes`。
/// - 不存在 / 无 exe → `None`。
pub fn resolve_entry(path: &Path) -> EntryResolution {
    if path.is_file() {
        return EntryResolution::Single(path.to_path_buf());
    }
    if path.is_dir() {
        let mut exes = Vec::new();
        if let Ok(entries) = std::fs::read_dir(path) {
            for entry in entries.flatten() {
                let p = entry.path();
                if p.is_file() && is_exe(&p) {
                    exes.push(p);
                }
            }
        }
        return classify_exes(exes);
    }
    EntryResolution::None
}

/// 顶层探测编排：复用 hint → L1(PE) → L2(执行) → `None`（point 7 + 8）。
///
/// - `hint` 为上次成功的方式（持久化的 `detect_method`）：若提供，先按它直达，失败再走全流程（自愈）。
/// - 完整流程：先 L1 读 PE 资源；`None` 再 L2 执行（仅 Windows）；仍无 → `None`（UI 显示 `—`）。
///
/// 返回 `(版本串, 本次使用的方式)`；方式回写配置供下次复用。`exe` 是已选定的入口可执行文件
/// （由 `resolve_entry` 解析得到：用户选的文件、或目录过滤后唯一/用户在 GUI 选定的那个）。
#[cfg(windows)]
pub fn detect(
    exe: &Path,
    cwd: &Path,
    hint: Option<&DetectMethod>,
) -> Option<(String, DetectMethod)> {
    // 先按 hint 复用上次成功的方式。
    match hint {
        Some(DetectMethod::Pe) => {
            if let Some(v) = read_version(exe) {
                return Some((v.version, DetectMethod::Pe));
            }
        }
        Some(DetectMethod::ExecFlag { flag }) => {
            if !win::is_gui(exe)
                && let Ok(out) =
                    win::run_flag(exe, flag, cwd, std::time::Duration::from_millis(2500))
                && let Some(ver) = extract_exec_version(&out)
            {
                return Some((ver, DetectMethod::ExecFlag { flag: flag.clone() }));
            }
        }
        None => {}
    }

    // 完整流程：L1 → L2。
    if let Some(v) = read_version(exe) {
        return Some((v.version, DetectMethod::Pe));
    }
    if let Some((ver, flag)) = win::detect_by_exec(exe, cwd) {
        return Some((ver, DetectMethod::ExecFlag { flag }));
    }
    None
}

#[cfg(not(windows))]
pub fn detect(
    _exe: &Path,
    _cwd: &Path,
    _hint: Option<&DetectMethod>,
) -> Option<(String, DetectMethod)> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw(str_product: &str, num: [u16; 4]) -> PeRaw {
        PeRaw {
            numeric: Some(NumericVer {
                product: num,
                file: num,
            }),
            str_product: if str_product.is_empty() {
                None
            } else {
                Some(str_product.to_string())
            },
            str_file: None,
        }
    }

    #[test]
    fn caddy_all_agree() {
        let v = decide(&raw("2.11.4", [2, 11, 4, 0])).unwrap();
        assert_eq!(v.version, "2.11.4");
        assert!(!v.low_confidence);
    }

    #[test]
    fn hash_tool_dirty_comma_format() {
        // 字符串组脏格式 "1, 0, 4, 0"，靠归一化 + 数值组校验救回。
        let v = decide(&raw("1, 0, 4, 0", [1, 0, 4, 0])).unwrap();
        assert_eq!(v.version, "1.0.4");
    }

    #[test]
    fn gpuz_trailing_zero_trimmed() {
        let v = decide(&raw("2.52.0.0", [2, 52, 0, 0])).unwrap();
        assert_eq!(v.version, "2.52.0");
    }

    #[test]
    fn git_prerelease_kept_platform_stripped() {
        // 字符串组带 rc1.windows.1；数值组 2.50.0.1 丢了 rc。主干一致→采字符串组后缀。
        let v = decide(&raw("2.50.0.rc1.windows.1", [2, 50, 0, 1])).unwrap();
        assert_eq!(v.version, "2.50.0-rc1");
        assert!(!v.low_confidence);
    }

    #[test]
    fn cli_proxy_api_all_empty() {
        let r = PeRaw {
            numeric: Some(NumericVer {
                product: [0, 0, 0, 0],
                file: [0, 0, 0, 0],
            }),
            str_product: None,
            str_file: None,
        };
        assert!(decide(&r).is_none());
    }

    #[test]
    fn nonzero_fourth_segment_kept() {
        // 与 GPU-Z 对照：第四段非 0 且无预发布关键字 → 保留。
        let v = decide(&raw("2.52.0.1", [2, 52, 0, 1])).unwrap();
        assert_eq!(v.version, "2.52.0.1");
    }

    #[test]
    fn string_empty_falls_back_to_numeric() {
        let r = PeRaw {
            numeric: Some(NumericVer {
                product: [3, 1, 0, 0],
                file: [3, 1, 0, 0],
            }),
            str_product: None,
            str_file: None,
        };
        let v = decide(&r).unwrap();
        assert_eq!(v.version, "3.1.0");
        assert!(!v.low_confidence);
    }

    #[test]
    fn main_conflict_trusts_numeric_low_confidence() {
        // 字符串组主干与数值组冲突 → 信数值组、标存疑。
        let v = decide(&raw("9.9.9", [2, 1, 0, 0])).unwrap();
        assert_eq!(v.version, "2.1.0");
        assert!(v.low_confidence);
    }

    #[test]
    fn product_zero_falls_back_to_file() {
        let r = PeRaw {
            numeric: Some(NumericVer {
                product: [0, 0, 0, 0],
                file: [5, 2, 1, 0],
            }),
            str_product: None,
            str_file: None,
        };
        assert_eq!(decide(&r).unwrap().version, "5.2.1");
    }

    // ── L2：执行输出解析（真实样本字符串） ──

    #[test]
    fn exec_caddy_version_with_trailing_hash() {
        // caddy `version`：`v2.11.4 h1:XKxk...`，须只取 2.11.4，跳过 base64 hash。
        let out = "v2.11.4 h1:XKxkMTgNSizEvKG6QHue6cAsFOteU2qA61w2tKkCWi0=";
        assert_eq!(extract_exec_version(out).as_deref(), Some("2.11.4"));
    }

    #[test]
    fn exec_cli_proxy_label_prefix_and_commit() {
        // cli-proxy-api：`...Version: 7.2.20, Commit: 041a065b, BuiltAt: 2026-06-19T...`
        // 须取 7.2.20，跳过 label、commit hash、ISO 时间戳。
        let out = "CLIProxyAPI Version: 7.2.20, Commit: 041a065b, BuiltAt: 2026-06-19T06:45:17Z";
        assert_eq!(extract_exec_version(out).as_deref(), Some("7.2.20"));
    }

    #[test]
    fn exec_skips_commit_hash_and_timestamp() {
        // 没有版本号、只有 hash / 时间戳 → None（不能误把 041a065b / 2026-06-19 当版本）。
        assert_eq!(
            extract_exec_version("commit 041a065b built 2026-06-19").as_deref(),
            None
        );
    }

    #[test]
    fn exec_plain_version_line() {
        assert_eq!(
            extract_exec_version("ripgrep 14.1.0").as_deref(),
            Some("14.1.0")
        );
    }

    #[test]
    fn exec_prerelease_preserved() {
        assert_eq!(
            extract_exec_version("tool v1.2.0-rc1").as_deref(),
            Some("1.2.0-rc1")
        );
    }

    #[test]
    fn startup_markers_detected() {
        assert!(looks_like_startup("2024/01/01 Listening on :8080"));
        assert!(looks_like_startup("Server started successfully"));
        assert!(looks_like_startup("Press Ctrl+C to stop"));
        // 正常版本输出不应被误判为启动。
        assert!(!looks_like_startup("v2.11.4 h1:XKxk..."));
        assert!(!looks_like_startup("ripgrep 14.1.0"));
    }

    #[test]
    fn help_picks_supported_flag() {
        // 帮助里有 --version → 选它。
        let help =
            "Usage: tool [OPTIONS]\n  -h, --help     Print help\n  -V, --version  Print version";
        assert_eq!(pick_flag_from_help(help), Some("--version"));
    }

    #[test]
    fn help_short_v_not_matched_inside_verbose() {
        // 只有 --verbose，没有任何版本 flag → -v 不应误命中 --verbose。
        let help = "Usage: tool\n  -v, --verbose  Enable verbose logging";
        assert_eq!(pick_flag_from_help(help), None);
    }

    #[test]
    fn help_version_subcommand() {
        // Go 系：帮助里是 `version` 子命令。
        let help = "Usage: caddy <command>\nCommands:\n  version   Show version\n  run       Start";
        assert_eq!(pick_flag_from_help(help), Some("version"));
    }

    // ── 入口 exe 解析 ──

    fn pb(s: &str) -> PathBuf {
        PathBuf::from(s)
    }

    #[test]
    fn classify_single_exe() {
        let r = classify_exes(vec![pb(r"C:\t\caddy.exe")]);
        assert_eq!(r, EntryResolution::Single(pb(r"C:\t\caddy.exe")));
    }

    #[test]
    fn classify_filters_uninstaller_then_single() {
        // 主程序 + 卸载器 → 滤掉卸载器，剩 caddy 唯一。
        let r = classify_exes(vec![pb(r"C:\t\caddy.exe"), pb(r"C:\t\unins000.exe")]);
        assert_eq!(r, EntryResolution::Single(pb(r"C:\t\caddy.exe")));
    }

    #[test]
    fn classify_chinese_uninstaller_filtered() {
        let r = classify_exes(vec![pb(r"C:\t\工具.exe"), pb(r"C:\t\卸载.exe")]);
        assert_eq!(r, EntryResolution::Single(pb(r"C:\t\工具.exe")));
    }

    #[test]
    fn classify_multiple_needs_user_choice() {
        // ffmpeg 套件三个都合法 → 交用户选（按文件名排序）。
        let r = classify_exes(vec![
            pb(r"C:\t\ffplay.exe"),
            pb(r"C:\t\ffmpeg.exe"),
            pb(r"C:\t\ffprobe.exe"),
        ]);
        assert_eq!(
            r,
            EntryResolution::Multiple(vec![
                pb(r"C:\t\ffmpeg.exe"),
                pb(r"C:\t\ffplay.exe"),
                pb(r"C:\t\ffprobe.exe"),
            ])
        );
    }

    #[test]
    fn classify_all_excluded_falls_back_to_full_list() {
        // 全是 setup/update → 不滤没，退回原列表交用户选。
        let r = classify_exes(vec![pb(r"C:\t\setup.exe"), pb(r"C:\t\update.exe")]);
        assert_eq!(
            r,
            EntryResolution::Multiple(vec![pb(r"C:\t\setup.exe"), pb(r"C:\t\update.exe")])
        );
    }

    #[test]
    fn classify_empty_is_none() {
        assert_eq!(classify_exes(vec![]), EntryResolution::None);
    }

    #[test]
    fn resolve_entry_file_locks_directly() {
        // 选了具体文件 → 直接锁定，不做任何过滤（即便名字含 "update"）。
        let dir = std::env::temp_dir().join(format!("aforager_resolve_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("update.exe");
        std::fs::write(&f, b"x").unwrap();
        assert_eq!(resolve_entry(&f), EntryResolution::Single(f.clone()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolve_entry_dir_scans_one_level() {
        let dir = std::env::temp_dir().join(format!("aforager_resolve_dir_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("tool.exe"), b"x").unwrap();
        std::fs::write(dir.join("uninstall.exe"), b"x").unwrap();
        std::fs::write(dir.join("readme.txt"), b"x").unwrap();
        // 只剩 tool.exe（uninstall 被滤、txt 非 exe）。
        assert_eq!(
            resolve_entry(&dir),
            EntryResolution::Single(dir.join("tool.exe"))
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolve_entry_missing_path_is_none() {
        assert_eq!(
            resolve_entry(&pb(r"C:\definitely\nonexistent\path")),
            EntryResolution::None
        );
    }
}

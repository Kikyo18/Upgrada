//! 数据模型：持久化配置 + GitHub API 反序列化结构。

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// 更新源：一个工具「从哪里、怎么查最新版」。
///
/// 持久化用带 tag 的枚举（`{"type":"github","owner":...,"repo":...}`）。
/// 这轮只有 `GitHub` 真正接通，其余变体先定义、`fetch_latest` 里返回「暂未实现」，
/// 作为后续逐个补全的干净插槽（见 `core::source`）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum UpdateSource {
    /// GitHub 仓库的 releases。
    GitHub { owner: String, repo: String },
    /// GitLab（含自建实例）的 releases。`host` 形如 `gitlab.com`。
    GitLab { host: String, project: String },
    /// Gitee 仓库的 releases。
    Gitee { owner: String, repo: String },
    /// 闭源工具：爬官网。`version_regex`/`asset_regex` 从页面正则提取（TODO）。
    Website {
        url: String,
        version_regex: Option<String>,
        asset_regex: Option<String>,
    },
    /// 手动：不联网，用户自行管理版本。
    Manual,
}

impl UpdateSource {
    /// 源类型的简短展示名（用于 UI 标识）。
    pub fn kind_label(&self) -> &'static str {
        match self {
            UpdateSource::GitHub { .. } => "GitHub",
            UpdateSource::GitLab { .. } => "GitLab",
            UpdateSource::Gitee { .. } => "Gitee",
            UpdateSource::Website { .. } => "Website",
            UpdateSource::Manual => "Manual",
        }
    }

    /// 仓库 / 项目主页 URL（右键「打开仓库主页」用）。`Manual` 无网址返回 `None`。
    pub fn repo_url(&self) -> Option<String> {
        match self {
            UpdateSource::GitHub { owner, repo } => {
                Some(format!("https://github.com/{owner}/{repo}"))
            }
            UpdateSource::Gitee { owner, repo } => {
                Some(format!("https://gitee.com/{owner}/{repo}"))
            }
            UpdateSource::GitLab { host, project } => Some(format!("https://{host}/{project}")),
            UpdateSource::Website { url, .. } => Some(url.clone()),
            UpdateSource::Manual => None,
        }
    }

    /// release 列表页网址（右键「打开 release 列表」用）。
    ///
    /// GitHub/Gitee 用 `.../releases`；GitLab 用 `.../-/releases`；
    /// `Website`/`Manual` 无对应页面，返回 `None`。
    pub fn releases_url(&self) -> Option<String> {
        match self {
            UpdateSource::GitHub { .. } | UpdateSource::Gitee { .. } => {
                self.repo_url().map(|u| format!("{u}/releases"))
            }
            UpdateSource::GitLab { .. } => self.repo_url().map(|u| format!("{u}/-/releases")),
            UpdateSource::Website { .. } | UpdateSource::Manual => None,
        }
    }
}

/// 候选可执行文件（目录扫描结果）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExeCandidate {
    /// 文件名，如 "rg.exe"
    pub name: String,
    /// 相对路径，如 "顶层目录" / "bin/"
    pub sub_path: String,
    /// 文件大小，如 "2.4 MB"
    pub size: Option<String>,
}

impl ExeCandidate {
    /// 唯一定位键：子路径 + 文件名（顶层目录退化为纯文件名）。
    ///
    /// `entry` 只存文件名时无法区分不同子目录里的同名 exe（D-004）。改用本键作为
    /// `entry` 的值即可唯一指向具体候选；匹配端仍保留对纯文件名的回退以兼容旧配置。
    pub fn rel_key(&self) -> String {
        let sub = self.sub_path.trim().trim_end_matches(['/', '\\']);
        if sub.is_empty() || sub == "顶层目录" {
            self.name.clone()
        } else {
            format!("{sub}/{}", self.name)
        }
    }
}

/// 本地版本探测方式。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ProbeMethod {
    /// PE 文件资源读取（Windows）
    PE,
    /// 执行程序获取版本输出
    Exec,
}

/// 本地版本探测结果。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProbeResult {
    /// 探测到的版本号
    pub version: String,
    /// 探测方式
    pub method: ProbeMethod,
    /// Exec 方式的命令行参数（如 "--version"）
    pub flag: Option<String>,
    /// 探测时间，如 "2026-06-21 14:30"
    pub timestamp: String,
}

/// 持久化：被追踪的一个工具。
///
/// 新模型以**本地安装路径**为锚点：`install_dir` 是工具已在的位置（也兼作下载更新时的
/// 解压目标）；`source` 描述去哪查更新。`current_version` 为 `None` 表示「尚未探测/未安装」，
/// 首次成功更新后自动回填（本地版本探测是后续 TODO）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrackedTool {
    /// 展示名（默认取自仓库名，可编辑）。
    pub name: String,
    /// 本地安装目录（锚点；更新时解压到此）。可为「待下载」的空目标。
    pub install_dir: PathBuf,
    /// 更新源。
    pub source: UpdateSource,
    /// 资源选择的手动覆盖规则（子串或正则），为空时自动按平台匹配。
    #[serde(default)]
    pub asset_pattern: Option<String>,
    /// 当前已安装的 release tag（原始，如 "v1.2.3"）。
    #[serde(default)]
    pub current_tag: Option<String>,
    /// 当前已安装版本（去前缀后的归一化版本，如 "1.2.3"）。None = 未探测/未安装。
    #[serde(default)]
    pub current_version: Option<String>,
    /// 最近一次检查时间（ISO8601 字符串）。
    #[serde(default)]
    pub last_checked: Option<String>,
    /// 目录扫描得到的候选可执行文件（单个 / 多个 / 空）。
    #[serde(default)]
    pub exes: Vec<ExeCandidate>,
    /// 选定的目标程序（用于版本探测）。新写入用 `ExeCandidate::rel_key()`（子路径+文件名），
    /// 旧配置可能只存文件名——匹配端两者都兼容（见 `selected_exe`）。
    #[serde(default)]
    pub entry: Option<String>,
    /// 本地版本探测结果（首次添加时探测，之后手动刷新）。
    #[serde(default)]
    pub probe: Option<ProbeResult>,
    /// 用户「忽略此版本」记录的 release tag；命中时检查不再提示该版本为新版本。
    #[serde(default)]
    pub ignored_tag: Option<String>,
}

impl TrackedTool {
    /// 列表里的展示名。
    pub fn display_name(&self) -> String {
        self.name.clone()
    }

    /// 表格/卡片「当前版本」展示值：优先 release tag，缺失时回退本地探测版本。
    ///
    /// 本地探测只写 `current_version`（探到的是版本号而非确切 tag），不写 `current_tag`；
    /// 若仅按 `current_tag` 展示，探测成功后主行仍是「—」，与探测块不一致（D-001）。
    pub fn display_version(&self) -> Option<String> {
        self.current_tag
            .clone()
            .or_else(|| self.current_version.clone())
    }

    /// 在候选 exe 中按 `entry` 定位选中项。
    ///
    /// 先按唯一键（子路径+文件名）匹配；未命中再回退到纯文件名匹配（兼容旧配置）。
    /// `entry` 为空且只有一个候选时直接返回该候选。
    pub fn selected_exe(&self) -> Option<&ExeCandidate> {
        match self.entry.as_deref() {
            Some(entry) => self
                .exes
                .iter()
                .find(|e| e.rel_key() == entry)
                .or_else(|| self.exes.iter().find(|e| e.name == entry)),
            None => {
                if self.exes.len() == 1 {
                    self.exes.first()
                } else {
                    None
                }
            }
        }
    }
}

/// 持久化：一条命名的安装目录（「目录库」条目）。
///
/// 用户可在「库」页面定义多组；添加工具、设置默认目录时从中选择。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstallDir {
    /// 展示名（下拉里显示这个）。
    pub name: String,
    /// 实际安装/解压目录。
    pub path: PathBuf,
    /// 备注描述（可选，旧配置缺省为空）。
    #[serde(default)]
    pub description: String,
}

/// 持久化：运行平台画像。
///
/// 首次缺失时自动探测写入（见 `core::platform::detect`），「关于」页可重新探测。
/// `os` 短码取编译期常量（供 select_asset 选包用）；`os_display`/`arch` 用 `os_info`
/// 探测真实机器信息（仅展示）。`amd64_level` 用 `is_x86_feature_detected!` 探测 CPU
/// 指令集反推 GOAMD64 等级（v1..v4）。本轮只「探测 + 存」，`select_asset` 如何消费
/// `amd64_level` 是后续 TODO。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PlatformProfile {
    /// 操作系统短码：windows / macos / linux（供 select_asset 选包用）。
    pub os: String,
    /// 操作系统友好展示串（如 "Windows 11 IoTEnterpriseS (26100)" / "Ubuntu 22.04"），仅展示用。
    #[serde(default)]
    pub os_display: String,
    /// 架构：x86_64 / aarch64 / …（os_info 探测的机器真实架构，仅展示用）。
    pub arch: String,
    /// GOAMD64 微架构等级：1..4（仅 x86_64 有意义）。
    #[serde(default)]
    pub amd64_level: Option<u8>,
}

/// 持久化：应用配置（保存到 config.json）。
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct AppConfig {
    /// 新增工具时的默认下载/解压目录（用于「下载全新工具」特例）。
    #[serde(default)]
    pub default_install_dir: PathBuf,
    /// 目录库：用户定义的多组命名目录，作为后续「按库分类」的命名空间。
    #[serde(default)]
    pub install_dirs: Vec<InstallDir>,
    #[serde(default)]
    pub tools: Vec<TrackedTool>,
    /// 运行平台画像（首次运行探测后写入）。
    #[serde(default)]
    pub platform: Option<PlatformProfile>,
    /// 主题（"light"/"dark"），None 时跟随默认。
    #[serde(default)]
    pub theme: Option<String>,
    /// 下载镜像前缀（如 "https://ghproxy.com/"），为空时直接用 GitHub。
    #[serde(default)]
    pub mirror_prefix: Option<String>,
    /// 自动检查频率："never"/"startup"/"hourly"/"daily"，None 时不自动检查。
    #[serde(default)]
    pub auto_check: Option<String>,
    /// 展示时区偏移（分钟，东正西负，如 UTC+8 = 480）。None = 跟随系统。
    /// 仅影响「探测时间戳」等绝对时间的展示，不影响检查/相对时间逻辑。
    #[serde(default)]
    pub timezone: Option<i32>,
    /// 侧栏「工具」角标外形："sat"（卫星浮标，默认）/ "square"（方形）/ "dot"（圆点）。
    /// None 视为默认 "sat"。
    #[serde(default)]
    pub badge_style: Option<String>,
    /// 上次关闭时的窗口尺寸（逻辑像素，`(宽, 高)`）。只记大小不记位置：恢复时按此尺寸居中开窗。
    /// 最大化/全屏期间不更新此值，故恢复出的永远是上一次的窗口化尺寸。None = 用默认尺寸。
    #[serde(default)]
    pub window_size: Option<(f32, f32)>,
}

/// GitHub API：单个 release 的信息（仅取所需字段）。
#[derive(Debug, Clone, Deserialize)]
pub struct ReleaseInfo {
    pub tag_name: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub published_at: Option<String>,
    #[serde(default)]
    pub assets: Vec<AssetInfo>,
    /// Release notes（markdown）。
    #[serde(default)]
    pub body: Option<String>,
    /// 是否预发布（beta/rc 等）。`/releases/latest` 恒为 false；列表接口据此过滤「测试版通道」。
    #[serde(default)]
    pub prerelease: bool,
    /// 该 release 的网页地址（供「打开 release 页」等用，列表接口才有）。
    #[serde(default)]
    pub html_url: Option<String>,
}

/// GitHub API：release 下的单个资源文件。
#[derive(Debug, Clone, Deserialize)]
pub struct AssetInfo {
    pub name: String,
    pub browser_download_url: String,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub content_type: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool_with(exes: Vec<ExeCandidate>, entry: Option<String>) -> TrackedTool {
        TrackedTool {
            name: "demo".into(),
            install_dir: PathBuf::from("C:/tools/demo"),
            source: UpdateSource::Manual,
            asset_pattern: None,
            current_tag: None,
            current_version: None,
            last_checked: None,
            exes,
            entry,
            probe: None,
            ignored_tag: None,
        }
    }

    fn exe(name: &str, sub: &str) -> ExeCandidate {
        ExeCandidate {
            name: name.into(),
            sub_path: sub.into(),
            size: None,
        }
    }

    #[test]
    fn rel_key_distinguishes_same_name_in_different_dirs() {
        assert_eq!(exe("tool.exe", "顶层目录").rel_key(), "tool.exe");
        assert_eq!(exe("tool.exe", "bin/").rel_key(), "bin/tool.exe");
        // 同名不同目录的两个候选键不同（D-004）。
        assert_ne!(
            exe("tool.exe", "bin/").rel_key(),
            exe("tool.exe", "extra/").rel_key()
        );
    }

    #[test]
    fn selected_exe_prefers_rel_key_then_falls_back_to_name() {
        let exes = vec![exe("tool.exe", "bin/"), exe("tool.exe", "extra/")];
        // 按唯一键命中具体子目录候选。
        let t = tool_with(exes.clone(), Some("extra/tool.exe".into()));
        assert_eq!(
            t.selected_exe().map(|e| e.sub_path.as_str()),
            Some("extra/")
        );
        // 旧配置只存文件名时回退到首个同名候选。
        let t = tool_with(exes, Some("tool.exe".into()));
        assert_eq!(t.selected_exe().map(|e| e.sub_path.as_str()), Some("bin/"));
    }

    #[test]
    fn selected_exe_single_candidate_without_entry() {
        let t = tool_with(vec![exe("only.exe", "顶层目录")], None);
        assert_eq!(t.selected_exe().map(|e| e.name.as_str()), Some("only.exe"));
        // 多候选且未选时不臆测。
        let t = tool_with(
            vec![exe("a.exe", "顶层目录"), exe("b.exe", "顶层目录")],
            None,
        );
        assert!(t.selected_exe().is_none());
    }

    #[test]
    fn display_version_falls_back_to_probe_version() {
        let mut t = tool_with(Vec::new(), None);
        assert_eq!(t.display_version(), None);
        // 只有本地探测版本（无 tag）时也能展示（D-001）。
        t.current_version = Some("14.1.0".into());
        assert_eq!(t.display_version().as_deref(), Some("14.1.0"));
        // release tag 优先。
        t.current_tag = Some("v14.1.0".into());
        assert_eq!(t.display_version().as_deref(), Some("v14.1.0"));
    }

    #[test]
    fn repo_url_per_source() {
        assert_eq!(
            UpdateSource::GitHub {
                owner: "BurntSushi".into(),
                repo: "ripgrep".into()
            }
            .repo_url(),
            Some("https://github.com/BurntSushi/ripgrep".into())
        );
        assert_eq!(
            UpdateSource::Gitee {
                owner: "foo".into(),
                repo: "bar".into()
            }
            .repo_url(),
            Some("https://gitee.com/foo/bar".into())
        );
        assert_eq!(
            UpdateSource::GitLab {
                host: "gitlab.com".into(),
                project: "group/sub/proj".into()
            }
            .repo_url(),
            Some("https://gitlab.com/group/sub/proj".into())
        );
        assert_eq!(
            UpdateSource::Website {
                url: "https://example.com/tool".into(),
                version_regex: None,
                asset_regex: None,
            }
            .repo_url(),
            Some("https://example.com/tool".into())
        );
        assert_eq!(UpdateSource::Manual.repo_url(), None);
    }

    #[test]
    fn releases_url_per_source() {
        assert_eq!(
            UpdateSource::GitHub {
                owner: "BurntSushi".into(),
                repo: "ripgrep".into()
            }
            .releases_url(),
            Some("https://github.com/BurntSushi/ripgrep/releases".into())
        );
        assert_eq!(
            UpdateSource::GitLab {
                host: "gitlab.com".into(),
                project: "g/p".into()
            }
            .releases_url(),
            Some("https://gitlab.com/g/p/-/releases".into())
        );
        assert_eq!(UpdateSource::Manual.releases_url(), None);
        assert_eq!(
            UpdateSource::Website {
                url: "https://x".into(),
                version_regex: None,
                asset_regex: None,
            }
            .releases_url(),
            None
        );
    }
}

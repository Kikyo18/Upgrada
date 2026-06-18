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
}

impl TrackedTool {
    /// 列表里的展示名。
    pub fn display_name(&self) -> String {
        self.name.clone()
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

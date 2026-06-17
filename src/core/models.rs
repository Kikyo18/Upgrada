//! 数据模型：持久化配置 + GitHub API 反序列化结构。

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// 持久化：被追踪的一个 GitHub 工具。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrackedTool {
    pub owner: String,
    pub repo: String,
    /// 解压安装目录。
    pub install_dir: PathBuf,
    /// 资源选择的手动覆盖规则（子串或正则），为空时自动按平台匹配。
    #[serde(default)]
    pub asset_pattern: Option<String>,
    /// 当前已安装的 release tag（原始，如 "v1.2.3"）。
    #[serde(default)]
    pub current_tag: Option<String>,
    /// 当前已安装版本（去前缀后的归一化版本，如 "1.2.3"）。
    #[serde(default)]
    pub current_version: Option<String>,
    /// 最近一次检查时间（ISO8601 字符串）。
    #[serde(default)]
    pub last_checked: Option<String>,
}

impl TrackedTool {
    /// "owner/repo" 形式的展示名。
    pub fn slug(&self) -> String {
        format!("{}/{}", self.owner, self.repo)
    }
}

/// 持久化：应用配置（保存到 config.json）。
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct AppConfig {
    /// 新增工具时的默认下载/解压目录。
    #[serde(default)]
    pub default_install_dir: PathBuf,
    #[serde(default)]
    pub tools: Vec<TrackedTool>,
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

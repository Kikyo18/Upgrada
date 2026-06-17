//! 配置持久化：%APPDATA%\aforager\aForager\config\config.json（原子写）。

use std::fs;
use std::io::Write as _;
use std::path::PathBuf;

use anyhow::{Context, Result};
use directories::ProjectDirs;

use crate::core::models::AppConfig;

/// 配置目录（不存在时由 save 创建）。
pub fn config_dir() -> Result<PathBuf> {
    let pd = ProjectDirs::from("io", "aforager", "aForager")
        .context("无法定位用户配置目录")?;
    Ok(pd.config_dir().to_path_buf())
}

/// config.json 的完整路径。
pub fn config_path() -> Result<PathBuf> {
    Ok(config_dir()?.join("config.json"))
}

/// 读取配置；文件不存在时返回默认配置。
pub fn load() -> Result<AppConfig> {
    let path = config_path()?;
    if !path.exists() {
        return Ok(AppConfig::default());
    }
    let data = fs::read_to_string(&path)
        .with_context(|| format!("读取配置失败: {}", path.display()))?;
    let cfg = serde_json::from_str(&data)
        .with_context(|| format!("解析配置失败: {}", path.display()))?;
    Ok(cfg)
}

/// 原子保存：先写临时文件再 rename，避免写入中途崩溃损坏配置。
pub fn save(config: &AppConfig) -> Result<()> {
    let dir = config_dir()?;
    fs::create_dir_all(&dir)
        .with_context(|| format!("创建配置目录失败: {}", dir.display()))?;
    let path = dir.join("config.json");
    let tmp = dir.join("config.json.tmp");
    let data = serde_json::to_string_pretty(config)?;
    {
        let mut f = fs::File::create(&tmp)
            .with_context(|| format!("写入临时配置失败: {}", tmp.display()))?;
        f.write_all(data.as_bytes())?;
        f.sync_all()?;
    }
    fs::rename(&tmp, &path)
        .with_context(|| format!("替换配置失败: {}", path.display()))?;
    Ok(())
}

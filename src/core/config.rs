//! 配置持久化：默认存到**程序所在目录**（绿色/便携），原子写（temp + rename）。
//!
//! `save`/`load` 接收路径参数，便于单元测试用临时目录、与「算出真实路径」解耦。
//! 「程序同目录」这步只在入口（main/UI）算一次：见 [`default_config_path`]。

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::core::models::AppConfig;

/// 默认配置文件路径：`<exe 所在目录>/config.json`。
///
/// 用 `current_exe().parent()` 而非工作目录——发布后双击/快捷方式启动时 cwd 不可控，
/// 唯有 exe 同目录能保证「配置永远在程序旁边」。开发期它落在 `target/debug/`，
/// 行为与发布一致（`target/` 已 gitignore）。
pub fn default_config_path() -> Result<PathBuf> {
    let exe = std::env::current_exe().context("无法定位可执行文件路径")?;
    let dir = exe
        .parent()
        .context("可执行文件没有父目录")?
        .to_path_buf();
    Ok(dir.join("config.json"))
}

/// 从指定路径读取配置；文件不存在时返回默认配置（空起步）。
pub fn load(path: &Path) -> Result<AppConfig> {
    if !path.exists() {
        return Ok(AppConfig::default());
    }
    let data = fs::read_to_string(path)
        .with_context(|| format!("读取配置失败: {}", path.display()))?;
    let cfg = serde_json::from_str(&data)
        .with_context(|| format!("解析配置失败: {}", path.display()))?;
    Ok(cfg)
}

/// 原子保存到指定路径：先写临时文件再 rename，避免写入中途崩溃损坏配置。
///
/// 写不动（如放在受保护目录、无写权限）时直接返回错误——不做兜底回退，
/// 由调用方提示用户把程序挪到可写目录（绿色软件预期）。
pub fn save(config: &AppConfig, path: &Path) -> Result<()> {
    let dir = path
        .parent()
        .context("配置路径没有父目录")?;
    fs::create_dir_all(dir)
        .with_context(|| format!("创建配置目录失败: {}", dir.display()))?;
    let tmp = dir.join("config.json.tmp");
    let data = serde_json::to_string_pretty(config)?;
    {
        let mut f = fs::File::create(&tmp)
            .with_context(|| format!("写入临时配置失败: {}", tmp.display()))?;
        f.write_all(data.as_bytes())?;
        f.sync_all()?;
    }
    fs::rename(&tmp, path)
        .with_context(|| format!("替换配置失败: {}", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn load_missing_returns_default() {
        let dir = std::env::temp_dir().join(format!("aforager-cfg-test-{}", std::process::id()));
        let path = dir.join("nonexistent.json");
        let cfg = load(&path).expect("缺失文件应回默认");
        assert!(cfg.tools.is_empty());
    }

    #[test]
    fn save_then_load_roundtrip() {
        let dir = std::env::temp_dir().join(format!("aforager-cfg-rt-{}", std::process::id()));
        let path = dir.join("config.json");
        let mut cfg = AppConfig::default();
        cfg.mirror_prefix = Some("https://example.com/".into());
        save(&cfg, &path).expect("保存应成功");
        let loaded = load(&path).expect("读取应成功");
        assert_eq!(loaded.mirror_prefix.as_deref(), Some("https://example.com/"));
        // 清理。
        let _ = fs::remove_dir_all(&dir);
    }
}

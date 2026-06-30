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
    let dir = exe.parent().context("可执行文件没有父目录")?.to_path_buf();
    Ok(dir.join("config.json"))
}

/// 从指定路径读取配置；文件不存在时返回默认配置（空起步）。
pub fn load(path: &Path) -> Result<AppConfig> {
    if !path.exists() {
        return Ok(AppConfig::default());
    }
    let data =
        fs::read_to_string(path).with_context(|| format!("读取配置失败: {}", path.display()))?;
    let cfg =
        serde_json::from_str(&data).with_context(|| format!("解析配置失败: {}", path.display()))?;
    Ok(cfg)
}

/// 原子保存到指定路径：先写临时文件再 rename，避免写入中途崩溃损坏配置。
///
/// 写不动（如放在受保护目录、无写权限）时直接返回错误——不做兜底回退，
/// 由调用方提示用户把程序挪到可写目录（绿色软件预期）。
pub fn save(config: &AppConfig, path: &Path) -> Result<()> {
    let dir = path.parent().context("配置路径没有父目录")?;
    fs::create_dir_all(dir).with_context(|| format!("创建配置目录失败: {}", dir.display()))?;
    let tmp = dir.join("config.json.tmp");
    let data = serde_json::to_string_pretty(config)?;
    {
        let mut f = fs::File::create(&tmp)
            .with_context(|| format!("写入临时配置失败: {}", tmp.display()))?;
        f.write_all(data.as_bytes())?;
        f.sync_all()?;
    }
    fs::rename(&tmp, path).with_context(|| format!("替换配置失败: {}", path.display()))?;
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
    fn parse_seed_config_with_multi_exe_and_probe() {
        // 复刻冒烟测试的种子配置，确认新增字段后旧形态 JSON 仍能解析。
        let json = r#"{
          "tools": [
            {
              "name": "ripgrep",
              "install_dir": "C:/tools/ripgrep",
              "source": {"type":"git_hub","owner":"BurntSushi","repo":"ripgrep"},
              "current_version": "14.1.0",
              "probe": {"version":"14.1.0","method":"PE","flag":null,"timestamp":"t"}
            },
            {
              "name": "manual-tool",
              "install_dir": "C:/tools/manual",
              "source": {"type":"manual"},
              "current_tag": "v2.0.0",
              "exes": [
                {"name":"tool.exe","sub_path":"bin/","size":"1.2 MB"},
                {"name":"tool.exe","sub_path":"extra/","size":"1.3 MB"}
              ],
              "entry": "extra/tool.exe"
            }
          ],
          "theme": "dark"
        }"#;
        let cfg: AppConfig = serde_json::from_str(json).expect("种子配置应能解析");
        assert_eq!(cfg.tools.len(), 2);
        // D-001: 仅 probe 版本也能展示。
        assert_eq!(cfg.tools[0].display_version().as_deref(), Some("14.1.0"));
        // D-004: rel_key 唯一定位 extra/tool.exe。
        assert_eq!(
            cfg.tools[1].selected_exe().map(|e| e.sub_path.as_str()),
            Some("extra/")
        );
    }

    #[test]
    fn save_then_load_roundtrip() {
        let dir = std::env::temp_dir().join(format!("aforager-cfg-rt-{}", std::process::id()));
        let path = dir.join("config.json");
        let mut cfg = AppConfig::default();
        cfg.mirror_prefix = Some("https://example.com/".into());
        save(&cfg, &path).expect("保存应成功");
        let loaded = load(&path).expect("读取应成功");
        assert_eq!(
            loaded.mirror_prefix.as_deref(),
            Some("https://example.com/")
        );
        // 清理。
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn window_size_roundtrip_and_backward_compat() {
        // 往返：写入窗口尺寸后能原样读回。
        let dir = std::env::temp_dir().join(format!("aforager-cfg-winsize-{}", std::process::id()));
        let path = dir.join("config.json");
        let mut cfg = AppConfig::default();
        cfg.window_size = Some((1280.0, 800.0));
        save(&cfg, &path).expect("保存应成功");
        let loaded = load(&path).expect("读取应成功");
        assert_eq!(loaded.window_size, Some((1280.0, 800.0)));

        // 向后兼容：旧 config.json 无 window_size 字段时应解析为 None（#[serde(default)]）。
        let legacy = r#"{ "tools": [] }"#;
        let cfg: AppConfig = serde_json::from_str(legacy).expect("旧配置应能解析");
        assert_eq!(cfg.window_size, None);

        // 清理。
        let _ = fs::remove_dir_all(&dir);
    }
}

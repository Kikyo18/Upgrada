//! 工具级本地版本探测编排。
//!
//! `local_version` 只负责“单个已选 exe 怎么读版本”。本模块负责把持久化的
//! `TrackedTool` 解析成候选 exe、选定 exe，并把探测结果写回工具模型，避免 UI
//! 多处重复实现路径拼接和状态同步。

use std::path::{Path, PathBuf};

use anyhow::{Result, anyhow, bail};

use crate::core::local_version::{self, DetectMethod, EntryResolution};
use crate::core::models::{ExeCandidate, ProbeMethod, ProbeResult, TrackedTool};
use crate::core::timefmt;

/// 根据安装路径刷新候选 exe，并尽量保留已有的选定目标。
pub fn refresh_candidates(tool: &mut TrackedTool) -> EntryResolution {
    let resolution = local_version::resolve_entry(&tool.install_dir);
    let root = scan_root(&tool.install_dir);

    match &resolution {
        EntryResolution::Single(exe) => {
            tool.exes = vec![candidate_from_path(&root, exe)];
            // 单候选：用唯一键（子路径+文件名）作为 entry，与多候选一致。
            tool.entry = tool.exes.first().map(ExeCandidate::rel_key);
        }
        EntryResolution::Multiple(exes) => {
            tool.exes = exes
                .iter()
                .map(|exe| candidate_from_path(&root, exe))
                .collect();
            // 已选 entry 在新候选集里仍可定位则保留，否则清空待用户重选。
            if tool.entry.is_some() && tool.selected_exe().is_none() {
                tool.entry = None;
            }
        }
        EntryResolution::None => {
            tool.exes.clear();
            tool.entry = None;
        }
    }

    resolution
}

/// 对工具当前选定的目标 exe 执行本地版本探测，并把结果写回模型。
pub fn probe_tool(tool: &mut TrackedTool) -> Result<ProbeResult> {
    if tool.exes.is_empty() || tool.entry.is_none() {
        refresh_candidates(tool);
    }

    let exe = selected_exe_path(tool)?;
    let cwd = detect_cwd(tool, &exe)?;
    let hint = tool.probe.as_ref().and_then(probe_hint);
    let (version, method) = local_version::detect(&exe, &cwd, hint.as_ref())
        .ok_or_else(|| anyhow!("未能从 {} 读取本地版本", exe.display()))?;

    let probe = ProbeResult {
        version: version.clone(),
        method: probe_method(&method),
        flag: probe_flag(&method),
        timestamp: timefmt::now_utc_string().unwrap_or_else(|| "未知时间".to_string()),
    };

    tool.current_version = Some(version);
    tool.probe = Some(probe.clone());
    Ok(probe)
}

fn selected_exe_path(tool: &TrackedTool) -> Result<PathBuf> {
    if tool.install_dir.is_file() {
        return Ok(tool.install_dir.clone());
    }

    // 已选候选（按唯一键定位，回退纯文件名）→ 拼出完整路径。
    if let Some(candidate) = tool.selected_exe() {
        return Ok(candidate_path(&tool.install_dir, candidate));
    }

    // 未选定：多候选要求先选，否则报「尚未选定」。
    if tool.entry.is_none() {
        if tool.exes.len() > 1 {
            bail!("目录里有多个可执行文件，请先选择目标程序");
        }
        bail!("尚未选定目标程序");
    }

    // entry 有值但在候选集里找不到（目录已变）：退回按文件名直接拼路径。
    let entry = tool.entry.as_deref().unwrap_or_default();
    Ok(tool.install_dir.join(entry))
}

fn detect_cwd(tool: &TrackedTool, exe: &Path) -> Result<PathBuf> {
    if tool.install_dir.is_dir() {
        return Ok(tool.install_dir.clone());
    }
    exe.parent()
        .map(Path::to_path_buf)
        .ok_or_else(|| anyhow!("目标程序没有父目录：{}", exe.display()))
}

fn scan_root(path: &Path) -> PathBuf {
    if path.is_file() {
        path.parent().map(Path::to_path_buf).unwrap_or_default()
    } else {
        path.to_path_buf()
    }
}

fn candidate_path(root: &Path, candidate: &ExeCandidate) -> PathBuf {
    let sub = candidate.sub_path.trim();
    if sub.is_empty() || sub == "顶层目录" {
        root.join(&candidate.name)
    } else {
        root.join(sub.trim_end_matches(['/', '\\']))
            .join(&candidate.name)
    }
}

fn candidate_from_path(root: &Path, exe: &Path) -> ExeCandidate {
    let name = exe
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("unknown.exe")
        .to_string();
    let sub_path = exe
        .parent()
        .and_then(|parent| parent.strip_prefix(root).ok())
        .map(display_relative_dir)
        .unwrap_or_else(|| "顶层目录".to_string());
    let size = exe.metadata().ok().map(|m| format_size(m.len()));

    ExeCandidate {
        name,
        sub_path,
        size,
    }
}

fn display_relative_dir(path: &Path) -> String {
    let raw = path.to_string_lossy().replace('\\', "/");
    if raw.is_empty() || raw == "." {
        "顶层目录".to_string()
    } else {
        format!("{}/", raw.trim_end_matches('/'))
    }
}

fn format_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.1} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

fn probe_hint(probe: &ProbeResult) -> Option<DetectMethod> {
    match probe.method {
        ProbeMethod::PE => Some(DetectMethod::Pe),
        ProbeMethod::Exec => probe
            .flag
            .as_ref()
            .map(|flag| DetectMethod::ExecFlag { flag: flag.clone() }),
    }
}

fn probe_method(method: &DetectMethod) -> ProbeMethod {
    match method {
        DetectMethod::Pe => ProbeMethod::PE,
        DetectMethod::ExecFlag { .. } => ProbeMethod::Exec,
    }
}

fn probe_flag(method: &DetectMethod) -> Option<String> {
    match method {
        DetectMethod::Pe => None,
        DetectMethod::ExecFlag { flag } => Some(flag.clone()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::models::UpdateSource;

    #[test]
    fn refresh_candidates_keeps_multiple_choice_when_valid() {
        let dir = std::env::temp_dir().join(format!("aforager-local-probe-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("tool.exe"), b"").unwrap();
        std::fs::write(dir.join("sidecar.exe"), b"").unwrap();

        let mut tool = TrackedTool {
            name: "demo".into(),
            install_dir: dir.clone(),
            source: UpdateSource::Manual,
            asset_pattern: None,
            current_tag: None,
            current_version: None,
            last_checked: None,
            exes: Vec::new(),
            entry: Some("tool.exe".into()),
            probe: None,
            ignored_tag: None,
        };

        assert!(matches!(
            refresh_candidates(&mut tool),
            EntryResolution::Multiple(_)
        ));
        assert_eq!(tool.entry.as_deref(), Some("tool.exe"));
        assert_eq!(tool.exes.len(), 2);

        let _ = std::fs::remove_dir_all(&dir);
    }
}

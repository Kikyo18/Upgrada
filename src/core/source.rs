//! 更新源分发：`fetch_latest(&UpdateSource) -> Result<ReleaseInfo>` 的集中入口。
//!
//! 纯函数、同步、GUI-agnostic（符合 core 层硬约束）。本轮只有 GitHub 真实现，
//! 其余变体返回明确的「暂未实现」错误，作为后续逐个补全的插槽。

use anyhow::{Result, bail};

use crate::core::github;
use crate::core::models::{ReleaseInfo, UpdateSource};

/// 按更新源查询「最新 release」。
///
/// - `GitHub`：调用 `github::fetch_latest_release`（已接通）。
/// - `GitLab`/`Gitee`/`Website`：暂未实现，返回错误。
/// - `Manual`：不联网，按约定不应被调用到这里——返回错误以便调用方提前拦掉。
pub fn fetch_latest(source: &UpdateSource) -> Result<ReleaseInfo> {
    match source {
        UpdateSource::GitHub { owner, repo } => github::fetch_latest_release(owner, repo),
        UpdateSource::GitLab { .. } => bail!("GitLab 源暂未实现"),
        UpdateSource::Gitee { .. } => bail!("Gitee 源暂未实现"),
        UpdateSource::Website { .. } => bail!("网站解析源暂未实现"),
        UpdateSource::Manual => bail!("手动源不支持自动检查"),
    }
}

/// 按更新源列出全部 release（含预发布）。
///
/// 与 `fetch_latest` 同构：目前只有 `GitHub` 接通（调 `github::list_releases`），其余变体返回
/// 明确的「暂未实现」错误。供 UI 的「选择版本 / 更新日志 / 含测试版」用。
pub fn list_releases(source: &UpdateSource) -> Result<Vec<ReleaseInfo>> {
    match source {
        UpdateSource::GitHub { owner, repo } => github::list_releases(owner, repo),
        UpdateSource::GitLab { .. } => bail!("GitLab 源暂未实现"),
        UpdateSource::Gitee { .. } => bail!("Gitee 源暂未实现"),
        UpdateSource::Website { .. } => bail!("网站解析源暂未实现"),
        UpdateSource::Manual => bail!("手动源不支持列出版本"),
    }
}

/// 解析一条「更新地址」URL 成 `UpdateSource`。
///
/// 按域名识别托管平台并拆出 owner/repo（或 project）。识别不了时返回 `None`，
/// 调用方可退回让用户手选源类型（对应 UI 的「混合」输入：自动识别 + 可编辑回填）。
pub fn parse_source_url(input: &str) -> Option<UpdateSource> {
    let s = input.trim();
    if s.is_empty() {
        return None;
    }
    // 去掉协议头与尾部斜杠，便于按 host + path 段切分。
    let no_scheme = s
        .strip_prefix("https://")
        .or_else(|| s.strip_prefix("http://"))
        .unwrap_or(s);
    let no_scheme = no_scheme.strip_prefix("www.").unwrap_or(no_scheme);
    let trimmed = no_scheme.trim_end_matches('/');

    // 允许用户直接粘贴 owner/repo；当前只把这种短写解释为 GitHub。
    if !s.contains("://") && !trimmed.contains('.') {
        let segs: Vec<&str> = trimmed.split('/').filter(|p| !p.is_empty()).collect();
        if segs.len() == 2 {
            return Some(UpdateSource::GitHub {
                owner: segs[0].to_string(),
                repo: segs[1].trim_end_matches(".git").to_string(),
            });
        }
    }

    let mut parts = trimmed.splitn(2, '/');
    let host = parts.next()?.to_lowercase();
    let path = parts.next().unwrap_or("");

    // 取 path 的前两段作为 owner/repo（忽略 .git 后缀与多余路径如 /releases）。
    let segs: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    let owner_repo = |segs: &[&str]| -> Option<(String, String)> {
        let owner = segs.first()?.to_string();
        let repo = segs.get(1)?.trim_end_matches(".git").to_string();
        if owner.is_empty() || repo.is_empty() {
            None
        } else {
            Some((owner, repo))
        }
    };

    match host.as_str() {
        "github.com" => {
            let (owner, repo) = owner_repo(&segs)?;
            Some(UpdateSource::GitHub { owner, repo })
        }
        "gitee.com" => {
            let (owner, repo) = owner_repo(&segs)?;
            Some(UpdateSource::Gitee { owner, repo })
        }
        h if h == "gitlab.com" || h.contains("gitlab") => {
            // GitLab 的 project 可能含子组（a/b/c），用编码后的完整路径。
            let project = segs.join("/").trim_end_matches(".git").to_string();
            if project.is_empty() {
                None
            } else {
                Some(UpdateSource::GitLab { host, project })
            }
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_github_url() {
        let s = parse_source_url("https://github.com/BurntSushi/ripgrep").unwrap();
        assert_eq!(
            s,
            UpdateSource::GitHub {
                owner: "BurntSushi".into(),
                repo: "ripgrep".into()
            }
        );
    }

    #[test]
    fn parses_github_owner_repo_shorthand() {
        let s = parse_source_url("BurntSushi/ripgrep").unwrap();
        assert_eq!(
            s,
            UpdateSource::GitHub {
                owner: "BurntSushi".into(),
                repo: "ripgrep".into()
            }
        );
    }

    #[test]
    fn strips_git_suffix_and_extra_path() {
        let s = parse_source_url("https://github.com/sharkdp/fd.git/releases").unwrap();
        assert_eq!(
            s,
            UpdateSource::GitHub {
                owner: "sharkdp".into(),
                repo: "fd".into()
            }
        );
    }

    #[test]
    fn parses_gitee_and_gitlab() {
        assert_eq!(
            parse_source_url("https://gitee.com/foo/bar").unwrap(),
            UpdateSource::Gitee {
                owner: "foo".into(),
                repo: "bar".into()
            }
        );
        assert!(matches!(
            parse_source_url("https://gitlab.com/group/sub/proj").unwrap(),
            UpdateSource::GitLab { .. }
        ));
    }

    #[test]
    fn unknown_host_returns_none() {
        assert!(parse_source_url("https://example.com/foo/bar").is_none());
        assert!(parse_source_url("").is_none());
    }

    #[test]
    fn unimplemented_sources_error() {
        assert!(fetch_latest(&UpdateSource::Manual).is_err());
        assert!(
            fetch_latest(&UpdateSource::Gitee {
                owner: "a".into(),
                repo: "b".into()
            })
            .is_err()
        );
        // list_releases 与 fetch_latest 同构：非 GitHub 源同样返回错误。
        assert!(list_releases(&UpdateSource::Manual).is_err());
        assert!(
            list_releases(&UpdateSource::GitLab {
                host: "gitlab.com".into(),
                project: "g/p".into()
            })
            .is_err()
        );
    }
}

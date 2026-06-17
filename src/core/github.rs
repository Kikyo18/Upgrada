//! GitHub API：获取最新 release + 选择匹配当前平台的资源。

use anyhow::{Context, Result, anyhow};

use crate::core::models::{AssetInfo, ReleaseInfo};

const USER_AGENT: &str = concat!("aForager/", env!("CARGO_PKG_VERSION"));

/// 获取 `owner/repo` 的最新 release（不含预发布/草稿）。
pub fn fetch_latest_release(owner: &str, repo: &str) -> Result<ReleaseInfo> {
    let url = format!("https://api.github.com/repos/{owner}/{repo}/releases/latest");
    let mut resp = ureq::get(&url)
        .header("User-Agent", USER_AGENT)
        .header("Accept", "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28")
        .call()
        .map_err(|e| match e {
            ureq::Error::StatusCode(404) => anyhow!("该仓库没有 release（404）"),
            ureq::Error::StatusCode(403) => {
                anyhow!("GitHub API 受限（403）：匿名访问 60 次/小时，请稍后再试")
            }
            ureq::Error::StatusCode(code) => anyhow!("GitHub API 返回状态码 {code}"),
            other => anyhow!("请求 GitHub 失败：{other}"),
        })?;

    let body = resp
        .body_mut()
        .read_to_string()
        .context("读取 GitHub 响应失败")?;
    let release: ReleaseInfo =
        serde_json::from_str(&body).context("解析 GitHub release JSON 失败")?;
    Ok(release)
}

/// 从 release 资源里选出最适合 `os`/`arch` 的一个。
///
/// - `pattern` 非空时，按子串（忽略大小写）手动覆盖，命中即返回；
/// - 否则按 OS/ARCH/扩展名打分，取最高分；校验和/签名类降权排除。
pub fn select_asset<'a>(
    release: &'a ReleaseInfo,
    os: &str,
    arch: &str,
    pattern: Option<&str>,
) -> Option<&'a AssetInfo> {
    if release.assets.is_empty() {
        return None;
    }

    // 手动覆盖优先。
    if let Some(pat) = pattern.map(str::trim).filter(|p| !p.is_empty()) {
        let pat = pat.to_lowercase();
        if let Some(a) = release
            .assets
            .iter()
            .find(|a| a.name.to_lowercase().contains(&pat))
        {
            return Some(a);
        }
    }

    let os_tokens: &[&str] = match os {
        "windows" => &["windows", "win64", "win32", "win", "pc-windows", "msvc"],
        "macos" => &["macos", "darwin", "apple", "osx", "mac"],
        "linux" => &["linux", "gnu", "musl"],
        _ => &[],
    };
    let arch_tokens: &[&str] = match arch {
        "x86_64" => &["x86_64", "amd64", "x64", "win64"],
        "aarch64" => &["aarch64", "arm64"],
        "x86" => &["i686", "win32", "x86"],
        _ => &[],
    };
    let ext_tokens: &[&str] = match os {
        "windows" => &[".zip", ".7z"],
        _ => &[".tar.gz", ".tgz", ".zip"],
    };

    let mut best: Option<(&AssetInfo, i32)> = None;
    for a in &release.assets {
        let name = a.name.to_lowercase();
        let mut score = 0;
        if os_tokens.iter().any(|t| name.contains(t)) {
            score += 3;
        }
        if arch_tokens.iter().any(|t| name.contains(t)) {
            score += 2;
        }
        if ext_tokens.iter().any(|t| name.ends_with(t)) {
            score += 1;
        }
        // 排除校验和 / 签名 / 源码包等明显非可执行产物。
        if [".sha256", ".sha1", ".md5", ".sig", ".asc", ".pem", ".txt"]
            .iter()
            .any(|t| name.ends_with(t))
        {
            score -= 10;
        }
        match best {
            Some((_, bs)) if score <= bs => {}
            _ => best = Some((a, score)),
        }
    }
    best.map(|(a, _)| a)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::models::{AssetInfo, ReleaseInfo};

    fn asset(name: &str) -> AssetInfo {
        AssetInfo {
            name: name.to_string(),
            browser_download_url: format!("https://example.com/{name}"),
            size: 100,
            content_type: None,
        }
    }

    fn release(names: &[&str]) -> ReleaseInfo {
        ReleaseInfo {
            tag_name: "v1.0.0".into(),
            name: None,
            published_at: None,
            assets: names.iter().map(|n| asset(n)).collect(),
            body: None,
        }
    }

    #[test]
    fn picks_windows_zip() {
        let r = release(&[
            "tool-linux-x86_64.tar.gz",
            "tool-windows-x86_64.zip",
            "tool-macos-arm64.tar.gz",
        ]);
        let a = select_asset(&r, "windows", "x86_64", None).unwrap();
        assert_eq!(a.name, "tool-windows-x86_64.zip");
    }

    #[test]
    fn pattern_overrides_auto() {
        let r = release(&["tool-windows-x86_64.zip", "tool-special-build.zip"]);
        let a = select_asset(&r, "windows", "x86_64", Some("special")).unwrap();
        assert_eq!(a.name, "tool-special-build.zip");
    }

    #[test]
    fn excludes_checksums() {
        let r = release(&["tool-windows-x86_64.zip.sha256", "tool-windows-x86_64.zip"]);
        let a = select_asset(&r, "windows", "x86_64", None).unwrap();
        assert_eq!(a.name, "tool-windows-x86_64.zip");
    }

    #[test]
    fn parses_release_json() {
        let json = r#"{
            "tag_name": "v2.1.0",
            "name": "Release 2.1.0",
            "published_at": "2024-01-01T00:00:00Z",
            "assets": [
                {"name":"app-win.zip","browser_download_url":"https://x/app-win.zip","size":1234,"content_type":"application/zip"}
            ]
        }"#;
        let r: ReleaseInfo = serde_json::from_str(json).unwrap();
        assert_eq!(r.tag_name, "v2.1.0");
        assert_eq!(r.assets.len(), 1);
        assert_eq!(r.assets[0].size, 1234);
    }
}

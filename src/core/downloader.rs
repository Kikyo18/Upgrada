//! 下载：流式写入并通过 channel 回报进度。

use std::fs;
use std::io::{Read as _, Write as _};
use std::path::Path;

use anyhow::{Context, Result};

const USER_AGENT: &str = concat!("aForager/", env!("CARGO_PKG_VERSION"));

/// 下载进度（字节）。`total` 为 0 表示未知大小。
#[derive(Debug, Clone, Copy)]
pub struct Progress {
    pub received: u64,
    pub total: u64,
}

/// 将 `url` 流式下载到 `dest`，每读取一块通过 `tx` 回报进度。
///
/// `fallback_total` 用于 Content-Length 缺失时（一般传 asset.size）。
/// 阻塞式（ureq），调用方应放进 `smol::unblock` 里执行。
pub fn download_with_progress(
    url: &str,
    dest: &Path,
    fallback_total: u64,
    tx: &smol::channel::Sender<Progress>,
) -> Result<()> {
    let resp = ureq::get(url)
        .header("User-Agent", USER_AGENT)
        .call()
        .with_context(|| format!("下载请求失败：{url}"))?;

    let total = resp
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<u64>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(fallback_total);

    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).ok();
    }
    let mut file = fs::File::create(dest)
        .with_context(|| format!("创建下载文件失败：{}", dest.display()))?;

    let mut reader = resp.into_body().into_reader();
    let mut buf = vec![0u8; 64 * 1024];
    let mut received = 0u64;
    loop {
        let n = reader.read(&mut buf).context("读取下载流失败")?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n]).context("写入下载文件失败")?;
        received += n as u64;
        // unbounded channel：try_send 不会阻塞；接收端已关闭时忽略。
        let _ = tx.try_send(Progress { received, total });
    }
    file.sync_all().ok();
    Ok(())
}

//! 下载：流式写入并通过 channel 回报进度。
//!
//! 两种路径，对外签名一致（`download_with_progress`），调用方无感知：
//! - **4 线程分段下载**：服务器支持 HTTP Range（探测返回 `206 Partial Content` 且能从
//!   `Content-Range` 拿到总大小）且文件够大时，把文件按总字节 4 等分，开 4 个 `std::thread`
//!   各发 `Range: bytes=start-end` 拉自己那段，预分配目标文件后各线程 `seek` 到自身偏移写入
//!   （无需合并临时文件）。进度用一个共享原子计数聚合，仍走原有 `Progress` channel 上报。
//! - **单线程回退**：服务器不支持 Range / 总大小未知 / 文件过小 / 分段中途失败时，退回逐块
//!   流式下载，保证健壮（与历史行为一致）。
//!
//! 全程阻塞式（ureq），调用方应把本函数整体放进 `smol::unblock` 里执行；内部的 4 个线程是
//! 真·OS 线程并 `join`，对调用方表现为一次同步阻塞调用。所有请求复用 `core::http::agent()`
//! 的连接池。

use std::fs::{self, OpenOptions};
use std::io::{Read as _, Seek as _, SeekFrom, Write as _};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;

use anyhow::{Context, Result, anyhow, bail};

/// 分段数（按需求写死 4 线程）。
const SEGMENTS: u64 = 4;
/// 低于此大小不分段（4 等分意义不大，且要避开 chunk=0 的退化）。取 1 MiB。
const MIN_SEGMENTED_SIZE: u64 = 1 << 20;
/// 每次读取的缓冲块大小。
const BUF_SIZE: usize = 64 * 1024;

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
///
/// 先探测 Range 支持：可分段且文件够大 → 4 线程分段；否则单线程。分段中途失败也回退单线程
/// （单线程以 `File::create` 重建文件，覆盖分段写入的半成品，保证最终内容正确）。
pub fn download_with_progress(
    url: &str,
    dest: &Path,
    fallback_total: u64,
    tx: &smol::channel::Sender<Progress>,
) -> Result<()> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).ok();
    }

    match probe_range(url) {
        Some(total) if total >= MIN_SEGMENTED_SIZE => {
            match download_segmented(url, dest, total, tx) {
                Ok(()) => Ok(()),
                Err(e) => {
                    log::warn!("分段下载失败，回退单线程：{e:#}");
                    download_single(url, dest, fallback_total, tx)
                }
            }
        }
        _ => download_single(url, dest, fallback_total, tx),
    }
}

/// 探测服务器是否支持 Range：发 `Range: bytes=0-0`，期望 `206` + `Content-Range`。
/// 返回资源总字节数；任一环节不满足则返回 `None`（调用方退单线程）。
fn probe_range(url: &str) -> Option<u64> {
    let resp = crate::core::http::agent()
        .get(url)
        .header("Range", "bytes=0-0")
        .call()
        .ok()?;
    if resp.status().as_u16() != 206 {
        return None;
    }
    let cr = resp.headers().get("content-range")?.to_str().ok()?;
    parse_total_from_content_range(cr)
}

/// 从 `Content-Range` 头解析资源总大小。
///
/// 形如 `bytes 0-0/12345` → `Some(12345)`；总大小未知 `bytes 0-0/*` → `None`。
fn parse_total_from_content_range(value: &str) -> Option<u64> {
    let total = value.rsplit('/').next()?.trim();
    if total == "*" {
        return None;
    }
    total.parse::<u64>().ok().filter(|&n| n > 0)
}

/// 4 线程分段下载：预分配文件 → 每段一个线程，`seek` 到自身偏移写入 → `join` 汇总。
fn download_segmented(
    url: &str,
    dest: &Path,
    total: u64,
    tx: &smol::channel::Sender<Progress>,
) -> Result<()> {
    // 预分配目标文件到总大小（File::create 截断后 set_len；各线程随后以非截断方式打开写入）。
    let file =
        fs::File::create(dest).with_context(|| format!("创建下载文件失败：{}", dest.display()))?;
    file.set_len(total)
        .with_context(|| format!("预分配下载文件失败：{}", dest.display()))?;
    drop(file); // 关闭这把句柄，各线程各自重新打开自己的写句柄。

    let received = AtomicU64::new(0);
    let chunk = total / SEGMENTS;

    thread::scope(|scope| -> Result<()> {
        let mut handles = Vec::with_capacity(SEGMENTS as usize);
        for i in 0..SEGMENTS {
            let start = i * chunk;
            // 最后一段兜底到末字节，吸收整除余数。
            let end = if i == SEGMENTS - 1 {
                total - 1
            } else {
                (i + 1) * chunk - 1
            };
            let received = &received;
            handles.push(
                scope.spawn(move || download_range(url, dest, start, end, received, total, tx)),
            );
        }
        for h in handles {
            // 外层 ? 处理线程 panic；内层 ? 处理该段下载错误。
            h.join().map_err(|_| anyhow!("下载线程异常终止"))??;
        }
        Ok(())
    })?;

    // 收尾 fsync（最佳努力）。
    if let Ok(f) = OpenOptions::new().write(true).open(dest) {
        f.sync_all().ok();
    }
    Ok(())
}

/// 下载单个字节区间 `[start, end]`，`seek` 到 `start` 写入；进度累加进共享原子并上报。
fn download_range(
    url: &str,
    dest: &Path,
    start: u64,
    end: u64,
    received: &AtomicU64,
    total: u64,
    tx: &smol::channel::Sender<Progress>,
) -> Result<()> {
    let resp = crate::core::http::agent()
        .get(url)
        .header("Range", format!("bytes={start}-{end}"))
        .call()
        .with_context(|| format!("分段请求失败：bytes={start}-{end}"))?;
    // 必须是 206；若服务器忽略 Range 返回 200（整文件），分段语义被破坏，报错以触发回退。
    if resp.status().as_u16() != 206 {
        bail!("分段请求未返回 206（实际 {}）", resp.status().as_u16());
    }

    let mut file = OpenOptions::new()
        .write(true)
        .open(dest)
        .with_context(|| format!("打开下载文件失败：{}", dest.display()))?;
    file.seek(SeekFrom::Start(start))
        .context("定位分段写入偏移失败")?;

    let expected = end - start + 1;
    let mut written = 0u64;
    let mut reader = resp.into_body().into_reader();
    let mut buf = vec![0u8; BUF_SIZE];
    loop {
        let n = reader.read(&mut buf).context("读取分段下载流失败")?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n]).context("写入分段下载文件失败")?;
        written += n as u64;
        // 聚合进度：fetch_add 返回旧值，+n 得本次累计后的全局已下字节。
        let now = received.fetch_add(n as u64, Ordering::Relaxed) + n as u64;
        let _ = tx.try_send(Progress {
            received: now,
            total,
        });
    }

    // 校验本段实收字节数 == 请求区间长度。RFC 7233 允许服务器对 Range 返回比请求更小的
    // 206（合法），若不校验则 [start+实收, end] 残留 set_len 的零字节 → 文件静默损坏。
    // 不等即报错，由 download_with_progress 捕获后回退单线程重下（File::create 截断覆盖）。
    if written != expected {
        bail!("分段字节数不符：bytes={start}-{end} 期望 {expected}，实收 {written}");
    }
    Ok(())
}

/// 单线程逐块流式下载（Range 不可用 / 文件小 / 分段失败回退）。
fn download_single(
    url: &str,
    dest: &Path,
    fallback_total: u64,
    tx: &smol::channel::Sender<Progress>,
) -> Result<()> {
    let resp = crate::core::http::agent()
        .get(url)
        .call()
        .with_context(|| format!("下载请求失败：{url}"))?;

    let total = resp
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<u64>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(fallback_total);

    let mut file =
        fs::File::create(dest).with_context(|| format!("创建下载文件失败：{}", dest.display()))?;

    let mut reader = resp.into_body().into_reader();
    let mut buf = vec![0u8; BUF_SIZE];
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_content_range_total() {
        assert_eq!(
            parse_total_from_content_range("bytes 0-0/12345"),
            Some(12345)
        );
        assert_eq!(
            parse_total_from_content_range("bytes 100-199/200"),
            Some(200)
        );
    }

    #[test]
    fn rejects_unknown_or_zero_total() {
        // 总大小未知。
        assert_eq!(parse_total_from_content_range("bytes 0-0/*"), None);
        // 0 视为无效。
        assert_eq!(parse_total_from_content_range("bytes 0-0/0"), None);
        // 畸形。
        assert_eq!(parse_total_from_content_range("garbage"), None);
    }
}

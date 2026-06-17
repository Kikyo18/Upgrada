//! 端到端验证：真实 GitHub release 的「检测 → 下载 → 解压」全链路。
//!
//! 默认 `#[ignore]`（需要联网、会真实下载约数 MB、受 GitHub 匿名限流 60 次/小时）。
//! 手动运行：`cargo test e2e -- --ignored --nocapture`
//!
//! 这是 `ui::tool_table::run_update` 异步流程所依赖的同一组 core 函数，
//! 在此以同步顺序串起来验证管线逻辑（GUI 接线由编译期 + 运行期烟雾测试保证）。

use std::path::Path;

use crate::core::{downloader, extractor, github, version};

#[test]
#[ignore = "需要网络与真实下载；手动运行 cargo test e2e -- --ignored --nocapture"]
fn e2e_ripgrep_download_extract() {
    // 1. 最新 release。
    let release = github::fetch_latest_release("BurntSushi", "ripgrep").expect("获取 release 失败");
    println!("最新 tag: {}", release.tag_name);
    assert!(!release.assets.is_empty(), "release 应包含资源");

    // 2. 选出 Windows x86_64 资源。
    let asset =
        github::select_asset(&release, "windows", "x86_64", None).expect("未选出匹配资源");
    println!("选中资源: {} ({} 字节)", asset.name, asset.size);
    assert!(asset.name.to_lowercase().ends_with(".zip"));

    // 3. 流式下载（unbounded channel；producer 用 try_send，不会因未消费而阻塞）。
    let dir = std::env::temp_dir().join("aforager_e2e");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let archive = dir.join(&asset.name);
    let (tx, rx) = smol::channel::unbounded::<downloader::Progress>();
    downloader::download_with_progress(&asset.browser_download_url, &archive, asset.size, &tx)
        .expect("下载失败");

    // 排空进度，确认进度通道确实搬运过数据。
    let mut last = 0u64;
    while let Ok(p) = rx.try_recv() {
        last = p.received;
    }
    let on_disk = std::fs::metadata(&archive).unwrap().len();
    println!("已下载 {on_disk} 字节（最后进度 {last}）");
    assert!(on_disk > 0, "下载文件应非空");
    assert!(last > 0, "进度通道应至少回报过一次");

    // 4. 解压。
    let out = dir.join("out");
    extractor::extract(&archive, &out).expect("解压失败");

    // 5. 解压产物应包含 rg.exe。
    assert!(find_file(&out, "rg.exe"), "解压结果应包含 rg.exe");

    // 6. 版本归一化往返。
    let norm = version::normalize(&release.tag_name);
    println!("归一化版本: {norm}");
    assert!(version::is_up_to_date(Some(&norm), &release.tag_name));

    let _ = std::fs::remove_dir_all(&dir);
    println!("E2E 通过 ✅");
}

/// 递归查找目录下是否存在名为 `name` 的文件。
fn find_file(dir: &Path, name: &str) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    for e in entries.flatten() {
        let p = e.path();
        if p.is_dir() {
            if find_file(&p, name) {
                return true;
            }
        } else if p.file_name().and_then(|n| n.to_str()) == Some(name) {
            return true;
        }
    }
    false
}

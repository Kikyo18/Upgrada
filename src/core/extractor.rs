//! 解压：按扩展名分支 .zip / .tar.gz，带 zip-slip 防护。

use std::fs;
use std::path::Path;

use anyhow::{Context, Result, bail};

/// 将 `archive` 解压到 `dest` 目录（自动创建）。
pub fn extract(archive: &Path, dest: &Path) -> Result<()> {
    fs::create_dir_all(dest)
        .with_context(|| format!("创建解压目录失败: {}", dest.display()))?;

    let lower = archive
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default()
        .to_lowercase();

    if lower.ends_with(".zip") {
        extract_zip(archive, dest)
    } else if lower.ends_with(".tar.gz") || lower.ends_with(".tgz") {
        extract_tar_gz(archive, dest)
    } else {
        bail!("暂不支持的压缩格式: {}", lower)
    }
}

fn extract_zip(archive: &Path, dest: &Path) -> Result<()> {
    let file = fs::File::open(archive)
        .with_context(|| format!("打开压缩包失败: {}", archive.display()))?;
    let mut zip = zip::ZipArchive::new(file).context("读取 zip 失败")?;

    for i in 0..zip.len() {
        let mut entry = zip.by_index(i)?;
        // zip-slip 防护：拒绝逃逸到目标目录之外的路径。
        let Some(rel) = entry.enclosed_name() else {
            log::warn!("跳过非法 zip 路径: {}", entry.name());
            continue;
        };
        let out = dest.join(rel);
        if entry.is_dir() {
            fs::create_dir_all(&out)?;
        } else {
            if let Some(parent) = out.parent() {
                fs::create_dir_all(parent)?;
            }
            let mut outfile = fs::File::create(&out)
                .with_context(|| format!("写入解压文件失败: {}", out.display()))?;
            std::io::copy(&mut entry, &mut outfile)?;
        }
    }
    Ok(())
}

fn extract_tar_gz(archive: &Path, dest: &Path) -> Result<()> {
    let file = fs::File::open(archive)
        .with_context(|| format!("打开压缩包失败: {}", archive.display()))?;
    let gz = flate2::read::GzDecoder::new(file);
    let mut tar = tar::Archive::new(gz);
    // tar::Archive::unpack 自带对 ".." 逃逸的防护。
    tar.unpack(dest).context("解压 tar.gz 失败")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;

    #[test]
    fn zip_roundtrip_with_subdir() {
        let base = std::env::temp_dir().join(format!("aforager_zip_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let archive = base.join("a.zip");
        {
            let f = fs::File::create(&archive).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default();
            zw.start_file("bin/hello.txt", opts).unwrap();
            zw.write_all(b"hi").unwrap();
            zw.finish().unwrap();
        }
        let dest = base.join("out");
        extract(&archive, &dest).unwrap();
        assert_eq!(
            fs::read_to_string(dest.join("bin").join("hello.txt")).unwrap(),
            "hi"
        );
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn rejects_unknown_format() {
        let base = std::env::temp_dir().join(format!("aforager_unk_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let archive = base.join("a.rar");
        fs::write(&archive, b"x").unwrap();
        assert!(extract(&archive, &base.join("out")).is_err());
        let _ = fs::remove_dir_all(&base);
    }
}

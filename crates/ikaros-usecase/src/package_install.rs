use ikaros_domain::DomainError;
use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use tempfile::TempDir;
use zip::ZipArchive;

const MAX_APK_FILES: usize = 256;
const MAX_EXTRACTED_BYTES: u64 = 4 * 1024 * 1024 * 1024;

pub(crate) struct ExtractedApkm {
    pub(crate) apk_paths: Vec<PathBuf>,
    _directory: TempDir,
}

pub(crate) fn extract_apkm(package_path: &Path) -> Result<ExtractedApkm, DomainError> {
    let file = File::open(package_path)
        .map_err(|error| DomainError::Other(format!("无法打开 APKM: {error}")))?;
    let mut archive = ZipArchive::new(file)
        .map_err(|error| DomainError::Other(format!("无法读取 APKM: {error}")))?;
    let directory = tempfile::tempdir()
        .map_err(|error| DomainError::Other(format!("无法创建 APKM 临时目录: {error}")))?;
    let mut base_path = None;
    let mut split_paths = Vec::new();
    let mut total_bytes = 0u64;

    for index in 0..archive.len() {
        let mut entry = archive
            .by_index(index)
            .map_err(|error| DomainError::Other(format!("读取 APKM 条目失败: {error}")))?;
        let Some(entry_path) = entry.enclosed_name() else {
            return Err(invalid_apkm("包含不安全的路径"));
        };
        if !entry.is_file() || entry_path.components().count() != 1 {
            continue;
        }
        let Some(file_name) = entry_path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if !Path::new(file_name)
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("apk"))
        {
            continue;
        }
        let is_base = file_name.eq_ignore_ascii_case("base.apk");
        if is_base && base_path.is_some() {
            return Err(invalid_apkm("包含多个 base.apk"));
        }
        if split_paths.len() + usize::from(base_path.is_some()) >= MAX_APK_FILES {
            return Err(invalid_apkm(format!("APK 分包数量超过 {MAX_APK_FILES} 个")));
        }

        let output_name = if is_base {
            "base.apk".to_string()
        } else {
            format!("split_{index:04}.apk")
        };
        let output_path = directory.path().join(output_name);
        let remaining = MAX_EXTRACTED_BYTES - total_bytes;
        let mut output = File::create(&output_path)
            .map_err(|error| DomainError::Other(format!("无法解压 APKM: {error}")))?;
        let copied = io::copy(&mut entry.by_ref().take(remaining + 1), &mut output)
            .map_err(|error| DomainError::Other(format!("无法解压 APKM: {error}")))?;
        if copied > remaining {
            return Err(invalid_apkm("解压后的 APK 总大小超过 4 GiB"));
        }
        total_bytes += copied;

        if is_base {
            base_path = Some(output_path);
        } else {
            split_paths.push((file_name.to_string(), output_path));
        }
    }

    let Some(base_path) = base_path else {
        return Err(invalid_apkm("未找到 base.apk"));
    };
    split_paths.sort_by(|left, right| left.0.cmp(&right.0));
    let mut apk_paths = vec![base_path];
    apk_paths.extend(split_paths.into_iter().map(|(_, path)| path));
    Ok(ExtractedApkm {
        apk_paths,
        _directory: directory,
    })
}

fn invalid_apkm(message: impl Into<String>) -> DomainError {
    DomainError::Other(format!("APKM 格式无效: {}", message.into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::{write::SimpleFileOptions, CompressionMethod, ZipWriter};

    fn write_apkm(path: &Path, entries: &[(&str, &[u8])]) {
        let file = File::create(path).unwrap();
        let mut writer = ZipWriter::new(file);
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        for (name, contents) in entries {
            writer.start_file(*name, options).unwrap();
            writer.write_all(contents).unwrap();
        }
        writer.finish().unwrap();
    }

    #[test]
    fn extracts_base_and_splits_in_deterministic_order() {
        let directory = tempfile::tempdir().unwrap();
        let package = directory.path().join("demo.apkm");
        write_apkm(
            &package,
            &[
                ("split_config.en.apk", b"english"),
                ("base.apk", b"base"),
                ("meta.sai_v1.json", b"{}"),
                ("nested/ignored.apk", b"ignored"),
            ],
        );

        let extracted = extract_apkm(&package).unwrap();
        let temporary_directory = extracted.apk_paths[0].parent().unwrap().to_path_buf();
        assert_eq!(extracted.apk_paths.len(), 2);
        assert_eq!(extracted.apk_paths[0].file_name().unwrap(), "base.apk");
        assert_eq!(
            extracted.apk_paths[1].file_name().unwrap(),
            "split_0000.apk"
        );
        assert_eq!(std::fs::read(&extracted.apk_paths[0]).unwrap(), b"base");
        assert_eq!(std::fs::read(&extracted.apk_paths[1]).unwrap(), b"english");

        drop(extracted);
        assert!(!temporary_directory.exists());
    }

    #[test]
    fn rejects_missing_base_and_unsafe_entries() {
        let directory = tempfile::tempdir().unwrap();
        let missing_base = directory.path().join("missing.apkm");
        write_apkm(&missing_base, &[("split_config.en.apk", b"english")]);
        assert!(extract_apkm(&missing_base)
            .err()
            .unwrap()
            .to_string()
            .contains("base.apk"));

        let unsafe_path = directory.path().join("unsafe.apkm");
        write_apkm(&unsafe_path, &[("../base.apk", b"base")]);
        assert!(extract_apkm(&unsafe_path)
            .err()
            .unwrap()
            .to_string()
            .contains("不安全"));
    }

    #[test]
    fn rejects_a_corrupt_archive() {
        let directory = tempfile::tempdir().unwrap();
        let package = directory.path().join("broken.apkm");
        std::fs::write(&package, b"not a zip archive").unwrap();
        assert!(extract_apkm(&package)
            .err()
            .unwrap()
            .to_string()
            .contains("无法读取 APKM"));
    }
}

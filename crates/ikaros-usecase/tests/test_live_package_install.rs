use ikaros_adb::AdbClient;
use ikaros_domain::{AppFilterType, DeviceRepository, PackageRepository, SyncRepository};
use ikaros_usecase::AppUseCases;
use std::io::Write;
use std::path::Path;
use std::sync::Arc;

#[tokio::test]
async fn test_live_apkm_reinstall() {
    let Ok(serial) = std::env::var("IKAROS_TEST_SERIAL") else {
        println!("未设置 IKAROS_TEST_SERIAL，跳过 APKM 真机测试");
        return;
    };
    let adb = Arc::new(AdbClient::default());
    let apps = adb
        .list_packages(&serial, AppFilterType::ThirdParty)
        .await
        .expect("查询第三方应用失败");
    let mut split_app = None;
    for app in apps {
        let output = adb
            .execute_shell(&serial, &format!("pm path {}", app.package_name))
            .await
            .expect("查询应用分包路径失败");
        let paths = output
            .lines()
            .filter_map(|line| line.trim().strip_prefix("package:"))
            .map(str::to_owned)
            .collect::<Vec<_>>();
        if paths.len() > 1 && paths.iter().any(|path| path.ends_with("/base.apk")) {
            split_app = Some((app.package_name, paths));
            break;
        }
    }
    let Some((package_name, remote_paths)) = split_app else {
        println!("设备上没有可用于覆盖安装的分包应用，跳过 APKM 真机测试");
        return;
    };

    let directory = tempfile::tempdir().unwrap();
    let apkm_path = directory.path().join("reinstall.apkm");
    let apkm_file = std::fs::File::create(&apkm_path).unwrap();
    let mut writer = zip::ZipWriter::new(apkm_file);
    for remote_path in remote_paths {
        let file_name = Path::new(&remote_path).file_name().unwrap();
        let local_path = directory.path().join(file_name);
        adb.pull_file(&serial, &remote_path, &local_path, None)
            .await
            .expect("拉取应用分包失败");
        writer
            .start_file(
                file_name.to_string_lossy(),
                zip::write::SimpleFileOptions::default(),
            )
            .unwrap();
        writer
            .write_all(&std::fs::read(&local_path).unwrap())
            .unwrap();
    }
    writer.finish().unwrap();

    println!("使用 {package_name} 验证 APKM 同版本覆盖安装");
    AppUseCases::new(adb)
        .install_package(&serial, &apkm_path)
        .await
        .expect("APKM 真机安装失败");
}

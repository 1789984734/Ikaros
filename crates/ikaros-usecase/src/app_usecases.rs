use crate::package_install::extract_apkm;
use ikaros_domain::{AppFilterType, AppInfo, DomainError, PackageRepository};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// 应用管理业务用例
pub struct AppUseCases {
    package_repo: Arc<dyn PackageRepository>,
}

impl AppUseCases {
    pub fn new(package_repo: Arc<dyn PackageRepository>) -> Self {
        Self { package_repo }
    }

    /// 用例：查询已安装应用列表并排序
    pub async fn get_installed_packages(
        &self,
        serial: &str,
        filter: AppFilterType,
    ) -> Result<Vec<AppInfo>, DomainError> {
        let mut list = self.package_repo.list_packages(serial, filter).await?;
        list.sort_by(|a, b| {
            a.package_name
                .to_lowercase()
                .cmp(&b.package_name.to_lowercase())
        });
        Ok(list)
    }

    /// 用例：安装单个 APK 或包含分包的 APKM
    pub async fn install_package(
        &self,
        serial: &str,
        package_path: &Path,
    ) -> Result<(), DomainError> {
        let extension = package_path
            .extension()
            .and_then(|extension| extension.to_str())
            .unwrap_or_default();
        if extension.eq_ignore_ascii_case("apk") {
            return self
                .package_repo
                .install_apks(serial, &[PathBuf::from(package_path)])
                .await;
        }
        if !extension.eq_ignore_ascii_case("apkm") {
            return Err(DomainError::Other(format!(
                "不支持的安装包格式: {}",
                package_path.display()
            )));
        }

        let path = package_path.to_path_buf();
        let extracted = tokio::task::spawn_blocking(move || extract_apkm(&path))
            .await
            .map_err(|error| DomainError::Other(format!("APKM 解析任务失败: {error}")))??;
        self.package_repo
            .install_apks(serial, &extracted.apk_paths)
            .await
    }

    /// 用例：卸载应用，系统应用只对设备当前用户卸载。
    pub async fn uninstall_app(&self, serial: &str, app: &AppInfo) -> Result<(), DomainError> {
        self.package_repo
            .uninstall_package(serial, &app.package_name, app.is_system)
            .await
    }

    /// 用例：清除应用数据
    pub async fn clear_app_data(
        &self,
        serial: &str,
        package_name: &str,
    ) -> Result<(), DomainError> {
        self.package_repo
            .clear_package_data(serial, package_name)
            .await
    }

    /// 用例：启动应用
    pub async fn launch_app(&self, serial: &str, package_name: &str) -> Result<(), DomainError> {
        self.package_repo.launch_package(serial, package_name).await
    }

    /// 用例：强制停止应用
    pub async fn stop_app(&self, serial: &str, package_name: &str) -> Result<(), DomainError> {
        self.package_repo.stop_package(serial, package_name).await
    }
}

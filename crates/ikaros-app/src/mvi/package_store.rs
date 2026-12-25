use super::{AppIntent, AppStore};
use crate::mvi::state::{ApkInstallBatch, ApkInstallItem, ApkInstallItemStatus};
use ikaros_domain::{AppFilterType, AppInfo};
use std::path::PathBuf;
use std::sync::Arc;
use tracing::error;

impl AppStore {
    pub(super) fn on_load_packages(&mut self, filter: AppFilterType) {
        let serial = self.state.current_serial();
        if serial == "未连接" {
            return;
        }

        self.state.is_busy = true;
        if self.state.app_filter != filter {
            self.state.app_list.clear();
        }
        self.state.app_filter = filter;
        self.state.app_status_message = "正在读取应用包列表...".to_string();

        let usecases = Arc::clone(&self.app_usecases);
        let tx = self.intent_sender.clone();

        tokio::spawn(async move {
            let result = usecases
                .get_installed_packages(&serial, filter)
                .await
                .map_err(|error| error.to_string());
            let _ = tx.send(AppIntent::PackagesLoaded {
                serial,
                filter,
                result,
            });
        });
    }

    pub(super) fn on_packages_loaded(
        &mut self,
        serial: String,
        filter: AppFilterType,
        result: Result<Vec<AppInfo>, String>,
    ) {
        if serial != self.state.current_serial() || filter != self.state.app_filter {
            return;
        }
        self.state.is_busy = false;
        match result {
            Ok(apps) => {
                self.state.app_status_message = format!("已加载 {} 个应用包", apps.len());
                self.state.app_list = apps;
            }
            Err(error) => {
                self.state.app_status_message = format!("查询应用失败: {error}");
                self.state.status_message = self.state.app_status_message.clone();
            }
        }
    }

    pub(super) fn on_set_app_search_query(&mut self, query: String) {
        self.state.app_search_query = query;
    }

    pub(super) fn on_launch_app(&mut self, pkg: String) {
        let serial = self.state.current_serial();
        let usecases = Arc::clone(&self.app_usecases);
        let tx = self.intent_sender.clone();
        tokio::spawn(async move {
            let message = match usecases.launch_app(&serial, &pkg).await {
                Ok(()) => format!("已启动应用: {}", pkg),
                Err(error) => format!("启动应用失败: {}", error),
            };
            let _ = tx.send(AppIntent::SetStatusMessage {
                message,
                is_busy: false,
            });
        });
    }

    pub(super) fn on_stop_app(&mut self, pkg: String) {
        let serial = self.state.current_serial();
        let usecases = Arc::clone(&self.app_usecases);
        let tx = self.intent_sender.clone();
        tokio::spawn(async move {
            let _ = usecases.stop_app(&serial, &pkg).await;
            let _ = tx.send(AppIntent::SetStatusMessage {
                message: format!("已强行停止应用: {}", pkg),
                is_busy: false,
            });
        });
    }

    pub(super) fn on_clear_app_data(&mut self, pkg: String) {
        let serial = self.state.current_serial();
        let usecases = Arc::clone(&self.app_usecases);
        let tx = self.intent_sender.clone();
        tokio::spawn(async move {
            match usecases.clear_app_data(&serial, &pkg).await {
                Ok(_) => {
                    let _ = tx.send(AppIntent::SetStatusMessage {
                        message: format!("已成功清除数据: {}", pkg),
                        is_busy: false,
                    });
                }
                Err(e) => {
                    let _ = tx.send(AppIntent::SetStatusMessage {
                        message: format!("清除数据失败: {}", e),
                        is_busy: false,
                    });
                }
            }
        });
    }

    pub(super) fn on_uninstall_app(&mut self, pkg: String) {
        if self.state.is_busy {
            return;
        }
        let serial = self.state.current_serial();
        if serial == "未连接" {
            self.state.status_message = "请先连接或选择一台设备再卸载应用".into();
            return;
        }
        let Some(app) = self
            .state
            .app_list
            .iter()
            .find(|app| app.package_name == pkg)
            .cloned()
        else {
            self.state.status_message = "应用列表已变化，请刷新后重试".into();
            return;
        };
        self.state.is_busy = true;
        self.state.app_status_message = format!("正在卸载应用: {pkg}...");
        self.state.status_message = self.state.app_status_message.clone();
        let usecases = Arc::clone(&self.app_usecases);
        let tx = self.intent_sender.clone();
        tokio::spawn(async move {
            let result = usecases
                .uninstall_app(&serial, &app)
                .await
                .map_err(|error| error.to_string());
            let _ = tx.send(AppIntent::AppUninstalled {
                serial,
                package_name: pkg,
                result,
            });
        });
    }

    pub(super) fn on_app_uninstalled(
        &mut self,
        serial: String,
        package_name: String,
        result: Result<(), String>,
    ) {
        if serial != self.state.current_serial() {
            return;
        }
        self.state.is_busy = false;
        let message = match result {
            Ok(()) => {
                self.state
                    .app_list
                    .retain(|app| app.package_name != package_name);
                let _ = self
                    .intent_sender
                    .send(AppIntent::LoadPackages(self.state.app_filter));
                format!("已成功卸载应用: {package_name}")
            }
            Err(error) => format!("卸载应用失败: {error}"),
        };
        self.state.app_status_message = message.clone();
        self.state.status_message = message;
    }

    pub(super) fn on_extract_apk(&mut self, remote_apk_path: String, package_name: String) {
        let serial = self.state.current_serial();
        let file_usecases = Arc::clone(&self.file_usecases);
        let tx = self.intent_sender.clone();
        let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
        let local_target = PathBuf::from(format!("{}/Downloads/{}.apk", home, package_name));

        tokio::spawn(async move {
            match file_usecases
                .pull_file(&serial, &remote_apk_path, &local_target, None)
                .await
            {
                Ok(_) => {
                    let _ = tx.send(AppIntent::SetStatusMessage {
                        message: format!("APK 已成功提取至: {:?}", local_target),
                        is_busy: false,
                    });
                }
                Err(e) => {
                    let _ = tx.send(AppIntent::SetStatusMessage {
                        message: format!("提取 APK 失败: {}", e),
                        is_busy: false,
                    });
                }
            }
        });
    }

    pub(super) fn on_install_packages(&mut self, package_paths: Vec<PathBuf>) {
        if package_paths.is_empty() {
            return;
        }
        if self
            .state
            .apk_install_batch
            .as_ref()
            .is_some_and(|batch| batch.is_running)
        {
            self.append_to_running_apk_install(package_paths);
            return;
        }
        let serial = self.state.current_serial();
        if serial == "未连接" {
            let _ = self.intent_sender.send(AppIntent::SetStatusMessage {
                message: "请先连接或选择一台设备再安装应用包".to_string(),
                is_busy: false,
            });
            return;
        }

        self.next_apk_install_batch_id = self.next_apk_install_batch_id.wrapping_add(1);
        let batch_id = self.next_apk_install_batch_id;
        let items = package_paths
            .iter()
            .map(|path| new_apk_install_item(path))
            .collect();
        self.state.apk_install_batch = Some(ApkInstallBatch {
            id: batch_id,
            serial,
            items,
            current_index: None,
            is_running: true,
            cancel_requested: false,
        });
        self.start_next_pending_apk_install(batch_id);
    }

    fn append_to_running_apk_install(&mut self, package_paths: Vec<PathBuf>) {
        let message = {
            let Some(batch) = self
                .state
                .apk_install_batch
                .as_mut()
                .filter(|batch| batch.is_running)
            else {
                return;
            };
            if batch.cancel_requested {
                "当前安装批次正在取消，请等待完成后再拖入安装包".to_string()
            } else {
                let mut added = 0;
                let mut skipped = 0;
                for path in package_paths {
                    let queued = batch.items.iter().any(|item| {
                        item.path == path
                            && matches!(
                                item.status,
                                ApkInstallItemStatus::Pending | ApkInstallItemStatus::Installing
                            )
                    });
                    if queued {
                        skipped += 1;
                    } else {
                        batch.items.push(new_apk_install_item(&path));
                        added += 1;
                    }
                }
                let total = batch.items.len();
                if added == 0 {
                    format!("拖入的 {skipped} 个安装包已在当前安装队列中，未重复追加")
                } else if skipped > 0 {
                    format!("已追加 {added} 个安装包到当前队列（跳过 {skipped} 个重复项），共 {total} 个")
                } else {
                    format!("已追加 {added} 个安装包到当前队列，共 {total} 个")
                }
            }
        };
        self.state.status_message = message.clone();
        self.state.app_status_message = message;
    }

    fn start_next_pending_apk_install(&mut self, batch_id: u64) {
        let next = self
            .state
            .apk_install_batch
            .as_mut()
            .filter(|batch| batch.id == batch_id && batch.is_running && !batch.cancel_requested)
            .and_then(|batch| {
                let index = batch
                    .items
                    .iter()
                    .position(|item| item.status == ApkInstallItemStatus::Pending)?;
                let total = batch.items.len();
                let item = &mut batch.items[index];
                item.status = ApkInstallItemStatus::Installing;
                batch.current_index = Some(index);
                let message = format!("正在安装 ({}/{}): {} ...", index + 1, total, item.file_name);
                Some((batch.serial.clone(), item.path.clone(), index, message))
            });
        let Some((serial, package_path, index, message)) = next else {
            self.on_apk_install_batch_finished(batch_id);
            return;
        };
        self.state.status_message = message.clone();
        self.state.app_status_message = message;

        let usecases = Arc::clone(&self.app_usecases);
        let tx = self.intent_sender.clone();
        tokio::spawn(async move {
            let result = usecases
                .install_package(&serial, &package_path)
                .await
                .map_err(|error| error.to_string());
            let _ = tx.send(AppIntent::ApkInstallItemFinished {
                batch_id,
                index,
                result,
            });
        });
    }

    pub(super) fn on_apk_install_item_finished(
        &mut self,
        batch_id: u64,
        index: usize,
        result: Result<(), String>,
    ) {
        let error = result.err();
        let Some(batch) = self
            .state
            .apk_install_batch
            .as_mut()
            .filter(|batch| batch.id == batch_id && batch.is_running)
        else {
            return;
        };
        let total = batch.items.len();
        let Some(item) = batch.items.get_mut(index) else {
            return;
        };
        item.status = if error.is_some() {
            ApkInstallItemStatus::Failed
        } else {
            ApkInstallItemStatus::Succeeded
        };
        item.error = error.clone();
        let message = match error {
            Some(error) => {
                error!("应用安装失败: {}", error);
                format!("{} 安装失败，将继续后续安装", item.file_name)
            }
            None => format!("正在安装: 已完成 {}/{}", batch.settled_count(), total),
        };
        self.state.status_message = message.clone();
        self.state.app_status_message = message;

        self.start_next_pending_apk_install(batch_id);
    }

    fn on_apk_install_batch_finished(&mut self, batch_id: u64) {
        let Some(batch) = self
            .state
            .apk_install_batch
            .as_mut()
            .filter(|batch| batch.id == batch_id && batch.is_running)
        else {
            return;
        };
        if batch.cancel_requested {
            for item in &mut batch.items {
                if item.status == ApkInstallItemStatus::Pending {
                    item.status = ApkInstallItemStatus::Cancelled;
                }
            }
        }
        batch.is_running = false;
        batch.current_index = None;

        let success = batch.success_count();
        let failed = batch.failed_count();
        let cancelled = batch.cancelled_count();
        let message = if cancelled > 0 {
            format!("应用安装已取消：成功 {success} 个，失败 {failed} 个，取消 {cancelled} 个")
        } else if failed > 0 {
            format!("应用批量安装完成：成功 {success} 个，失败 {failed} 个")
        } else {
            format!("应用安装完成：{success} 个全部成功")
        };
        self.state.status_message = message.clone();
        self.state.app_status_message = message;
        if success == batch.items.len() {
            self.on_dismiss_apk_install_panel();
        }
        if success > 0 {
            let _ = self
                .intent_sender
                .send(AppIntent::LoadPackages(self.state.app_filter));
        }
    }

    pub(super) fn on_cancel_apk_installs(&mut self) {
        let Some(batch) = self
            .state
            .apk_install_batch
            .as_mut()
            .filter(|batch| batch.is_running)
        else {
            return;
        };
        batch.cancel_requested = true;
        let message = format!(
            "将在当前安装包完成后取消剩余 {} 个任务",
            batch.pending_count()
        );
        self.state.status_message = message.clone();
        self.state.app_status_message = message;
    }

    pub(super) fn on_dismiss_apk_install_panel(&mut self) {
        if self
            .state
            .apk_install_batch
            .as_ref()
            .is_some_and(|batch| !batch.is_running)
        {
            self.state.apk_install_batch = None;
        }
    }
}

fn new_apk_install_item(path: &std::path::Path) -> ApkInstallItem {
    ApkInstallItem {
        file_name: path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "app.apk".to_string()),
        path: path.to_path_buf(),
        status: ApkInstallItemStatus::Pending,
        error: None,
    }
}

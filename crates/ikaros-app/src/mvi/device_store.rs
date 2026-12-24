use super::{AppIntent, AppStore};
use ikaros_domain::{Device, DeviceStatus};
use ikaros_usecase::DeviceUseCases;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc::UnboundedSender;
use tracing::error;

fn waiting_for_authorization(status: &DeviceStatus) -> bool {
    matches!(status, DeviceStatus::Unauthorized)
        || matches!(status, DeviceStatus::Unknown(value) if value == "authorizing")
}

async fn connect_wireless(
    usecases: Arc<DeviceUseCases>,
    tx: UnboundedSender<AppIntent>,
    address: String,
) {
    let result = usecases.connect_remote(&address).await;
    // 监听暂时中断时也要发现由失败握手留下的 offline 连接。
    let mut status = None;
    if let Ok(devices) = usecases.get_devices().await {
        status = devices
            .iter()
            .find(|device| device.serial == address)
            .map(|device| device.status.clone());
        let _ = tx.send(AppIntent::DevicesUpdated(devices));
    }
    let message = match result {
        _ if status.as_ref().is_some_and(waiting_for_authorization) => {
            format!("请在设备 {address} 上确认调试授权")
        }
        _ if status == Some(DeviceStatus::Offline) => {
            format!("无线连接失败，{address} 持续离线将自动断开")
        }
        Ok(text) => format!("无线连接成功: {}", text.trim()),
        Err(e) => format!("无线连接失败: {e}"),
    };
    let _ = tx.send(AppIntent::SetStatusMessage {
        message,
        is_busy: false,
    });
}

impl AppStore {
    pub(super) fn on_refresh_devices(&mut self) {
        self.state.is_busy = true;
        self.state.status_message = "正在查询设备...".to_string();

        let usecases = Arc::clone(&self.device_usecases);
        let tx = self.intent_sender.clone();
        tokio::spawn(async move {
            match usecases.get_devices().await {
                Ok(devices) => {
                    let _ = tx.send(AppIntent::DevicesRefreshed(devices));
                }
                Err(e) => {
                    error!("刷新设备失败: {}", e);
                    let _ = tx.send(AppIntent::SetStatusMessage {
                        message: format!("查询设备失败: {}", e),
                        is_busy: false,
                    });
                }
            }
        });
    }

    pub(super) fn on_devices_updated(&mut self, devices: Vec<Device>, refresh: bool) {
        self.watch_offline_remotes(&devices);
        let previous = self.state.current_device();
        let index = previous
            .and_then(|old| devices.iter().position(|d| d.serial == old.serial))
            .unwrap_or(0);
        let changed = match (previous, devices.get(index)) {
            (Some(old), Some(new)) => {
                old.serial != new.serial
                    || old.transport_id != new.transport_id
                    || old.status != new.status
            }
            (None, None) => false,
            _ => true,
        };
        self.state.devices = devices;
        self.state.selected_device_idx = index;
        // 其他设备的离线通知不应打断当前操作或反复查询当前设备。
        if !changed && !refresh {
            return;
        }
        self.state.is_busy = false;
        if changed {
            self.stop_logcat_stream();
            self.state.selected_device_detail = None;
            self.reset_file_navigation();
            self.state.app_list.clear();
            self.reset_performance_device();
        }
        self.request_selected_detail();
    }

    fn request_selected_detail(&mut self) {
        let Some(device) = self.state.current_device() else {
            self.state.status_message = "未检测到任何连接的 Android 设备".into();
            return;
        };
        let serial = &device.serial;
        self.state.status_message = match &device.status {
            DeviceStatus::Device => {
                let _ = self
                    .intent_sender
                    .send(AppIntent::LoadDeviceDetail(serial.clone()));
                format!("已连接 {serial}")
            }
            status if waiting_for_authorization(status) => {
                format!("请在设备 {serial} 上确认调试授权")
            }
            DeviceStatus::Offline if self.offline_remotes.contains_key(serial) => {
                format!("远程设备 {serial} 离线，持续离线将自动断开")
            }
            DeviceStatus::Offline => format!("设备 {serial} 离线"),
            _ => format!("设备 {serial} 暂不可用"),
        };
    }

    pub(super) fn on_select_device(&mut self, index: usize) {
        if index < self.state.devices.len() {
            let changed_device = index != self.state.selected_device_idx;
            let was_streaming = self.state.is_logcat_streaming;
            self.stop_logcat_stream();
            if changed_device {
                self.state.selected_device_detail = None;
                self.state.app_list.clear();
                self.logs_ring_buffer.clear();
                self.state.display_logs.clear();
            }
            self.state.selected_device_idx = index;
            if changed_device {
                self.reset_file_navigation();
                self.reset_performance_device();
            }
            self.request_selected_detail();
            if self.state.online_device().is_none() {
                self.state.is_busy = false;
                return;
            }
            let _ = self
                .intent_sender
                .send(AppIntent::BrowseDirectory("/sdcard".to_string()));
            let _ = self
                .intent_sender
                .send(AppIntent::LoadPackages(self.state.app_filter));
            if was_streaming {
                let _ = self.intent_sender.send(AppIntent::StartLogcatStream);
            }
        }
    }

    pub(super) fn on_load_device_detail(&mut self, serial: String) {
        if self
            .state
            .online_device()
            .is_none_or(|device| device.serial != serial)
        {
            return;
        }
        self.state.is_busy = true;
        self.state.status_message = format!("正在读取设备 [{}] 详情...", serial);

        let usecases = Arc::clone(&self.device_usecases);
        let tx = self.intent_sender.clone();
        tokio::spawn(async move {
            match usecases.get_device_detail(&serial).await {
                Ok(detail) => {
                    let _ = tx.send(AppIntent::DeviceDetailLoaded(detail));
                }
                Err(e) => {
                    error!("读取设备详情失败: {}", e);
                    let _ = tx.send(AppIntent::SetStatusMessage {
                        message: format!("读取详情失败: {}", e),
                        is_busy: false,
                    });
                }
            }
        });
    }

    pub(super) fn on_device_detail_loaded(&mut self, detail: ikaros_domain::DeviceDetail) {
        if self
            .state
            .online_device()
            .is_none_or(|device| device.serial != detail.serial)
        {
            return;
        }
        let msg = format!("已连接: {} ({})", detail.model, detail.serial);
        self.state.status_message = msg;
        self.state.is_busy = false;

        self.state.shell_output.push_str(&format!(
            "=== 设备 [{}] 详情已就绪 ===\n品牌: {}\n型号: {}\n系统版本: Android {} (API {})\n内部版本号: {}\n架构: {}\n分辨率: {}\n电量: {:?}%\n\n",
            detail.serial, detail.brand, detail.model, detail.android_version, detail.sdk_api_level, detail.build_number, detail.cpu_abi, detail.screen_resolution, detail.battery_level
        ));

        self.state.selected_device_detail = Some(detail);

        let _ = self
            .intent_sender
            .send(AppIntent::BrowseDirectory("/sdcard".to_string()));
        let _ = self
            .intent_sender
            .send(AppIntent::LoadPackages(self.state.app_filter));
    }

    pub(super) fn on_switch_tab(&mut self, tab: i32) {
        if self.state.active_tab == 4 && tab != 4 {
            self.flush_pending_log_filter_history();
        }
        self.state.active_tab = tab;
        if tab == 6 {
            self.load_performance_packages();
            self.start_performance();
        } else {
            self.stop_performance();
        }
        if self.state.online_device().is_none() {
            return;
        }
        if tab == 2 && self.state.file_list.is_empty() {
            let path = self.state.current_dir.clone();
            let _ = self.intent_sender.send(AppIntent::BrowseDirectory(path));
        } else if tab == 3 && self.state.app_list.is_empty() {
            let filter = self.state.app_filter;
            let _ = self.intent_sender.send(AppIntent::LoadPackages(filter));
        } else if tab == 4 && !self.state.is_logcat_streaming {
            let _ = self.intent_sender.send(AppIntent::StartLogcatStream);
        }
    }

    // ========== 无线调试 ==========
    pub(super) fn on_wireless_connect(&mut self, address: String) {
        let address = address.trim().to_string();
        if address.is_empty() {
            self.state.status_message = "请输入无线调试地址 (ip:port)".into();
            return;
        }
        if let Err(error) = self.update_wireless_history(|history| {
            history.retain(|item| item != &address);
            history.insert(0, address.clone());
            history.truncate(8);
        }) {
            tracing::warn!("保存无线连接历史失败: {error}");
        }
        if !address.contains(':') {
            self.state.status_message = format!("地址需包含端口，例如 {}:5555", address);
            return;
        }
        self.state.is_busy = true;
        self.state.status_message = format!("正在连接无线设备 {}...", address);
        let usecases = Arc::clone(&self.device_usecases);
        let tx = self.intent_sender.clone();
        tokio::spawn(connect_wireless(usecases, tx, address));
    }

    pub(super) fn on_wireless_disconnect(&mut self, address: String) {
        let address = address.trim().to_string();
        if address.is_empty() {
            self.state.status_message = "请输入要断开的无线地址 (IP:端口)".into();
            return;
        }
        if !super::remote_devices::is_remote_address(&address) {
            self.state.status_message = "仅支持断开无线设备地址（IP:端口）".into();
            return;
        }
        self.state.is_busy = true;
        self.state.status_message = format!("正在断开 {address}...");
        let usecases = Arc::clone(&self.device_usecases);
        let tx = self.intent_sender.clone();
        tokio::spawn(async move {
            let message = match usecases.disconnect_remote(&address).await {
                Ok(text) => format!("已断开: {}", text.trim()),
                Err(e) => format!("断开失败: {}", e),
            };
            let _ = tx.send(AppIntent::SetStatusMessage {
                message,
                is_busy: false,
            });
            let _ = tx.send(AppIntent::RefreshDevices);
        });
    }

    pub(super) fn on_disconnect_current_device(&mut self) {
        if self.state.is_busy {
            return;
        }
        let Some(device) = self.state.current_device() else {
            self.state.status_message = "当前没有可断开的设备".into();
            return;
        };
        if device.is_usb {
            self.state.status_message = "USB 设备不支持通过 ADB 断开，请断开数据线".into();
            return;
        }
        if !super::remote_devices::is_remote_device(device) {
            self.state.status_message = "当前设备不是可断开的无线地址".into();
            return;
        }
        self.on_wireless_disconnect(device.serial.clone());
    }

    pub(super) fn on_remove_wireless_history(&mut self, address: String) {
        if let Err(error) = self.update_wireless_history(|history| {
            history.retain(|item| item != &address);
        }) {
            self.state.status_message = format!("删除最近连接记录失败: {error}");
        }
    }

    fn update_wireless_history(
        &mut self,
        change: impl FnOnce(&mut Vec<String>),
    ) -> std::io::Result<()> {
        if let Some(path) = &self.config_path {
            let config = crate::app_config::try_update_at(path, |config| {
                change(&mut config.wireless_history);
            })?;
            self.state.wireless_history = config.wireless_history;
        } else {
            change(&mut self.state.wireless_history);
        }
        Ok(())
    }

    pub(super) fn on_enable_wireless_mode(&mut self) {
        let Some(device) = self.state.current_device().cloned() else {
            self.state.status_message = "请先连接并选择一台 USB 设备".into();
            return;
        };
        let wifi_ip = self
            .state
            .selected_device_detail
            .as_ref()
            .filter(|detail| detail.serial == device.serial)
            .and_then(|detail| detail.wifi_ip.clone());
        let Some(wifi_ip) = wifi_ip else {
            self.state.status_message = "无法获取设备 Wi-Fi IP，请确认设备与电脑在同一网络".into();
            return;
        };

        self.state.is_busy = true;
        self.state.status_message = "正在切换设备到 TCP 无线模式...".into();
        let usecases = Arc::clone(&self.device_usecases);
        let tx = self.intent_sender.clone();
        let serial = device.serial.clone();
        tokio::spawn(async move {
            let result = usecases.enable_wireless(&serial, 5555).await;
            match result {
                Ok(_) => {
                    // adbd 重启需要几秒才能接受连接
                    tokio::time::sleep(Duration::from_secs(3)).await;
                    let address = format!("{}:5555", wifi_ip);
                    connect_wireless(usecases, tx, address).await;
                }
                Err(e) => {
                    let _ = tx.send(AppIntent::SetStatusMessage {
                        message: format!("切换无线模式失败: {}", e),
                        is_busy: false,
                    });
                }
            }
        });
    }

    // ========== 快捷工具 ==========
    pub(super) fn on_capture_screenshot(&mut self) {
        let serial = self.state.current_serial();
        if serial == "未连接" {
            return;
        }
        let Some(path) = tool_output_path(&serial, "screenshot", "png") else {
            self.state.status_message = "无法确定保存目录".into();
            return;
        };
        self.state.is_busy = true;
        self.state.status_message = "正在截取设备屏幕...".into();
        let usecases = Arc::clone(&self.device_usecases);
        let tx = self.intent_sender.clone();
        tokio::spawn(async move {
            let (_, stop_rx) = tokio::sync::watch::channel(false);
            let message = match usecases
                .exec_to_file(&serial, "screencap -p", &path, stop_rx)
                .await
            {
                Ok(0) => "截图失败: 设备未返回数据".to_string(),
                Ok(bytes) => format!("截图已保存: {:?} ({:.1} KB)", path, bytes as f64 / 1024.0),
                Err(e) => format!("截图失败: {}", e),
            };
            let _ = tx.send(AppIntent::SetStatusMessage {
                message,
                is_busy: false,
            });
        });
    }

    pub(super) fn on_capture_bugreport(&mut self) {
        let serial = self.state.current_serial();
        if serial == "未连接" {
            return;
        }
        let Some(path) = tool_output_path(&serial, "bugreport", "zip") else {
            self.state.status_message = "无法确定保存目录".into();
            return;
        };
        self.state.is_busy = true;
        self.state.status_message =
            "正在生成 Bug 报告，通常需要 1~2 分钟，请保持设备连接...".into();
        let usecases = Arc::clone(&self.device_usecases);
        let tx = self.intent_sender.clone();
        tokio::spawn(async move {
            let (_, stop_rx) = tokio::sync::watch::channel(false);
            let message = match usecases
                .exec_to_file(&serial, "bugreportz -s", &path, stop_rx)
                .await
            {
                Ok(bytes) if bytes > 0 => format!(
                    "Bug 报告已保存: {:?} ({:.1} MB)",
                    path,
                    bytes as f64 / 1048576.0
                ),
                Ok(_) => {
                    "Bug 报告生成失败: 设备未返回数据（可能系统不支持 bugreportz -s）".to_string()
                }
                Err(e) => format!("Bug 报告生成失败: {}", e),
            };
            let _ = tx.send(AppIntent::SetStatusMessage {
                message,
                is_busy: false,
            });
        });
    }
}

/// 快捷工具产物的本地保存路径: ~/Downloads/Ikaros/
pub(super) fn tool_output_path(serial: &str, kind: &str, ext: &str) -> Option<std::path::PathBuf> {
    let home = std::env::var_os("HOME")?;
    let mut path = std::path::PathBuf::from(home);
    path.push("Downloads/Ikaros");
    std::fs::create_dir_all(&path).ok()?;
    let safe_serial: String = serial
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '.' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    path.push(format!(
        "ikaros-{}-{}-{}.{}",
        kind,
        safe_serial,
        timestamp(),
        ext
    ));
    Some(path)
}

fn timestamp() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    // 以本地时间近似展示（不做完整时区换算，仅用于文件名唯一性）
    format!("{}", now)
}

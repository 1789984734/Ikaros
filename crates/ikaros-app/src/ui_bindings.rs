use crate::{mvi::AppIntent, scrcpy_ui, App, AppWindow};
use ikaros_domain::{AppFilterType, LogLevel};
use slint::{ComponentHandle, SharedString};
use tokio::sync::mpsc::UnboundedSender;

/// 将所有 Slint 回调绑定到 MVI Intent 派发通道（按功能区拆分，main.rs 只负责装配与状态投影）
pub fn bind_all(app: &AppWindow, tx: UnboundedSender<AppIntent>) {
    let app_weak = app.as_weak();
    app.global::<App>()
        .on_build_number_suffix(build_number_suffix);
    // 终端命令历史（仅保存在本会话内存中）
    let shell_history: std::rc::Rc<std::cell::RefCell<Vec<SharedString>>> = Default::default();
    let shell_cursor: std::rc::Rc<std::cell::Cell<usize>> = Default::default();

    // 5. 绑定 Slint 回调到 MVI Intent 派发通道
    {
        let tx = tx.clone();
        app.global::<App>().on_stop_adb_service(move || {
            let _ = tx.send(AppIntent::StopAdbService);
        });
    }
    {
        let tx = tx.clone();
        app.global::<App>().on_restart_adb_service(move || {
            let _ = tx.send(AppIntent::RestartAdbService);
        });
    }
    {
        let tx = tx.clone();
        app.global::<App>().on_refresh_devices(move || {
            let _ = tx.send(AppIntent::RefreshDevices);
        });
    }

    {
        let tx = tx.clone();
        app.global::<App>().on_select_device(move |index| {
            let _ = tx.send(AppIntent::SelectDevice(index as usize));
        });
    }

    {
        let tx = tx.clone();
        app.global::<App>().on_switch_tab(move |tab| {
            let _ = tx.send(AppIntent::SwitchTab(tab));
        });
    }

    {
        let tx = tx.clone();
        let shell_history = shell_history.clone();
        let shell_cursor = shell_cursor.clone();
        app.global::<App>().on_execute_shell(move |cmd| {
            // 记录命令历史供上下键翻阅
            let cmd = cmd.trim();
            if !cmd.is_empty() {
                shell_history.borrow_mut().push(cmd.into());
                shell_cursor.set(shell_history.borrow().len());
            }
            let _ = tx.send(AppIntent::ExecuteShell(cmd.to_string()));
        });
    }

    {
        let tx = tx.clone();
        app.global::<App>().on_interrupt_shell(move || {
            let _ = tx.send(AppIntent::InterruptShell);
        });
    }

    {
        let ui_handle = app_weak.clone();
        let shell_history = shell_history.clone();
        let shell_cursor = shell_cursor.clone();
        app.global::<App>().on_shell_history_up(move || {
            let Some(ui) = ui_handle.upgrade() else {
                return;
            };
            let items = shell_history.borrow();
            if items.is_empty() {
                return;
            }
            let index = shell_cursor.get().min(items.len()).saturating_sub(1);
            shell_cursor.set(index);
            ui.global::<App>()
                .set_shell_input_text(items[index].clone());
        });
    }
    {
        let ui_handle = app_weak.clone();
        let shell_history = shell_history.clone();
        let shell_cursor = shell_cursor.clone();
        app.global::<App>().on_shell_history_down(move || {
            let Some(ui) = ui_handle.upgrade() else {
                return;
            };
            let index = (shell_cursor.get() + 1).min(shell_history.borrow().len());
            shell_cursor.set(index);
            let text = shell_history
                .borrow()
                .get(index)
                .cloned()
                .unwrap_or_default();
            ui.global::<App>().set_shell_input_text(text);
        });
    }

    // 投屏相关交互: 一键启动时从 UI 读取可视化参数与自定义参数
    {
        let tx = tx.clone();
        let ui_handle = app_weak.clone();
        app.global::<App>().on_start_mirroring(move || {
            if let Some(ui) = ui_handle.upgrade() {
                let app = ui.global::<App>();
                let serial = app.get_current_serial().to_string();
                let options = scrcpy_ui::current_preferences(&ui).launch_options();
                let _ = tx.send(AppIntent::StartMirroring { serial, options });
            }
        });
    }

    {
        let tx = tx.clone();
        let ui_handle = app_weak.clone();
        app.global::<App>().on_stop_mirroring(move || {
            if let Some(ui) = ui_handle.upgrade() {
                let serial = ui.global::<App>().get_current_serial().to_string();
                let _ = tx.send(AppIntent::StopMirroring { serial });
            }
        });
    }

    // 应用管理器交互
    {
        let tx = tx.clone();
        app.global::<App>().on_search_apps(move |query| {
            let _ = tx.send(AppIntent::SetAppSearchQuery(query.to_string()));
        });
    }

    {
        let tx = tx.clone();
        app.global::<App>().on_filter_apps(move |idx| {
            let filter = match idx {
                1 => AppFilterType::System,
                2 => AppFilterType::ThirdParty,
                _ => AppFilterType::All,
            };
            let _ = tx.send(AppIntent::LoadPackages(filter));
        });
    }

    {
        let tx = tx.clone();
        let ui_handle = app_weak.clone();
        app.global::<App>().on_refresh_apps(move || {
            if let Some(ui) = ui_handle.upgrade() {
                let filter = match ui.global::<App>().get_app_filter_tab() {
                    1 => AppFilterType::System,
                    2 => AppFilterType::ThirdParty,
                    _ => AppFilterType::All,
                };
                let _ = tx.send(AppIntent::LoadPackages(filter));
            }
        });
    }

    {
        let tx = tx.clone();
        app.global::<App>().on_launch_app(move |pkg| {
            let _ = tx.send(AppIntent::LaunchApp(pkg.to_string()));
        });
    }

    {
        let tx = tx.clone();
        app.global::<App>().on_stop_app(move |pkg| {
            let _ = tx.send(AppIntent::StopApp(pkg.to_string()));
        });
    }

    {
        let tx = tx.clone();
        app.global::<App>().on_clear_app(move |pkg| {
            let _ = tx.send(AppIntent::ClearAppData(pkg.to_string()));
        });
    }

    {
        let tx = tx.clone();
        app.global::<App>().on_uninstall_app(move |pkg| {
            let _ = tx.send(AppIntent::UninstallApp(pkg.to_string()));
        });
    }

    {
        let tx = tx.clone();
        app.global::<App>().on_extract_apk(move |remote_path, pkg| {
            let _ = tx.send(AppIntent::ExtractApk {
                remote_apk_path: remote_path.to_string(),
                package_name: pkg.to_string(),
            });
        });
    }

    {
        let tx = tx.clone();
        app.global::<App>().on_cancel_apk_installs(move || {
            let _ = tx.send(AppIntent::CancelApkInstalls);
        });
    }

    {
        let tx = tx.clone();
        app.global::<App>().on_dismiss_apk_install_panel(move || {
            let _ = tx.send(AppIntent::DismissApkInstallPanel);
        });
    }

    // Logcat 日志交互
    {
        let tx = tx.clone();
        app.global::<App>().on_set_log_recording(move |enabled| {
            let _ = tx.send(AppIntent::SetLogRecording(enabled));
        });
    }

    {
        let tx = tx.clone();
        app.global::<App>()
            .on_open_log_recording_directory(move || {
                let _ = tx.send(AppIntent::OpenLogRecordingDirectory);
            });
    }

    {
        let tx = tx.clone();
        let ui_handle = app_weak.clone();
        app.global::<App>().on_toggle_logcat(move || {
            if let Some(ui) = ui_handle.upgrade() {
                if ui.global::<App>().get_is_logcat_active() {
                    let _ = tx.send(AppIntent::StopLogcatStream);
                } else {
                    let _ = tx.send(AppIntent::StartLogcatStream);
                }
            }
        });
    }

    {
        let tx = tx.clone();
        app.global::<App>().on_clear_logcat_view(move || {
            let _ = tx.send(AppIntent::ClearLogs);
        });
    }

    {
        let tx = tx.clone();
        app.global::<App>().on_filter_log_level(move |idx| {
            let level = match idx {
                1 => Some(LogLevel::Verbose),
                2 => Some(LogLevel::Debug),
                3 => Some(LogLevel::Info),
                4 => Some(LogLevel::Warn),
                5 => Some(LogLevel::Error),
                _ => None,
            };
            let _ = tx.send(AppIntent::SetLogLevelFilter(level));
        });
    }

    {
        let tx = tx.clone();
        app.global::<App>().on_search_logs(move |query| {
            let _ = tx.send(AppIntent::SetLogSearchQuery(query.to_string()));
        });
    }

    {
        let tx = tx.clone();
        app.global::<App>().on_add_log_filter(move |field, value| {
            let _ = tx.send(AppIntent::AddLogFilter {
                field: field.to_string(),
                value: value.to_string(),
            });
        });
    }

    // 拖拽 APK / APKM 释放安装交互由 apk_drag 模块直接接入原生窗口事件, 不经过 Slint 回调

    // 无线调试
    {
        let tx = tx.clone();
        app.global::<App>().on_wireless_connect(move |address| {
            let _ = tx.send(AppIntent::WirelessConnect(address.to_string()));
        });
    }
    {
        let tx = tx.clone();
        app.global::<App>().on_wireless_disconnect(move |address| {
            let _ = tx.send(AppIntent::WirelessDisconnect(address.to_string()));
        });
    }
    {
        let tx = tx.clone();
        app.global::<App>().on_disconnect_current_device(move || {
            let _ = tx.send(AppIntent::DisconnectCurrentDevice);
        });
    }
    {
        let tx = tx.clone();
        app.global::<App>()
            .on_remove_wireless_history(move |address| {
                let _ = tx.send(AppIntent::RemoveWirelessHistory(address.to_string()));
            });
    }
    {
        let tx = tx.clone();
        let ui_handle = app_weak.clone();
        app.global::<App>().on_enable_wireless_mode(move || {
            // 立即用概览页已知的 Wi-Fi IP 预填地址框，切换成功后即可直接连接
            if let Some(ui) = ui_handle.upgrade() {
                if let Some(ip) = parse_wifi_ip(ui.global::<App>().get_device_wifi_ip().as_str()) {
                    ui.global::<App>()
                        .set_wireless_address(format!("{ip}:5555").into());
                }
            }
            let _ = tx.send(AppIntent::EnableWirelessMode);
        });
    }

    // 快捷工具与导出
    {
        let tx = tx.clone();
        app.global::<App>().on_capture_screenshot(move || {
            let _ = tx.send(AppIntent::CaptureScreenshot);
        });
    }
    {
        let tx = tx.clone();
        app.global::<App>().on_start_screen_recording(move || {
            let _ = tx.send(AppIntent::StartScreenRecording);
        });
    }
    {
        let tx = tx.clone();
        app.global::<App>().on_stop_screen_recording(move || {
            let _ = tx.send(AppIntent::StopScreenRecording);
        });
    }
    {
        let tx = tx.clone();
        app.global::<App>().on_capture_bugreport(move || {
            let _ = tx.send(AppIntent::CaptureBugreport);
        });
    }
    {
        let tx = tx.clone();
        app.global::<App>().on_export_performance_csv(move || {
            let _ = tx.send(AppIntent::ExportPerformanceCsv);
        });
    }
    {
        let tx = tx.clone();
        app.global::<App>().on_export_filtered_logs(move || {
            let _ = tx.send(AppIntent::ExportFilteredLogs);
        });
    }

    // 文件管理器右键操作
    {
        let tx = tx.clone();
        app.global::<App>().on_confirm_delete_file(move |path| {
            let _ = tx.send(AppIntent::DeleteRemoteFile(path.to_string()));
        });
    }
    {
        let tx = tx.clone();
        app.global::<App>()
            .on_rename_file(move |old_path, new_name| {
                let _ = tx.send(AppIntent::RenameRemoteFile {
                    old_path: old_path.to_string(),
                    new_name: new_name.to_string(),
                });
            });
    }
    {
        let tx = tx.clone();
        app.global::<App>().on_create_directory(move |name| {
            let _ = tx.send(AppIntent::CreateRemoteDirectory(name.to_string()));
        });
    }
    {
        let tx = tx.clone();
        app.global::<App>().on_cancel_transfer(move || {
            let _ = tx.send(AppIntent::CancelTransfer);
        });
    }

    {
        let tx = tx.clone();
        app.global::<App>().on_copy_clipboard(move |text| {
            copy_to_clipboard(&tx, text.as_str(), format!("已复制到剪贴板: {text}"));
        });
    }
    app.global::<App>().on_copy_device_identifiers(move |text| {
        copy_to_clipboard(&tx, text.as_str(), "已复制三项设备标识".into());
    });
}

fn build_number_suffix(value: SharedString, count: i32) -> SharedString {
    let start = value
        .char_indices()
        .rev()
        .nth(count.max(1) as usize - 1)
        .map_or(0, |(index, _)| index);
    value[start..].into()
}

fn copy_to_clipboard(tx: &UnboundedSender<AppIntent>, text: &str, success_message: String) {
    if text.is_empty() || text == "未知" {
        return;
    }
    let message = match arboard::Clipboard::new().and_then(|mut clipboard| clipboard.set_text(text))
    {
        Ok(()) => success_message,
        Err(error) => {
            tracing::warn!("写入系统剪贴板失败: {error}");
            format!("写入系统剪贴板失败: {error}")
        }
    };
    let _ = tx.send(AppIntent::SetStatusMessage {
        message,
        is_busy: false,
    });
}

/// 解析概览页展示的 Wi-Fi IP 文本，占位文本（如 "-"、"无法获取"）返回 None
fn parse_wifi_ip(text: &str) -> Option<std::net::Ipv4Addr> {
    text.trim().parse::<std::net::Ipv4Addr>().ok()
}

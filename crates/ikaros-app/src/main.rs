#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use slint::{Color, Model, ModelRc, VecModel};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{mpsc, watch};
use tracing::{info, Level};
use tracing_subscriber::FmtSubscriber;

use ikaros_adb::AdbClient;
use ikaros_domain::{AppFilterType, LogLevel};
use ikaros_usecase::{AppUseCases, DeviceUseCases, FileUseCases, LogcatUseCases};

#[cfg(any(target_os = "macos", target_os = "windows"))]
mod apk_drag;
mod apk_install_ui;
mod app_config;
mod appearance_ui;
#[cfg(test)]
mod device_ui_tests;
mod file_ui;
mod font_ui;
mod glass_ui;
mod log_filter;
mod log_json;
mod log_json_ui;
mod log_search_ui;
mod log_selection_ui;
#[cfg(target_os = "macos")]
mod macos_glass;
#[cfg(target_os = "macos")]
mod macos_menu;
#[cfg(target_os = "macos")]
mod macos_window;
mod mvi;
mod performance_ui;
mod scrcpy;
mod scrcpy_parameters;
mod scrcpy_process;
mod scrcpy_recovery;
mod scrcpy_tags;
mod scrcpy_ui;
mod ui_bindings;
#[cfg(target_os = "windows")]
mod windows_backdrop;
use mvi::{AppIntent, AppStore, AppViewState};

slint::include_modules!();

/// 查找可执行文件同级或资源目录下的内置工具目录 (如 tools/scrcpy, scrcpy, tools 等)
fn find_bundled_tool_dir() -> Option<PathBuf> {
    let exe_path = std::env::current_exe().ok()?;
    let exe_dir = exe_path.parent()?;

    let candidates = [
        exe_dir.join("tools/scrcpy"),
        exe_dir.join("scrcpy"),
        exe_dir.join("tools"),
        // macOS App Bundle 内 Contents/Resources/tools/scrcpy
        exe_dir.join("../Resources/tools/scrcpy"),
        exe_dir.join("../Resources/tools"),
        exe_dir.to_path_buf(),
    ];

    for candidate in candidates {
        if candidate.is_dir() {
            // 只要目录下存在 scrcpy(.exe) 或 adb(.exe)，即认定为工具目录
            if candidate.join("scrcpy.exe").is_file()
                || candidate.join("scrcpy").is_file()
                || candidate.join("adb.exe").is_file()
                || candidate.join("adb").is_file()
            {
                return Some(candidate);
            }
        }
    }
    None
}

/// 自动探测 scrcpy 可执行路径 (内置目录优先，其次探测系统 PATH)
fn find_default_scrcpy_path() -> Option<String> {
    if let Some(tool_dir) = find_bundled_tool_dir() {
        if tool_dir.join("scrcpy.exe").is_file() {
            return Some(tool_dir.join("scrcpy.exe").to_string_lossy().to_string());
        }
        if tool_dir.join("scrcpy").is_file() {
            return Some(tool_dir.join("scrcpy").to_string_lossy().to_string());
        }
        return Some(tool_dir.to_string_lossy().to_string());
    }

    // 探测系统 PATH 中是否存在 scrcpy
    #[cfg(target_os = "windows")]
    let exe_name = "scrcpy.exe";
    #[cfg(not(target_os = "windows"))]
    let exe_name = "scrcpy";

    if let Ok(path) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path) {
            let candidate = dir.join(exe_name);
            if candidate.is_file() {
                return Some(candidate.to_string_lossy().to_string());
            }
        }
    }
    None
}

/// 确保 GUI 环境下的 PATH 包含内置工具目录及常见 Android SDK / 系统工具目录
fn ensure_environment_path() {
    let current_paths: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();

    let mut new_paths = Vec::new();

    // 1. 内置工具目录最高优先级（保证自带的 adb/scrcpy 优先被调用，防止版本冲突）
    if let Some(bundled) = find_bundled_tool_dir() {
        if !current_paths.contains(&bundled) {
            new_paths.push(bundled);
        }
    }

    // 2. 跨平台探测常见的系统及 SDK 安装目录
    #[cfg(target_os = "windows")]
    {
        let local_app_data = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
        let user_profile = std::env::var_os("USERPROFILE").map(PathBuf::from);
        let program_files = std::env::var_os("ProgramFiles").map(PathBuf::from);

        let candidate_dirs = [
            local_app_data
                .as_ref()
                .map(|p| p.join("Android/Sdk/platform-tools")),
            user_profile
                .as_ref()
                .map(|p| p.join("AppData/Local/Android/Sdk/platform-tools")),
            program_files
                .as_ref()
                .map(|p| p.join("Android/platform-tools")),
        ];

        for dir in candidate_dirs.into_iter().flatten() {
            if dir.exists() && !current_paths.contains(&dir) && !new_paths.contains(&dir) {
                new_paths.push(dir);
            }
        }
    }

    #[cfg(not(target_os = "windows"))]
    {
        let home = std::env::var("HOME").unwrap_or_default();
        let candidate_dirs = [
            format!("{}/Library/Android/sdk/platform-tools", home),
            format!("{}/.cargo/bin", home),
            "/opt/homebrew/bin".to_string(),
            "/usr/local/bin".to_string(),
            "/usr/bin".to_string(),
            "/bin".to_string(),
        ];
        for dir_str in candidate_dirs {
            let dir = PathBuf::from(dir_str);
            if dir.exists() && !current_paths.contains(&dir) && !new_paths.contains(&dir) {
                new_paths.push(dir);
            }
        }
    }

    // 拼装并注入新的 PATH
    new_paths.extend(current_paths);
    if let Ok(joined) = std::env::join_paths(new_paths) {
        std::env::set_var("PATH", joined);
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // 0. 环境变量预处理，保证 GUI 点击启动时可顺利定位 adb
    ensure_environment_path();

    // 1. 初始化终端日志追踪
    let subscriber = FmtSubscriber::builder()
        .with_max_level(Level::INFO)
        .finish();
    let _ = tracing::subscriber::set_global_default(subscriber);
    info!("启动 Ikaros Android 管理平台 (Clean Architecture + MVI)...");

    // 2. 组装整洁架构依赖图 (Clean Architecture Dependency Injection)
    let adb_repo = Arc::new(AdbClient::default());
    let device_usecases = Arc::new(DeviceUseCases::new(adb_repo.clone()));
    let file_usecases = Arc::new(FileUseCases::new(adb_repo.clone()));
    let app_usecases = Arc::new(AppUseCases::new(adb_repo.clone()));
    let logcat_usecases = Arc::new(LogcatUseCases::new(adb_repo.clone()));

    // 3. 构建 MVI 意图事件总线
    let (intent_tx, intent_rx) = mpsc::unbounded_channel::<AppIntent>();
    let store = AppStore::new(
        device_usecases.clone(),
        file_usecases.clone(),
        app_usecases.clone(),
        logcat_usecases.clone(),
        intent_tx.clone(),
        mvi::log_recording_directory(),
        Arc::new(ikaros_usecase::PerformanceUseCases::new(adb_repo.clone())),
    )
    .with_config_path(app_config::config_file_path());

    // 4. 初始化 Slint UI 窗口
    #[cfg(target_os = "macos")]
    let _native_menu = macos_menu::init()?;
    let app = AppWindow::new()?;
    app.global::<App>()
        .set_app_version(env!("CARGO_PKG_VERSION").into());
    #[cfg(target_os = "macos")]
    macos_window::bind(&app, apk_drag::handler(&app, intent_tx.clone()));
    #[cfg(target_os = "windows")]
    windows_backdrop::bind(&app, apk_drag::handler(&app, intent_tx.clone()));
    let app_weak = app.as_weak();
    // 在首帧前恢复外观和外部 scrcpy 路径。
    let flush_glass = {
        let config = app_config::load();
        appearance_ui::bind(&app, &config, app_config::config_file_path());
        font_ui::bind(&app, &config);
        let flush = glass_ui::bind(&app, &config, app_config::config_file_path());
        let scrcpy_path = config
            .scrcpy_path
            .filter(|p| !p.trim().is_empty() && Path::new(p).exists())
            .or_else(find_default_scrcpy_path);
        if let Some(path) = scrcpy_path {
            app.global::<App>().set_scrcpy_path(path.into());
        }
        flush
    };
    performance_ui::bind(&app, intent_tx.clone());
    file_ui::bind(&app, intent_tx.clone());
    log_search_ui::bind(&app, intent_tx.clone());
    log_selection_ui::bind(&app);
    log_json_ui::bind(&app);
    scrcpy_ui::bind(&app);

    // 5. 绑定 Slint 回调到 MVI Intent 派发通道（实现在 ui_bindings.rs）
    ui_bindings::bind_all(&app, intent_tx.clone());

    // 6. 启动后台单向数据流 (MVI Loop)
    let _state_timer = start_state_loop(store, intent_rx, app_weak.clone());

    // 7. 启动设备热插拔自动监听 (host:track-devices)；adb server 重启导致流断开后自动重连
    {
        let usecases = device_usecases.clone();
        let tx = intent_tx.clone();
        tokio::spawn(async move {
            let mut announce_disconnected = false;
            loop {
                let (device_stream_tx, mut device_stream_rx) = mpsc::unbounded_channel();
                let uc = usecases.clone();
                tokio::spawn(async move {
                    let _ = uc.track_devices(device_stream_tx).await;
                });

                while let Some(devices) = device_stream_rx.recv().await {
                    if announce_disconnected {
                        announce_disconnected = false;
                        let _ = tx.send(AppIntent::SetStatusMessage {
                            message: "设备监听已恢复".into(),
                            is_busy: false,
                        });
                    }
                    let _ = tx.send(AppIntent::DevicesUpdated(devices));
                }

                if !announce_disconnected {
                    announce_disconnected = true;
                    let _ = tx.send(AppIntent::SetStatusMessage {
                        message: "ADB 设备监听已断开，正在自动重连...".into(),
                        is_busy: false,
                    });
                }
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
        });
    }

    // 8. 触发初始加载
    let _ = intent_tx.send(AppIntent::RefreshDevices);

    // 9. 启动 Slint 主事件循环
    let result = app.run();
    flush_glass();
    result?;

    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SnapshotChannel {
    Main,
    Log,
    Performance,
    ShellOutput,
    Transfer,
}

/// 按更新频率归类快照刷新通道：仅终端流式增量输出走独立通道，命令结束走主通道以同步状态栏与忙碌态
fn snapshot_channel(intent: &AppIntent) -> SnapshotChannel {
    match intent {
        AppIntent::PerformanceSampled { .. } => SnapshotChannel::Performance,
        AppIntent::ShellOutputReceived(_) => SnapshotChannel::ShellOutput,
        AppIntent::TransferProgressUpdated(_) => SnapshotChannel::Transfer,
        AppIntent::LogEntriesReceived { .. } => SnapshotChannel::Log,
        _ => SnapshotChannel::Main,
    }
}

/// Keep only the latest snapshot; log bursts must never queue work on the UI thread.
fn start_state_loop(
    mut store: AppStore,
    mut intents: mpsc::UnboundedReceiver<AppIntent>,
    ui: slint::Weak<AppWindow>,
) -> slint::Timer {
    let (snapshots, mut latest) =
        watch::channel((0_u64, 0_u64, 0_u64, 0_u64, 0_u64, store.state.clone()));
    tokio::spawn(async move {
        let mut revision = 0_u64;
        let mut log_revision = 0_u64;
        let mut performance_revision = 0_u64;
        let mut shell_revision = 0_u64;
        let mut transfer_revision = 0_u64;
        while let Some(intent) = intents.recv().await {
            match snapshot_channel(&intent) {
                SnapshotChannel::Performance => {
                    performance_revision = performance_revision.wrapping_add(1);
                }
                SnapshotChannel::ShellOutput => {
                    shell_revision = shell_revision.wrapping_add(1);
                }
                SnapshotChannel::Transfer => {
                    transfer_revision = transfer_revision.wrapping_add(1);
                }
                SnapshotChannel::Log => {
                    log_revision = log_revision.wrapping_add(1);
                }
                SnapshotChannel::Main => {
                    revision = revision.wrapping_add(1);
                }
            }
            store.dispatch(intent).await;
            snapshots.send_replace((
                revision,
                log_revision,
                performance_revision,
                shell_revision,
                transfer_revision,
                store.state.clone(),
            ));
        }
    });

    let timer = slint::Timer::default();
    let mut applied_revision = None;
    let mut applied_log_revision = None;
    let mut applied_performance_revision = None;
    let mut applied_shell_revision = None;
    let mut applied_transfer_revision = None;
    timer.start(
        slint::TimerMode::Repeated,
        Duration::from_millis(100),
        move || {
            if !latest.has_changed().unwrap_or(false) {
                return;
            }
            let snapshot = latest.borrow_and_update();
            let (main_rev, log_rev, perf_rev, shell_rev, transfer_rev, state) = &*snapshot;
            let Some(ui) = ui.upgrade() else { return };
            if applied_revision != Some(*main_rev) {
                apply_state_to_ui(&ui, state);
                applied_revision = Some(*main_rev);
                applied_log_revision = Some(*log_rev);
                applied_performance_revision = Some(*perf_rev);
                applied_shell_revision = Some(*shell_rev);
                applied_transfer_revision = Some(*transfer_rev);
            } else if state.active_tab == 4 && applied_log_revision != Some(*log_rev) {
                apply_logcat_to_ui(&ui, state);
                applied_log_revision = Some(*log_rev);
            } else if state.active_tab == 6 && applied_performance_revision != Some(*perf_rev) {
                performance_ui::apply(&ui, state);
                applied_performance_revision = Some(*perf_rev);
            } else if state.active_tab == 5 && applied_shell_revision != Some(*shell_rev) {
                // 终端高频输出走独立通道，只刷新输出文本，避免整页重建
                ui.global::<App>()
                    .set_shell_output(state.shell_output.clone().into());
                ui.global::<App>().set_is_shell_busy(state.is_shell_busy);
                applied_shell_revision = Some(*shell_rev);
            } else if applied_transfer_revision != Some(*transfer_rev) {
                // 传输进度走独立通道，只刷两个属性，避免高频整页重建
                ui.global::<App>()
                    .set_file_transfer_percent(state.file_transfer_percent);
                ui.global::<App>()
                    .set_file_status_text(state.file_transfer_message.clone().into());
                applied_transfer_revision = Some(*transfer_rev);
            }
        },
    );
    timer
}

fn apply_logcat_to_ui(ui: &AppWindow, state: &AppViewState) {
    ui.global::<App>()
        .set_is_logcat_active(state.is_logcat_streaming);
    ui.global::<App>()
        .set_is_log_recording_enabled(state.is_log_recording_enabled);
    ui.global::<App>()
        .set_is_log_recording_busy(state.is_log_recording_busy);
    ui.global::<App>()
        .set_log_recording_message(state.log_recording_message.clone().into());
    ui.global::<App>()
        .set_log_recording_has_error(state.log_recording_has_error);
    ui.global::<App>()
        .set_log_recording_directory(state.log_recording_directory.clone().into());
    ui.global::<App>()
        .set_log_search_query(state.log_search_query.clone().into());
    ui.global::<App>()
        .set_log_search_sync_rev(state.log_search_sync_rev);
    let history: Vec<slint::SharedString> =
        state.log_filter_history.iter().map(Into::into).collect();
    if !ui
        .global::<App>()
        .get_log_filter_history()
        .iter()
        .eq(history.iter().cloned())
    {
        ui.global::<App>()
            .set_log_filter_history(ModelRc::from(std::rc::Rc::new(VecModel::from(history))));
    }
    let query = mvi::log_query::LogQuery::parse(&state.log_search_query);
    ui.global::<App>()
        .set_log_show_package(!query.has_positive_filter(log_filter::Field::Package));
    ui.global::<App>()
        .set_log_show_tag(!query.has_positive_filter(log_filter::Field::Tag));
    let level = match state.log_level_filter {
        None => 0,
        Some(LogLevel::Verbose) => 1,
        Some(LogLevel::Debug) => 2,
        Some(LogLevel::Info) => 3,
        Some(LogLevel::Warn) => 4,
        Some(LogLevel::Error) | Some(LogLevel::Fatal) => 5,
    };
    ui.global::<App>().set_log_level_selected(level);
    let items: Vec<LogItemData> = state
        .display_logs
        .iter()
        .map(|log| {
            let color = match log.level {
                LogLevel::Fatal | LogLevel::Error => Color::from_rgb_u8(255, 85, 85),
                LogLevel::Warn => Color::from_rgb_u8(255, 184, 108),
                LogLevel::Info => Color::from_rgb_u8(80, 250, 123),
                LogLevel::Debug => Color::from_rgb_u8(248, 248, 242),
                LogLevel::Verbose => Color::from_rgb_u8(98, 114, 164),
            };
            LogItemData {
                timestamp: log.timestamp.clone().into(),
                level: log.level.as_str().into(),
                tag: log.tag.clone().into(),
                package_name: log
                    .package_name
                    .clone()
                    .unwrap_or_else(|| {
                        log.process_name
                            .as_ref()
                            .map(|name| format!("— ({name})"))
                            .unwrap_or_else(|| "—".into())
                    })
                    .into(),
                package_filter: log.package_name.clone().unwrap_or_default().into(),
                message: log.message.clone().into(),
                level_color: color,
            }
        })
        .collect();
    ui.global::<App>()
        .invoke_update_log_entries(ModelRc::from(std::rc::Rc::new(VecModel::from(items))));
}

/// 将 MVI State 投影更新到 Slint UI 属性（公共状态 + 当前激活页；其余页在切回时由 SwitchTab 触发投影）
fn apply_state_to_ui(ui: &AppWindow, state: &AppViewState) {
    apply_common_state(ui, state);
    match state.active_tab {
        2 => file_ui::apply(ui, state),
        3 => apply_packages_to_ui(ui, state),
        4 => apply_logcat_to_ui(ui, state),
        6 => {
            performance_ui::apply_choices(ui, state);
            performance_ui::apply(ui, state);
        }
        _ => {}
    }
}

/// 避免无关状态变化重建侧栏列表、打断设备选择。
fn apply_device_list(ui: &AppWindow, state: &AppViewState) {
    let devices: Vec<DeviceItemData> = state
        .devices
        .iter()
        .map(|d| {
            let name = d.model.as_deref().unwrap_or(&d.serial);
            DeviceItemData {
                label: name.into(),
                online: d.status == ikaros_domain::DeviceStatus::Device,
                serial: d.serial.clone().into(),
            }
        })
        .collect();
    let app = ui.global::<App>();
    if !app.get_device_list().iter().eq(devices.iter().cloned()) {
        app.set_device_list(ModelRc::from(std::rc::Rc::new(VecModel::from(devices))));
    }
    app.set_selected_device_index(state.selected_device_idx as i32);
}

/// 跨页共享的设备、全局状态与终端输出。
fn apply_common_state(ui: &AppWindow, state: &AppViewState) {
    apply_device_list(ui, state);
    scrcpy_ui::select_device(
        ui,
        state.current_device().map(|device| device.serial.as_str()),
        app_config::load,
    );
    ui.global::<App>().set_is_busy(state.is_busy);
    ui.global::<App>()
        .set_is_screen_recording(state.screen_recording.is_some());
    ui.global::<App>().set_is_screen_recording_stopping(
        state
            .screen_recording
            .as_ref()
            .is_some_and(|recording| recording.is_stopping),
    );
    ui.global::<App>()
        .set_status_message(state.status_message.clone().into());
    ui.global::<App>()
        .set_shell_output(state.shell_output.clone().into());
    ui.global::<App>().set_is_shell_busy(state.is_shell_busy);
    ui.global::<App>().set_active_tab(state.active_tab);
    ui.global::<App>().set_is_mirroring(state.is_mirroring());
    ui.global::<App>()
        .set_mirroring_phase(state.mirroring_phase_code());
    ui.global::<App>()
        .set_mirroring_error(state.current_mirroring_error().into());
    ui.global::<App>()
        .set_scrcpy_using_fallback(state.is_using_h264_fallback());

    let app = ui.global::<App>();
    apk_install_ui::apply(ui, state);
    if !app
        .get_wireless_history()
        .iter()
        .eq(&state.wireless_history)
    {
        let history: Vec<slint::SharedString> =
            state.wireless_history.iter().map(Into::into).collect();
        app.set_wireless_history(ModelRc::from(std::rc::Rc::new(VecModel::from(history))));
    }

    apply_device_hardware_to_ui(ui, state);
}

/// 更新选中设备的硬件详情属性（概览与无线页共享）
pub(crate) fn apply_device_hardware_to_ui(ui: &AppWindow, state: &AppViewState) {
    let selected = state.current_device();
    if let Some(detail) = state
        .selected_device_detail
        .as_ref()
        .filter(|detail| selected.is_some_and(|device| device.serial == detail.serial))
    {
        let has_value = |value: &str| !value.trim().is_empty();
        let identifiers: Vec<String> = [
            ("IMEI1", detail.imei.as_deref().unwrap_or_default()),
            ("SN", detail.serial.as_str()),
            (
                "蓝牙 MAC",
                detail.bluetooth_mac.as_deref().unwrap_or_default(),
            ),
        ]
        .into_iter()
        .filter(|(_, value)| has_value(value))
        .map(|(label, value)| format!("{label}: {value}"))
        .collect();
        let can_copy = selected
            .is_some_and(|device| device.status == ikaros_domain::DeviceStatus::Device)
            && !identifiers.is_empty();
        ui.global::<App>()
            .set_device_identifiers_available(can_copy);
        ui.global::<App>()
            .set_device_identifiers_text(identifiers.join("\n").into());
        ui.global::<App>()
            .set_device_model(detail.model.clone().into());
        ui.global::<App>()
            .set_device_brand(detail.brand.clone().into());
        ui.global::<App>()
            .set_device_android_version(detail.android_version.clone().into());
        ui.global::<App>()
            .set_device_sdk(detail.sdk_api_level.to_string().into());
        ui.global::<App>()
            .set_device_resolution(detail.screen_resolution.clone().into());
        ui.global::<App>()
            .set_device_abi(detail.cpu_abi.clone().into());
        let battery_str = detail
            .battery_level
            .map(|l| format!("{}%", l))
            .unwrap_or_else(|| "未知".to_string());
        ui.global::<App>().set_device_battery(battery_str.into());
        let imei_str = detail.imei.as_deref().unwrap_or("未知");
        ui.global::<App>().set_device_imei(imei_str.into());
        ui.global::<App>()
            .set_device_imei2(detail.imei2.as_deref().unwrap_or_default().into());
        ui.global::<App>().set_device_wifi_ip(
            detail
                .wifi_ip
                .as_deref()
                .unwrap_or("未连接或无法获取")
                .into(),
        );
        ui.global::<App>()
            .set_device_wifi_mac(detail.wifi_mac.as_deref().unwrap_or("无法获取").into());
        ui.global::<App>()
            .set_device_bluetooth_mac(detail.bluetooth_mac.as_deref().unwrap_or("无法获取").into());
        let build_number = if detail.build_number.is_empty() {
            "未知"
        } else {
            &detail.build_number
        };
        ui.global::<App>()
            .set_device_build_number(build_number.into());
    } else {
        ui.global::<App>().set_device_identifiers_available(false);
        ui.global::<App>().set_device_identifiers_text("".into());
        ui.global::<App>().set_device_model("暂无选中设备".into());
        ui.global::<App>().set_device_brand("-".into());
        ui.global::<App>().set_device_android_version("-".into());
        ui.global::<App>().set_device_sdk("-".into());
        ui.global::<App>().set_device_resolution("-".into());
        ui.global::<App>().set_device_abi("-".into());
        ui.global::<App>().set_device_battery("-".into());
        ui.global::<App>().set_device_imei("-".into());
        ui.global::<App>().set_device_imei2("".into());
        ui.global::<App>().set_device_wifi_ip("-".into());
        ui.global::<App>().set_device_wifi_mac("-".into());
        ui.global::<App>().set_device_bluetooth_mac("-".into());
        ui.global::<App>().set_device_build_number("-".into());
    }
}

/// 应用包列表的投影（含搜索过滤与图标加载）
fn apply_packages_to_ui(ui: &AppWindow, state: &AppViewState) {
    let filter_idx = match state.app_filter {
        AppFilterType::All => 0,
        AppFilterType::System => 1,
        AppFilterType::ThirdParty => 2,
    };
    ui.global::<App>().set_app_filter_tab(filter_idx);
    ui.global::<App>()
        .set_app_search_query(state.app_search_query.clone().into());

    let app_query = state.app_search_query.trim().to_lowercase();
    let app_items_vec: Vec<AppItemData> = state
        .app_list
        .iter()
        .filter(|app| {
            app_query.is_empty()
                || app.app_name.to_lowercase().contains(&app_query)
                || app.package_name.to_lowercase().contains(&app_query)
        })
        .map(|app| {
            let icon = app
                .icon_path
                .as_deref()
                .and_then(|path| slint::Image::load_from_path(path).ok());
            AppItemData {
                app_name: app.app_name.clone().into(),
                has_icon: icon.is_some(),
                icon: icon.unwrap_or_default(),
                package_name: app.package_name.clone().into(),
                version_name: if app.version_name.is_empty() {
                    "未知".into()
                } else {
                    app.version_name.clone().into()
                },
                version_code: app.version_code.clone().into(),
                is_system: app.is_system,
                apk_path: app.apk_path.clone().into(),
            }
        })
        .collect();
    let app_status = if app_query.is_empty() {
        state.app_status_message.clone()
    } else {
        format!(
            "匹配 {} / {} 个应用",
            app_items_vec.len(),
            state.app_list.len()
        )
    };
    ui.global::<App>().set_app_status_text(app_status.into());
    let app_model = std::rc::Rc::new(VecModel::from(app_items_vec));
    ui.global::<App>().set_app_items(ModelRc::from(app_model));
}

#[cfg(test)]
mod tests {
    use super::*;
    use ikaros_domain::TransferProgress;

    #[test]
    fn snapshot_channel_routes_terminal_finish_through_main_channel() {
        assert_eq!(
            snapshot_channel(&AppIntent::ShellOutputReceived("ok\n".into())),
            SnapshotChannel::ShellOutput
        );
        assert_eq!(
            snapshot_channel(&AppIntent::ShellCommandFinished {
                generation: 1,
                error: None,
            }),
            SnapshotChannel::Main
        );
        assert_eq!(
            snapshot_channel(&AppIntent::ExecuteShell("ls".into())),
            SnapshotChannel::Main
        );
        assert_eq!(
            snapshot_channel(&AppIntent::LogEntriesReceived {
                generation: 1,
                entries: vec![],
            }),
            SnapshotChannel::Log
        );
        assert_eq!(
            snapshot_channel(&AppIntent::TransferProgressUpdated(TransferProgress {
                filename: "demo.apk".into(),
                transferred_bytes: 50,
                total_bytes: 100,
                speed_bytes_per_sec: 50,
                is_completed: false,
            })),
            SnapshotChannel::Transfer
        );
    }
}

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use slint::{Color, Model, ModelRc, VecModel};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{mpsc, Notify};
use tracing::{info, Level};
use tracing_subscriber::FmtSubscriber;

use ikaros_adb::AdbClient;
use ikaros_domain::{AppFilterType, LogLevel};
use ikaros_usecase::{AppUseCases, DeviceUseCases, FileUseCases, LogcatUseCases};

mod adb_preferences;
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

#[cfg(target_os = "windows")]
fn init_windows_icon() -> Result<(), slint::PlatformError> {
    use slint::winit_030::winit::{
        platform::windows::{IconExtWindows, WindowAttributesExtWindows},
        window::Icon,
    };

    // 窗口创建前同时指定标题栏和任务栏图标，复用 AppIcon.rc 中的图标组。
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .with_winit_window_attributes_hook(|attrs| match Icon::from_resource(1, None) {
            Ok(icon) => attrs
                .with_window_icon(Some(icon.clone()))
                .with_taskbar_icon(Some(icon)),
            Err(error) => {
                tracing::warn!("加载 Windows 图标失败: {error}");
                attrs
            }
        })
        .select()
}

/// 确保 GUI 环境下的 PATH 包含内置工具目录及常见 Android SDK / 系统工具目录
fn ensure_environment_path() {
    let mut current_paths: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();

    let mut new_paths = Vec::new();

    // 1. 将随包提供的 adb 放在系统工具之前。
    if let Some(bundled) = scrcpy::bundled_tool_dir().filter(|dir| dir.is_dir()) {
        current_paths.retain(|path| path != &bundled);
        new_paths.push(bundled);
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
    let mut store = AppStore::new(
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
    let exit = macos_menu::ExitHook::default();
    #[cfg(target_os = "macos")]
    let _native_menu = macos_menu::init(exit.clone())?;
    #[cfg(target_os = "windows")]
    init_windows_icon()?;
    let app = AppWindow::new()?;
    app.global::<App>()
        .set_app_version(env!("CARGO_PKG_VERSION").into());
    #[cfg(target_os = "macos")]
    macos_window::bind(&app, apk_drag::handler(&app, intent_tx.clone()));
    #[cfg(target_os = "windows")]
    windows_backdrop::bind(&app, apk_drag::handler(&app, intent_tx.clone()));
    // 在首帧前恢复外观。
    let flush_glass = {
        let config = app_config::load();
        adb_preferences::bind(&app, &config, app_config::config_file_path());
        appearance_ui::bind(&app, &config, app_config::config_file_path());
        font_ui::bind(&app, &config);
        glass_ui::bind(&app, &config, app_config::config_file_path())
    };
    performance_ui::bind(&app, intent_tx.clone());
    file_ui::bind(&app, intent_tx.clone());
    log_search_ui::bind(&app, intent_tx.clone());
    log_selection_ui::bind(&app);
    log_json_ui::bind(&app);
    scrcpy_ui::bind(&app);

    // 5. 绑定 Slint 回调到 MVI Intent 派发通道（实现在 ui_bindings.rs）
    ui_bindings::bind_all(&app, intent_tx.clone());

    // 6. 在同一个 Store 中管理热插拔监听和 ADB 服务操作。
    store.start_device_tracking();
    let stop_adb_if_enabled = start_state_loop(store, intent_rx, app.as_weak());
    let _ = intent_tx.send(AppIntent::RefreshDevices);

    // 7. 启动 Slint 主事件循环
    let on_exit = move || {
        flush_glass();
        stop_adb_if_enabled();
    };
    #[cfg(target_os = "macos")]
    exit.set(on_exit);
    let result = app.run();
    #[cfg(target_os = "macos")]
    exit.run();
    #[cfg(not(target_os = "macos"))]
    on_exit();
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

impl SnapshotChannel {
    // 切页总会投影整个目标页。后台流仍写入 Store，无需唤醒窗口。
    fn visible_on(self, tab: i32) -> bool {
        matches!(
            (self, tab),
            (Self::Main, _)
                | (Self::Transfer, 2)
                | (Self::Log, 4)
                | (Self::ShellOutput, 5)
                | (Self::Performance, 6)
        )
    }

    fn merge(self, pending: Option<Self>, tab: i32) -> Option<Self> {
        if pending == Some(Self::Main) || !self.visible_on(tab) {
            pending
        } else {
            Some(self)
        }
    }
}

/// 在前一次界面更新完成前只记录待刷新的通道，不为每个数据块复制整个状态。
fn start_state_loop(
    mut store: AppStore,
    mut intents: mpsc::UnboundedReceiver<AppIntent>,
    ui: slint::Weak<AppWindow>,
) -> impl FnOnce() {
    let app_weak = ui.clone();
    let (stop, mut shutdown) = tokio::sync::oneshot::channel::<std::sync::mpsc::Sender<()>>();
    tokio::spawn(async move {
        let ready = Arc::new(Notify::new());
        ready.notify_one();
        let mut pending = None;
        loop {
            tokio::select! {
                biased;
                request = &mut shutdown => {
                    if let Ok(done) = request {
                        store.stop_adb_on_exit().await;
                        let _ = done.send(());
                    }
                    break;
                }
                _ = ready.notified(), if pending.is_some() => {
                    let update = snapshot(pending.take().unwrap(), &store.state);
                    let ready = ready.clone();
                    // 窗口事件循环可能已结束，保留 Store 直到收到退出信号。
                    let _ = ui.upgrade_in_event_loop(move |ui| {
                        update(&ui);
                        slint::Timer::single_shot(Duration::from_millis(100), move || ready.notify_one());
                    });
                }
                next = intents.recv() => {
                    let Some(intent) = next else { break };
                    let channel = snapshot_channel(&intent);
                    store.dispatch(intent).await;
                    pending = channel.merge(pending, store.state.active_tab);
                }
            }
        }
    });
    move || {
        if !app_weak
            .upgrade()
            .is_some_and(|ui| ui.global::<App>().get_stop_adb_on_exit())
        {
            return;
        }
        // AppKit 退出通知返回后进程可能立即终止，等待后台完成，超时则放行。
        let (done, finished) = std::sync::mpsc::channel();
        if stop.send(done).is_err() || finished.recv_timeout(Duration::from_secs(6)).is_err() {
            tracing::warn!("退出前未能确认 ADB 服务已停止");
        }
    }
}

fn snapshot(channel: SnapshotChannel, state: &AppViewState) -> Box<dyn FnOnce(&AppWindow) + Send> {
    match channel {
        SnapshotChannel::Main => {
            let state = state.clone();
            Box::new(move |ui| apply_state_to_ui(ui, &state))
        }
        SnapshotChannel::Log => {
            let logs = state.display_logs.clone();
            Box::new(move |ui| apply_log_entries(ui, &logs))
        }
        SnapshotChannel::Performance => {
            let performance = state.performance.clone();
            Box::new(move |ui| performance_ui::apply(ui, &performance))
        }
        SnapshotChannel::ShellOutput => {
            let output = state.shell_output.clone();
            Box::new(move |ui| ui.global::<App>().set_shell_output(output.into()))
        }
        SnapshotChannel::Transfer => {
            let percent = state.file_transfer_percent;
            let message = state.file_transfer_message.clone();
            Box::new(move |ui| {
                ui.global::<App>().set_file_transfer_percent(percent);
                ui.global::<App>().set_file_status_text(message.into());
            })
        }
    }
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
    apply_log_entries(ui, &state.display_logs);
}

fn apply_log_entries(ui: &AppWindow, logs: &[Arc<ikaros_domain::LogEntry>]) {
    let items: Vec<LogItemData> = logs
        .iter()
        .map(|log| {
            let color = match log.level {
                LogLevel::Fatal | LogLevel::Error => Color::from_rgb_u8(255, 85, 85),
                LogLevel::Warn => Color::from_rgb_u8(255, 184, 108),
                LogLevel::Info => Color::from_rgb_u8(80, 250, 123),
                LogLevel::Debug => Color::from_rgb_u8(248, 248, 242),
                LogLevel::Verbose => Color::from_rgb_u8(98, 114, 164),
            };
            let package_filter =
                slint::SharedString::from(log.package_name.as_deref().unwrap_or_default());
            let package_name = match (&log.package_name, &log.process_name) {
                (Some(_), _) => package_filter.clone(),
                (None, Some(name)) => format!("— ({name})").into(),
                (None, None) => "—".into(),
            };
            LogItemData {
                timestamp: log.timestamp.as_str().into(),
                level: log.level.as_str().into(),
                tag: log.tag.as_str().into(),
                package_name,
                package_filter,
                message: log.message.as_str().into(),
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
            performance_ui::apply(ui, &state.performance);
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
    app.set_adb_service_busy(state.adb_service.busy);
    app.set_adb_service_paused(state.adb_service.paused);
    app.set_adb_service_message(state.adb_service.message.as_str().into());
    app.set_adb_service_error(state.adb_service.error);
    app.set_can_disconnect_current(state.can_disconnect_current());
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
    fn only_visible_streams_schedule_updates_and_main_wins_when_coalesced() {
        use SnapshotChannel::*;
        for (tab, stream) in [(2, Transfer), (4, Log), (5, ShellOutput), (6, Performance)] {
            assert_eq!(stream.merge(None, 0), None);
            assert_eq!(stream.merge(None, tab), Some(stream));
            assert_eq!(stream.merge(Some(Main), tab), Some(Main));
            assert_eq!(Main.merge(Some(stream), tab), Some(Main));
        }
        assert_eq!(ShellOutput.merge(Some(Log), 4), Some(Log));
    }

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

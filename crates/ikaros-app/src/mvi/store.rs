use crate::mvi::intent::AppIntent;
use crate::mvi::log_recording::LogRecorder;
use crate::mvi::state::AppViewState;
use ikaros_domain::LogEntry;
use ikaros_usecase::PerformanceUseCases;
use ikaros_usecase::{AppUseCases, DeviceUseCases, FileUseCases, LogcatUseCases};
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::watch;

const LOG_HISTORY_LIMIT: usize = 50_000;
const DISPLAY_LOG_LIMIT: usize = 300;

#[path = "adb_service.rs"]
mod adb_service;
#[cfg(test)]
#[path = "apk_install_tests.rs"]
mod apk_install_tests;
#[cfg(test)]
#[path = "app_uninstall_tests.rs"]
mod app_uninstall_tests;
#[path = "device_store.rs"]
mod device_store;
#[path = "file_path_store.rs"]
mod file_path_store;
#[cfg(test)]
#[path = "file_path_tests.rs"]
mod file_path_tests;
#[path = "file_store.rs"]
mod file_store;
#[cfg(test)]
#[path = "file_upload_tests.rs"]
mod file_upload_tests;
#[path = "logcat_store.rs"]
mod logcat_store;
#[path = "mirroring.rs"]
mod mirroring;
#[path = "package_store.rs"]
mod package_store;
#[path = "performance.rs"]
mod performance;
#[path = "remote_devices.rs"]
pub(crate) mod remote_devices;
#[path = "screen_recording.rs"]
mod screen_recording;
#[path = "terminal_store.rs"]
mod terminal_store;

/// MVI 的核心调度器与状态机
/// 领域处理逻辑拆分在 device/file/package/terminal/logcat/performance 模块中。
pub struct AppStore {
    pub state: AppViewState,
    device_usecases: Arc<DeviceUseCases>,
    file_usecases: Arc<FileUseCases>,
    app_usecases: Arc<AppUseCases>,
    logcat_usecases: Arc<LogcatUseCases>,
    intent_sender: UnboundedSender<AppIntent>,
    device_tracking_task: Option<tokio::task::JoinHandle<()>>,
    adb_service_task: Option<tokio::task::JoinHandle<()>>,
    offline_remotes: HashMap<String, remote_devices::OfflineWatch>,
    /// 投屏进程的停止信号；设备与 PID 的对应关系由 ViewState 统一维护。
    scrcpy_stop_txs: HashMap<u32, watch::Sender<bool>>,
    screen_recording_stop_tx: Option<watch::Sender<bool>>,
    mirroring_monitor: mirroring::MirroringMonitorConfig,
    logcat_stop_tx: Option<watch::Sender<bool>>,
    /// Full history stays in the store and is never copied into UI snapshots.
    logs_ring_buffer: VecDeque<Arc<LogEntry>>,
    logcat_generation: u64,
    log_recorder: LogRecorder,
    performance_usecases: Arc<PerformanceUseCases>,
    performance_task: Option<tokio::task::JoinHandle<()>>,
    performance_packages_task: Option<tokio::task::JoinHandle<()>>,
    performance_generation: u64,
    performance_started_at: Option<std::time::Instant>,
    /// 终端流式命令的停止信号与代次（切换命令时旧结果作废）。
    shell_stop_tx: Option<watch::Sender<bool>>,
    shell_generation: u64,
    /// 进行中文件传输的取消标志；结束后由 TransferSettled 清空，并用于阻止并发传输。
    file_transfer_cancel: Option<Arc<std::sync::atomic::AtomicBool>>,
    next_apk_install_batch_id: u64,
    file_browse_task: Option<tokio::task::JoinHandle<()>>,
    file_browse_generation: u64,
    file_completion_task: Option<tokio::task::JoinHandle<()>>,
    file_completion_generation: u64,
    log_filter_history_task: Option<tokio::task::JoinHandle<()>>,
    log_filter_history_generation: u64,
    log_filter_dirty: bool,
    config_path: Option<PathBuf>,
}

impl Drop for AppStore {
    fn drop(&mut self) {
        for task in [
            &self.device_tracking_task,
            &self.performance_task,
            &self.performance_packages_task,
        ]
        .into_iter()
        .flatten()
        {
            task.abort();
        }
    }
}

impl AppStore {
    pub fn new(
        device_usecases: Arc<DeviceUseCases>,
        file_usecases: Arc<FileUseCases>,
        app_usecases: Arc<AppUseCases>,
        logcat_usecases: Arc<LogcatUseCases>,
        intent_sender: UnboundedSender<AppIntent>,
        log_directory: PathBuf,
        performance_usecases: Arc<PerformanceUseCases>,
    ) -> Self {
        let log_recorder = LogRecorder::new(log_directory.clone(), intent_sender.clone());
        Self {
            state: AppViewState {
                status_message: "正在初始化 ADB 连接...".to_string(),
                log_recording_directory: log_directory.to_string_lossy().into_owned(),
                ..Default::default()
            },
            device_usecases,
            file_usecases,
            app_usecases,
            logcat_usecases,
            intent_sender,
            device_tracking_task: None,
            adb_service_task: None,
            offline_remotes: HashMap::new(),
            scrcpy_stop_txs: HashMap::new(),
            screen_recording_stop_tx: None,
            mirroring_monitor: mirroring::MirroringMonitorConfig::default(),
            logcat_stop_tx: None,
            logs_ring_buffer: VecDeque::with_capacity(LOG_HISTORY_LIMIT),
            logcat_generation: 0,
            log_recorder,
            performance_usecases,
            performance_task: None,
            performance_packages_task: None,
            performance_generation: 0,
            performance_started_at: None,
            shell_stop_tx: None,
            shell_generation: 0,
            file_transfer_cancel: None,
            next_apk_install_batch_id: 0,
            file_browse_task: None,
            file_browse_generation: 0,
            file_completion_task: None,
            file_completion_generation: 0,
            log_filter_history_task: None,
            log_filter_history_generation: 0,
            log_filter_dirty: false,
            config_path: None,
        }
    }

    /// 绑定本地配置文件路径并恢复历史记录
    pub fn with_config_path(mut self, path: Option<PathBuf>) -> Self {
        if let Some(ref path) = path {
            let mut config = crate::app_config::load_from(path);
            config
                .log_filter_history
                .truncate(logcat_store::LOG_FILTER_HISTORY_LIMIT);
            self.state.log_filter_history = config.log_filter_history;
            self.state.wireless_history = config.wireless_history;
        }
        self.config_path = path;
        self
    }

    /// 统一接收并分发意图 (Intent)，各领域处理逻辑见对应 *_store 模块
    pub async fn dispatch(&mut self, intent: AppIntent) {
        match intent {
            // 性能监控
            AppIntent::TogglePerformance => self.toggle_performance(),
            AppIntent::SelectPerformancePackage(package) => {
                self.select_performance_package(package)
            }
            AppIntent::PerformancePackagesLoaded { serial, result } => {
                self.receive_performance_packages(serial, result);
            }
            AppIntent::PerformanceSampled { generation, sample } => {
                self.receive_performance_sample(generation, sample);
            }
            AppIntent::PerformanceFailed { generation, error } => {
                self.handle_performance_failed(generation, error);
            }
            AppIntent::ExportPerformanceCsv => self.on_export_performance_csv(),

            // 设备与概览、无线、快捷工具
            AppIntent::StopAdbService => self.change_adb_service(true),
            AppIntent::RestartAdbService => self.change_adb_service(false),
            AppIntent::AdbServiceFinished { paused, result } => {
                self.adb_service_finished(paused, result);
            }
            AppIntent::RefreshDevices | AppIntent::WirelessConnect(_)
                if !self.state.adb_service.tracking_enabled() =>
            {
                self.state.status_message = self.state.adb_service.message.clone();
            }
            AppIntent::DevicesUpdated(_)
            | AppIntent::DevicesRefreshed(_)
            | AppIntent::DeviceTrackingLost
                if !self.state.adb_service.tracking_enabled() => {}
            AppIntent::RefreshDevices => self.on_refresh_devices(),
            AppIntent::DevicesUpdated(devices) => self.on_devices_updated(devices, false),
            AppIntent::DevicesRefreshed(devices) => self.on_devices_updated(devices, true),
            AppIntent::DeviceTrackingLost => {
                self.offline_remotes.clear();
                self.state.status_message = "ADB 设备监听已断开，正在自动重连...".into();
                self.state.is_busy = false;
            }
            AppIntent::SelectDevice(index) => self.on_select_device(index),
            AppIntent::LoadDeviceDetail(serial) => self.on_load_device_detail(serial),
            AppIntent::DeviceDetailLoaded(detail) => self.on_device_detail_loaded(detail),
            AppIntent::SwitchTab(tab) => self.on_switch_tab(tab),
            AppIntent::WirelessConnect(address) => self.on_wireless_connect(address),
            AppIntent::WirelessDisconnect(address) => self.on_wireless_disconnect(address),
            AppIntent::DisconnectCurrentDevice => self.on_disconnect_current_device(),
            AppIntent::RemoveWirelessHistory(address) => self.on_remove_wireless_history(address),
            AppIntent::EnableWirelessMode => self.on_enable_wireless_mode(),
            AppIntent::CaptureScreenshot => self.on_capture_screenshot(),
            AppIntent::StartScreenRecording => self.on_start_screen_recording(),
            AppIntent::StopScreenRecording => self.on_stop_screen_recording(),
            AppIntent::ScreenRecordingFinished { serial, message } => {
                self.on_screen_recording_finished(serial, message)
            }
            AppIntent::CaptureBugreport => self.on_capture_bugreport(),

            // 终端
            AppIntent::ExecuteShell(cmd) => self.on_execute_shell(cmd),
            AppIntent::InterruptShell => self.on_interrupt_shell(),
            AppIntent::ShellOutputReceived(output) => self.on_shell_output_received(output),
            AppIntent::ShellCommandFinished { generation, error } => {
                self.on_shell_command_finished(generation, error);
            }

            AppIntent::SetStatusMessage { message, is_busy } => {
                self.state.status_message = message;
                self.state.is_busy = is_busy;
            }

            // 投屏
            AppIntent::StartMirroring { serial, options } => {
                self.start_mirroring(serial, options).await;
            }
            AppIntent::StopMirroring { serial } => {
                self.stop_mirroring(serial);
            }
            AppIntent::ScrcpyReady { serial, pid } => {
                self.scrcpy_ready(serial, pid);
            }
            AppIntent::ScrcpyStartTimedOut { serial, pid } => {
                self.scrcpy_start_timed_out(serial, pid);
            }
            AppIntent::ScrcpyExited { serial, pid, error } => {
                self.scrcpy_exited(serial, pid, error);
            }
            AppIntent::ScrcpyRecoveryRequested {
                serial,
                pid,
                options,
                next,
            } => {
                self.recover_mirroring(serial, pid, options, next).await;
            }
            AppIntent::ScrcpyRecoveryBlocked { serial, pid } => {
                self.scrcpy_recovery_blocked(&serial, pid);
            }

            // 文件管理
            AppIntent::BrowseDirectory(path) => self.on_browse_directory(path),
            AppIntent::DirectoryLoaded {
                serial,
                generation,
                current_path,
                files,
            } => {
                self.on_directory_loaded(serial, generation, current_path, files);
            }
            AppIntent::DirectoryLoadFailed {
                serial,
                generation,
                message,
            } => {
                self.on_directory_load_failed(serial, generation, message);
            }
            AppIntent::CompleteFilePath(query) => self.on_complete_file_path(query),
            AppIntent::FilePathCompletionsLoaded {
                serial,
                generation,
                choices,
            } => {
                self.on_file_path_completions_loaded(serial, generation, choices);
            }
            AppIntent::EnterDirectory(dir_name) => self.on_enter_directory(dir_name),
            AppIntent::NavigateUpDirectory => self.on_navigate_up_directory(),
            AppIntent::PullRemoteFile {
                remote_path,
                local_target,
            } => {
                self.on_pull_remote_file(remote_path, local_target);
            }
            AppIntent::PushLocalPaths {
                local_paths,
                remote_directory,
            } => {
                self.on_push_local_paths(local_paths, remote_directory);
            }
            AppIntent::UploadCompleted { serial, message } => {
                self.on_upload_completed(serial, message);
            }
            AppIntent::TransferProgressUpdated(prog) => self.on_transfer_progress_updated(prog),
            AppIntent::SetFileSort(key) => self.on_set_file_sort(key),
            AppIntent::CancelTransfer => self.on_cancel_transfer(),
            AppIntent::TransferSettled => self.on_transfer_settled(),
            AppIntent::DeleteRemoteFile(path) => self.on_delete_remote_file(path),
            AppIntent::RenameRemoteFile { old_path, new_name } => {
                self.on_rename_remote_file(old_path, new_name);
            }
            AppIntent::CreateRemoteDirectory(name) => self.on_create_remote_directory(name),
            AppIntent::FileOpCompleted {
                action,
                result,
                refresh_dir,
            } => {
                self.on_file_op_completed(action, result, refresh_dir);
            }

            // 应用包管理
            AppIntent::LoadPackages(filter) => self.on_load_packages(filter),
            AppIntent::PackagesLoaded {
                serial,
                filter,
                result,
            } => {
                self.on_packages_loaded(serial, filter, result);
            }
            AppIntent::SetAppSearchQuery(query) => self.on_set_app_search_query(query),
            AppIntent::LaunchApp(pkg) => self.on_launch_app(pkg),
            AppIntent::StopApp(pkg) => self.on_stop_app(pkg),
            AppIntent::ClearAppData(pkg) => self.on_clear_app_data(pkg),
            AppIntent::UninstallApp(pkg) => self.on_uninstall_app(pkg),
            AppIntent::AppUninstalled {
                serial,
                package_name,
                result,
            } => {
                self.on_app_uninstalled(serial, package_name, result);
            }
            AppIntent::ExtractApk {
                remote_apk_path,
                package_name,
            } => {
                self.on_extract_apk(remote_apk_path, package_name);
            }
            AppIntent::InstallPackages(package_paths) => self.on_install_packages(package_paths),
            AppIntent::ApkInstallItemFinished {
                batch_id,
                index,
                result,
            } => {
                self.on_apk_install_item_finished(batch_id, index, result);
            }
            AppIntent::CancelApkInstalls => self.on_cancel_apk_installs(),
            AppIntent::DismissApkInstallPanel => self.on_dismiss_apk_install_panel(),

            // Logcat
            AppIntent::StartLogcatStream => self.on_start_logcat_stream(),
            AppIntent::StopLogcatStream => self.stop_logcat_stream(),
            AppIntent::SetLogRecording(enabled) => self.on_set_log_recording(enabled),
            AppIntent::LogRecordingUpdated { enabled, error } => {
                self.on_log_recording_updated(enabled, error);
            }
            AppIntent::OpenLogRecordingDirectory => self.on_open_log_recording_directory(),
            AppIntent::LogEntriesReceived {
                generation,
                entries,
            } => {
                self.on_log_entries_received(generation, entries);
            }
            AppIntent::LogcatStreamEnded { generation, error } => {
                self.on_logcat_stream_ended(generation, error);
            }
            AppIntent::SetLogLevelFilter(filter) => self.on_set_log_level_filter(filter),
            AppIntent::SetLogSearchQuery(query) => self.on_set_log_search_query(query),
            AppIntent::CommitLogFilterHistory {
                generation,
                query,
                force,
            } => {
                self.on_commit_log_filter_history(generation, query, force);
            }
            AppIntent::SelectLogFilterHistory(query) => self.on_select_log_filter_history(query),
            AppIntent::RemoveLogFilterHistory(query) => self.on_remove_log_filter_history(query),
            AppIntent::ClearLogFilterHistory => self.on_clear_log_filter_history(),
            AppIntent::AddLogFilter { field, value } => self.on_add_log_filter(field, value),
            AppIntent::ClearLogs => self.on_clear_logs(),
            AppIntent::LogcatCleared {
                generation,
                resume,
                error,
            } => {
                self.on_logcat_cleared(generation, resume, error);
            }
            AppIntent::ExportFilteredLogs => self.on_export_filtered_logs(),
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use ikaros_adb::AdbClient;
    use std::time::Duration;

    fn log_store() -> AppStore {
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let adb = Arc::new(AdbClient::default());
        AppStore::new(
            Arc::new(DeviceUseCases::new(adb.clone())),
            Arc::new(FileUseCases::new(adb.clone())),
            Arc::new(AppUseCases::new(adb.clone())),
            Arc::new(LogcatUseCases::new(adb.clone())),
            tx,
            tempfile::tempdir().unwrap().path().join("logcat"),
            Arc::new(PerformanceUseCases::new(adb.clone())),
        )
    }

    fn log_entry(number: usize) -> LogEntry {
        LogEntry {
            timestamp: String::new(),
            pid: 1,
            tid: 1,
            package_name: None,
            process_name: None,
            level: if number == 16_000 {
                ikaros_domain::LogLevel::Error
            } else {
                ikaros_domain::LogLevel::Info
            },
            tag: "Needle".into(),
            message: number.to_string(),
        }
    }

    #[tokio::test]
    async fn package_and_keyword_filters_preserve_the_unfiltered_history() {
        let mut store = log_store();
        store.state.is_logcat_streaming = true;
        let mut first = log_entry(1);
        first.package_name = Some("com.example.first".into());
        first.message = "network timeout".into();
        let mut second = first.clone();
        second.package_name = Some("com.example.second".into());
        let mut success = first.clone();
        success.message = "network success".into();
        store
            .dispatch(AppIntent::LogEntriesReceived {
                generation: 0,
                entries: vec![first, second, success],
            })
            .await;
        store
            .dispatch(AppIntent::SetLogSearchQuery(
                "package:com.example.first timeout".into(),
            ))
            .await;
        assert_eq!(store.state.display_logs.len(), 1);
        assert_eq!(
            store.state.display_logs[0].package_name.as_deref(),
            Some("com.example.first")
        );
        store
            .dispatch(AppIntent::SetLogSearchQuery(
                "package:com.example.second message:timeout".into(),
            ))
            .await;
        assert_eq!(store.state.display_logs.len(), 1);
        assert_eq!(
            store.state.display_logs[0].package_name.as_deref(),
            Some("com.example.second")
        );
        store
            .dispatch(AppIntent::SetLogSearchQuery(String::new()))
            .await;
        assert_eq!(store.state.display_logs.len(), 3);
        assert_eq!(store.logs_ring_buffer.len(), 3);
    }

    #[tokio::test]
    async fn successive_context_filters_append_to_the_current_query() {
        let mut store = log_store();
        store.state.is_logcat_streaming = true;
        let mut first = log_entry(1);
        first.package_name = Some("com.example.first".into());
        first.tag = "Network Worker".into();
        first.message = "network timeout".into();
        let mut second = first.clone();
        second.tag = "Other".into();
        let mut third = first.clone();
        third.package_name = Some("com.example.third".into());
        store
            .dispatch(AppIntent::LogEntriesReceived {
                generation: 0,
                entries: vec![first, second, third],
            })
            .await;
        store
            .dispatch(AppIntent::SetLogSearchQuery("timeout".into()))
            .await;
        for (field, value) in [("package", "com.example.first"), ("tag", "Network Worker")] {
            store
                .dispatch(AppIntent::AddLogFilter {
                    field: field.into(),
                    value: value.into(),
                })
                .await;
        }
        assert!(store.state.log_search_query.starts_with("timeout "));
        assert_eq!(store.state.display_logs.len(), 1);
        assert_eq!(store.state.display_logs[0].tag, "Network Worker");
        let query = store.state.log_search_query.clone();
        store
            .dispatch(AppIntent::AddLogFilter {
                field: "tag".into(),
                value: "Network Worker".into(),
            })
            .await;
        assert_eq!(store.state.log_search_query, query);
        assert_eq!(store.logs_ring_buffer.len(), 3);
    }

    #[tokio::test]
    async fn context_level_filters_use_the_toolbar_level_and_keep_text_filters() {
        let mut store = log_store();
        store.state.log_search_query = "package:com.example timeout".into();
        for (value, expected) in [
            ("V", ikaros_domain::LogLevel::Verbose),
            ("D", ikaros_domain::LogLevel::Debug),
            ("I", ikaros_domain::LogLevel::Info),
            ("W", ikaros_domain::LogLevel::Warn),
            ("E", ikaros_domain::LogLevel::Error),
            ("F", ikaros_domain::LogLevel::Error),
        ] {
            store
                .dispatch(AppIntent::AddLogFilter {
                    field: "level".into(),
                    value: value.into(),
                })
                .await;
            assert_eq!(store.state.log_level_filter, Some(expected));
            assert_eq!(store.state.log_search_query, "package:com.example timeout");
        }
        store
            .dispatch(AppIntent::AddLogFilter {
                field: "timestamp".into(),
                value: "now".into(),
            })
            .await;
        assert_eq!(store.state.log_search_query, "package:com.example timeout");
    }

    #[tokio::test]
    async fn log_bursts_keep_bounded_history_and_filter_beyond_the_visible_tail() {
        let mut store = log_store();
        store.state.is_logcat_streaming = true;
        for start in (0..60_000).step_by(4096) {
            let entries = (start..(start + 4096).min(60_000)).map(log_entry).collect();
            store
                .dispatch(AppIntent::LogEntriesReceived {
                    generation: 0,
                    entries,
                })
                .await;
        }
        assert_eq!(store.logs_ring_buffer.len(), LOG_HISTORY_LIMIT);
        assert_eq!(store.logs_ring_buffer.front().unwrap().message, "10000");
        assert_eq!(store.state.display_logs.len(), DISPLAY_LOG_LIMIT);
        assert_eq!(store.state.display_logs.first().unwrap().message, "59700");
        assert_eq!(store.state.display_logs.last().unwrap().message, "59999");
        store
            .dispatch(AppIntent::SetLogLevelFilter(Some(
                ikaros_domain::LogLevel::Error,
            )))
            .await;
        store
            .dispatch(AppIntent::SetLogSearchQuery("nEeDlE".into()))
            .await;
        assert_eq!(store.state.display_logs.len(), 1);
        assert_eq!(store.state.display_logs[0].message, "16000");
    }

    #[tokio::test]
    async fn incremental_log_filters_expire_each_duplicate_only_when_it_leaves_history() {
        let mut store = log_store();
        store.state.is_logcat_streaming = true;
        store.on_set_log_level_filter(Some(ikaros_domain::LogLevel::Error));
        let mut entries = vec![log_entry(16_000), log_entry(16_000)];
        entries.resize_with(LOG_HISTORY_LIMIT, || log_entry(0));
        store.on_log_entries_received(0, entries);
        assert_eq!(store.state.display_logs.len(), 2);
        let previous = store.state.clone();
        store.on_log_entries_received(0, vec![log_entry(1)]);
        assert_eq!(store.state.display_logs.len(), 1);
        assert!(Arc::ptr_eq(
            &store.state.display_logs[0],
            &previous.display_logs[1]
        ));
        store.on_log_entries_received(0, vec![log_entry(2)]);
        assert!(store.state.display_logs.is_empty());
        assert_eq!(previous.display_logs.len(), 2);
        store.on_set_log_level_filter(None);
        assert_eq!(store.state.display_logs.len(), DISPLAY_LOG_LIMIT);
        assert_eq!(store.state.display_logs.last().unwrap().message, "2");
    }

    #[tokio::test]
    async fn incremental_logs_match_a_full_scan_after_filter_changes_and_oversized_batches() {
        let mut store = log_store();
        store.state.is_logcat_streaming = true;
        store.on_set_log_search_query("message:7".into());
        for count in [0, 5, 303, 4096, LOG_HISTORY_LIMIT + 7, 1, 500] {
            store.on_log_entries_received(0, (0..count).map(log_entry).collect());
            let expected = store
                .logs_ring_buffer
                .iter()
                .rev()
                .filter(|entry| entry.message.contains('7'))
                .take(DISPLAY_LOG_LIMIT)
                .map(|entry| &entry.message)
                .collect::<Vec<_>>();
            assert!(store
                .state
                .display_logs
                .iter()
                .map(|entry| &entry.message)
                .eq(expected.into_iter().rev()));
        }
    }

    #[tokio::test]
    async fn pause_and_replacement_reject_queued_logs_and_stale_completion() {
        let mut store = log_store();
        store.state.is_logcat_streaming = true;
        store.dispatch(AppIntent::StopLogcatStream).await;
        store
            .dispatch(AppIntent::LogEntriesReceived {
                generation: 0,
                entries: vec![log_entry(0)],
            })
            .await;
        assert!(store.logs_ring_buffer.is_empty());

        store.state.is_logcat_streaming = true;
        let status = store.state.status_message.clone();
        store
            .dispatch(AppIntent::LogcatStreamEnded {
                generation: 0,
                error: Some("old device".into()),
            })
            .await;
        store
            .dispatch(AppIntent::LogcatCleared {
                generation: 0,
                resume: true,
                error: None,
            })
            .await;
        assert!(store.state.is_logcat_streaming);
        assert_eq!(store.state.status_message, status);
        store
            .dispatch(AppIntent::LogEntriesReceived {
                generation: 1,
                entries: vec![log_entry(1)],
            })
            .await;
        assert_eq!(store.state.display_logs[0].message, "1");
        store
            .dispatch(AppIntent::LogcatStreamEnded {
                generation: 1,
                error: None,
            })
            .await;
        assert!(!store.state.is_logcat_streaming);
    }

    #[tokio::test]
    async fn recording_failure_pauses_capture_and_keeps_cleanup_available() {
        let mut store = log_store();
        store.state.is_logcat_streaming = true;
        store
            .dispatch(AppIntent::LogRecordingUpdated {
                enabled: true,
                error: Some("disk full".into()),
            })
            .await;
        assert!(!store.state.is_logcat_streaming);
        assert!(store.state.is_log_recording_enabled);
        assert!(store.state.log_recording_has_error);
        assert!(!store.state.is_log_recording_busy);
        assert!(store.state.log_recording_message.contains("disk full"));
    }

    #[tokio::test]
    async fn test_store_install_packages_intent_unconnected() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let adb = Arc::new(AdbClient::default());
        let device_usecases = Arc::new(DeviceUseCases::new(adb.clone()));
        let file_usecases = Arc::new(FileUseCases::new(adb.clone()));
        let app_usecases = Arc::new(AppUseCases::new(adb.clone()));
        let logcat_usecases = Arc::new(LogcatUseCases::new(adb.clone()));

        let mut store = AppStore::new(
            device_usecases,
            file_usecases,
            app_usecases,
            logcat_usecases,
            tx,
            tempfile::tempdir().unwrap().path().join("logcat"),
            Arc::new(PerformanceUseCases::new(adb.clone())),
        );

        // Consume the independent recorder's initial state before checking the install result.
        assert!(matches!(
            rx.recv().await,
            Some(AppIntent::LogRecordingUpdated { .. })
        ));
        // 设备未连接时发送 InstallPackages
        store
            .dispatch(AppIntent::InstallPackages(vec![PathBuf::from(
                "/tmp/test.apk",
            )]))
            .await;

        // 验证已接收到未连接的友好提示
        if let Some(AppIntent::SetStatusMessage { message, is_busy }) = rx.recv().await {
            assert!(message.contains("请先连接或选择一台设备"));
            assert!(!is_busy);
        } else {
            panic!("预期收到未连接设备提示");
        }
    }

    fn persistent_store(
        config_path: PathBuf,
    ) -> (AppStore, tokio::sync::mpsc::UnboundedReceiver<AppIntent>) {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let adb = Arc::new(AdbClient::default());
        let store = AppStore::new(
            Arc::new(DeviceUseCases::new(adb.clone())),
            Arc::new(FileUseCases::new(adb.clone())),
            Arc::new(AppUseCases::new(adb.clone())),
            Arc::new(LogcatUseCases::new(adb.clone())),
            tx,
            tempfile::tempdir().unwrap().path().join("logcat"),
            Arc::new(PerformanceUseCases::new(adb)),
        )
        .with_config_path(Some(config_path));
        (store, rx)
    }

    #[tokio::test]
    async fn removing_a_wireless_address_persists_only_that_removal() {
        let dir = tempfile::tempdir().unwrap();
        let config_path = dir.path().join("config.json");
        let mut expected = crate::app_config::update_at(&config_path, |config| {
            config.wireless_history = ["192.0.2.10:5555", "[2001:db8::12]:5555", "192.0.2.3:43721"]
                .map(str::to_owned)
                .to_vec();
            config.log_filter_history = vec!["tag:Network".into()];
        });
        let (mut store, _) = persistent_store(config_path.clone());
        assert_eq!(store.state.wireless_history, expected.wireless_history);

        let removed = expected.wireless_history.remove(1);
        store
            .dispatch(AppIntent::RemoveWirelessHistory(removed))
            .await;
        assert_eq!(store.state.wireless_history, expected.wireless_history);
        drop(store);

        let (restarted, _) = persistent_store(config_path.clone());
        assert_eq!(restarted.state.wireless_history, expected.wireless_history);
        assert_eq!(crate::app_config::load_from(&config_path), expected);
    }

    #[tokio::test]
    async fn wireless_history_removal_keeps_the_record_if_config_cannot_be_updated() {
        let dir = tempfile::tempdir().unwrap();
        let config_path = dir.path().join("config.json");
        let address = "192.0.2.10:5555";
        crate::app_config::update_at(&config_path, |config| {
            config.wireless_history = vec![address.into()];
        });
        let (mut store, _) = persistent_store(config_path.clone());
        std::fs::write(&config_path, "unreadable config contents").unwrap();

        store
            .dispatch(AppIntent::RemoveWirelessHistory(address.into()))
            .await;

        assert_eq!(store.state.wireless_history, [address]);
        assert!(store
            .state
            .status_message
            .starts_with("删除最近连接记录失败"));
    }

    async fn drain_history_commits(
        store: &mut AppStore,
        rx: &mut tokio::sync::mpsc::UnboundedReceiver<AppIntent>,
    ) {
        while let Ok(intent) = rx.try_recv() {
            if matches!(intent, AppIntent::CommitLogFilterHistory { .. }) {
                store.dispatch(intent).await;
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn log_filter_history_debounces_and_persists_across_restarts() {
        let dir = tempfile::tempdir().unwrap();
        let config_path = dir.path().join("config.json");
        let (mut store, mut rx) = persistent_store(config_path.clone());

        // 连续输入过程中仅最后一次有效词在 1.5s 后落盘，半截输入与不完整前缀不写入
        for partial in ["p", "pa", "package:", "package:com.example"] {
            store
                .dispatch(AppIntent::SetLogSearchQuery(partial.into()))
                .await;
            tokio::time::advance(Duration::from_millis(300)).await;
            tokio::task::yield_now().await;
            drain_history_commits(&mut store, &mut rx).await;
            assert!(store.state.log_filter_history.is_empty());
        }

        tokio::time::advance(Duration::from_millis(1500)).await;
        tokio::task::yield_now().await;
        drain_history_commits(&mut store, &mut rx).await;
        assert_eq!(store.state.log_filter_history, vec!["package:com.example"]);

        // 1.5s 内清空输入框应取消待落盘历史
        store
            .dispatch(AppIntent::SetLogSearchQuery("transient".into()))
            .await;
        tokio::time::advance(Duration::from_millis(500)).await;
        store
            .dispatch(AppIntent::SetLogSearchQuery(String::new()))
            .await;
        tokio::time::advance(Duration::from_millis(2000)).await;
        tokio::task::yield_now().await;
        drain_history_commits(&mut store, &mut rx).await;
        assert_eq!(store.state.log_filter_history, vec!["package:com.example"]);

        // 模拟重启：新 Store 应恢复历史且默认不自动回填筛选框
        let (restarted, _) = persistent_store(config_path);
        assert!(restarted.state.log_search_query.is_empty());
        assert_eq!(
            restarted.state.log_filter_history,
            vec!["package:com.example"]
        );
    }

    #[tokio::test]
    async fn log_filter_history_supports_immediate_commit_context_add_select_remove_and_cap() {
        let dir = tempfile::tempdir().unwrap();
        let config_path = dir.path().join("config.json");
        let (mut store, _) = persistent_store(config_path.clone());

        // 超出上限 10 条时自动淘汰最旧项并去重
        for i in 1..=12 {
            store
                .dispatch(AppIntent::CommitLogFilterHistory {
                    generation: None,
                    query: format!("tag:Item{i}"),
                    force: true,
                })
                .await;
        }
        assert_eq!(store.state.log_filter_history.len(), 10);
        assert_eq!(store.state.log_filter_history[0], "tag:Item12");
        assert_eq!(store.state.log_filter_history[9], "tag:Item3");

        // 下拉选择旧条目应应用筛选、递增同步序号并置顶
        let sync_before = store.state.log_search_sync_rev;
        store
            .dispatch(AppIntent::SelectLogFilterHistory("tag:Item5".into()))
            .await;
        assert_eq!(store.state.log_search_query, "tag:Item5");
        assert_eq!(store.state.log_search_sync_rev, sync_before + 1);
        assert_eq!(store.state.log_filter_history[0], "tag:Item5");

        // 删除当前输入框对应的历史后，紧随其后的失焦不应把刚删除的条目重新写回
        store
            .dispatch(AppIntent::RemoveLogFilterHistory("tag:Item5".into()))
            .await;
        assert!(!store
            .state
            .log_filter_history
            .contains(&"tag:Item5".to_string()));
        store
            .dispatch(AppIntent::CommitLogFilterHistory {
                generation: None,
                query: "tag:Item5".into(),
                force: false,
            })
            .await;
        assert!(!store
            .state
            .log_filter_history
            .contains(&"tag:Item5".to_string()));

        // 右键菜单添加过滤词（非 level）应立即记录，添加 level 则不影响文本历史
        store
            .dispatch(AppIntent::AddLogFilter {
                field: "tag".into(),
                value: "Network".into(),
            })
            .await;
        assert_eq!(store.state.log_filter_history[0], "tag:Item5 tag:Network");
        let history_snapshot = store.state.log_filter_history.clone();
        store
            .dispatch(AppIntent::AddLogFilter {
                field: "level".into(),
                value: "E".into(),
            })
            .await;
        assert_eq!(store.state.log_filter_history, history_snapshot);

        // 离开 Logcat 标签页时应立即冲刷未落盘的输入
        store.state.active_tab = 4;
        store
            .dispatch(AppIntent::SetLogSearchQuery("switch_tab_query".into()))
            .await;
        store.dispatch(AppIntent::SwitchTab(0)).await;
        assert_eq!(store.state.log_filter_history[0], "switch_tab_query");

        // 清空全部历史并验证重启后仍为空
        store.dispatch(AppIntent::ClearLogFilterHistory).await;
        assert!(store.state.log_filter_history.is_empty());
        let (restarted, _) = persistent_store(config_path);
        assert!(restarted.state.log_filter_history.is_empty());
    }
}

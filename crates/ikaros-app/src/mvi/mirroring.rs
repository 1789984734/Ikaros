use super::AppStore;
use crate::{
    mvi::{
        state::{MirroringPhase, MirroringProcess},
        AppIntent,
    },
    scrcpy::{launch_scrcpy, ScrcpyLaunchOptions},
    scrcpy_process,
    scrcpy_recovery::{wait_for_hevc_stall, RecoveryStep},
};
use ikaros_domain::DeviceStatus;
use ikaros_usecase::DeviceUseCases;
use std::{
    process::ExitStatus,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, BufReader},
    process::Child,
    sync::{mpsc::UnboundedSender, watch},
    task::JoinHandle,
};
use tracing::{debug, error, info, warn};

const OUTPUT_DRAIN_TIMEOUT: Duration = Duration::from_millis(200);

/// 投屏启动监测配置（允许测试注入可控窗口探针与短超时）
#[derive(Clone)]
pub(crate) struct MirroringMonitorConfig {
    pub startup_timeout: Duration,
    pub poll_interval: Duration,
    pub window_detection_enabled: bool,
    pub window_probe: Arc<dyn Fn(u32) -> bool + Send + Sync>,
}

impl Default for MirroringMonitorConfig {
    fn default() -> Self {
        Self {
            startup_timeout: Duration::from_secs(15),
            poll_interval: Duration::from_millis(250),
            window_detection_enabled: scrcpy_process::supports_window_detection(),
            window_probe: Arc::new(scrcpy_process::process_has_visible_window),
        }
    }
}

#[derive(Default)]
struct ScrcpyOutputSummary {
    first_error: Option<String>,
    last_stderr: Option<String>,
    last_stdout: Option<String>,
}

impl ScrcpyOutputSummary {
    fn record_stderr(&mut self, line: &str) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return;
        }
        if self.first_error.is_none()
            && (trimmed.starts_with("ERROR:") || trimmed.starts_with("CRITICAL:"))
        {
            self.first_error = Some(trimmed.to_owned());
        }
        self.last_stderr = Some(trimmed.to_owned());
    }

    fn record_stdout(&mut self, line: &str) {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with("scrcpy ") {
            return;
        }
        self.last_stdout = Some(trimmed.to_owned());
    }

    fn error_summary(&self) -> Option<String> {
        self.first_error
            .clone()
            .or_else(|| self.last_stderr.clone())
            .or_else(|| self.last_stdout.clone())
    }
}

fn is_ready_log_line(line: &str) -> bool {
    let trimmed = line.trim();
    trimmed.starts_with("INFO: Renderer:")
        || trimmed.starts_with("INFO: Texture:")
        || trimmed.starts_with("INFO: Texture (")
        || trimmed.starts_with("INFO: Recording started to ")
}

impl AppStore {
    #[cfg(all(test, unix))]
    pub(super) fn set_mirroring_monitor(&mut self, config: MirroringMonitorConfig) {
        self.mirroring_monitor = config;
    }

    pub(super) async fn start_mirroring(&mut self, serial: String, options: ScrcpyLaunchOptions) {
        if !self
            .state
            .devices
            .iter()
            .any(|device| device.serial == serial)
        {
            self.set_mirroring_status(&serial, "请选择已连接的设备再启动投屏".into());
            return;
        }
        if self.state.mirroring_processes.contains_key(&serial) {
            return;
        }
        self.launch_mirroring(serial, options, RecoveryStep::Initial, None)
            .await;
    }

    pub(super) async fn recover_mirroring(
        &mut self,
        serial: String,
        pid: u32,
        options: ScrcpyLaunchOptions,
        next: RecoveryStep,
    ) {
        if !self.remove_mirroring_process(&serial, pid) {
            return;
        }
        if !self
            .state
            .devices
            .iter()
            .any(|device| device.serial == serial && device.status == DeviceStatus::Device)
        {
            self.set_mirroring_status(&serial, format!("设备 [{serial}] 已断开，投屏已结束"));
            return;
        }
        self.launch_mirroring(serial, options, next, Some(pid))
            .await;
    }

    async fn launch_mirroring(
        &mut self,
        serial: String,
        options: ScrcpyLaunchOptions,
        step: RecoveryStep,
        previous_pid: Option<u32>,
    ) {
        self.state.mirroring_errors.remove(&serial);
        let mut launch_options = options.clone();
        let using_h264_fallback = step == RecoveryStep::FallbackH264;
        if using_h264_fallback {
            launch_options.use_h264();
        }
        if let Some(pid) = previous_pid {
            launch_options.continue_recording(pid);
        }
        let child = match launch_scrcpy(&serial, &launch_options).await {
            Ok(child) => child,
            Err(error) => {
                self.set_mirroring_status(
                    &serial,
                    format!("设备 [{serial}] 启动投屏失败（{error}）"),
                );
                error!(%serial, %error, "启动 scrcpy 失败");
                return;
            }
        };
        let pid = child.id().expect("spawned scrcpy child has a process ID");
        let monitor_window =
            launch_options.expects_window() && self.mirroring_monitor.window_detection_enabled;
        let phase = if monitor_window {
            MirroringPhase::Starting
        } else {
            MirroringPhase::Running
        };
        let (stop_tx, stop_rx) = watch::channel(false);
        self.state.mirroring_processes.insert(
            serial.clone(),
            MirroringProcess {
                pid,
                phase,
                using_h264_fallback,
            },
        );
        self.scrcpy_stop_txs.insert(pid, stop_tx);
        self.set_mirroring_status(
            &serial,
            format!(
                "设备 [{serial}] {}",
                launch_status_message(step, phase, pid)
            ),
        );
        info!(%serial, pid, ?step, ?phase, "scrcpy 进程已拉起");
        tokio::spawn(watch_scrcpy(
            child,
            MirroringRun {
                serial,
                pid,
                options,
                step,
                monitor_window,
            },
            self.mirroring_monitor.clone(),
            stop_rx,
            self.device_usecases.clone(),
            self.intent_sender.clone(),
        ));
    }

    pub(super) fn stop_mirroring(&mut self, serial: String) {
        let Some(process) = self.state.mirroring_processes.remove(&serial) else {
            return;
        };
        self.state.mirroring_errors.remove(&serial);
        // 保留信号直到进程退出，停止 ADB 时还要等待正在清理的投屏。
        if let Some(stop_tx) = self.scrcpy_stop_txs.get(&process.pid) {
            let _ = stop_tx.send(true);
        }
        self.set_mirroring_status(&serial, format!("已停止设备 [{serial}] 的投屏"));
    }

    pub(super) fn scrcpy_ready(&mut self, serial: String, pid: u32) {
        let Some(process) = self.state.mirroring_processes.get_mut(&serial) else {
            return;
        };
        if process.pid != pid {
            return;
        }
        process.phase = MirroringPhase::Running;
        let message = if process.using_h264_fallback {
            format!("设备 [{serial}] 已切换到 H.264，投屏窗口已就绪")
        } else {
            format!("设备 [{serial}] 投屏窗口已打开（PID {pid}）")
        };
        self.set_mirroring_status(&serial, message);
        info!(%serial, pid, "scrcpy 投屏窗口已就绪");
    }

    pub(super) fn scrcpy_start_timed_out(&mut self, serial: String, pid: u32) {
        let Some(process) = self.state.mirroring_processes.get_mut(&serial) else {
            return;
        };
        if process.pid != pid || process.phase != MirroringPhase::Starting {
            return;
        }
        process.phase = MirroringPhase::StartTimedOut;
        self.set_mirroring_status(
            &serial,
            format!(
                "设备 [{serial}] 投屏窗口长时间未出现，可能卡在 ADB 连接或推包阶段，请检查设备连接或点击停止重试"
            ),
        );
        warn!(%serial, pid, "scrcpy 启动超时，仍未检测到投屏窗口");
    }

    pub(super) fn scrcpy_exited(&mut self, serial: String, pid: u32, error: Option<String>) {
        if !self.remove_mirroring_process(&serial, pid) {
            return;
        }
        match error {
            Some(detail) => {
                self.state
                    .mirroring_errors
                    .insert(serial.clone(), detail.clone());
                self.set_mirroring_status(
                    &serial,
                    format!("设备 [{serial}] 投屏异常退出：{detail}"),
                );
                warn!(%serial, pid, %detail, "scrcpy 会话异常结束");
            }
            None => {
                self.state.mirroring_errors.remove(&serial);
                self.set_mirroring_status(&serial, format!("设备 [{serial}] 的投屏已结束"));
                info!(%serial, pid, "scrcpy 会话已结束");
            }
        }
    }

    pub(super) fn scrcpy_recovery_blocked(&mut self, serial: &str, pid: u32) {
        if self.mirroring_pid(serial) == Some(pid) {
            self.set_mirroring_status(
                serial,
                format!("设备 [{serial}] H.265 编码中断，无法自动关闭当前投屏"),
            );
        }
    }

    fn set_mirroring_status(&mut self, serial: &str, message: String) {
        if self.state.current_serial() == serial {
            self.state.status_message = message;
        }
    }

    fn mirroring_pid(&self, serial: &str) -> Option<u32> {
        self.state
            .mirroring_processes
            .get(serial)
            .map(|process| process.pid)
    }

    fn remove_mirroring_process(&mut self, serial: &str, pid: u32) -> bool {
        let current = self.mirroring_pid(serial) == Some(pid);
        if current {
            self.state.mirroring_processes.remove(serial);
        }
        // 手动停止时 UI 已移除会话。迟到的退出消息不能移除另一台设备的信号。
        if current
            || self
                .scrcpy_stop_txs
                .get(&pid)
                .is_some_and(|tx| *tx.borrow())
        {
            self.scrcpy_stop_txs.remove(&pid);
        }
        current
    }
}

fn launch_status_message(step: RecoveryStep, phase: MirroringPhase, pid: u32) -> String {
    match (step, phase) {
        (RecoveryStep::Initial, MirroringPhase::Starting) => {
            format!("正在启动投屏（PID {pid}），等待窗口打开...")
        }
        (RecoveryStep::Initial, _) => format!("投屏已启动（PID {pid}）"),
        (RecoveryStep::RetryH265, MirroringPhase::Starting) => {
            "检测到 H.265 编码中断，正在重启 H.265 投屏，等待窗口打开...".into()
        }
        (RecoveryStep::RetryH265, _) => "检测到 H.265 编码中断，已重新启动 H.265 投屏".into(),
        (RecoveryStep::FallbackH264, MirroringPhase::Starting) => {
            "H.265 编码再次中断，正在切换到 H.264，等待窗口打开...".into()
        }
        (RecoveryStep::FallbackH264, _) => "H.265 编码再次中断，已切换到 H.264".into(),
    }
}

struct MirroringRun {
    serial: String,
    pid: u32,
    options: ScrcpyLaunchOptions,
    step: RecoveryStep,
    monitor_window: bool,
}

struct OutputReaders {
    stdout: Option<JoinHandle<()>>,
    stderr: Option<JoinHandle<()>>,
}

async fn watch_scrcpy(
    mut child: Child,
    run: MirroringRun,
    monitor: MirroringMonitorConfig,
    mut stop: watch::Receiver<bool>,
    devices: Arc<DeviceUseCases>,
    intents: UnboundedSender<AppIntent>,
) {
    let MirroringRun {
        serial,
        pid,
        options,
        step,
        monitor_window,
    } = run;
    let summary = Arc::new(Mutex::new(ScrcpyOutputSummary::default()));
    let (ready_tx, ready_rx) = watch::channel(false);
    let readers = spawn_output_readers(&mut child, &serial, summary.clone(), ready_tx);
    let is_ready = Arc::new(AtomicBool::new(!monitor_window));
    let monitor_cancel = monitor_window.then(|| {
        spawn_startup_monitor(
            serial.clone(),
            pid,
            monitor,
            is_ready.clone(),
            ready_rx,
            intents.clone(),
        )
    });

    let next = step.next().filter(|_| options.uses_h265_video());
    let (restart, exit_error) = tokio::select! {
        biased;
        _ = stop.changed() => {
            info!(%serial, pid, "收到停止信号，终止 scrcpy 进程树");
            scrcpy_process::stop_process_tree(&mut child, pid, is_ready.load(Ordering::Relaxed)).await;
            (false, None)
        }
        status = child.wait() => {
            let status_result = handle_process_exit(status, &serial, pid, step, readers, &summary).await;
            (
                step == RecoveryStep::RetryH265 && status_result.exit_code_one,
                status_result.error,
            )
        }
        () = wait_for_hevc_stall(&devices, &serial), if next.is_some() => {
            warn!(%serial, pid, ?step, "检测到 H.265 编码持续返回空帧");
            let recovered = recover_stalled_process(&mut child, &options, &serial, pid, &mut stop, &intents).await;
            (recovered, None)
        }
    };

    if let Some(cancel) = monitor_cancel {
        let _ = cancel.send(true);
    }

    let intent = match next.filter(|_| restart && !*stop.borrow()) {
        Some(next) => AppIntent::ScrcpyRecoveryRequested {
            serial,
            pid,
            options,
            next,
        },
        None => AppIntent::ScrcpyExited {
            serial,
            pid,
            error: exit_error,
        },
    };
    let _ = intents.send(intent);
}

fn spawn_output_readers(
    child: &mut Child,
    serial: &str,
    summary: Arc<Mutex<ScrcpyOutputSummary>>,
    ready_tx: watch::Sender<bool>,
) -> OutputReaders {
    let stdout = child.stdout.take().map(|pipe| {
        let device = serial.to_owned();
        let summary = summary.clone();
        tokio::spawn(async move {
            read_output_stream(pipe, |line| {
                debug!(serial = %device, "scrcpy: {}", line);
                if let Ok(mut guard) = summary.lock() {
                    guard.record_stdout(line);
                }
                if is_ready_log_line(line) {
                    let _ = ready_tx.send(true);
                }
            })
            .await;
        })
    });
    let stderr = child.stderr.take().map(|pipe| {
        let device = serial.to_owned();
        tokio::spawn(async move {
            read_output_stream(pipe, |line| {
                warn!(serial = %device, "scrcpy stderr: {}", line);
                if let Ok(mut guard) = summary.lock() {
                    guard.record_stderr(line);
                }
            })
            .await;
        })
    });
    OutputReaders { stdout, stderr }
}

async fn read_output_stream(pipe: impl AsyncRead + Unpin, mut on_line: impl FnMut(&str)) {
    let mut lines = BufReader::new(pipe).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        on_line(&line);
    }
}

fn spawn_startup_monitor(
    serial: String,
    pid: u32,
    config: MirroringMonitorConfig,
    is_ready: Arc<AtomicBool>,
    mut stdout_ready_rx: watch::Receiver<bool>,
    intents: UnboundedSender<AppIntent>,
) -> watch::Sender<bool> {
    let (cancel_tx, mut cancel_rx) = watch::channel(false);
    tokio::spawn(async move {
        let deadline = tokio::time::Instant::now() + config.startup_timeout;
        let mut timed_out = false;
        loop {
            if *cancel_rx.borrow() {
                return;
            }
            if *stdout_ready_rx.borrow() || probe_window_async(&config.window_probe, pid).await {
                is_ready.store(true, Ordering::Relaxed);
                let _ = intents.send(AppIntent::ScrcpyReady { serial, pid });
                return;
            }
            let sleep_duration = if timed_out {
                (config.poll_interval * 2).min(Duration::from_millis(500))
            } else {
                config.poll_interval
            };
            tokio::select! {
                biased;
                _ = cancel_rx.changed() => return,
                res = stdout_ready_rx.changed(), if !*stdout_ready_rx.borrow() => {
                    if res.is_err() {
                        // stdout 关闭说明进程即将或已经退出，仅等待窗口探测或取消
                        tokio::time::sleep(sleep_duration).await;
                    }
                }
                _ = tokio::time::sleep_until(deadline), if !timed_out => {
                    timed_out = true;
                    let _ = intents.send(AppIntent::ScrcpyStartTimedOut {
                        serial: serial.clone(),
                        pid,
                    });
                }
                _ = tokio::time::sleep(sleep_duration) => {}
            }
        }
    });
    cancel_tx
}

async fn probe_window_async(probe: &Arc<dyn Fn(u32) -> bool + Send + Sync>, pid: u32) -> bool {
    let probe = probe.clone();
    tokio::task::spawn_blocking(move || probe(pid))
        .await
        .unwrap_or(false)
}

struct ProcessExitSummary {
    exit_code_one: bool,
    error: Option<String>,
}

async fn handle_process_exit(
    status: std::io::Result<ExitStatus>,
    serial: &str,
    pid: u32,
    step: RecoveryStep,
    readers: OutputReaders,
    summary: &Mutex<ScrcpyOutputSummary>,
) -> ProcessExitSummary {
    drain_reader(readers.stdout).await;
    drain_reader(readers.stderr).await;

    if status.as_ref().is_ok_and(ExitStatus::success) {
        return ProcessExitSummary {
            exit_code_one: false,
            error: None,
        };
    }

    warn!(%serial, pid, ?status, "scrcpy 进程异常退出");
    let exit_code_one = status.as_ref().is_ok_and(|s| s.code() == Some(1));
    let retry_h265 = step == RecoveryStep::RetryH265 && exit_code_one;
    if retry_h265 {
        return ProcessExitSummary {
            exit_code_one: true,
            error: None,
        };
    }
    let captured = summary.lock().ok().and_then(|s| s.error_summary());
    let fallback = match status {
        Ok(code) => code
            .code()
            .map_or_else(|| "进程被信号终止".into(), |c| format!("退出码 {c}")),
        Err(err) => format!("等待进程退出失败: {err}"),
    };
    ProcessExitSummary {
        exit_code_one,
        error: Some(captured.unwrap_or(fallback)),
    }
}

async fn drain_reader(handle: Option<JoinHandle<()>>) {
    let Some(mut handle) = handle else {
        return;
    };
    if tokio::time::timeout(OUTPUT_DRAIN_TIMEOUT, &mut handle)
        .await
        .is_err()
    {
        handle.abort();
    }
}

async fn recover_stalled_process(
    child: &mut Child,
    options: &ScrcpyLaunchOptions,
    serial: &str,
    pid: u32,
    stop: &mut watch::Receiver<bool>,
    intents: &UnboundedSender<AppIntent>,
) -> bool {
    if !matches!(child.try_wait(), Ok(None)) {
        return false;
    }
    if !options.kills_adb_on_exit()
        && scrcpy_process::request_graceful_shutdown(child, pid, Duration::from_secs(2)).await
    {
        return true;
    }
    // Allow the recorder to finish the current file before opening a continuation.
    if options.recording_path().is_none() {
        scrcpy_process::kill_process_tree(child, pid).await;
        if !matches!(child.try_wait(), Ok(None)) {
            return true;
        }
    }
    if !matches!(child.try_wait(), Ok(None)) {
        return false;
    }
    let _ = intents.send(AppIntent::ScrcpyRecoveryBlocked {
        serial: serial.to_owned(),
        pid,
    });
    tokio::select! {
        biased;
        _ = stop.changed() => {
            scrcpy_process::stop_process_tree(child, pid, true).await;
        }
        _ = child.wait() => {}
    }
    false
}

#[cfg(test)]
#[path = "mirroring_tests.rs"]
mod tests;

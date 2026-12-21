use super::{device_store::tool_output_path, AppIntent, AppStore};
use crate::{
    mvi::state::ScreenRecordingState,
    scrcpy::{launch_scrcpy, ScrcpyLaunchOptions},
    scrcpy_process,
};
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    process::ExitStatus,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, BufReader},
    process::Child,
    sync::watch,
    task::JoinHandle,
};

const RECORDING_STOP_TIMEOUT: Duration = Duration::from_secs(10);
const OUTPUT_DRAIN_TIMEOUT: Duration = Duration::from_secs(2);

impl AppStore {
    pub(super) fn on_start_screen_recording(&mut self, binary_path: String) {
        if self.state.screen_recording.is_some() {
            self.state.status_message = "已有录屏任务，请先停止当前录屏".into();
            return;
        }
        if self.state.is_busy {
            self.state.status_message = "请等待当前操作完成后再开始录屏".into();
            return;
        }
        let serial = self.state.current_serial();
        if serial == "未连接" {
            self.state.status_message = "请先连接或选择一台设备".into();
            return;
        }
        if binary_path.trim().is_empty() {
            self.state.status_message = "未找到 scrcpy，请先在投屏页配置 scrcpy 路径".into();
            return;
        }
        let Some(local_path) = tool_output_path(&serial, "record", "mp4") else {
            self.state.status_message = "无法确定保存目录".into();
            return;
        };

        let options = screen_recording_options(binary_path, &local_path);
        let (stop_tx, stop_rx) = watch::channel(false);
        self.screen_recording_stop_tx = Some(stop_tx);
        self.state.screen_recording = Some(ScreenRecordingState {
            serial: serial.clone(),
            is_stopping: false,
        });
        self.state.status_message =
            format!("正在录制设备 [{serial}] 屏幕，点击“停止录屏”结束并保存");

        let tx = self.intent_sender.clone();
        tokio::spawn(async move {
            let message = match run_screen_recording(&serial, options, local_path, stop_rx).await {
                Ok(path) => format!("录屏已保存: {:?}", path),
                Err(error) => format!("录屏失败: {error}"),
            };
            let _ = tx.send(AppIntent::ScreenRecordingFinished { serial, message });
        });
    }

    pub(super) fn on_stop_screen_recording(&mut self) {
        let Some(recording) = self.state.screen_recording.as_mut() else {
            return;
        };
        if recording.is_stopping {
            return;
        }
        recording.is_stopping = true;
        self.state.status_message =
            format!("正在停止设备 [{}] 录屏并封装视频...", recording.serial);
        if let Some(stop_tx) = &self.screen_recording_stop_tx {
            let _ = stop_tx.send(true);
        }
    }

    pub(super) fn on_screen_recording_finished(&mut self, serial: String, message: String) {
        if self
            .state
            .screen_recording
            .as_ref()
            .is_none_or(|recording| recording.serial != serial)
        {
            return;
        }
        self.state.screen_recording = None;
        self.screen_recording_stop_tx = None;
        self.state.status_message = message;
    }
}

fn screen_recording_options(binary_path: String, local_path: &Path) -> ScrcpyLaunchOptions {
    ScrcpyLaunchOptions {
        binary_path,
        max_size: None,
        max_fps: None,
        bit_rate: None,
        video_codec: None,
        audio: false,
        stay_awake: false,
        extra_args: vec![
            "--no-window".into(),
            format!("--record={}", local_path.display()),
        ],
    }
}

async fn run_screen_recording(
    serial: &str,
    options: ScrcpyLaunchOptions,
    local_path: PathBuf,
    stop_rx: watch::Receiver<bool>,
) -> Result<PathBuf, String> {
    let mut child = launch_scrcpy(serial, &options).await?;
    let pid = child.id().expect("spawned scrcpy child has a process ID");
    let stdout = child.stdout.take().map(spawn_output_reader);
    let stderr = child.stderr.take().map(spawn_output_reader);
    let (exit, forced_stop) = wait_for_recording_exit(&mut child, pid, stop_rx).await;
    let output = collect_output(stdout, stderr).await;
    finish_screen_recording(local_path, exit, forced_stop, output).await
}

async fn wait_for_recording_exit(
    child: &mut Child,
    pid: u32,
    mut stop_rx: watch::Receiver<bool>,
) -> (Option<std::io::Result<ExitStatus>>, bool) {
    tokio::select! {
        status = child.wait() => (Some(status), false),
        _ = stop_rx.changed() => {
            let graceful = scrcpy_process::request_graceful_shutdown(
                child,
                pid,
                RECORDING_STOP_TIMEOUT,
            ).await;
            if !graceful {
                scrcpy_process::kill_process_tree(child, pid).await;
            }
            (None, !graceful)
        }
    }
}

async fn finish_screen_recording(
    local_path: PathBuf,
    exit: Option<std::io::Result<ExitStatus>>,
    forced_stop: bool,
    output: String,
) -> Result<PathBuf, String> {
    if forced_stop {
        return Err(format!(
            "停止录屏超时，已强制结束进程，请检查视频是否可用: {:?}",
            local_path
        ));
    }
    if let Some(status) = exit {
        let status = status.map_err(|error| format!("等待录屏进程结束失败: {error}"))?;
        if !status.success() {
            return Err(if output.is_empty() {
                format!("scrcpy 异常退出: {status}")
            } else {
                output
            });
        }
    }

    let metadata = tokio::fs::metadata(&local_path)
        .await
        .map_err(|error| format!("无法读取录屏文件 {:?}: {error}", local_path))?;
    if metadata.len() == 0 {
        return Err("录屏文件为空".into());
    }
    Ok(local_path)
}

fn spawn_output_reader(pipe: impl AsyncRead + Unpin + Send + 'static) -> JoinHandle<String> {
    tokio::spawn(async move {
        let mut lines = BufReader::new(pipe).lines();
        let mut tail = VecDeque::with_capacity(8);
        while let Ok(Some(line)) = lines.next_line().await {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            if tail.len() == 8 {
                tail.pop_front();
            }
            tail.push_back(line.to_owned());
        }
        tail.into_iter().collect::<Vec<_>>().join("\n")
    })
}

async fn collect_output(
    stdout: Option<JoinHandle<String>>,
    stderr: Option<JoinHandle<String>>,
) -> String {
    let mut parts = Vec::new();
    for handle in [stdout, stderr].into_iter().flatten() {
        let mut handle = handle;
        match tokio::time::timeout(OUTPUT_DRAIN_TIMEOUT, &mut handle).await {
            Ok(Ok(output)) if !output.is_empty() => parts.push(output),
            Ok(Ok(_)) => {}
            Ok(Err(_)) | Err(_) => handle.abort(),
        }
    }
    parts.join("\n")
}

#[cfg(test)]
#[path = "screen_recording_tests.rs"]
mod tests;

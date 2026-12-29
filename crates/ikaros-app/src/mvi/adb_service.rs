use super::{AppIntent, AppStore, DeviceUseCases};
use std::{sync::Arc, time::Duration};
use tokio::sync::{mpsc, watch};
use tokio::time::{sleep, timeout};

impl AppStore {
    pub(crate) fn start_device_tracking(&mut self) {
        let devices = self.device_usecases.clone();
        let tx = self.intent_sender.clone();
        self.device_tracking_task = Some(tokio::spawn(track_devices(devices, tx)));
    }

    pub(crate) async fn stop_adb_on_exit(&mut self) {
        let sessions = self.disconnect_adb_clients();
        if let Some(mut task) = self.adb_service_task.take() {
            // 退出优先，避免仍在等待投屏结束的重启任务稍后又启动服务。
            if timeout(Duration::from_secs(2), &mut task).await.is_err() {
                task.abort();
                let _ = task.await;
            }
        } else {
            let _ = timeout(Duration::from_secs(2), wait_for_scrcpy(sessions)).await;
        }
        if let Err(error) = self.device_usecases.stop_adb_server().await {
            tracing::warn!("退出时停止 ADB 服务失败: {error}");
        }
    }

    pub(super) fn change_adb_service(&mut self, stop: bool) {
        let paused = self.state.adb_service.paused;
        if self.state.adb_service.busy || (paused && stop) {
            return;
        }
        let sessions = self.disconnect_adb_clients();
        let message = match (stop, paused) {
            (true, _) => "正在停止 ADB 服务…",
            (_, true) => "正在启动 ADB 服务…",
            _ => "正在重启 ADB 服务…",
        };
        self.state.adb_service.busy = true;
        self.set_adb_message(Ok(message));

        let devices = self.device_usecases.clone();
        let tx = self.intent_sender.clone();
        self.adb_service_task = Some(tokio::spawn(async move {
            wait_for_scrcpy(sessions).await;
            let (paused, result) = change_service(&devices, stop, paused).await;
            let _ = tx.send(AppIntent::AdbServiceFinished { paused, result });
        }));
    }

    pub(super) fn adb_service_finished(
        &mut self,
        paused: bool,
        result: Result<&'static str, String>,
    ) {
        self.adb_service_task = None;
        self.state.adb_service.busy = false;
        self.state.adb_service.paused = paused;
        self.set_adb_message(result);
        if !paused {
            self.start_device_tracking();
        }
    }

    fn set_adb_message(&mut self, result: Result<&'static str, String>) {
        let service = &mut self.state.adb_service;
        service.error = result.is_err();
        service.message = result.map(String::from).unwrap_or_else(|e| e);
        self.state.status_message.clone_from(&service.message);
        self.state.is_busy = false;
    }

    fn disconnect_adb_clients(&mut self) -> Vec<watch::Sender<bool>> {
        if let Some(task) = self.device_tracking_task.take() {
            task.abort();
        }
        self.on_devices_updated(Vec::new(), false);
        self.on_interrupt_shell();
        self.on_cancel_transfer();
        self.on_cancel_apk_installs();

        // 移除旧 PID，避免排队中的 H.265 恢复请求启动新的投屏进程。
        self.state.mirroring_processes.clear();
        let mut sessions: Vec<_> = self.scrcpy_stop_txs.drain().map(|(_, tx)| tx).collect();
        if let Some(tx) = self.screen_recording_stop_tx.take() {
            sessions.push(tx);
        }
        for tx in &sessions {
            let _ = tx.send(true);
        }
        sessions
    }
}

async fn change_service(
    devices: &DeviceUseCases,
    stop: bool,
    paused: bool,
) -> (bool, Result<&'static str, String>) {
    if !paused {
        if let Err(error) = devices.stop_adb_server().await {
            return (false, Err(format!("停止 ADB 服务失败：{error}")));
        }
    }
    if stop {
        return (
            true,
            Ok("ADB 服务已停止，自动重连已暂停。点击“启动 ADB 服务”即可恢复。"),
        );
    }
    match devices.start_adb_server().await {
        Ok(()) if paused => (false, Ok("ADB 服务已启动，已恢复设备监听。")),
        Ok(()) => (false, Ok("ADB 服务已重启，已恢复设备监听。")),
        Err(error) => (
            true,
            Err(format!("启动 ADB 服务失败，自动重连已暂停：{error}")),
        ),
    }
}

/// scrcpy 清理时还会调用 adb，等停止信号的接收端退出后再关闭服务。
async fn wait_for_scrcpy(sessions: Vec<watch::Sender<bool>>) {
    let wait = async {
        for tx in sessions {
            tx.closed().await;
        }
    };
    if timeout(Duration::from_secs(11), wait).await.is_err() {
        tracing::warn!("等待投屏或录屏结束超时");
    }
}

/// 读取与转发属于同一个任务，暂停监听时同时关闭 TCP 流和重试定时器。
async fn track_devices(devices: Arc<DeviceUseCases>, tx: mpsc::UnboundedSender<AppIntent>) {
    let mut disconnected = false;
    loop {
        let (updates, mut rx) = mpsc::unbounded_channel();
        let forward = async {
            while let Some(list) = rx.recv().await {
                if disconnected {
                    disconnected = false;
                    let _ = tx.send(AppIntent::SetStatusMessage {
                        message: "设备监听已恢复".into(),
                        is_busy: false,
                    });
                }
                let _ = tx.send(AppIntent::DevicesUpdated(list));
            }
        };
        let _ = tokio::join!(devices.track_devices(updates), forward);
        if !disconnected {
            disconnected = true;
            let _ = tx.send(AppIntent::DeviceTrackingLost);
        }
        sleep(Duration::from_secs(2)).await;
    }
}

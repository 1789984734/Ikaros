use super::{AppIntent, AppStore};
use ikaros_domain::{Device, DeviceStatus, DomainError};
use ikaros_usecase::DeviceUseCases;
use std::{net::SocketAddr, sync::Arc, time::Duration};
use tokio::{sync::mpsc::UnboundedSender, task::JoinHandle, time::sleep};

// ADB 首次握手可能需要约 10 秒，短暂的 offline 不应打断正在建立的连接。
const OFFLINE_GRACE: Duration = Duration::from_secs(12);

pub(super) struct OfflineWatch {
    transport_id: Option<String>,
    task: JoinHandle<()>,
}

impl Drop for OfflineWatch {
    fn drop(&mut self) {
        self.task.abort();
    }
}

pub(crate) fn is_remote_address(serial: &str) -> bool {
    if let Ok(addr) = serial.parse::<SocketAddr>() {
        return addr.port() != 0;
    }
    let Some((host, port)) = serial.split_once(':') else {
        return false;
    };
    port.bytes().all(|b| b.is_ascii_digit())
        && port.parse::<u16>().is_ok_and(|n| n > 0)
        && host
            .strip_suffix('.')
            .unwrap_or(host)
            .split('.')
            .all(|label| {
                label.bytes().any(|b| b.is_ascii_alphanumeric())
                    && label
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
            })
}

pub(crate) fn is_remote_device(device: &Device) -> bool {
    !device.is_usb && is_remote_address(&device.serial)
}

fn offline_remote(device: &Device) -> bool {
    device.status == DeviceStatus::Offline && is_remote_device(device)
}

impl AppStore {
    pub(super) fn watch_offline_remotes(&mut self, devices: &[Device]) {
        self.offline_remotes.retain(|serial, watch| {
            same_offline_transport(devices, serial, watch.transport_id.as_deref())
        });
        for device in devices.iter().filter(|device| offline_remote(device)) {
            if !same_offline_transport(devices, &device.serial, device.transport_id.as_deref()) {
                continue;
            }
            self.offline_remotes
                .entry(device.serial.clone())
                .or_insert_with(|| {
                    OfflineWatch::start(
                        device,
                        self.device_usecases.clone(),
                        self.intent_sender.clone(),
                    )
                });
        }
    }
}

impl OfflineWatch {
    fn start(
        device: &Device,
        usecases: Arc<DeviceUseCases>,
        tx: UnboundedSender<AppIntent>,
    ) -> Self {
        let serial = device.serial.clone();
        let transport_id = device.transport_id.clone();
        let delay = sleep(OFFLINE_GRACE);
        let task = tokio::spawn(async move {
            delay.await;
            match disconnect_if_still_offline(&usecases, &serial, transport_id.as_deref()).await {
                Ok(devices) => {
                    let _ = tx.send(AppIntent::DevicesUpdated(devices));
                }
                Err(error) => tracing::warn!("清理离线设备 {serial} 失败: {error}"),
            }
        });
        Self {
            transport_id: device.transport_id.clone(),
            task,
        }
    }
}

// ADB 只能按地址断开。同地址有多个记录或已换连接时不能沿用原来的计时。
fn same_offline_transport(devices: &[Device], serial: &str, transport_id: Option<&str>) -> bool {
    let mut matches = devices.iter().filter(|device| device.serial == serial);
    let Some(device) = matches.next() else {
        return false;
    };
    matches.next().is_none()
        && device.transport_id.as_deref() == transport_id
        && offline_remote(device)
}

async fn disconnect_if_still_offline(
    usecases: &DeviceUseCases,
    serial: &str,
    transport_id: Option<&str>,
) -> Result<Vec<Device>, DomainError> {
    let devices = usecases.get_devices().await?;
    if !same_offline_transport(&devices, serial, transport_id) {
        return Ok(devices);
    }
    usecases.disconnect_remote(serial).await?;
    tracing::info!("远程设备 {serial} 持续离线，已自动断开");
    usecases.get_devices().await
}

#[cfg(test)]
#[path = "remote_devices_tests.rs"]
mod tests;

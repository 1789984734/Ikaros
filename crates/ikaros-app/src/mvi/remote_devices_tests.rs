use super::*;
use ikaros_adb::AdbClient;
use ikaros_usecase::{AppUseCases, FileUseCases, LogcatUseCases, PerformanceUseCases};
use tokio::sync::mpsc::{self, UnboundedReceiver};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    time::{advance, pause, resume, timeout},
};

async fn store(adb: Arc<AdbClient>) -> (AppStore, UnboundedReceiver<AppIntent>, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let store = AppStore::new(
        Arc::new(DeviceUseCases::new(adb.clone())),
        Arc::new(FileUseCases::new(adb.clone())),
        Arc::new(AppUseCases::new(adb.clone())),
        Arc::new(LogcatUseCases::new(adb.clone())),
        tx,
        dir.path().join("logs"),
        Arc::new(PerformanceUseCases::new(adb)),
    );
    assert!(matches!(
        rx.recv().await,
        Some(AppIntent::LogRecordingUpdated { .. })
    ));
    (store, rx, dir)
}

const REMOTE: &str = "phone.example.com:5555";
const OFFLINE: &str = "phone.example.com:5555 offline transport_id:42\n";

fn device(serial: &str, status: DeviceStatus) -> Device {
    Device {
        serial: serial.into(),
        status,
        model: None,
        product: None,
        device: None,
        is_usb: false,
        transport_id: Some("42".into()),
    }
}

async fn fake_adb() -> (Arc<AdbClient>, TcpListener) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    (
        Arc::new(AdbClient::new(listener.local_addr().unwrap())),
        listener,
    )
}

async fn expect_request(listener: &TcpListener, expected: &str) -> TcpStream {
    let (mut stream, _) = timeout(Duration::from_secs(2), listener.accept())
        .await
        .unwrap()
        .unwrap();
    let request = format!("{:04x}{expected}", expected.len());
    let mut bytes = vec![0; request.len()];
    stream.read_exact(&mut bytes).await.unwrap();
    assert_eq!(bytes, request.as_bytes());
    stream
}

async fn respond(listener: &TcpListener, expected: &str, body: &str) {
    let mut stream = expect_request(listener, expected).await;
    let reply = format!("OKAY{:04x}{body}", body.len());
    stream.write_all(reply.as_bytes()).await.unwrap();
}

#[test]
fn only_remote_addresses_can_be_disconnected_automatically() {
    for serial in [REMOTE, "198.18.0.5:5500", "[::1]:5555", "localhost:12345"] {
        assert!(offline_remote(&device(serial, DeviceStatus::Offline)));
    }
    for serial in [
        "",
        "USB123",
        "emulator-5554",
        ":5555",
        "host:",
        "host:0",
        "host:65536",
        "a:b:5555",
        "tcp:host:5555",
    ] {
        assert!(!offline_remote(&device(serial, DeviceStatus::Offline)));
    }
    let mut usb = device(REMOTE, DeviceStatus::Offline);
    usb.is_usb = true;
    assert!(!offline_remote(&usb));
}

#[tokio::test]
async fn failed_handshake_without_tracking_is_cleaned_up_even_after_duplicate_updates() {
    let (adb, server) = fake_adb().await;
    let (mut store, mut rx, _dir) = store(adb).await;
    store
        .dispatch(AppIntent::WirelessConnect(REMOTE.into()))
        .await;
    respond(
        &server,
        "host:connect:phone.example.com:5555",
        "failed to connect to phone.example.com:5555",
    )
    .await;
    respond(&server, "host:devices-l", OFFLINE).await;
    let devices = rx.recv().await.unwrap();
    let message = rx.recv().await.unwrap();
    pause();
    store.dispatch(devices.clone()).await;
    store.dispatch(message).await;
    assert!(store.state.status_message.contains("失败"));
    assert!(!store.state.is_busy);
    assert!(rx.try_recv().is_err());
    advance(OFFLINE_GRACE - Duration::from_secs(1)).await;
    store.dispatch(devices).await;
    advance(Duration::from_secs(1)).await;
    resume();
    respond(&server, "host:devices-l", OFFLINE).await;
    respond(
        &server,
        "host:disconnect:phone.example.com:5555",
        "disconnected phone.example.com:5555",
    )
    .await;
    respond(&server, "host:devices-l", "").await;
    store.dispatch(rx.recv().await.unwrap()).await;
    assert!(store.offline_remotes.is_empty());
    assert!(store.state.devices.is_empty());
}

#[tokio::test]
async fn external_device_drops_once_and_only_that_address_is_disconnected() {
    let (adb, server) = fake_adb().await;
    let (mut store, mut rx, _dir) = store(adb).await;
    let mut usb = device("usb-device", DeviceStatus::Device);
    usb.is_usb = true;
    usb.transport_id = Some("13".into());
    store.state.devices = vec![usb.clone(), device(REMOTE, DeviceStatus::Device)];
    store.state.is_busy = true;
    pause();
    store
        .dispatch(AppIntent::DevicesUpdated(vec![
            usb,
            device(REMOTE, DeviceStatus::Offline),
        ]))
        .await;
    assert!(rx.try_recv().is_err());
    assert!(store.state.is_busy);
    advance(OFFLINE_GRACE).await;
    resume();
    let connected = "usb-device device usb:1-3 transport_id:13\nother:5555 device transport_id:7\n";
    respond(&server, "host:devices-l", &format!("{connected}{OFFLINE}")).await;
    respond(
        &server,
        "host:disconnect:phone.example.com:5555",
        "disconnected phone.example.com:5555",
    )
    .await;
    respond(&server, "host:devices-l", connected).await;
    store.dispatch(rx.recv().await.unwrap()).await;
    assert_eq!(store.state.current_serial(), "usb-device");
    assert!(store.state.is_busy);
    assert!(rx.try_recv().is_err());
    assert!(store.offline_remotes.is_empty());
}

#[tokio::test]
async fn recovery_disappearance_and_authorization_cancel_offline_deadline() {
    let (adb, _server) = fake_adb().await;
    let (mut store, _rx, _dir) = store(adb).await;
    for status in [
        Some(DeviceStatus::Unauthorized),
        Some(DeviceStatus::Unknown("authorizing".into())),
        Some(DeviceStatus::Device),
        None,
    ] {
        store
            .dispatch(AppIntent::DevicesUpdated(vec![device(
                REMOTE,
                DeviceStatus::Offline,
            )]))
            .await;
        assert!(store.offline_remotes.contains_key(REMOTE));
        let devices = status.map(|s| device(REMOTE, s)).into_iter().collect();
        store.dispatch(AppIntent::DevicesUpdated(devices)).await;
        assert!(store.offline_remotes.is_empty());
    }
}

#[tokio::test]
async fn final_check_protects_recovered_replaced_and_usb_devices() {
    let (adb, server) = fake_adb().await;
    let usecases = DeviceUseCases::new(adb);
    let snapshots = [
        "",
        "phone.example.com:5555 device transport_id:42",
        "phone.example.com:5555 offline transport_id:43",
        "phone.example.com:5555 offline usb:1-2 transport_id:42",
        "phone.example.com:5555 unauthorized transport_id:42",
        "phone.example.com:5555 authorizing transport_id:42",
        "phone.example.com:5555 offline transport_id:42\nphone.example.com:5555 device transport_id:43",
    ];
    for list in snapshots {
        let (result, _) = tokio::join!(
            disconnect_if_still_offline(&usecases, REMOTE, Some("42")),
            respond(&server, "host:devices-l", list)
        );
        assert_eq!(result.unwrap().len(), list.lines().count());
    }
}

#[tokio::test]
async fn adb_okay_does_not_guarantee_a_successful_connection() {
    let (adb, server) = fake_adb().await;
    let usecases = DeviceUseCases::new(adb);
    for (body, success) in [
        ("connected to phone.example.com:5555", true),
        ("already connected to phone.example.com:5555", true),
        ("failed to connect to phone.example.com:5555", false),
        ("failed to authenticate to phone.example.com:5555", false),
        ("cannot connect: Connection refused", false),
        ("", false),
    ] {
        let (result, _) = tokio::join!(
            usecases.connect_remote(REMOTE),
            respond(&server, "host:connect:phone.example.com:5555", body)
        );
        assert_eq!(result.is_ok(), success, "{body}");
    }
    assert!(usecases.disconnect_remote("  ").await.is_err());
}

#[tokio::test]
async fn tracking_keeps_initial_empty_list_and_ignores_repeated_offline_notifications() {
    let (adb, listener) = fake_adb().await;
    let (tx, mut rx) = mpsc::unbounded_channel();
    let server = async {
        let mut stream = expect_request(&listener, "host:track-devices-l").await;
        stream.write_all(b"OKAY").await.unwrap();
        for list in ["", "", OFFLINE, OFFLINE, OFFLINE, ""] {
            stream
                .write_all(format!("{:04x}{list}", list.len()).as_bytes())
                .await
                .unwrap();
        }
    };
    let usecases = DeviceUseCases::new(adb);
    let (result, _) = tokio::join!(usecases.track_devices(tx), server);
    result.unwrap();
    assert!(rx.recv().await.unwrap().is_empty());
    assert_eq!(rx.recv().await.unwrap()[0].status, DeviceStatus::Offline);
    assert!(rx.recv().await.unwrap().is_empty());
    assert!(rx.recv().await.is_none());
}

#[tokio::test]
async fn new_transport_and_restarted_server_cannot_inherit_a_deadline() {
    let (adb, server) = fake_adb().await;
    let (mut store, _rx, _dir) = store(adb).await;
    let mut remote = device(REMOTE, DeviceStatus::Offline);
    pause();
    store
        .dispatch(AppIntent::DevicesUpdated(vec![remote.clone()]))
        .await;
    advance(OFFLINE_GRACE - Duration::from_secs(1)).await;
    remote.transport_id = Some("43".into());
    store
        .dispatch(AppIntent::DevicesUpdated(vec![remote]))
        .await;
    advance(Duration::from_secs(2)).await;
    assert_eq!(
        store.offline_remotes[REMOTE].transport_id.as_deref(),
        Some("43")
    );
    store.dispatch(AppIntent::DeviceTrackingLost).await;
    assert!(store.offline_remotes.is_empty());
    assert!(timeout(OFFLINE_GRACE, server.accept()).await.is_err());
}

#[tokio::test]
async fn offline_selected_device_rejects_stale_details_and_does_not_start_background_work() {
    let (adb, _server) = fake_adb().await;
    let (mut store, mut rx, _dir) = store(adb).await;
    store.state.devices = vec![device(REMOTE, DeviceStatus::Device)];
    store
        .dispatch(AppIntent::DevicesUpdated(vec![device(
            REMOTE,
            DeviceStatus::Offline,
        )]))
        .await;
    store.dispatch(AppIntent::SelectDevice(0)).await;
    store
        .dispatch(AppIntent::DeviceDetailLoaded(ikaros_domain::DeviceDetail {
            serial: REMOTE.into(),
            ..Default::default()
        }))
        .await;
    for tab in [2, 3, 4, 6] {
        store.dispatch(AppIntent::SwitchTab(tab)).await;
    }
    assert!(store.state.status_message.contains("离线"));
    assert!(store.state.selected_device_detail.is_none());
    assert!(store.performance_task.is_none());
    assert!(store.performance_packages_task.is_none());
    assert!(rx.try_recv().is_err());
}

#[tokio::test]
async fn failed_verification_never_triggers_a_disconnect() {
    let (adb, server) = fake_adb().await;
    let usecases = DeviceUseCases::new(adb);
    let fail_query = async {
        let mut stream = expect_request(&server, "host:devices-l").await;
        stream.write_all(b"FAIL0004busy").await.unwrap();
    };
    let (result, _) = tokio::join!(
        disconnect_if_still_offline(&usecases, REMOTE, Some("42")),
        fail_query,
    );
    assert!(result.unwrap_err().to_string().contains("busy"));
}

#[test]
fn can_disconnect_current_requires_non_usb_remote_address() {
    let remote = device(REMOTE, DeviceStatus::Device);
    let offline_remote = device(REMOTE, DeviceStatus::Offline);
    let mut usb_with_remote_name = device(REMOTE, DeviceStatus::Device);
    usb_with_remote_name.is_usb = true;
    let mut usb = device("USB123", DeviceStatus::Device);
    usb.is_usb = true;

    let mut view = crate::mvi::AppViewState {
        devices: vec![usb, usb_with_remote_name, remote.clone(), offline_remote],
        selected_device_idx: 0,
        ..Default::default()
    };
    assert!(!view.can_disconnect_current());
    view.selected_device_idx = 1;
    assert!(!view.can_disconnect_current());
    view.selected_device_idx = 2;
    assert!(view.can_disconnect_current());
    view.selected_device_idx = 3;
    assert!(view.can_disconnect_current());
    view.devices = vec![device("emulator-5554", DeviceStatus::Device)];
    assert!(!view.can_disconnect_current());
    view.devices.clear();
    assert!(!view.can_disconnect_current());
}

#[tokio::test]
async fn disconnect_current_device_disconnects_captured_target_and_refreshes() {
    let (adb, server) = fake_adb().await;
    let (mut store, mut rx, _dir) = store(adb).await;
    let mut usb = device("USB123", DeviceStatus::Device);
    usb.is_usb = true;
    store.state.devices = vec![usb, device(REMOTE, DeviceStatus::Device)];
    store.state.selected_device_idx = 1;

    store.dispatch(AppIntent::DisconnectCurrentDevice).await;
    assert!(store.state.is_busy);
    store.state.selected_device_idx = 0;

    respond(
        &server,
        &format!("host:disconnect:{REMOTE}"),
        &format!("disconnected {REMOTE}"),
    )
    .await;
    let message = rx.recv().await.unwrap();
    let refresh = rx.recv().await.unwrap();
    assert!(matches!(
        &message,
        AppIntent::SetStatusMessage { message, is_busy: false } if message.contains("已断开")
    ));
    assert!(matches!(refresh, AppIntent::RefreshDevices));
    store.dispatch(message).await;
    assert!(!store.state.is_busy);
    store.dispatch(refresh).await;
    assert!(store.state.is_busy);

    respond(&server, "host:devices-l", "").await;
    let updated = rx.recv().await.unwrap();
    store.dispatch(updated).await;
    assert!(store.state.devices.is_empty());
    assert_eq!(store.state.current_serial(), "未连接");
    assert!(!store.state.is_busy);
    assert!(!store.state.can_disconnect_current());
}

#[tokio::test]
async fn disconnect_rejects_usb_and_non_remote_targets_without_adb_requests() {
    let (adb, server) = fake_adb().await;
    let (mut store, _rx, _dir) = store(adb).await;
    let mut usb = device("USB123", DeviceStatus::Device);
    usb.is_usb = true;
    store.state.devices = vec![usb, device("emulator-5554", DeviceStatus::Device)];
    store.state.selected_device_idx = 0;

    store.dispatch(AppIntent::DisconnectCurrentDevice).await;
    assert!(store.state.status_message.contains("USB"));
    assert!(!store.state.is_busy);

    store.state.selected_device_idx = 1;
    store.dispatch(AppIntent::DisconnectCurrentDevice).await;
    assert!(store.state.status_message.contains("无线地址"));
    assert!(!store.state.is_busy);

    store
        .dispatch(AppIntent::WirelessDisconnect("USB123".into()))
        .await;
    assert!(store.state.status_message.contains("仅支持断开"));
    assert!(!store.state.is_busy);

    store
        .dispatch(AppIntent::WirelessDisconnect("  ".into()))
        .await;
    assert!(store.state.status_message.contains("请输入"));
    assert!(!store.state.is_busy);

    assert!(timeout(Duration::from_millis(50), server.accept())
        .await
        .is_err());
}

async fn finish_service_change(store: &mut AppStore, rx: &mut UnboundedReceiver<AppIntent>) {
    let result = timeout(Duration::from_secs(2), rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(
        matches!(result, AppIntent::AdbServiceFinished { .. }),
        "{result:?}"
    );
    store.dispatch(result).await;
    assert!(!store.state.adb_service.busy);
}

#[tokio::test]
async fn stopping_pauses_tracking_and_rejects_stale_devices_until_resumed() {
    let (adb, server) = fake_adb().await;
    let (mut store, mut rx, _dir) = store(adb).await;
    store.start_device_tracking();
    let mut tracking = expect_request(&server, "host:track-devices-l").await;
    tracking
        .write_all(format!("OKAY{:04x}{OFFLINE}", OFFLINE.len()).as_bytes())
        .await
        .unwrap();
    store.dispatch(rx.recv().await.unwrap()).await;
    assert!(store.offline_remotes.contains_key(REMOTE));
    store.dispatch(AppIntent::StopAdbService).await;
    assert!(store.state.adb_service.busy);
    store.dispatch(AppIntent::RestartAdbService).await;
    assert!(store.state.devices.is_empty());
    let mut kill = expect_request(&server, "host:kill").await;
    kill.write_all(b"OKAY").await.unwrap();
    drop(kill);
    finish_service_change(&mut store, &mut rx).await;
    assert!(store.state.adb_service.paused);
    assert!(store.offline_remotes.is_empty());
    assert_eq!(
        timeout(Duration::from_secs(1), tracking.read(&mut [0]))
            .await
            .unwrap()
            .unwrap(),
        0
    );
    assert!(store.device_usecases.get_devices().await.is_err());

    store.dispatch(AppIntent::DeviceTrackingLost).await;
    store
        .dispatch(AppIntent::DevicesRefreshed(vec![device(
            REMOTE,
            DeviceStatus::Device,
        )]))
        .await;
    store.dispatch(AppIntent::RefreshDevices).await;
    assert!(store.state.devices.is_empty());
    assert!(store.state.status_message.contains("已暂停"));
    pause();
    assert!(timeout(Duration::from_secs(5), server.accept())
        .await
        .is_err());
    resume();

    // 其他工具已经启动了服务，恢复时应复用它。
    store.dispatch(AppIntent::RestartAdbService).await;
    respond(&server, "host:version", "0029").await;
    finish_service_change(&mut store, &mut rx).await;
    assert!(store.state.adb_service.tracking_enabled());
    let _stream = expect_request(&server, "host:track-devices-l").await;
}

#[tokio::test]
async fn restart_waits_for_scrcpy_and_server_shutdown_then_resumes_tracking() {
    let (adb, server) = fake_adb().await;
    let (mut store, mut rx, _dir) = store(adb).await;
    let (tx, mut session) = tokio::sync::watch::channel(false);
    store.scrcpy_stop_txs.insert(121, tx);
    store.dispatch(AppIntent::RestartAdbService).await;
    session.changed().await.unwrap();
    assert!(*session.borrow());
    assert!(timeout(Duration::from_millis(30), server.accept())
        .await
        .is_err());
    drop(session);

    let mut kill = expect_request(&server, "host:kill").await;
    kill.write_all(b"OKAY").await.unwrap();
    assert!(timeout(Duration::from_millis(30), server.accept())
        .await
        .is_err());
    drop(kill);
    respond(&server, "host:version", "0029").await;
    finish_service_change(&mut store, &mut rx).await;
    assert!(store.state.adb_service.message.contains("已重启"));
    let mut tracking = expect_request(&server, "host:track-devices-l").await;
    tracking.write_all(b"OKAY0000").await.unwrap();
    assert!(
        matches!(rx.recv().await, Some(AppIntent::DevicesUpdated(devices)) if devices.is_empty())
    );
}

#[tokio::test]
async fn stop_rejection_restores_tracking_and_failed_start_stays_paused() {
    let (adb, server) = fake_adb().await;
    let (mut store, mut rx, _dir) = store(adb).await;
    store.dispatch(AppIntent::StopAdbService).await;
    let mut kill = expect_request(&server, "host:kill").await;
    kill.write_all(b"FAIL0004busy").await.unwrap();
    finish_service_change(&mut store, &mut rx).await;
    assert!(store.state.adb_service.tracking_enabled());
    assert!(store.state.adb_service.error);
    assert!(store.state.adb_service.message.contains("busy"));
    let _tracking = expect_request(&server, "host:track-devices-l").await;

    store.dispatch(AppIntent::RestartAdbService).await;
    let mut kill = expect_request(&server, "host:kill").await;
    kill.write_all(b"OKAY").await.unwrap();
    drop(kill);
    let mut check = expect_request(&server, "host:version").await;
    check.write_all(b"FAIL0004busy").await.unwrap();
    finish_service_change(&mut store, &mut rx).await;
    assert!(store.state.adb_service.error);
    assert!(store.state.adb_service.paused);
    assert!(store.device_tracking_task.is_none());
}

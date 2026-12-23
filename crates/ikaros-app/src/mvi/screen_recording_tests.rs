use super::*;
use crate::scrcpy::build_scrcpy_args;
use ikaros_adb::AdbClient;
use ikaros_usecase::{
    AppUseCases, DeviceUseCases, FileUseCases, LogcatUseCases, PerformanceUseCases,
};
use std::sync::Arc;

fn test_store() -> (AppStore, tokio::sync::mpsc::UnboundedReceiver<AppIntent>) {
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
    );
    (store, rx)
}

fn test_device(serial: &str) -> ikaros_domain::Device {
    ikaros_domain::Device {
        serial: serial.into(),
        status: ikaros_domain::DeviceStatus::Device,
        product: None,
        model: Some("Test".into()),
        device: None,
        is_usb: false,
        transport_id: None,
    }
}

#[test]
fn recording_options_are_headless_and_have_no_time_limit() {
    let options = screen_recording_options(
        "tools/scrcpy".into(),
        Path::new("target/tmp/manual recording.mp4"),
    );
    let args = build_scrcpy_args("SERIAL", &options);

    assert!(args.contains(&"--no-window".into()));
    assert!(args.contains(&"--no-audio".into()));
    assert!(args.contains(&"--record=target/tmp/manual recording.mp4".into()));
    assert!(!args.iter().any(|arg| arg.starts_with("--time-limit")));
}

#[tokio::test]
async fn stopping_a_recording_marks_the_session_and_sends_the_signal() {
    let (mut store, _rx) = test_store();
    let (stop_tx, stop_rx) = watch::channel(false);
    store.screen_recording_stop_tx = Some(stop_tx);
    store.state.screen_recording = Some(ScreenRecordingState {
        serial: "SERIAL".into(),
        is_stopping: false,
    });

    store.on_stop_screen_recording();

    assert!(store.state.screen_recording.as_ref().unwrap().is_stopping);
    assert!(stop_rx.has_changed().unwrap());
    assert!(*stop_rx.borrow());
    assert!(store.state.status_message.contains("封装视频"));
}

#[tokio::test]
async fn a_failed_launch_releases_the_recording_session() {
    let (mut store, mut rx) = test_store();
    store.state.devices.push(test_device("SERIAL"));
    store
        .dispatch(AppIntent::StartScreenRecording {
            binary_path: "target/definitely-missing-scrcpy".into(),
        })
        .await;
    assert!(store.state.screen_recording.is_some());
    assert!(!store.state.is_busy);

    let finished = loop {
        let intent = tokio::time::timeout(std::time::Duration::from_secs(2), rx.recv())
            .await
            .unwrap()
            .unwrap();
        if matches!(intent, AppIntent::ScreenRecordingFinished { .. }) {
            break intent;
        }
    };
    store.dispatch(finished).await;

    assert!(store.state.screen_recording.is_none());
    assert!(store.screen_recording_stop_tx.is_none());
    assert!(store.state.status_message.contains("录屏失败"));
}

#[tokio::test]
async fn finishing_ignores_stale_sessions_and_preserves_other_busy_work() {
    let (mut store, _rx) = test_store();
    store.state.is_busy = true;
    store.state.screen_recording = Some(ScreenRecordingState {
        serial: "SERIAL".into(),
        is_stopping: true,
    });

    store
        .dispatch(AppIntent::ScreenRecordingFinished {
            serial: "OTHER".into(),
            message: "过期结果".into(),
        })
        .await;
    assert!(store.state.screen_recording.is_some());

    store
        .dispatch(AppIntent::ScreenRecordingFinished {
            serial: "SERIAL".into(),
            message: "录屏已保存".into(),
        })
        .await;
    assert!(store.state.screen_recording.is_none());
    assert!(store.state.is_busy);
    assert_eq!(store.state.status_message, "录屏已保存");
}

#[tokio::test]
async fn test_live_manual_screen_recording() {
    let Ok(serial) = std::env::var("IKAROS_TEST_SERIAL") else {
        println!("未设置 IKAROS_TEST_SERIAL，跳过手动录屏真机测试");
        return;
    };
    let Ok(binary_path) = std::env::var("IKAROS_TEST_SCRCPY") else {
        println!("未设置 IKAROS_TEST_SCRCPY，跳过手动录屏真机测试");
        return;
    };
    let directory = tempfile::tempdir().unwrap();
    let local_path = directory.path().join("manual.mp4");
    let options = screen_recording_options(binary_path, &local_path);
    let (stop_tx, stop_rx) = watch::channel(false);
    let recording =
        tokio::spawn(
            async move { run_screen_recording(&serial, options, local_path, stop_rx).await },
        );

    tokio::time::sleep(std::time::Duration::from_secs(3)).await;
    let _ = stop_tx.send(true);
    let path = tokio::time::timeout(std::time::Duration::from_secs(20), recording)
        .await
        .expect("手动停止录屏超时")
        .unwrap()
        .expect("手动录屏失败");
    let bytes = std::fs::read(path).unwrap();
    assert!(bytes.len() > 1024);
    assert_eq!(bytes.get(4..8), Some(b"ftyp".as_slice()));
}

use super::*;

fn settings() -> (AppWindow, Rc<MinimalSoftwareWindow>) {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(TestPlatform(window.clone()))).unwrap();
    let ui = AppWindow::new().unwrap();
    ui.global::<App>().set_active_tab(7);
    ui.show().unwrap();
    window.set_size(slint::PhysicalSize::new(1120, 740));
    (ui, window)
}

#[test]
fn service_buttons_block_concurrent_commands_and_allow_resuming() {
    let (ui, window) = settings();
    let app = ui.global::<App>();
    let actions = Rc::new(RefCell::new(Vec::new()));
    let restart = actions.clone();
    app.on_restart_adb_service(move || restart.borrow_mut().push("restart"));
    let stop = actions.clone();
    app.on_stop_adb_service(move || stop.borrow_mut().push("stop"));
    let click_both = || {
        render(&window);
        click(ui.window(), 890., 543., PointerEventButton::Left);
        click(ui.window(), 1010., 543., PointerEventButton::Left);
        actions.take()
    };

    assert_eq!(click_both(), ["restart", "stop"]);
    app.set_adb_service_busy(true);
    assert!(click_both().is_empty());
    app.set_adb_service_paused(true);
    assert!(click_both().is_empty());
    app.set_adb_service_busy(false);
    assert_eq!(click_both(), ["restart"]);
    app.set_adb_service_paused(false);
    assert_eq!(click_both(), ["restart", "stop"]);
}

#[test]
fn stop_on_exit_defaults_off_and_reports_each_new_value() {
    let (ui, window) = settings();
    let app = ui.global::<App>();
    let values = Rc::new(RefCell::new(Vec::new()));
    let observed = values.clone();
    let weak = ui.as_weak();
    app.on_stop_adb_on_exit_changed(move || {
        observed
            .borrow_mut()
            .push(weak.unwrap().global::<App>().get_stop_adb_on_exit());
    });

    assert!(!app.get_stop_adb_on_exit());
    for checked in [true, false] {
        render(&window);
        click(ui.window(), 1064., 575., PointerEventButton::Left);
        assert_eq!(app.get_stop_adb_on_exit(), checked);
    }
    assert_eq!(*values.borrow(), [true, false]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exit_uses_latest_switch_value_and_waits_for_shutdown_only_when_enabled() {
    use crate::{
        start_state_loop, AdbClient, AppStore, AppUseCases, DeviceUseCases, FileUseCases,
        LogcatUseCases,
    };
    use std::{sync::Arc, time::Duration};
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
        sync::mpsc,
        time::timeout,
    };

    let (ui, _window) = settings();
    let temp = tempfile::tempdir().unwrap();
    for enabled in [false, true] {
        let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let adb = Arc::new(AdbClient::new(server.local_addr().unwrap()));
        let (tx, rx) = mpsc::unbounded_channel();
        let store = AppStore::new(
            Arc::new(DeviceUseCases::new(adb.clone())),
            Arc::new(FileUseCases::new(adb.clone())),
            Arc::new(AppUseCases::new(adb.clone())),
            Arc::new(LogcatUseCases::new(adb.clone())),
            tx,
            temp.path().join("logs"),
            Arc::new(ikaros_usecase::PerformanceUseCases::new(adb)),
        );
        let exit = start_state_loop(store, rx, ui.as_weak());
        ui.global::<App>().set_stop_adb_on_exit(enabled);
        let service = tokio::spawn(async move {
            let Ok(Ok((mut stream, _))) =
                timeout(Duration::from_millis(500), server.accept()).await
            else {
                return false;
            };
            let mut request = [0; 13];
            stream.read_exact(&mut request).await.unwrap();
            assert_eq!(&request, b"0009host:kill");
            stream.write_all(b"OKAY").await.unwrap();
            true
        });
        exit();
        assert_eq!(service.await.unwrap(), enabled);
    }
}

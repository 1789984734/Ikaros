use crate::{App, AppWindow, DeviceItemData};
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType, Rgb565Pixel};
use slint::platform::{Platform, PlatformError, PointerEventButton, WindowAdapter, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, ModelRc, VecModel};
use std::{cell::Cell, cell::RefCell, rc::Rc};

struct TestPlatform(Rc<MinimalSoftwareWindow>);

impl Platform for TestPlatform {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        Ok(self.0.clone())
    }
}

fn render(window: &MinimalSoftwareWindow) {
    window.request_redraw();
    window.draw_if_needed(|renderer| {
        let size = window.size();
        renderer.render(
            &mut vec![Rgb565Pixel::default(); (size.width * size.height) as usize],
            size.width as usize,
        );
    });
}

fn click(window: &slint::Window, x: f32, y: f32, button: PointerEventButton) {
    let position = LogicalPosition::new(x, y);
    window.dispatch_event(WindowEvent::PointerMoved { position });
    window.dispatch_event(WindowEvent::PointerPressed { position, button });
    window.dispatch_event(WindowEvent::PointerReleased { position, button });
}

fn device_list() -> ModelRc<DeviceItemData> {
    ModelRc::from(Rc::new(VecModel::from(vec![
        DeviceItemData {
            label: "Same model".into(),
            serial: "USB-SERIAL-123".into(),
        },
        DeviceItemData {
            label: "Same model".into(),
            serial: "192.0.2.10:5555".into(),
        },
    ])))
}

fn identifier_state() -> crate::mvi::state::AppViewState {
    let wireless = "192.0.2.10:5555";
    let devices = ["USB123", wireless]
        .into_iter()
        .map(|serial| ikaros_domain::Device {
            serial: serial.into(),
            status: ikaros_domain::DeviceStatus::Device,
            product: None,
            model: Some("Test".into()),
            device: None,
            transport_id: None,
        })
        .collect();
    crate::mvi::state::AppViewState {
        devices,
        selected_device_idx: 1,
        selected_device_detail: Some(ikaros_domain::DeviceDetail {
            serial: wireless.into(),
            imei: Some("860000000000001".into()),
            imei2: Some("860000000000002".into()),
            bluetooth_mac: Some("AA:BB:CC:DD:EE:FF".into()),
            ..Default::default()
        }),
        active_tab: 5,
        ..Default::default()
    }
}

#[test]
fn settings_renders_package_version() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(TestPlatform(window.clone()))).unwrap();
    let ui = AppWindow::new().unwrap();
    ui.global::<App>()
        .set_app_version(env!("CARGO_PKG_VERSION").into());
    ui.global::<App>().set_active_tab(7);
    ui.show().unwrap();
    window.set_size(slint::PhysicalSize::new(1120, 740));
    render(&window);
    assert_eq!(
        ui.global::<App>().get_app_version(),
        env!("CARGO_PKG_VERSION")
    );
}

#[test]
fn sidebar_copies_available_identifiers_for_the_selected_device() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(TestPlatform(window.clone()))).unwrap();
    let ui = AppWindow::new().unwrap();
    let copied = Rc::new(RefCell::new(Vec::new()));
    let clipboard = copied.clone();
    ui.global::<App>()
        .on_copy_device_identifiers(move |text| clipboard.borrow_mut().push(text.to_string()));
    let mut state = identifier_state();
    crate::apply_common_state(&ui, &state);
    ui.show().unwrap();
    window.set_size(slint::PhysicalSize::new(1120, 740));
    let click_copy = || {
        render(&window);
        click(ui.window(), 80., 150., PointerEventButton::Left);
    };
    click_copy();
    assert_eq!(
        *copied.borrow(),
        ["IMEI1: 860000000000001\nSN: 192.0.2.10:5555\n蓝牙 MAC: AA:BB:CC:DD:EE:FF"]
    );
    copied.borrow_mut().clear();

    // 设备行先更新选中索引，异步状态和详情随后才到达。
    click(ui.window(), 40., 63., PointerEventButton::Left);
    click_copy();
    state.selected_device_idx = 0;
    crate::apply_common_state(&ui, &state);
    click_copy();

    state.selected_device_idx = 1;
    state.devices[1].status = ikaros_domain::DeviceStatus::Offline;
    crate::apply_common_state(&ui, &state);
    click_copy();
    assert!(copied.borrow().is_empty());

    // 缺失项被忽略，只复制非空标识。
    state.devices[1].status = ikaros_domain::DeviceStatus::Device;
    state.selected_device_detail.as_mut().unwrap().bluetooth_mac = None;
    crate::apply_common_state(&ui, &state);
    click_copy();
    assert_eq!(
        *copied.borrow(),
        ["IMEI1: 860000000000001\nSN: 192.0.2.10:5555"]
    );
    copied.borrow_mut().clear();

    let detail = state.selected_device_detail.as_mut().unwrap();
    detail.bluetooth_mac = Some("AA:BB:CC:DD:EE:FF".into());
    detail.imei = None;
    crate::apply_common_state(&ui, &state);
    click_copy();
    assert_eq!(
        *copied.borrow(),
        ["SN: 192.0.2.10:5555\n蓝牙 MAC: AA:BB:CC:DD:EE:FF"]
    );
    copied.borrow_mut().clear();

    state.selected_device_detail.as_mut().unwrap().bluetooth_mac = None;
    crate::apply_common_state(&ui, &state);
    click_copy();
    assert_eq!(*copied.borrow(), ["SN: 192.0.2.10:5555"]);
}

#[test]
fn device_context_menu_copies_the_clicked_serial_without_switching_devices() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(TestPlatform(window.clone()))).unwrap();
    let ui = AppWindow::new().unwrap();
    ui.global::<App>().set_device_list(device_list());
    ui.global::<App>()
        .set_current_serial("USB-SERIAL-123".into());
    let selected = Rc::new(Cell::new(-1));
    let selection = selected.clone();
    ui.global::<App>()
        .on_select_device(move |index| selection.set(index));
    let copied = Rc::new(RefCell::new(Vec::new()));
    let clipboard = copied.clone();
    ui.global::<App>()
        .on_copy_clipboard(move |serial| clipboard.borrow_mut().push(serial.to_string()));
    ui.show().unwrap();
    window.set_size(slint::PhysicalSize::new(1120, 740));
    render(&window);

    click(ui.window(), 40., 103., PointerEventButton::Right);
    render(&window);
    assert_eq!(selected.get(), -1);
    assert_eq!(ui.global::<App>().get_selected_device_index(), 0);
    click(ui.window(), 55., 118., PointerEventButton::Left);
    assert_eq!(*copied.borrow(), ["192.0.2.10:5555"]);
    assert_eq!(selected.get(), -1);

    click(ui.window(), 40., 103., PointerEventButton::Left);
    assert_eq!(selected.get(), 1);
    assert_eq!(ui.global::<App>().get_selected_device_index(), 1);
    click(ui.window(), 40., 63., PointerEventButton::Right);
    render(&window);
    click(ui.window(), 55., 78., PointerEventButton::Left);
    assert_eq!(*copied.borrow(), ["192.0.2.10:5555", "USB-SERIAL-123"]);
    assert_eq!(selected.get(), 1);
    assert_eq!(ui.global::<App>().get_selected_device_index(), 1);

    // 验证硬件信息及系统内部版本号的投影
    let mut state = crate::mvi::state::AppViewState::default();
    crate::apply_device_hardware_to_ui(&ui, &state);
    assert_eq!(ui.global::<App>().get_device_build_number(), "-");

    state.devices.push(ikaros_domain::Device {
        serial: "USB-SERIAL-123".into(),
        status: ikaros_domain::DeviceStatus::Device,
        product: None,
        model: Some("Pixel 8 Pro".into()),
        device: None,
        transport_id: None,
    });
    state.selected_device_idx = 0;
    state.selected_device_detail = Some(ikaros_domain::DeviceDetail {
        serial: "USB-SERIAL-123".into(),
        brand: "Google".into(),
        model: "Pixel 8 Pro".into(),
        android_version: "14".into(),
        sdk_api_level: 34,
        cpu_abi: "arm64-v8a".into(),
        screen_resolution: "1344x2992".into(),
        screen_density: 480,
        battery_level: Some(85),
        imei: Some("860000000000001".into()),
        imei2: Some("860000000000002".into()),
        wifi_ip: Some("192.168.1.100".into()),
        wifi_mac: Some("02:00:00:00:00:00".into()),
        bluetooth_mac: Some("02:00:00:00:00:01".into()),
        build_number: "UQ1A.240205.004".into(),
    });
    crate::apply_device_hardware_to_ui(&ui, &state);
    assert_eq!(
        ui.global::<App>().get_device_build_number(),
        "UQ1A.240205.004"
    );
    assert_eq!(ui.global::<App>().get_device_android_version(), "14");
    render(&window);
    copied.borrow_mut().clear();
    click(ui.window(), 940., 286., PointerEventButton::Left);
    click(ui.window(), 940., 300., PointerEventButton::Left);
    assert_eq!(*copied.borrow(), ["860000000000001", "860000000000002"]);

    // 更新为单 IMEI 后应清除原先的第二卡槽号码。
    let detail = state.selected_device_detail.as_mut().unwrap();
    detail.build_number.clear();
    detail.imei2 = None;
    crate::apply_device_hardware_to_ui(&ui, &state);
    assert_eq!(ui.global::<App>().get_device_build_number(), "未知");
    render(&window);
    click(ui.window(), 940., 294., PointerEventButton::Left);
    assert_eq!(
        copied.borrow().last().map(String::as_str),
        Some("860000000000001")
    );
}

use crate::{App, AppWindow, DeviceItemData, Palette};
use slint::language::ColorScheme;
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Platform, PlatformError, PointerEventButton, WindowAdapter, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, ModelRc, Rgb8Pixel, VecModel};
use std::{cell::Cell, cell::RefCell, rc::Rc};

mod adb_service;
mod appearance;
mod glass;

struct TestPlatform(Rc<MinimalSoftwareWindow>);

impl Platform for TestPlatform {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        Ok(self.0.clone())
    }
}

fn render(window: &MinimalSoftwareWindow) -> Vec<Rgb8Pixel> {
    let size = window.size();
    let mut pixels = vec![Rgb8Pixel::default(); (size.width * size.height) as usize];
    window.request_redraw();
    window.draw_if_needed(|renderer| {
        renderer.render(&mut pixels, size.width as usize);
    });
    pixels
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
            online: true,
            serial: "USB-SERIAL-123".into(),
        },
        DeviceItemData {
            label: "Same model".into(),
            online: true,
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
            is_usb: false,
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
fn shell_updates_are_isolated_and_switching_back_restores_complete_output() {
    use crate::{snapshot, SnapshotChannel};
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(TestPlatform(window))).unwrap();
    let ui = AppWindow::new().unwrap();
    let app = ui.global::<App>();
    let mut state = crate::AppViewState {
        active_tab: 5,
        is_shell_busy: true,
        shell_output: "first".into(),
        status_message: "running".into(),
        ..Default::default()
    };
    snapshot(SnapshotChannel::Main, &state)(&ui);
    state.shell_output.push_str(" second");
    state.status_message = "finished".into();
    snapshot(SnapshotChannel::ShellOutput, &state)(&ui);
    assert_eq!(app.get_shell_output(), "first second");
    assert_eq!(app.get_status_message(), "running");
    assert!(app.get_is_shell_busy());
    state.active_tab = 0;
    snapshot(SnapshotChannel::Main, &state)(&ui);
    state.shell_output.push_str(" third");
    state.is_shell_busy = false;
    state.active_tab = 5;
    snapshot(SnapshotChannel::Main, &state)(&ui);
    assert_eq!(app.get_shell_output(), "first second third");
    assert_eq!(app.get_status_message(), "finished");
    assert!(!app.get_is_shell_busy());
}

#[test]
fn every_tab_follows_appearance_changes_at_minimum_size() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(TestPlatform(window.clone()))).unwrap();
    let ui = AppWindow::new().unwrap();
    ui.show().unwrap();
    window.set_size(slint::PhysicalSize::new(850, 550));
    let palette = ui.global::<Palette>();
    for tab in 0..8 {
        ui.global::<App>().set_active_tab(tab);
        for scheme in [ColorScheme::Light, ColorScheme::Dark] {
            palette.set_color_scheme(scheme);
            let pixels = render(&window);
            let bright = pixels.iter().filter(|p| p.g > 128).count();
            assert_eq!(
                bright > pixels.len() / 2,
                scheme == ColorScheme::Light,
                "tab {tab}"
            );
        }
    }
}

fn render_alpha(window: &MinimalSoftwareWindow) -> impl Fn(usize, usize) -> u8 {
    use slint::platform::software_renderer::PremultipliedRgbaColor;

    let size = window.size();
    let width = size.width as usize;
    let mut pixels = vec![PremultipliedRgbaColor::default(); width * size.height as usize];
    window.request_redraw();
    window.draw_if_needed(|renderer| {
        renderer.render(&mut pixels, width);
    });
    move |x, y| pixels[y * width + x].alpha
}

#[test]
fn window_material_exposes_only_surfaces_composited_by_the_platform() {
    use crate::WindowMaterial;

    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(TestPlatform(window.clone()))).unwrap();
    let ui = AppWindow::new().unwrap();
    ui.show().unwrap();
    window.set_size(slint::PhysicalSize::new(850, 550));
    let sample = |material| {
        ui.set_material(material);
        let alpha = render_alpha(&window);
        // 窗口留白、侧栏、设备工具栏、概览卡片。取样点避开图标和文字。
        [(450, 12), (114, 18), (755, 24), (420, 92)].map(|(x, y)| alpha(x, y))
    };
    for scheme in [ColorScheme::Light, ColorScheme::Dark] {
        ui.global::<Palette>().set_color_scheme(scheme);
        let [base, sidebar, toolbar, card] = sample(WindowMaterial::WindowsBackdrop);
        // 即使底层是高反差的桌面，窗口也只透出最多三分之一的系统材质。
        assert!(base >= 170, "base={base}");
        for layer in [sidebar, toolbar, card] {
            assert!(base < layer && layer < 255, "base={base}, layer={layer}");
        }
        assert_eq!(sample(WindowMaterial::LiquidGlass), [0; 4]);
        assert_eq!(sample(WindowMaterial::Fallback), [255; 4]);
    }
}

#[test]
fn windows_backdrop_reaches_all_pages_and_controls_without_appkit_regions() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(TestPlatform(window.clone()))).unwrap();
    let ui = AppWindow::new().unwrap();
    ui.global::<crate::Glass>()
        .on_track(|_| panic!("Windows 不应注册 AppKit 视图"));
    ui.set_material(crate::WindowMaterial::WindowsBackdrop);
    let app = ui.global::<App>();
    app.set_performance_device_metrics(ModelRc::from(Rc::new(VecModel::from(vec![
        crate::PerformanceMetric::default(); 6
    ]))));
    ui.show().unwrap();
    window.set_size(slint::PhysicalSize::new(850, 550));
    // 在每页的内容面板内取样，避免文字和图标。比较同一高度的窗口留白。
    let points = [
        (420, 92),
        (510, 150),
        (420, 355),
        (420, 355),
        (420, 355),
        (420, 355),
        (350, 245),
        (520, 82),
    ];
    for scheme in [ColorScheme::Light, ColorScheme::Dark] {
        ui.global::<Palette>().set_color_scheme(scheme);
        for (tab, (x, y)) in points.into_iter().enumerate() {
            app.set_active_tab(tab as i32);
            let alpha = render_alpha(&window);
            let (base, card) = (alpha(840, y), alpha(x, y));
            assert!(
                170 <= base && base < card && card < 255,
                "tab {tab}, base={base}, card={card}"
            );
            if tab == 1 {
                // 主按钮、下拉框、开关在卡片上仍能透出系统材质。
                for value in [alpha(278, 75), alpha(456, 171), alpha(291, 276)] {
                    assert!(value > card && value < 255, "control={value}, card={card}");
                }
            }
        }
    }
}

#[test]
fn windows_dialogs_keep_the_backdrop_and_restore_page_on_close() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(TestPlatform(window.clone()))).unwrap();
    let ui = AppWindow::new().unwrap();
    ui.set_material(crate::WindowMaterial::WindowsBackdrop);
    let app = ui.global::<App>();
    app.set_active_tab(3);
    ui.show().unwrap();
    window.set_size(slint::PhysicalSize::new(850, 550));
    let page = render_alpha(&window);
    app.set_apk_install_visible(true);
    app.set_apk_install_running(true);
    let panel = render_alpha(&window);
    assert!(!ui.get_modal());
    assert!(panel(405, 140) > page(405, 140));
    app.set_apk_drag_hover(true);
    let drag = render_alpha(&window);
    assert!(ui.get_modal());
    assert!(drag(425, 180) > drag(425, 140) && drag(425, 180) < 255);
    app.set_apk_drag_hover(false);
    crate::apk_install_ui::apply(&ui, &crate::AppViewState::default());
    assert!(!app.get_apk_install_visible());
    assert!(!app.get_apk_install_running());
    assert_eq!(render_alpha(&window)(405, 140), page(405, 140));
    app.set_json_extractor_visible(true);
    let json = render_alpha(&window);
    assert!(ui.get_modal());
    assert!(json(425, 60) > json(425, 20) && json(425, 60) < 255);
    app.set_json_extractor_visible(false);
    assert!(!ui.get_modal());
    assert_eq!(render_alpha(&window)(405, 140), page(405, 140));
}

// 无需真实桌面即可检查提交给 AppKit 的几何，以及页面销毁时的释放行为。
fn track_glass(
    ui: &AppWindow,
    window: &Rc<MinimalSoftwareWindow>,
) -> impl Fn() -> Vec<crate::GlassFrame> {
    use slint::Model;
    let slots = Rc::new(RefCell::new(Vec::new()));
    let tracked = slots.clone();
    ui.global::<crate::Glass>().on_track(move |frame| {
        let model = Rc::new(VecModel::from(vec![frame]));
        tracked.borrow_mut().push(Rc::downgrade(&model));
        ModelRc::from(model)
    });
    let window = window.clone();
    move || {
        render(&window);
        slint::platform::update_timers_and_animations();
        render(&window);
        slots
            .borrow()
            .iter()
            .filter_map(|slot| slot.upgrade()?.row_data(0))
            .collect()
    }
}

#[test]
fn glass_follows_content_and_releases_old_pages_and_dialogs() {
    use crate::{GlassKind, WindowMaterial};
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(TestPlatform(window.clone()))).unwrap();
    let ui = AppWindow::new().unwrap();
    let frames = track_glass(&ui, &window);
    let app = ui.global::<App>();
    ui.set_material(WindowMaterial::LiquidGlass);
    ui.show().unwrap();
    window.set_size(slint::PhysicalSize::new(850, 550));
    for tab in 0..8 {
        app.set_active_tab(tab);
        let regions = frames();
        // 性能页的工具栏固定在滚动区域上方。
        let control = if tab == 6 {
            GlassKind::Fixed
        } else {
            GlassKind::Control
        };
        for kind in [GlassKind::Chrome, GlassKind::Card, control] {
            assert!(
                regions.iter().any(|f| f.kind == kind
                    && (kind != control || f.x > 230.)
                    && f.width > 0.
                    && f.height > 0.),
                "tab {tab}: {kind:?}"
            );
        }
        let scrolls = matches!(tab, 0 | 1 | 6 | 7);
        assert_eq!(
            regions
                .iter()
                .filter(|f| f.kind == GlassKind::Viewport)
                .count(),
            usize::from(scrolls),
            "tab {tab}"
        );
    }
    app.set_json_extractor_visible(true);
    assert!(ui.get_modal());
    let dialog = frames();
    assert!(dialog
        .iter()
        .any(|f| f.kind == GlassKind::Overlay && f.x == 20. && f.width == 810.));
    assert!(dialog.iter().any(|f| f.kind == GlassKind::OverlayControl));
    app.set_json_extractor_visible(false);
    assert!(!ui.get_modal());
    assert!(frames()
        .iter()
        .all(|f| !matches!(f.kind, GlassKind::Overlay | GlassKind::OverlayControl)));
    ui.set_material(WindowMaterial::Fallback);
    assert!(frames().is_empty());
}

#[test]
fn glass_tracks_scroll_and_resize_in_logical_points() {
    use crate::{GlassKind, WindowMaterial};
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(TestPlatform(window.clone()))).unwrap();
    let ui = AppWindow::new().unwrap();
    let frames = track_glass(&ui, &window);
    ui.set_material(WindowMaterial::LiquidGlass);
    ui.global::<App>().set_active_tab(7);
    ui.show().unwrap();
    window.dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: 2. });
    window.set_size(slint::PhysicalSize::new(1700, 1100));
    let first_card = || {
        frames()
            .into_iter()
            .filter(|f| f.kind == GlassKind::Card)
            .min_by(|a, b| a.y.total_cmp(&b.y))
            .unwrap()
    };
    let initial = first_card();
    assert_eq!(initial.width, 576.);
    let position = LogicalPosition::new(550., 350.);
    window.dispatch_event(WindowEvent::PointerMoved { position });
    window.dispatch_event(WindowEvent::PointerScrolled {
        position,
        delta_x: 0.,
        delta_y: -100.,
    });
    assert!(first_card().y < initial.y);
    window.set_size(slint::PhysicalSize::new(2240, 1480));
    assert_eq!(first_card().width, initial.width + 270.);
}

#[test]
fn glass_select_and_toggle_persist_scrcpy_choices() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(TestPlatform(window.clone()))).unwrap();
    let ui = AppWindow::new().unwrap();
    ui.set_material(crate::WindowMaterial::LiquidGlass);
    let app = ui.global::<App>();
    app.set_active_tab(1);
    let changes = Rc::new(Cell::new(0));
    let observed = changes.clone();
    app.on_scrcpy_preferences_changed(move || observed.set(observed.get() + 1));
    ui.show().unwrap();
    window.set_size(slint::PhysicalSize::new(850, 550));
    render(&window);
    click(ui.window(), 390., 174., PointerEventButton::Left);
    render(&window);
    click(ui.window(), 364., 238., PointerEventButton::Left);
    assert!(app.get_scrcpy_max_size() > 0);
    assert_eq!(changes.get(), 1);
    render(&window);
    click(ui.window(), 282., 279., PointerEventButton::Left);
    assert!(app.get_scrcpy_audio());
    assert_eq!(changes.get(), 2);
}

#[test]
fn font_popup_glass_is_anchored_in_window_coordinates() {
    use crate::GlassKind;
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(TestPlatform(window.clone()))).unwrap();
    let ui = AppWindow::new().unwrap();
    let frames = track_glass(&ui, &window);
    ui.set_material(crate::WindowMaterial::LiquidGlass);
    ui.global::<App>().set_active_tab(7);
    ui.show().unwrap();
    window.set_size(slint::PhysicalSize::new(850, 550));
    frames();
    click(ui.window(), 705., 136., PointerEventButton::Left);
    let popup = frames()
        .into_iter()
        .find(|frame| frame.kind == GlassKind::Overlay)
        .unwrap();
    assert!(popup.x > 400. && popup.y > 136.);
    assert!(popup.x + popup.width <= 850. && popup.y + popup.height <= 550.);
    press(&ui, slint::platform::Key::Escape.into());
    assert!(frames()
        .iter()
        .all(|frame| frame.kind != GlassKind::Overlay));
}

#[test]
fn sidebar_and_segmented_filter_dispatch_at_minimum_size() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(TestPlatform(window.clone()))).unwrap();
    let ui = AppWindow::new().unwrap();
    let app = ui.global::<App>();
    let tab = Rc::new(Cell::new(-1));
    let switched = tab.clone();
    app.on_switch_tab(move |index| switched.set(index));
    let filter = Rc::new(Cell::new(-1));
    let selected = filter.clone();
    app.on_filter_apps(move |index| selected.set(index));
    ui.show().unwrap();
    window.set_size(slint::PhysicalSize::new(850, 550));
    render(&window);
    click(ui.window(), 100., 227., PointerEventButton::Left);
    assert_eq!(tab.get(), 3);
    assert_eq!(app.get_active_tab(), 3);
    render(&window);
    click(ui.window(), 360., 86., PointerEventButton::Left);
    assert_eq!(filter.get(), 1);
    assert_eq!(app.get_app_filter_tab(), 1);
}

#[test]
fn long_delete_path_keeps_both_actions_visible_at_minimum_size() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(TestPlatform(window.clone()))).unwrap();
    let ui = AppWindow::new().unwrap();
    let app = ui.global::<App>();
    let path = format!("/sdcard/{}demo.apk", "AndroidStudioProjects/".repeat(40));
    let deleted = Rc::new(RefCell::new(None));
    let result = deleted.clone();
    app.on_confirm_delete_file(move |value| *result.borrow_mut() = Some(value));
    app.set_active_tab(2);
    app.set_file_status_text(format!("无法读取目录 {}", path.repeat(3)).into());
    app.set_file_confirm_path(path.as_str().into());
    ui.show().unwrap();
    window.set_size(slint::PhysicalSize::new(850, 550));

    for (x, expected) in [(700., None), (774., Some(path.as_str()))] {
        app.set_file_confirm_visible(true);
        render(&window);
        click(ui.window(), x, 502., PointerEventButton::Left);
        assert!(!app.get_file_confirm_visible());
        assert_eq!(deleted.borrow().as_deref(), expected);
    }
}

#[test]
fn overview_shows_both_ends_of_the_build_number_and_copies_the_full_value() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(TestPlatform(window.clone()))).unwrap();
    let ui = AppWindow::new().unwrap();
    let (tx, mut intents) = tokio::sync::mpsc::unbounded_channel();
    crate::ui_bindings::bind_all(&ui, tx);
    let app = ui.global::<App>();
    app.set_current_serial("TEST-DEVICE".into());
    let copied = Rc::new(RefCell::new(None));
    let clipboard = copied.clone();
    app.on_copy_clipboard(move |value| *clipboard.borrow_mut() = Some(value));
    ui.show().unwrap();
    window.set_size(slint::PhysicalSize::new(850, 550));

    let build = |start: &str, middle: &str, end: &str| {
        let padding = "版本_TEST_".repeat(12);
        let number = format!("{start}_{padding}{middle}{padding}_{end}");
        app.set_device_build_number(number.into());
        render(&window)
    };
    for size in [11, 13, 16] {
        ui.global::<crate::Fonts>().set_ui_size(size);
        let original = build("ABC", "123", "1000");
        // 首尾变化必须反映在同一行，替换被省略的中段则不应影响画面。
        let row = 435 * 850..476 * 850;
        let prefix = build("XYZ", "123", "1000");
        let suffix = build("ABC", "123", "2000");
        let middle = build("ABC", "321", "1000");
        assert!(
            original[row.clone()] != prefix[row.clone()],
            "prefix at {size}"
        );
        assert!(
            original[row.clone()] != suffix[row.clone()],
            "suffix at {size}"
        );
        assert!(original[row.clone()] == middle[row]);
    }
    for x in [420., 785.] {
        click(ui.window(), x, 455., PointerEventButton::Left);
        assert_eq!(copied.take(), Some(app.get_device_build_number()));
    }
    click(ui.window(), 770., 162., PointerEventButton::Left);
    assert!(matches!(
        intents.try_recv(),
        Ok(crate::AppIntent::CaptureBugreport)
    ));
}

#[test]
fn all_six_metric_units_are_visible_at_minimum_size() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(TestPlatform(window.clone()))).unwrap();
    let ui = AppWindow::new().unwrap();
    let app = ui.global::<App>();
    app.set_active_tab(6);
    app.set_device_list(device_list());
    app.set_performance_sample_status("每 2 秒采样".into());
    ui.show().unwrap();
    for scale in [1, 2] {
        window.dispatch_event(WindowEvent::ScaleFactorChanged {
            scale_factor: scale as f32,
        });
        window.set_size(slint::PhysicalSize::new(850 * scale, 550 * scale));
        let with_unit = |unit: &str| {
            let metric = crate::PerformanceMetric {
                title: "内存 已用 / 总量".into(),
                value: format!("12.8 / 15.9 {unit}").into(),
                detail: "已用 = 总量 − 可用内存".into(),
            };
            let metrics = VecModel::from(vec![metric; 6]);
            app.set_performance_device_metrics(Rc::new(metrics).into());
            render(&window)
        };
        // 只改变末尾字符。被省略号替代的单位不会产生像素变化。
        let bytes = with_unit("GB");
        let bits = with_unit("Gb");
        for row in 0..2 {
            for col in 0..3 {
                let x = (250 + col * 192) * scale;
                let y = (200 + row * 96) * scale;
                let changed = (y..y + 96 * scale).any(|line| {
                    let start = ((line * 850 * scale) + x) as usize;
                    let end = start + (192 * scale) as usize;
                    bytes[start..end] != bits[start..end]
                });
                assert!(changed, "metric ({row}, {col}) at {scale}x");
            }
        }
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
fn toolbar_disconnect_button_targets_current_remote_device_and_respects_busy() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(TestPlatform(window.clone()))).unwrap();
    let ui = AppWindow::new().unwrap();
    let (tx, mut intents) = tokio::sync::mpsc::unbounded_channel();
    crate::ui_bindings::bind_all(&ui, tx);
    let mut usb = ikaros_domain::Device {
        serial: "USB-SERIAL-123".into(),
        status: ikaros_domain::DeviceStatus::Device,
        product: None,
        model: Some("USB Phone".into()),
        device: None,
        is_usb: true,
        transport_id: None,
    };
    let remote = ikaros_domain::Device {
        serial: "192.0.2.10:5555".into(),
        is_usb: false,
        model: Some("Wireless Phone".into()),
        ..usb.clone()
    };
    usb.transport_id = Some("1".into());
    let mut state = crate::AppViewState {
        devices: vec![usb, remote],
        selected_device_idx: 1,
        ..Default::default()
    };
    crate::apply_common_state(&ui, &state);
    ui.show().unwrap();
    window.set_size(slint::PhysicalSize::new(1120, 740));
    render(&window);

    let app = ui.global::<App>();
    assert!(app.get_can_disconnect_current());
    click(ui.window(), 1031., 35., PointerEventButton::Left);
    assert!(matches!(
        intents.try_recv(),
        Ok(crate::AppIntent::DisconnectCurrentDevice)
    ));

    state.is_busy = true;
    crate::apply_common_state(&ui, &state);
    render(&window);
    click(ui.window(), 1031., 35., PointerEventButton::Left);
    assert!(intents.try_recv().is_err());

    state.is_busy = false;
    state.selected_device_idx = 0;
    crate::apply_common_state(&ui, &state);
    render(&window);
    assert!(!app.get_can_disconnect_current());
    click(ui.window(), 1031., 35., PointerEventButton::Left);
    assert!(intents.try_recv().is_err());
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
        is_usb: false,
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
    click(ui.window(), 1020., 258., PointerEventButton::Left);
    click(ui.window(), 1020., 279., PointerEventButton::Left);
    assert_eq!(*copied.borrow(), ["860000000000001", "860000000000002"]);

    // 更新为单 IMEI 后应清除原先的第二卡槽号码。
    let detail = state.selected_device_detail.as_mut().unwrap();
    detail.build_number.clear();
    detail.imei2 = None;
    crate::apply_device_hardware_to_ui(&ui, &state);
    assert_eq!(ui.global::<App>().get_device_build_number(), "未知");
    render(&window);
    click(ui.window(), 1020., 264., PointerEventButton::Left);
    assert_eq!(
        copied.borrow().last().map(String::as_str),
        Some("860000000000001")
    );
}

fn font_settings_window(
    path: &std::path::Path,
    families: Vec<slint::SharedString>,
) -> (AppWindow, Rc<MinimalSoftwareWindow>) {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(TestPlatform(window.clone()))).unwrap();
    let ui = AppWindow::new().unwrap();
    let config = crate::app_config::load_from(path);
    crate::font_ui::bind_preferences(&ui, &config, families, Some(path.to_owned()));
    ui.global::<App>().set_active_tab(7);
    ui.show().unwrap();
    window.set_size(slint::PhysicalSize::new(850, 550));
    (ui, window)
}

fn press(ui: &AppWindow, text: slint::SharedString) {
    ui.window()
        .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    ui.window()
        .dispatch_event(WindowEvent::KeyReleased { text });
}

#[test]
fn settings_font_picker_supports_search_cancel_and_reset_at_minimum_size() {
    use crate::{app_config, Fonts};
    use slint::platform::Key;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.json");
    let families = vec!["Courier".into(), "Menlo".into(), "苹方-简".into()];
    let (ui, window) = font_settings_window(&path, families);
    let fonts = ui.global::<Fonts>();
    let open = |y| {
        render(&window);
        click(ui.window(), 705., y, PointerEventButton::Left);
        render(&window);
    };
    open(136.);
    press(&ui, "苹".into());
    press(&ui, Key::Return.into());
    assert_eq!(fonts.get_ui_family(), "苹方-简");
    open(181.);
    press(&ui, "missing".into());
    press(&ui, Key::Return.into());
    press(&ui, Key::Escape.into());
    assert_eq!(fonts.get_code_family(), "");
    open(181.);
    press(&ui, "men".into());
    press(&ui, Key::Return.into());
    assert_eq!(fonts.get_output_family(), "Menlo");
    open(136.);
    press(&ui, Key::DownArrow.into());
    press(&ui, Key::Return.into());
    assert_eq!(fonts.get_ui_family(), "");
    let saved = app_config::load_from(&path);
    assert_eq!(saved.ui_font, None);
    assert_eq!(saved.code_font.as_deref(), Some("Menlo"));
}

#[test]
fn unavailable_font_falls_back_and_saving_preserves_other_preferences() {
    use crate::{app_config, FontRole, Fonts};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.json");
    let settings = app_config::update_at(&path, |config| {
        config.ui_font = Some("Unavailable".into());
        config.code_font = Some("Courier".into());
        config.default_download_dir = Some("saved".into());
    });
    let (ui, _window) = font_settings_window(&path, vec!["Courier".into(), "Menlo".into()]);
    let fonts = ui.global::<Fonts>();
    assert_eq!(fonts.get_ui_family(), "");
    assert_eq!(fonts.get_output_family(), "Courier");
    fonts.invoke_select(FontRole::Interface, "Menlo".into());
    let saved = app_config::load_from(&path);
    assert_eq!(saved.ui_font.as_deref(), Some("Menlo"));
    assert_eq!(saved.code_font.as_deref(), Some("Courier"));
    assert_eq!(saved.default_download_dir, settings.default_download_dir);
    std::fs::write(&path, "invalid").unwrap();
    fonts.invoke_select(FontRole::Code, "".into());
    assert_eq!(fonts.get_output_family(), fonts.get_default_code());
    assert!(fonts.get_save_failed());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "invalid");
}

#[test]
fn font_picker_scrolls_to_the_keyboard_highlight_and_accepts_mouse_selection() {
    use crate::Fonts;
    use slint::platform::Key;
    let dir = tempfile::tempdir().unwrap();
    let families = (1..=20).map(|n| format!("Font {n:02}").into()).collect();
    let (ui, window) = font_settings_window(&dir.path().join("config.json"), families);
    render(&window);
    click(ui.window(), 705., 181., PointerEventButton::Left);
    render(&window);
    for _ in 0..9 {
        press(&ui, Key::DownArrow.into());
    }
    render(&window);
    // 高亮项刚好滚到菜单最后一行，点击其预览区域。
    click(ui.window(), 740., 474., PointerEventButton::Left);
    let fonts = ui.global::<Fonts>();
    assert_eq!(fonts.get_code_family(), "Font 09");
    assert_eq!(fonts.get_ui_family(), "");
}

#[test]
fn font_size_steppers_adjust_and_reset_independently_at_minimum_size() {
    use crate::{app_config, Fonts};
    use slint::platform::Key;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.json");
    let (ui, window) = font_settings_window(&path, vec![]);
    let fonts = ui.global::<Fonts>();
    let sizes = || (fonts.get_ui_size(), fonts.get_code_size());
    let tap = |x, y| {
        render(&window);
        click(ui.window(), x, y, PointerEventButton::Left);
    };
    assert_eq!(sizes(), (13, 12));
    tap(592., 136.);
    assert_eq!(sizes(), (14, 12));
    tap(512., 181.);
    assert_eq!(sizes(), (14, 11));
    press(&ui, Key::UpArrow.into());
    press(&ui, Key::UpArrow.into());
    assert_eq!(sizes(), (14, 13));
    let saved = app_config::load_from(&path);
    assert_eq!(saved.ui_font_size, Some(14));
    assert_eq!(saved.code_font_size, Some(13));

    tap(552., 136.);
    assert_eq!(sizes(), (13, 13));
    tap(552., 181.);
    assert_eq!(sizes(), (13, 12));
    assert_eq!(
        app_config::load_from(&path),
        app_config::AppConfig::default()
    );
}

#[test]
fn font_sizes_are_restored_and_clamped_without_losing_other_preferences() {
    use crate::{app_config, FontRole, Fonts};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.json");
    app_config::update_at(&path, |config| {
        config.ui_font = Some("Courier".into());
        config.ui_font_size = Some(i32::MAX);
        config.code_font_size = Some(-1);
        config.default_download_dir = Some("saved".into());
    });
    let (ui, _window) = font_settings_window(&path, vec!["Courier".into()]);
    let fonts = ui.global::<Fonts>();
    assert_eq!(fonts.get_ui_size(), fonts.get_ui_range().maximum);
    assert_eq!(fonts.get_code_size(), fonts.get_code_range().minimum);
    fonts.invoke_resize(FontRole::Interface, 0);
    fonts.invoke_resize(FontRole::Code, 1000);
    let saved = app_config::load_from(&path);
    assert_eq!(saved.ui_font_size, Some(fonts.get_ui_range().minimum));
    assert_eq!(saved.code_font_size, Some(fonts.get_code_range().maximum));
    assert_eq!(saved.ui_font.as_deref(), Some("Courier"));
    assert_eq!(saved.default_download_dir.as_deref(), Some("saved"));
    std::fs::write(&path, "broken").unwrap();
    fonts.invoke_resize(FontRole::Code, 15);
    assert_eq!(fonts.get_code_size(), 15);
    assert!(fonts.get_save_failed());
    assert_eq!(std::fs::read_to_string(path).unwrap(), "broken");
}

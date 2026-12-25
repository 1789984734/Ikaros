use crate::mvi::state::{ApkInstallBatch, ApkInstallItem, ApkInstallItemStatus, AppViewState};
use crate::{App, AppWindow};
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Platform, PlatformError, WindowAdapter, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, ModelRc, Rgb8Pixel, VecModel};
use std::{cell::Cell, path::PathBuf, rc::Rc, time::Duration};

thread_local! {
    static NOW: Cell<Duration> = const { Cell::new(Duration::ZERO) };
}

struct TestPlatform(Rc<MinimalSoftwareWindow>);

impl Platform for TestPlatform {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        Ok(self.0.clone())
    }

    fn duration_since_start(&self) -> Duration {
        NOW.with(Cell::get)
    }
}

fn render(window: &MinimalSoftwareWindow, frames: usize) -> Vec<Rgb8Pixel> {
    let size = window.size();
    let mut pixels = vec![Rgb8Pixel::default(); (size.width * size.height) as usize];
    for _ in 0..frames {
        NOW.with(|now| now.set(now.get() + Duration::from_millis(16)));
        slint::platform::update_timers_and_animations();
        window.request_redraw();
        window.draw_if_needed(|renderer| {
            renderer.render(&mut pixels, size.width as usize);
        });
    }
    pixels
}

mod scroll_harness {
    slint::slint! {
        import { ApkInstallPanel } from "../ui/apk-install-panel.slint";
        export { App } from "../ui/app_state.slint";
        export { ApkInstallItemData } from "../ui/types.slint";
        export component ApkScrollHarness inherits Window {
            width: 480px;
            height: 400px;
            out property <length> offset: panel.scroll-offset;
            out property <length> viewport-height: panel.viewport-height;
            panel := ApkInstallPanel {
                width: parent.width;
                height: parent.height;
            }
        }
    }
}

fn batch_state(index: usize) -> AppViewState {
    let items = (0..30)
        .map(|i| ApkInstallItem {
            path: PathBuf::from(format!("/tmp/app-{i}.apk")),
            file_name: format!("app-{i}.apk"),
            status: if i < index {
                ApkInstallItemStatus::Succeeded
            } else if i == index {
                ApkInstallItemStatus::Installing
            } else {
                ApkInstallItemStatus::Pending
            },
            error: None,
        })
        .collect();
    AppViewState {
        apk_install_batch: Some(ApkInstallBatch {
            id: 1,
            serial: "192.0.2.10:5555".into(),
            items,
            current_index: Some(index),
            is_running: true,
            cancel_requested: false,
        }),
        ..Default::default()
    }
}

#[test]
fn apply_projects_apk_install_current_index() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(TestPlatform(window))).unwrap();
    let ui = AppWindow::new().unwrap();
    let app = ui.global::<App>();

    crate::apk_install_ui::apply(&ui, &batch_state(7));
    assert!(app.get_apk_install_visible());
    assert_eq!(app.get_apk_install_current_index(), 7);

    let mut finished = batch_state(29);
    let batch = finished.apk_install_batch.as_mut().unwrap();
    batch.current_index = None;
    batch.is_running = false;
    crate::apk_install_ui::apply(&ui, &finished);
    assert_eq!(app.get_apk_install_current_index(), -1);

    crate::apk_install_ui::apply(&ui, &AppViewState::default());
    assert_eq!(app.get_apk_install_current_index(), -1);
    assert!(!app.get_apk_install_visible());
}

fn highlight_bounds(active: &[Rgb8Pixel], inactive: &[Rgb8Pixel], width: usize) -> (usize, usize) {
    let mut min_y = usize::MAX;
    let mut max_y = 0;
    let mut count = 0;
    for (i, (a, b)) in active.iter().zip(inactive.iter()).enumerate() {
        if a.r != b.r || a.g != b.g || a.b != b.b {
            let y = i / width;
            min_y = min_y.min(y);
            max_y = max_y.max(y);
            count += 1;
        }
    }
    assert!(count > 0, "expected visible highlighted row pixels");
    (min_y, max_y)
}

#[test]
fn batch_panel_scrolls_with_progress_and_resumes_after_manual_scroll() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(TestPlatform(window.clone()))).unwrap();
    let ui = scroll_harness::ApkScrollHarness::new().unwrap();
    let app = ui.global::<scroll_harness::App>();
    app.set_apk_install_visible(true);
    app.set_apk_install_running(true);
    app.set_apk_install_title("正在安装 (1/30)".into());
    app.set_apk_install_target("192.0.2.10:5555".into());
    app.set_apk_install_summary("共 30 个 · 成功 0 · 失败 0".into());
    ui.show().unwrap();
    window.set_size(slint::PhysicalSize::new(480, 400));
    render(&window, 12);

    let mut items: Vec<scroll_harness::ApkInstallItemData> = (0..30)
        .map(|i| scroll_harness::ApkInstallItemData {
            file_name: format!("app-{i}.apk").into(),
            path: format!("/tmp/app-{i}.apk").into(),
            status: 0,
            error: slint::SharedString::new(),
        })
        .collect();
    app.set_apk_install_items(ModelRc::from(Rc::new(VecModel::from(items.clone()))));
    render(&window, 8);
    assert!(
        ui.get_offset().abs() < 1.0,
        "initial offset {}",
        ui.get_offset()
    );

    let vh = ui.get_viewport_height();
    let max_offset = (30.0 * 56.0 - vh).max(0.0);
    let mut previous_offset = 0.0;
    for index in 0..30 {
        for (i, item) in items.iter_mut().enumerate() {
            item.status = if i < index {
                2
            } else if i == index {
                1
            } else {
                0
            };
        }
        app.set_apk_install_items(ModelRc::from(Rc::new(VecModel::from(items.clone()))));
        app.set_apk_install_current_index(index as i32);
        render(&window, 14);

        let offset = ui.get_offset();
        let expected = ((index as f32 + 0.5) * 56.0 - vh / 2.0).clamp(0.0, max_offset);
        assert!(
            (offset - expected).abs() < 2.0,
            "index {index}: offset {offset}, expected {expected}, vh {vh}"
        );
        let row_top = index as f32 * 56.0 - offset;
        assert!(
            row_top >= -1.0 && row_top + 56.0 <= vh + 1.0,
            "index {index}: row [{row_top}, {}] outside viewport {vh}",
            row_top + 56.0
        );
        assert!(offset >= previous_offset - 1.0);
        previous_offset = offset;

        if index == 15 {
            ui.window().dispatch_event(WindowEvent::PointerScrolled {
                position: LogicalPosition::new(200., 320.),
                delta_x: 0.,
                delta_y: 240.,
            });
            render(&window, 40);
            let manual_offset = ui.get_offset();
            assert!(
                (manual_offset - offset).abs() > 40.0,
                "wheel scroll should move viewport: {manual_offset} vs {offset}"
            );
            render(&window, 12);
            assert!(
                (ui.get_offset() - manual_offset).abs() < 1.0,
                "must not fight manual scroll while current item stays unchanged"
            );
        }
    }

    let last_offset = ui.get_offset();
    app.set_apk_install_current_index(0);
    render(&window, 14);
    assert!(ui.get_offset().abs() < 1.0, "new batch resets to top");
    assert!(last_offset > 1000.0);
}

#[test]
fn batch_panel_keeps_highlighted_row_visible_with_wrapping_rows() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(TestPlatform(window.clone()))).unwrap();
    let ui = scroll_harness::ApkScrollHarness::new().unwrap();
    let app = ui.global::<scroll_harness::App>();
    app.set_apk_install_visible(true);
    app.set_apk_install_running(true);
    app.set_apk_install_title("正在安装 (1/30)".into());
    app.set_apk_install_target("192.0.2.10:5555".into());
    app.set_apk_install_summary("共 30 个 · 成功 0 · 失败 0".into());
    ui.show().unwrap();
    window.set_size(slint::PhysicalSize::new(480, 400));
    render(&window, 8);

    let mut items: Vec<scroll_harness::ApkInstallItemData> = (0..30)
        .map(|i| scroll_harness::ApkInstallItemData {
            file_name: if i % 4 == 0 {
                format!("com.example.android.package-{i}-very-long-module-name.apk").into()
            } else {
                format!("app-{i}.apk").into()
            },
            path: if i % 3 == 0 || i % 7 == 0 {
                format!("/Users/android/Downloads/ReleasePackages/Android/2026/build-output/apk-files/subdir/app-{i}.apk").into()
            } else {
                format!("/tmp/app-{i}.apk").into()
            },
            status: 0,
            error: slint::SharedString::new(),
        })
        .collect();
    let vh = {
        app.set_apk_install_items(ModelRc::from(Rc::new(VecModel::from(items.clone()))));
        render(&window, 8);
        ui.get_viewport_height()
    };
    let list_top = (378.0 - vh).max(0.0) as usize;
    let list_bottom = 384usize;

    for index in 0..30 {
        for (i, item) in items.iter_mut().enumerate() {
            item.status = if i < index { 2 } else { 0 };
        }
        app.set_apk_install_items(ModelRc::from(Rc::new(VecModel::from(items.clone()))));
        app.set_apk_install_current_index(index as i32);
        let inactive = render(&window, 24);

        items[index].status = 1;
        app.set_apk_install_items(ModelRc::from(Rc::new(VecModel::from(items.clone()))));
        let active = render(&window, 4);
        let (min_y, max_y) = highlight_bounds(&active, &inactive, 480);
        assert!(
            min_y >= list_top && max_y <= list_bottom,
            "index {index}: highlighted rows y=[{min_y}, {max_y}] outside list [{list_top}, {list_bottom}] (offset {})",
            ui.get_offset()
        );
    }
}

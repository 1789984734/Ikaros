use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{
    Key, Platform, PlatformError, PointerEventButton, WindowAdapter, WindowEvent,
};
use slint::{ComponentHandle, LogicalPosition, Rgb8Pixel, SharedPixelBuffer};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};

thread_local! {
    static NOW: Cell<Duration> = const { Cell::new(Duration::ZERO) };
}

slint::slint! {
    import { TerminalTab } from "../ui/terminal_tab.slint";
    import { App } from "../ui/app_state.slint";
    export { App }
    export { Fonts } from "../ui/theme.slint";

    export component TerminalTestWindow inherits Window {
        width: 700px;
        height: 320px;
        background: #191b26;
        out property <length> output_visible_width: terminal.output-visible-width;
        out property <length> output_visible_height: terminal.output-visible-height;
        out property <length> output_content_height: terminal.output-content-height;
        out property <length> output_scroll_y: terminal.output-scroll-y;
        out property <length> output_text_x: terminal.output-text-x;
        out property <length> output_text_y: terminal.output-text-y;
        out property <length> output_text_width: terminal.output-text-width;
        out property <length> clear_button_center_x: terminal.clear-button-center-x;
        out property <length> clear_button_center_y: terminal.clear-button-center-y;

        terminal := TerminalTab {
            width: parent.width;
            height: parent.height;
        }
    }

    export component TabSwitchWindow inherits Window {
        width: 700px;
        height: 320px;
        if App.active_tab == 5: TerminalTab {
            width: parent.width;
            height: parent.height;
        }
    }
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

fn render(window: &MinimalSoftwareWindow) -> SharedPixelBuffer<Rgb8Pixel> {
    NOW.with(|now| now.set(now.get() + Duration::from_millis(16)));
    slint::platform::update_timers_and_animations();
    let size = window.size();
    let mut pixels = SharedPixelBuffer::new(size.width, size.height);
    window.request_redraw();
    window.draw_if_needed(|renderer| {
        renderer.render(pixels.make_mut_slice(), size.width as usize);
    });
    pixels
}

fn render_frames(window: &MinimalSoftwareWindow, frames: usize) -> SharedPixelBuffer<Rgb8Pixel> {
    let mut last = render(window);
    for _ in 1..frames {
        last = render(window);
    }
    last
}

fn click(ui: &TerminalTestWindow, x: f32, y: f32) {
    let position = LogicalPosition::new(x, y);
    ui.window()
        .dispatch_event(WindowEvent::PointerMoved { position });
    ui.window().dispatch_event(WindowEvent::PointerPressed {
        position,
        button: PointerEventButton::Left,
    });
    ui.window().dispatch_event(WindowEvent::PointerReleased {
        position,
        button: PointerEventButton::Left,
    });
}

fn key(ui: &TerminalTestWindow, text: slint::SharedString) {
    ui.window()
        .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    ui.window()
        .dispatch_event(WindowEvent::KeyReleased { text });
}

/// 检查终端输出区域内是否确实绘制出亮绿色字体像素
fn has_visible_green_output_pixels(pixels: &SharedPixelBuffer<Rgb8Pixel>) -> bool {
    let width = pixels.width() as usize;
    pixels.as_slice().iter().enumerate().any(|(idx, pixel)| {
        let y = idx / width;
        y >= 60 && pixel.g >= 80 && pixel.g > pixel.r.saturating_add(30) && pixel.g > pixel.b
    })
}

#[test]
fn opening_terminal_with_background_output_starts_at_the_latest_line() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(TestPlatform(window.clone()))).unwrap();
    let ui = TabSwitchWindow::new().unwrap();
    ui.show().unwrap();
    window.set_size(slint::PhysicalSize::new(700, 320));
    let app = ui.global::<App>();
    app.set_shell_output(format!("{}finished", "\n".repeat(80)).into());
    render(&window);
    app.set_active_tab(5);
    assert!(has_visible_green_output_pixels(&render_frames(&window, 4)));
}

#[test]
fn only_code_size_changes_terminal_output_layout() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(TestPlatform(window.clone()))).unwrap();
    let ui = TerminalTestWindow::new().unwrap();
    ui.show().unwrap();
    window.set_size(slint::PhysicalSize::new(700, 320));
    let fonts = ui.global::<Fonts>();
    ui.global::<App>()
        .set_shell_output("term output\n".repeat(40).into());
    render_frames(&window, 4);
    let initial = ui.get_output_content_height();
    fonts.set_ui_size(fonts.get_ui_range().maximum);
    render_frames(&window, 4);
    assert_eq!(ui.get_output_content_height(), initial);
    fonts.set_code_size(fonts.get_code_range().maximum);
    render_frames(&window, 6);
    assert!(ui.get_output_content_height() > initial);
    let bottom = ui.get_output_visible_height() - ui.get_output_content_height();
    assert!((ui.get_output_scroll_y() - bottom).abs() < 1.0);
}

#[test]
fn terminal_output_wraps_scrolls_and_tracks_latest_command_results() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(TestPlatform(window.clone()))).unwrap();
    let ui = TerminalTestWindow::new().unwrap();
    ui.show().unwrap();
    window.set_size(slint::PhysicalSize::new(700, 320));

    // 1. 左上对齐与超长单行折行可见性验证
    let long_line = "W".repeat(200);
    ui.global::<App>()
        .set_shell_output(format!("{long_line}\n$ echo ok\nok\n").into());
    let pixels = render_frames(&window, 5);
    assert_eq!(ui.get_output_text_x(), 0.0);
    assert_eq!(ui.get_output_text_y(), 0.0);
    assert!(ui.get_output_text_width() > 0.0);
    assert!(
        ui.get_output_text_width() < ui.get_output_visible_width(),
        "输出文本宽度应受视口宽度约束以触发折行"
    );
    assert!(
        has_visible_green_output_pixels(&pixels),
        "终端输出可视区应绘制出绿色文本像素"
    );

    // 2. 多行输出可滚动，且自动跟随滚动到底部
    let many_lines = (1..=80)
        .map(|i| format!("line-{i}: terminal output payload"))
        .collect::<Vec<_>>()
        .join("\n");
    ui.global::<App>().set_shell_output(many_lines.into());
    render_frames(&window, 6);
    assert!(
        ui.get_output_content_height() > ui.get_output_visible_height(),
        "80 行输出应超出终端可视高度"
    );
    let expected_bottom = ui.get_output_visible_height() - ui.get_output_content_height();
    assert!(ui.get_output_scroll_y() < 0.0);
    assert!(
        (ui.get_output_scroll_y() - expected_bottom).abs() < 1.0,
        "多行输出后应自动滚到底部: actual={}, expected={}",
        ui.get_output_scroll_y(),
        expected_bottom
    );

    // 3. 滚轮向上滚动生效并暂停自动滚底，后续追加输出不会强行拉回底部
    let scroll_pos = LogicalPosition::new(350.0, 200.0);
    ui.window().dispatch_event(WindowEvent::PointerMoved {
        position: scroll_pos,
    });
    ui.window().dispatch_event(WindowEvent::PointerScrolled {
        position: scroll_pos,
        delta_x: 0.0,
        delta_y: 200.0,
    });
    render_frames(&window, 15);
    let scrolled_y = ui.get_output_scroll_y();
    assert!(
        scrolled_y > expected_bottom + 10.0,
        "向上滚动后应远离底部: scrolled_y={scrolled_y}, bottom={expected_bottom}"
    );

    let mut current_output = ui.global::<App>().get_shell_output().to_string();
    current_output.push_str("\nappended-1\nappended-2\nappended-3\n");
    ui.global::<App>().set_shell_output(current_output.into());
    render_frames(&window, 5);
    assert!(
        (ui.get_output_scroll_y() - scrolled_y).abs() < 1.0,
        "用户手动滚动后追加输出不应被自动拉回底部: before={scrolled_y}, after={}",
        ui.get_output_scroll_y()
    );

    // 4. 回车提交新命令后恢复自动滚底并显示新结果
    let executed = Rc::new(RefCell::new(Vec::<String>::new()));
    let executed_ref = executed.clone();
    let ui_weak = ui.as_weak();
    ui.global::<App>().on_execute_shell(move |cmd| {
        let cmd_str = cmd.to_string();
        executed_ref.borrow_mut().push(cmd_str.clone());
        if let Some(ui) = ui_weak.upgrade() {
            let mut text = ui.global::<App>().get_shell_output().to_string();
            text.push_str(&format!("$ {cmd_str}\ncommand_result_ok\n"));
            ui.global::<App>().set_shell_output(text.into());
        }
    });

    ui.global::<App>().set_shell_input_text("ls -la".into());
    render(&window);
    click(&ui, 120.0, 16.0);
    key(&ui, Key::Return.into());
    render_frames(&window, 6);

    assert_eq!(*executed.borrow(), vec!["ls -la".to_string()]);
    assert_eq!(ui.global::<App>().get_shell_input_text(), "");
    let new_bottom = ui.get_output_visible_height() - ui.get_output_content_height();
    assert!(
        (ui.get_output_scroll_y() - new_bottom).abs() < 1.0,
        "提交新命令后应重新自动滚到最新底部: actual={}, expected={}",
        ui.get_output_scroll_y(),
        new_bottom
    );
}

#[test]
fn clear_button_clears_only_command_input_and_restores_focus() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(TestPlatform(window.clone()))).unwrap();
    let ui = TerminalTestWindow::new().unwrap();
    ui.show().unwrap();
    window.set_size(slint::PhysicalSize::new(700, 320));
    let app = ui.global::<App>();
    app.set_shell_output("$ echo keep\nkeep\n".into());
    app.set_shell_input_text("ls -la /sdcard".into());
    render_frames(&window, 4);

    click(
        &ui,
        ui.get_clear_button_center_x(),
        ui.get_clear_button_center_y(),
    );
    render_frames(&window, 4);

    assert_eq!(app.get_shell_input_text(), "");
    assert_eq!(app.get_shell_output(), "$ echo keep\nkeep\n");

    key(&ui, "a".into());
    render_frames(&window, 2);
    assert_eq!(app.get_shell_input_text(), "a");
}

#[test]
fn up_and_down_arrow_keys_navigate_shell_history_in_input() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(TestPlatform(window.clone()))).unwrap();
    let ui = TerminalTestWindow::new().unwrap();
    ui.show().unwrap();
    window.set_size(slint::PhysicalSize::new(700, 320));
    let app = ui.global::<App>();

    let up_calls = Rc::new(Cell::new(0));
    let down_calls = Rc::new(Cell::new(0));
    let ui_weak = ui.as_weak();
    app.on_shell_history_up({
        let up_calls = up_calls.clone();
        move || {
            up_calls.set(up_calls.get() + 1);
            if let Some(ui) = ui_weak.upgrade() {
                ui.global::<App>().set_shell_input_text("pwd".into());
            }
        }
    });
    app.on_shell_history_down({
        let down_calls = down_calls.clone();
        let ui_weak = ui.as_weak();
        move || {
            down_calls.set(down_calls.get() + 1);
            if let Some(ui) = ui_weak.upgrade() {
                ui.global::<App>().set_shell_input_text("".into());
            }
        }
    });

    app.set_shell_input_text("ls".into());
    render_frames(&window, 2);
    click(&ui, 120.0, 16.0);
    render(&window);

    key(&ui, Key::UpArrow.into());
    render(&window);
    assert_eq!(up_calls.get(), 1);
    assert_eq!(app.get_shell_input_text(), "pwd");

    key(&ui, Key::DownArrow.into());
    render(&window);
    assert_eq!(down_calls.get(), 1);
    assert_eq!(app.get_shell_input_text(), "");
}

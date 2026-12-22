//! 用户选择与系统明暗分开处理。只有用户选择会写入配置。
use crate::{app_config, AppWindow, Appearance, Glass, Palette};
#[cfg(any(target_os = "macos", target_os = "windows"))]
use i_slint_backend_winit::{
    winit::{event::WindowEvent, window::Theme},
    WinitWindowAccessor,
};
use slint::{language::ColorScheme, ComponentHandle};
use std::path::{Path, PathBuf};

pub fn bind(ui: &AppWindow, config: &app_config::AppConfig, path: Option<PathBuf>) {
    let appearance = ui.global::<Appearance>();
    appearance.set_system_scheme(ui.global::<Palette>().get_color_scheme());
    appearance.set_mode(match config.appearance_mode.as_deref() {
        Some("light") => ColorScheme::Light,
        Some("dark") => ColorScheme::Dark,
        _ => ColorScheme::Unknown,
    });
    if appearance.get_mode() != ColorScheme::Unknown {
        update_palette(ui);
    }

    let weak = ui.as_weak();
    appearance.on_select(move |mode| {
        let Some(ui) = weak.upgrade() else { return };
        let appearance = ui.global::<Appearance>();
        appearance.set_mode(mode);
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        apply_window_theme(&ui);
        update_palette(&ui);
        save(&appearance, path.as_deref());
    });
}

fn save(appearance: &Appearance<'_>, path: Option<&Path>) {
    let Some(path) = path else {
        appearance.set_save_failed(true);
        return;
    };
    let result = app_config::try_update_at(path, |config| {
        config.appearance_mode = match appearance.get_mode() {
            ColorScheme::Light => Some("light".into()),
            ColorScheme::Dark => Some("dark".into()),
            _ => None,
        };
    });
    appearance.set_save_failed(result.is_err());
    if let Err(error) = result {
        tracing::warn!("保存外观模式失败: {error}");
    }
}

fn update_palette(ui: &AppWindow) {
    let scheme = ui.global::<Appearance>().get_effective();
    ui.global::<Palette>().set_color_scheme(scheme);
    ui.global::<Glass>().invoke_refresh_backdrop();
    ui.window().request_redraw();
}

#[cfg(any(target_os = "macos", target_os = "windows", test))]
pub(crate) fn system_changed(ui: &AppWindow, scheme: ColorScheme) {
    let appearance = ui.global::<Appearance>();
    appearance.set_system_scheme(scheme);
    if appearance.get_mode() == ColorScheme::Unknown {
        update_palette(ui);
    }
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn color_scheme(theme: Theme) -> ColorScheme {
    match theme {
        Theme::Light => ColorScheme::Light,
        Theme::Dark => ColorScheme::Dark,
    }
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn apply_window_theme(ui: &AppWindow) {
    let appearance = ui.global::<Appearance>();
    let theme = match appearance.get_mode() {
        ColorScheme::Light => Some(Theme::Light),
        ColorScheme::Dark => Some(Theme::Dark),
        _ => None,
    };
    ui.window().with_winit_window(|window| {
        window.set_theme(theme);
        // macOS 必须先清除 NSWindow 的外观覆盖，才能读到当前系统外观。
        if theme.is_none() {
            if let Some(system) = window.theme() {
                appearance.set_system_scheme(color_scheme(system));
            }
        }
    });
}

/// 原生窗口在事件循环启动后创建，与拖放共用已有的 winit 事件过滤器。
#[cfg(any(target_os = "macos", target_os = "windows"))]
pub fn window_events(ui: &AppWindow) -> impl FnMut(&WindowEvent) {
    let weak = ui.as_weak();
    let mut initialized = false;
    move |event| {
        if !initialized {
            let Some(ui) = weak.upgrade() else { return };
            if ui.window().has_winit_window() {
                initialized = true;
                apply_window_theme(&ui);
                update_palette(&ui);
            }
        } else if let WindowEvent::ThemeChanged(theme) = event {
            let Some(ui) = weak.upgrade() else { return };
            // Windows 在系统主题切换时会先重置窗口标题栏，需恢复用户指定的模式。
            #[cfg(target_os = "windows")]
            if ui.global::<Appearance>().get_mode() != ColorScheme::Unknown {
                apply_window_theme(&ui);
                update_palette(&ui);
            }
            system_changed(&ui, color_scheme(*theme));
        }
    }
}

//! 预览直接读取 Slint 的当前值。拖动结束、暂停调节或退出时才写配置。
use crate::{app_config, AppWindow, Glass};
use slint::{ComponentHandle, Timer, TimerMode};
use std::{
    path::{Path, PathBuf},
    rc::Rc,
    time::Duration,
};

fn restore(glass: &Glass<'_>, config: &app_config::AppConfig) {
    if let Some(value) = config.glass_enabled {
        glass.set_enabled(value);
    }
    if let Some(value) = config.glass_transparency {
        glass.set_transparency(value.clamp(0, 100) as f32);
    }
    if let Some(value) = config.glass_blur {
        glass.set_blur(value.clamp(0, 100) as f32);
    }
}

/// 返回的回调在事件循环结束后补存仍在拖动或等待写入的设置。
pub fn bind(
    ui: &AppWindow,
    config: &app_config::AppConfig,
    path: Option<PathBuf>,
) -> impl FnOnce() {
    let glass = ui.global::<Glass>();
    restore(&glass, config);
    let timer = Rc::new(Timer::default());
    let preview_timer = timer.clone();
    let weak = ui.as_weak();
    glass.on_preview(move || {
        let Some(ui) = weak.upgrade() else { return };
        ui.window().request_redraw();
        // 辅助功能直接设置滑块时没有 released 事件。
        if preview_timer.running() {
            preview_timer.restart();
            return;
        }
        let weak = ui.as_weak();
        preview_timer.start(
            TimerMode::SingleShot,
            Duration::from_millis(250),
            move || {
                if let Some(ui) = weak.upgrade() {
                    ui.global::<Glass>().invoke_save();
                }
            },
        );
    });

    let save_timer = timer.clone();
    let weak = ui.as_weak();
    glass.on_save(move || {
        save_timer.stop();
        let Some(ui) = weak.upgrade() else { return };
        ui.window().request_redraw();
        save(&ui.global::<Glass>(), path.as_deref());
    });

    let weak = ui.as_weak();
    move || {
        if timer.running() {
            if let Some(ui) = weak.upgrade() {
                ui.global::<Glass>().invoke_save();
            }
        }
    }
}

fn save(glass: &Glass<'_>, path: Option<&Path>) {
    let Some(path) = path else {
        glass.set_save_failed(true);
        return;
    };
    let result = app_config::try_update_at(path, |config| {
        config.glass_enabled = Some(glass.get_enabled());
        config.glass_transparency = Some(glass.get_transparency().round() as i32);
        config.glass_blur = Some(glass.get_blur().round() as i32);
    });
    glass.set_save_failed(result.is_err());
    if let Err(error) = result {
        tracing::warn!("保存玻璃效果设置失败: {error}");
    }
}

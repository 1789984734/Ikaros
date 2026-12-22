//! DWM 在整个客户区合成一份系统材质。Slint 的窗口、卡片、控件和浮层
//! 使用同一透明表面，滚动或调整布局时无需重新设置 DWM 属性。

use crate::{AppWindow, Glass, Palette, WindowMaterial};
use i_slint_backend_winit::winit::{event::WindowEvent, window::Window};
use i_slint_backend_winit::{EventResult, WinitWindowAccessor};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use slint::{language::ColorScheme, ComponentHandle, RenderingState};
use windows_sys::Win32::{
    Foundation::HWND,
    Graphics::Dwm::{
        DwmExtendFrameIntoClientArea, DwmSetWindowAttribute, DWMSBT_AUTO, DWMSBT_MAINWINDOW,
        DWMSBT_NONE, DWMSBT_TRANSIENTWINDOW, DWMWA_SYSTEMBACKDROP_TYPE,
        DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DEFAULT,
        DWMWCP_ROUND, DWMWINDOWATTRIBUTE,
    },
    UI::{
        Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW},
        Controls::MARGINS,
        WindowsAndMessaging::{SystemParametersInfoW, SPI_GETHIGHCONTRAST},
    },
};

pub fn bind(app: &AppWindow, mut on_event: impl FnMut(&WindowEvent) + 'static) {
    let ui = app.as_weak();
    // 首帧开始时 HWND 已创建。软件渲染器不支持此通知，保留不透明背景。
    let gpu = app
        .window()
        .set_rendering_notifier(move |state, _| {
            if matches!(state, RenderingState::RenderingSetup) {
                refresh(&ui);
            }
        })
        .is_ok();

    if gpu {
        let ui = app.as_weak();
        app.global::<Glass>()
            .on_refresh_backdrop(move || refresh(&ui));
    }

    // winit 只保留一个窗口事件过滤器，所有拖放事件仍转交给安装处理器。
    let ui = app.as_weak();
    let mut appearance = crate::appearance_ui::window_events(app);
    app.window().on_winit_window_event(move |_, event| {
        appearance(event);
        if gpu && matches!(event, WindowEvent::Focused(_)) {
            refresh(&ui);
        }
        on_event(event);
        EventResult::Propagate
    });
}

fn refresh(ui: &slint::Weak<AppWindow>) {
    let Some(app) = ui.upgrade() else { return };
    let enabled = app.global::<Glass>().get_enabled();
    let dark = app.global::<Palette>().get_color_scheme() == ColorScheme::Dark;
    let available = app
        .window()
        .with_winit_window(|window| apply_backdrop(window, enabled, dark))
        .unwrap_or(false);
    app.set_material(if available {
        WindowMaterial::WindowsBackdrop
    } else {
        WindowMaterial::Fallback
    });
}

fn apply_backdrop(window: &Window, enabled: bool, dark: bool) -> bool {
    let Ok(handle) = window.window_handle() else {
        return false;
    };
    let RawWindowHandle::Win32(win32) = handle.as_raw() else {
        return false;
    };
    let hwnd = win32.hwnd.get() as HWND;
    set_attribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, i32::from(dark));

    // 前台使用 Desktop Acrylic，失焦或 Acrylic 不可用时使用 Mica。
    // 旧版系统不支持 SYSTEMBACKDROP_TYPE，只有 DWM 设置成功才露出底层。
    let contrast = high_contrast();
    if !enabled || contrast {
        let supported = set_attribute(hwnd, DWMWA_SYSTEMBACKDROP_TYPE, DWMSBT_NONE);
        set_attribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DEFAULT);
        extend_frame(hwnd, 0);
        // 用户关闭只停用 DWM，保留系统能力以便原地重新开启。
        return supported && !contrast;
    }
    let applied = (window.has_focus()
        && set_attribute(hwnd, DWMWA_SYSTEMBACKDROP_TYPE, DWMSBT_TRANSIENTWINDOW))
        || set_attribute(hwnd, DWMWA_SYSTEMBACKDROP_TYPE, DWMSBT_MAINWINDOW);
    if applied && extend_frame(hwnd, -1) {
        // 圆角由系统按窗口状态决定，最大化、贴靠时不绘制额外的透明边角。
        set_attribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND);
        return true;
    }
    set_attribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DEFAULT);
    set_attribute(hwnd, DWMWA_SYSTEMBACKDROP_TYPE, DWMSBT_AUTO);
    extend_frame(hwnd, 0);
    false
}

fn set_attribute(hwnd: HWND, attribute: DWMWINDOWATTRIBUTE, value: i32) -> bool {
    // SAFETY: HWND 来自当前 UI 线程的窗口借用，使用的 BOOL 和枚举均为 32 位。
    unsafe {
        DwmSetWindowAttribute(
            hwnd,
            attribute as u32,
            std::ptr::from_ref(&value).cast(),
            size_of::<i32>() as u32,
        ) >= 0
    }
}

fn extend_frame(hwnd: HWND, width: i32) -> bool {
    let margins = MARGINS {
        cxLeftWidth: width,
        cxRightWidth: width,
        cyTopHeight: width,
        cyBottomHeight: width,
    };
    // SAFETY: DWM 在调用期间读取有效的 MARGINS，不保留指针。
    unsafe { DwmExtendFrameIntoClientArea(hwnd, &margins) >= 0 }
}

fn high_contrast() -> bool {
    let mut settings = HIGHCONTRASTW {
        cbSize: size_of::<HIGHCONTRASTW>() as u32,
        ..Default::default()
    };
    // SAFETY: 输出缓冲区的大小与 SPI_GETHIGHCONTRAST 要求的结构一致。
    let success = unsafe {
        SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            settings.cbSize,
            std::ptr::from_mut(&mut settings).cast(),
            0,
        )
    };
    success == 0 || settings.dwFlags & HCF_HIGHCONTRASTON != 0
}

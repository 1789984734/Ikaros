use std::cell::RefCell;
use std::rc::Rc;

use crate::{AppWindow, GlassLayout, WindowMaterial};
use i_slint_backend_winit::{winit, EventResult, WinitWindowAccessor};
use objc2::rc::Retained;
use objc2::MainThreadOnly;
use objc2_app_kit::{
    NSAutoresizingMaskOptions as Resize, NSColor, NSGlassEffectContainerView, NSGlassEffectView,
    NSTitlebarSeparatorStyle, NSToolbar, NSView, NSWindowOrderingMode, NSWindowToolbarStyle,
};
use objc2_core_graphics::{kCGColorSpaceSRGB, CGColorSpace};
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};
use objc2_quartz_core::CAMetalLayer;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use slint::{ComponentHandle, RenderingState};

/// winit 每个窗口只允许注册一个事件过滤器，所以原生窗口事件在这里集中分发。
/// `on_event` 负责业务侧的拖放等事件，本函数自身负责窗口位置恢复保存与 Metal 图层配置。
pub fn bind(app: &AppWindow, mut on_event: impl FnMut(&winit::event::WindowEvent) + 'static) {
    app.set_unified_titlebar(objc2::available!(macos = 11.0));
    let window = app.window();
    let mut initialized = false;
    let app_weak = app.as_weak();
    let metal_layer: Rc<RefCell<Option<Retained<CAMetalLayer>>>> = Rc::new(RefCell::new(None));
    let metal_layer_for_notifier = metal_layer.clone();

    // software 渲染器不支持 rendering notifier，忽略即可
    let gpu_renderer = window
        .set_rendering_notifier(move |state, _graphics_api| {
            if matches!(
                state,
                RenderingState::RenderingSetup | RenderingState::AfterRendering
            ) {
                if let Some(layer) = metal_layer_for_notifier.borrow().as_ref() {
                    apply_metal_layer_config(layer);
                }
            }
        })
        .is_ok();
    // 在 winit 创建表面前请求透明通道，软件渲染器使用完整的 Slint 背景。
    let use_glass = gpu_renderer && objc2::available!(macos = 26.0);
    if use_glass {
        app.set_material(WindowMaterial::LiquidGlass);
    }
    let layout = use_glass.then(|| app.get_glass_layout());

    // Slint creates the native window only after its event loop starts.
    window.on_winit_window_event(move |window, event| {
        if !initialized {
            if let Some((found_layer, installed)) = window
                .with_winit_window(|w| init_window(w, layout.as_ref()))
                .flatten()
            {
                if !installed {
                    if let Some(app) = app_weak.upgrade() {
                        app.set_material(WindowMaterial::Fallback);
                    }
                }
                *metal_layer.borrow_mut() = found_layer;
                initialized = true;
            }
        }
        on_event(event);
        EventResult::Propagate
    });
}

fn init_window(
    window: &winit::window::Window,
    layout: Option<&GlassLayout>,
) -> Option<(Option<Retained<CAMetalLayer>>, bool)> {
    let Ok(handle) = window.window_handle() else {
        return None;
    };
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        return None;
    };
    // The handle borrows a live NSView; this callback runs on the UI thread.
    let view: &NSView = unsafe { handle.ns_view.cast().as_ref() };
    let ns_window = view.window()?;

    // 由系统在统一标题栏内布置红绿灯，避免手动移动窗口按钮。
    if objc2::available!(macos = 11.0) {
        ns_window.setToolbar(Some(&NSToolbar::new(view.mtm())));
        ns_window.setToolbarStyle(NSWindowToolbarStyle::Unified);
        ns_window.setTitlebarSeparatorStyle(NSTitlebarSeparatorStyle::None);
    }

    let name = NSString::from_str("Ikaros Main Window");
    ns_window.setFrameUsingName(&name);
    if !ns_window.setFrameAutosaveName(&name) {
        tracing::warn!("无法启用 macOS 窗口位置和大小自动保存");
    }

    let metal_layer = find_metal_layer(view);
    if let Some(layer) = &metal_layer {
        apply_metal_layer_config(layer);
        tracing::info!("已为 macOS CAMetalLayer 绑定 sRGB 色彩空间并启用事务同步提交");
    }
    let installed =
        metal_layer.is_some() && layout.is_some_and(|layout| install_glass(view, layout).is_some());
    Some((metal_layer, installed))
}

// winit 必须保持为窗口的 contentView。将两块原生材质一次性安放在其下，
// 文字、命中测试和键盘焦点仍由 Slint 处理。窗口缩放由 AppKit 自动布局。
fn install_glass(view: &NSView, layout: &GlassLayout) -> Option<()> {
    let window = view.window()?;
    let mtm = view.mtm();
    // SAFETY: window 在此作用域持有已挂载的 contentView 及其父视图。
    let parent = unsafe { view.superview() }?;
    let container = NSGlassEffectContainerView::initWithFrame(
        NSGlassEffectContainerView::alloc(mtm),
        view.frame(),
    );
    let content = NSView::initWithFrame(NSView::alloc(mtm), view.bounds());
    let flexible = Resize::ViewWidthSizable | Resize::ViewHeightSizable;
    container.setAutoresizingMask(flexible);
    content.setAutoresizingMask(flexible);
    container.setContentView(Some(&content));

    layout_glass(&content, view.bounds().size, layout);
    window.setBackgroundColor(Some(&NSColor::windowBackgroundColor()));
    parent.addSubview_positioned_relativeTo(&container, NSWindowOrderingMode::Below, Some(view));
    tracing::info!("已启用 AppKit Liquid Glass 侧栏和设备工具栏");
    Some(())
}

fn layout_glass(content: &NSView, size: NSSize, layout: &GlassLayout) {
    let inset = f64::from(layout.inset);
    let sidebar = NSRect::new(
        NSPoint::new(inset, inset),
        NSSize::new(layout.sidebar_width.into(), size.height - 2.0 * inset),
    );
    let w = f64::from(layout.toolbar_width);
    let h = f64::from(layout.toolbar_height);
    let toolbar = NSRect::new(
        NSPoint::new(
            size.width - f64::from(layout.trailing) - w,
            size.height - f64::from(layout.top) - h,
        ),
        NSSize::new(w, h),
    );
    let sidebar = add_glass(
        content,
        sidebar,
        layout.radius.into(),
        Resize::ViewHeightSizable,
    );
    sidebar.setTintColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(
        0.3, 0.58, 0.98, 0.09,
    )));
    add_glass(
        content,
        toolbar,
        h / 2.0,
        Resize::ViewMinXMargin | Resize::ViewMinYMargin,
    );
}

fn add_glass(
    content: &NSView,
    frame: NSRect,
    radius: f64,
    resizing: Resize,
) -> Retained<NSGlassEffectView> {
    let glass = NSGlassEffectView::initWithFrame(NSGlassEffectView::alloc(content.mtm()), frame);
    glass.setCornerRadius(radius);
    glass.setAutoresizingMask(resizing);
    content.addSubview(&glass);
    glass
}

/// 在 NSView 的根图层或其子图层中查找 wgpu 使用的 `CAMetalLayer`
fn find_metal_layer(view: &NSView) -> Option<Retained<CAMetalLayer>> {
    let root_layer = view.layer()?;
    match root_layer.downcast::<CAMetalLayer>() {
        Ok(metal_layer) => Some(metal_layer),
        Err(root_layer) => {
            let sublayers = unsafe { root_layer.sublayers() }?;
            sublayers
                .to_vec()
                .into_iter()
                .find_map(|layer| layer.downcast::<CAMetalLayer>().ok())
        }
    }
}

/// 显式绑定 sRGB 色彩空间并开启事务同步提交，避免 WindowServer 合成路径切换闪烁
fn apply_metal_layer_config(layer: &CAMetalLayer) -> bool {
    let mut changed = false;
    if !layer.presentsWithTransaction() {
        layer.setPresentsWithTransaction(true);
        changed = true;
    }
    if layer.colorspace().is_none() {
        let srgb = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }));
        if srgb.is_some() {
            layer.setColorspace(srgb.as_deref());
            changed = true;
        }
    }
    changed
}

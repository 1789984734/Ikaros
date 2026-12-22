//! 在 Slint 的透明 Metal 画布下合成原生材质。AppKit 采样窗口后的内容，
//! Slint 负责布局、文本、交互和辅助功能。两者共用逻辑点坐标。
use crate::{AppWindow, Glass, GlassFrame, GlassKind};
use objc2::{rc::Retained, MainThreadOnly};
use objc2_app_kit::{
    NSAutoresizingMaskOptions as Resize, NSColor, NSGlassEffectContainerView, NSGlassEffectView,
    NSGlassEffectViewStyle, NSView, NSVisualEffectBlendingMode, NSVisualEffectMaterial,
    NSVisualEffectState, NSVisualEffectView, NSWindowOrderingMode,
};
use objc2_foundation::{NSPoint, NSRect, NSSize};
use slint::{Color, ComponentHandle, Model, ModelRc, VecModel};
use std::cell::RefCell;
use std::rc::{Rc, Weak};

#[derive(Default)]
pub struct Scene {
    layers: Option<Layers>,
    regions: Vec<Region>,
    dirty: bool,
}

// 页面组件是模型的唯一持有者。组件销毁时弱引用失效，下一帧移除原生视图。
struct Region {
    slot: Weak<VecModel<GlassFrame>>,
    view: Option<Retained<NSGlassEffectView>>,
    tint: Color,
}

struct Layers {
    background: Retained<NSView>,
    backdrop: Retained<NSGlassEffectView>,
    blur: Retained<NSVisualEffectView>,
    transmission: Option<f32>,
    tint: Color,
    modal: bool,
    groups: [Group; 6],
}

struct Group {
    kind: GlassKind,
    container: Retained<NSGlassEffectContainerView>,
    content: Retained<NSView>,
    frame: NSRect,
}

impl Scene {
    pub fn bind(app: &AppWindow) -> Rc<RefCell<Self>> {
        let scene = Rc::new(RefCell::new(Self::default()));
        let registry = scene.clone();
        app.global::<Glass>().on_track(move |frame| {
            let slot = Rc::new(VecModel::from(vec![frame]));
            let mut scene = registry.borrow_mut();
            scene.dirty = true;
            scene.regions.push(Region {
                slot: Rc::downgrade(&slot),
                view: None,
                tint: Color::default(),
            });
            ModelRc::from(slot)
        });
        let weak = app.as_weak();
        let registry = scene.clone();
        app.global::<Glass>().on_invalidate(move || {
            let mut scene = registry.borrow_mut();
            if !scene.dirty {
                scene.dirty = true;
                if let Some(app) = weak.upgrade() {
                    app.window().request_redraw();
                }
            }
        });
        scene
    }

    pub fn install(&mut self, view: &NSView) -> Option<()> {
        let window = view.window()?;
        // SAFETY: winit 的 contentView 在本次主线程回调内由窗口持有。
        let parent = unsafe { view.superview() }?;
        let background = NSView::initWithFrame(NSView::alloc(view.mtm()), view.frame());
        background.setAutoresizingMask(flexible());
        background.setHidden(true);
        let backdrop = NSGlassEffectView::initWithFrame(
            NSGlassEffectView::alloc(view.mtm()),
            background.bounds(),
        );
        backdrop.setStyle(NSGlassEffectViewStyle::Regular);
        backdrop.setCornerRadius(24.0);
        backdrop.setAutoresizingMask(flexible());
        background.addSubview(&backdrop);
        let blur = add_window_blur(&background);
        let groups = [
            GlassKind::Chrome,
            GlassKind::Fixed,
            GlassKind::Card,
            GlassKind::Control,
            GlassKind::Overlay,
            GlassKind::OverlayControl,
        ]
        .map(|kind| Group::new(&background, kind));
        window.setOpaque(false);
        parent.addSubview_positioned_relativeTo(
            &background,
            NSWindowOrderingMode::Below,
            Some(view),
        );
        self.layers = Some(Layers {
            background,
            backdrop,
            blur,
            transmission: None,
            tint: Color::default(),
            modal: false,
            groups,
        });
        self.dirty = true;
        tracing::info!("已启用 AppKit Liquid Glass 窗口、卡片、控件和弹窗");
        Some(())
    }

    pub fn sync(&mut self, glass: &Glass<'_>, modal: bool) {
        let Some(layers) = self.layers.as_mut() else {
            return;
        };
        layers.apply_settings(glass);
        if layers.modal != modal {
            for group in &layers.groups {
                if !matches!(group.kind, GlassKind::Overlay | GlassKind::OverlayControl) {
                    group.container.setHidden(modal);
                }
            }
            layers.modal = modal;
        }
        // 日志追加、图表采样等不改变布局的帧无需逐一访问 AppKit 视图。
        if !self.dirty && self.regions.iter().all(|r| r.slot.strong_count() > 0) {
            return;
        }
        self.dirty = false;
        let full = layers.backdrop.bounds();
        let viewport = self.regions.iter().find_map(|region| {
            let frame = region.slot.upgrade()?.row_data(0)?;
            (frame.kind == GlassKind::Viewport).then(|| bounds(&frame, full.size.height))
        });
        for group in &mut layers.groups {
            group.layout(full, viewport);
        }
        self.regions.retain_mut(|region| {
            let Some(slot) = region.slot.upgrade() else {
                if let Some(view) = &region.view {
                    view.removeFromSuperview();
                }
                return false;
            };
            if let Some(frame) = slot.row_data(0) {
                if let Some(group) = layers.groups.iter().find(|g| g.kind == frame.kind) {
                    region.update(group, &frame, full.size.height);
                }
            }
            true
        });
    }
}

impl Layers {
    fn apply_settings(&mut self, glass: &Glass<'_>) {
        let active = glass.get_appkit();
        if self.background.isHidden() == active {
            self.background.setHidden(!active);
        }
        if !active {
            return;
        }
        let transmission = glass.get_transmission();
        if self.transmission != Some(transmission) {
            // 失焦时 AppKit 会减弱染色，同步改变窗口底色以保持对比度。
            if let Some(window) = self.background.window() {
                let base = NSColor::windowBackgroundColor()
                    .colorWithAlphaComponent(1.0 - f64::from(transmission));
                window.setBackgroundColor(Some(&base));
                self.transmission = Some(transmission);
            }
        }
        apply_tint(&self.backdrop, &mut self.tint, glass.get_tint());
        let strength = f64::from(glass.get_frost());
        if self.blur.alphaValue() != strength {
            self.blur.setAlphaValue(strength);
            self.blur.setHidden(strength == 0.);
        }
    }
}

// 只模糊整窗玻璃的输出。后加入的 Clear 玻璃和 Metal 前景保留折射亮边与清晰文字。
fn add_window_blur(background: &NSView) -> Retained<NSVisualEffectView> {
    let blur = NSVisualEffectView::initWithFrame(
        NSVisualEffectView::alloc(background.mtm()),
        background.bounds(),
    );
    blur.setAutoresizingMask(flexible());
    blur.setBlendingMode(NSVisualEffectBlendingMode::WithinWindow);
    blur.setMaterial(NSVisualEffectMaterial::Sidebar);
    blur.setState(NSVisualEffectState::Active);
    background.addSubview(&blur);
    blur
}

fn flexible() -> Resize {
    Resize::ViewWidthSizable | Resize::ViewHeightSizable
}

fn apply_tint(view: &NSGlassEffectView, current: &mut Color, tint: Color) {
    if *current == tint {
        return;
    }
    let c = tint.to_argb_f32();
    let color = (c.alpha > 0.).then(|| {
        NSColor::colorWithSRGBRed_green_blue_alpha(
            c.red.into(),
            c.green.into(),
            c.blue.into(),
            c.alpha.into(),
        )
    });
    view.setTintColor(color.as_deref());
    *current = tint;
}

impl Group {
    fn new(parent: &NSView, kind: GlassKind) -> Self {
        let mtm = parent.mtm();
        let frame = parent.bounds();
        let container = NSGlassEffectContainerView::initWithFrame(
            NSGlassEffectContainerView::alloc(mtm),
            frame,
        );
        container.setClipsToBounds(true);
        let content = NSView::initWithFrame(NSView::alloc(mtm), frame);
        content.setAutoresizingMask(flexible());
        container.setContentView(Some(&content));
        parent.addSubview(&container);
        Self {
            kind,
            container,
            content,
            frame,
        }
    }

    fn layout(&mut self, full: NSRect, viewport: Option<NSRect>) {
        let frame = match self.kind {
            GlassKind::Card | GlassKind::Control => viewport.unwrap_or(full),
            _ => full,
        };
        if self.frame != frame {
            self.container.setFrame(frame);
            self.frame = frame;
        }
    }
}

fn bounds(frame: &GlassFrame, height: f64) -> NSRect {
    NSRect::new(
        NSPoint::new(frame.x.into(), height - f64::from(frame.y + frame.height)),
        NSSize::new(frame.width.max(0.).into(), frame.height.max(0.).into()),
    )
}

impl Region {
    fn update(&mut self, group: &Group, frame: &GlassFrame, height: f64) {
        let mut rect = bounds(frame, height);
        let clip = group.frame;
        rect.origin.x -= clip.origin.x;
        rect.origin.y -= clip.origin.y;
        let visible = rect.size.width > 0.0
            && rect.size.height > 0.0
            && rect.origin.y < clip.size.height
            && rect.origin.y + rect.size.height > 0.0
            && rect.origin.x < clip.size.width
            && rect.origin.x + rect.size.width > 0.0;
        if !visible {
            if let Some(view) = &self.view {
                if !view.isHidden() {
                    view.setHidden(true);
                }
            }
            return;
        }
        let view = self.view.get_or_insert_with(|| {
            let view = NSGlassEffectView::initWithFrame(
                NSGlassEffectView::alloc(group.content.mtm()),
                rect,
            );
            view.setStyle(NSGlassEffectViewStyle::Clear);
            group.content.addSubview(&view);
            view
        });
        if view.isHidden() {
            view.setHidden(false);
        }
        if view.frame() != rect {
            view.setFrame(rect);
        }
        apply_tint(view, &mut self.tint, frame.tint);
        let radius = f64::from(frame.radius);
        if view.cornerRadius() != radius {
            view.setCornerRadius(radius);
        }
    }
}

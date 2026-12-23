use super::*;
use crate::{app_config, glass_ui, Glass, WindowMaterial};
use slint::platform::Key;
use std::path::Path;

// 850 × 550 窗口下，玻璃设置卡片各行的点击位置。
const SWITCH_Y: f32 = 331.;
const TRANSPARENCY_Y: f32 = 369.;
const BLUR_Y: f32 = 414.;
const RESET_Y: f32 = 459.;

fn settings(
    path: &Path,
    material: WindowMaterial,
) -> (AppWindow, Rc<MinimalSoftwareWindow>, impl FnOnce()) {
    let (ui, window) = font_settings_window(path, vec![]);
    ui.set_material(material);
    let flush = glass_ui::bind(&ui, &app_config::load_from(path), Some(path.to_owned()));
    render(&window);
    (ui, window, flush)
}

#[test]
fn sliders_preview_during_drag_and_save_on_release_at_minimum_size() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.json");
    let (ui, window, flush) = settings(&path, WindowMaterial::WindowsBackdrop);
    let glass = ui.global::<Glass>();
    assert_eq!((glass.get_transparency(), glass.get_blur()), (50., 75.));
    let initial = render_alpha(&window)(450, 12);
    let position = LogicalPosition::new(552., TRANSPARENCY_Y);
    let button = PointerEventButton::Left;
    ui.window()
        .dispatch_event(WindowEvent::PointerMoved { position });
    ui.window()
        .dispatch_event(WindowEvent::PointerPressed { position, button });
    let position = LogicalPosition::new(641., TRANSPARENCY_Y);
    ui.window()
        .dispatch_event(WindowEvent::PointerMoved { position });
    assert!(render_alpha(&window)(450, 12) < initial);
    assert!(!path.exists());
    ui.window()
        .dispatch_event(WindowEvent::PointerReleased { position, button });
    let saved = app_config::load_from(&path);
    assert_eq!(saved.glass_transparency, Some(75));
    assert_eq!(saved.glass_blur, Some(75));

    click(ui.window(), 450., BLUR_Y, button);
    press(&ui, Key::Home.into());
    press(&ui, Key::RightArrow.into());
    let saved = app_config::load_from(&path);
    assert_eq!(saved.glass_blur, Some(1));
    assert_eq!(saved.glass_transparency, Some(75));
    render(&window);
    click(ui.window(), 770., RESET_Y, button);
    assert_eq!((glass.get_transparency(), glass.get_blur()), (50., 75.));
    assert_eq!(render_alpha(&window)(450, 12), initial);
    flush();
    assert_eq!(app_config::load_from(&path).glass_blur, Some(75));
}

#[test]
fn toggling_restores_native_material_and_keeps_levels_after_restart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.json");
    app_config::update_at(&path, |config| {
        config.glass_enabled = Some(false);
        config.glass_transparency = Some(35);
        config.glass_blur = Some(80);
        config.ui_font_size = Some(16);
    });
    let (ui, window, flush) = settings(&path, WindowMaterial::LiquidGlass);
    let frames = track_glass(&ui, &window);
    let glass = ui.global::<Glass>();
    assert!(glass.get_available() && !glass.get_active());
    assert_eq!(render_alpha(&window)(450, 12), 255);
    click(ui.window(), 480., TRANSPARENCY_Y, PointerEventButton::Left);
    assert_eq!(glass.get_transparency(), 35.);
    click(ui.window(), 795., SWITCH_Y, PointerEventButton::Left);
    assert!(glass.get_appkit());
    assert!(!frames().is_empty());
    assert_eq!(render_alpha(&window)(450, 12), 0);
    assert_eq!(app_config::load_from(&path).glass_enabled, Some(true));
    click(ui.window(), 795., SWITCH_Y, PointerEventButton::Left);
    assert!(frames().is_empty());
    assert_eq!(render_alpha(&window)(450, 12), 255);
    flush();

    let saved = app_config::load_from(&path);
    assert_eq!(saved.ui_font_size, Some(16));
    let next = AppWindow::new().unwrap();
    let finish = glass_ui::bind(&next, &saved, Some(path));
    let glass = next.global::<Glass>();
    assert!(!glass.get_enabled());
    assert_eq!((glass.get_transparency(), glass.get_blur()), (35., 80.));
    finish();
}

#[test]
fn levels_are_clamped_and_unavailable_material_keeps_opaque_background() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.json");
    app_config::update_at(&path, |config| {
        config.glass_transparency = Some(130);
        config.glass_blur = Some(-10);
    });
    let (ui, window, flush) = settings(&path, WindowMaterial::Fallback);
    let glass = ui.global::<Glass>();
    assert!(!glass.get_available() && glass.get_enabled());
    click(ui.window(), 795., SWITCH_Y, PointerEventButton::Left);
    click(ui.window(), 460., BLUR_Y, PointerEventButton::Left);
    assert_eq!((glass.get_transparency(), glass.get_blur()), (100., 0.));
    assert_eq!(render_alpha(&window)(450, 12), 255);
    flush();
    assert_eq!(app_config::load_from(&path).glass_blur, Some(-10));
}

#[test]
fn glass_save_preserves_broken_config_and_flushes_last_change_on_exit() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.json");
    std::fs::write(&path, "broken").unwrap();
    let (ui, _, flush) = settings(&path, WindowMaterial::LiquidGlass);
    let glass = ui.global::<Glass>();
    glass.set_blur(7.);
    glass.invoke_save();
    assert_eq!(glass.get_frost(), 0.07);
    assert!(glass.get_save_failed());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "broken");

    std::fs::write(&path, r#"{"default_download_dir":"tools"}"#).unwrap();
    for value in [80., 33., 56.] {
        glass.set_transparency(value);
        glass.invoke_preview();
    }
    assert_eq!(app_config::load_from(&path).glass_transparency, None);
    flush();
    let config = app_config::load_from(&path);
    assert!(!glass.get_save_failed());
    assert_eq!(config.glass_transparency, Some(56));
    assert_eq!(config.glass_blur, Some(7));
    assert_eq!(config.default_download_dir.as_deref(), Some("tools"));
}

#[test]
fn paused_slider_saves_without_a_release_event() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.json");
    let (ui, _, flush) = settings(&path, WindowMaterial::LiquidGlass);
    let glass = ui.global::<Glass>();
    glass.set_transparency(61.);
    glass.invoke_preview();
    glass.set_transparency(63.);
    glass.invoke_preview();
    assert!(!path.exists());
    std::thread::sleep(std::time::Duration::from_millis(300));
    slint::platform::update_timers_and_animations();
    assert_eq!(app_config::load_from(&path).glass_transparency, Some(63));
    flush();
}

#[test]
fn windows_toggle_refreshes_the_backdrop_only_on_switch_changes() {
    let dir = tempfile::tempdir().unwrap();
    let (ui, window, flush) = settings(
        &dir.path().join("config.json"),
        WindowMaterial::WindowsBackdrop,
    );
    let glass = ui.global::<Glass>();
    let requests = Rc::new(RefCell::new(Vec::new()));
    let changes = requests.clone();
    let weak = ui.as_weak();
    glass.on_refresh_backdrop(move || {
        changes
            .borrow_mut()
            .push(weak.unwrap().global::<Glass>().get_enabled());
    });
    click(ui.window(), 470., BLUR_Y, PointerEventButton::Left);
    click(ui.window(), 795., SWITCH_Y, PointerEventButton::Left);
    assert_eq!(render_alpha(&window)(450, 12), 255);
    ui.global::<Palette>().set_color_scheme(ColorScheme::Light);
    assert!(!glass.get_windows());
    click(ui.window(), 795., SWITCH_Y, PointerEventButton::Left);
    assert!(glass.get_windows());
    assert!(render_alpha(&window)(450, 12) < 255);
    assert_eq!(&*requests.borrow(), &[false, true]);
    flush();
}

#[test]
fn windows_frost_attenuates_backdrop_independently_of_transparency() {
    let dir = tempfile::tempdir().unwrap();
    let (ui, window, flush) = settings(
        &dir.path().join("config.json"),
        WindowMaterial::WindowsBackdrop,
    );
    let glass = ui.global::<Glass>();
    for scheme in [ColorScheme::Light, ColorScheme::Dark] {
        ui.global::<Palette>().set_color_scheme(scheme);
        glass.set_transparency(100.);
        let [clear, medium, frosted] = [0., 50., 100.].map(|value| {
            glass.set_blur(value);
            render_alpha(&window)(450, 12)
        });
        assert!(clear < medium && medium < frosted && frosted < 255);
        glass.set_transparency(0.);
        assert_eq!(render_alpha(&window)(450, 12), 255);
    }
    flush();
}

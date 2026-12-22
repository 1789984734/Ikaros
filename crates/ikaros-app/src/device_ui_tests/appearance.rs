use super::*;
use crate::{app_config, appearance_ui, Appearance, Glass, WindowMaterial};
use std::path::Path;

fn settings(path: &Path) -> (AppWindow, Rc<MinimalSoftwareWindow>) {
    let (ui, window) = font_settings_window(path, vec![]);
    appearance_ui::bind(&ui, &app_config::load_from(path), Some(path.to_owned()));
    render(&window);
    (ui, window)
}

#[test]
fn minimum_window_switches_modes_immediately_and_resumes_system_updates() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.json");
    let (ui, window) = settings(&path);
    let appearance = ui.global::<Appearance>();
    let palette = ui.global::<Palette>();
    assert_eq!(appearance.get_mode(), ColorScheme::Unknown);
    appearance_ui::system_changed(&ui, ColorScheme::Light);
    let light = render(&window)[450];
    assert!(!path.exists());

    click(ui.window(), 782., 257., PointerEventButton::Left);
    assert_eq!(appearance.get_mode(), ColorScheme::Dark);
    assert_eq!(
        app_config::load_from(&path).appearance_mode.as_deref(),
        Some("dark")
    );
    assert!(render(&window)[450].g < light.g);
    appearance_ui::system_changed(&ui, ColorScheme::Light);
    assert_eq!(palette.get_color_scheme(), ColorScheme::Dark);

    click(ui.window(), 730., 257., PointerEventButton::Left);
    assert_eq!(appearance.get_mode(), ColorScheme::Light);
    assert_eq!(
        app_config::load_from(&path).appearance_mode.as_deref(),
        Some("light")
    );
    appearance_ui::system_changed(&ui, ColorScheme::Dark);
    assert_eq!(render(&window)[450], light);

    click(ui.window(), 675., 257., PointerEventButton::Left);
    assert_eq!(appearance.get_mode(), ColorScheme::Unknown);
    assert_eq!(palette.get_color_scheme(), ColorScheme::Dark);
    assert_eq!(app_config::load_from(&path).appearance_mode, None);
    let saved = std::fs::read(&path).unwrap();
    appearance_ui::system_changed(&ui, ColorScheme::Light);
    assert_eq!(render(&window)[450], light);
    assert_eq!(std::fs::read(&path).unwrap(), saved);
}

#[test]
fn appearance_restores_on_startup_and_respects_other_settings() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.json");
    app_config::update_at(&path, |config| {
        config.appearance_mode = Some("future-mode".into());
        config.ui_font_size = Some(16);
        config.glass_transparency = Some(31);
    });
    let (ui, window) = settings(&path);
    assert_eq!(ui.global::<Appearance>().get_mode(), ColorScheme::Unknown);
    ui.set_material(WindowMaterial::LiquidGlass);
    render(&window);
    click(ui.window(), 780., 259., PointerEventButton::Left);
    assert_eq!(ui.global::<Palette>().get_color_scheme(), ColorScheme::Dark);
    let dark_tint = ui.global::<Glass>().get_tint();
    click(ui.window(), 728., 259., PointerEventButton::Left);
    assert_ne!(ui.global::<Glass>().get_tint(), dark_tint);
    let saved = app_config::load_from(&path);
    assert_eq!(saved.glass_transparency, Some(31));
    assert_eq!(saved.ui_font_size, Some(16));
    let next = AppWindow::new().unwrap();
    appearance_ui::bind(&next, &saved, Some(path));
    assert_eq!(next.global::<Appearance>().get_mode(), ColorScheme::Light);
    assert_eq!(
        next.global::<Palette>().get_color_scheme(),
        ColorScheme::Light
    );
}

#[test]
fn windows_backdrop_receives_the_effective_scheme_even_with_glass_off() {
    let dir = tempfile::tempdir().unwrap();
    let (ui, window) = settings(&dir.path().join("config.json"));
    ui.set_material(WindowMaterial::WindowsBackdrop);
    let glass = ui.global::<Glass>();
    let applied = Rc::new(Cell::new(ColorScheme::Unknown));
    let observed = applied.clone();
    let weak = ui.as_weak();
    glass.on_refresh_backdrop(move || {
        observed.set(weak.unwrap().global::<Palette>().get_color_scheme());
    });

    appearance_ui::system_changed(&ui, ColorScheme::Dark);
    assert_eq!(applied.get(), ColorScheme::Dark);
    let dark = render(&window)[450];
    ui.global::<Appearance>().invoke_select(ColorScheme::Light);
    assert_eq!(applied.get(), ColorScheme::Light);
    assert!(render(&window)[450].g > dark.g);
    glass.set_enabled(false);
    ui.global::<Appearance>()
        .invoke_select(ColorScheme::Unknown);
    assert_eq!(applied.get(), ColorScheme::Dark);
    assert!(!glass.get_active());
    assert_eq!(render_alpha(&window)(450, 12), 255);
}

#[test]
fn failed_save_preserves_damaged_config_and_same_choice_retries() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.json");
    std::fs::write(&path, "broken").unwrap();
    let (ui, _) = settings(&path);
    let appearance = ui.global::<Appearance>();
    appearance.invoke_select(ColorScheme::Dark);
    assert!(appearance.get_save_failed());
    assert_eq!(ui.global::<Palette>().get_color_scheme(), ColorScheme::Dark);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "broken");
    std::fs::write(&path, r#"{"glass_enabled":false}"#).unwrap();
    appearance.invoke_select(ColorScheme::Dark);
    assert!(!appearance.get_save_failed());
    let saved = app_config::load_from(&path);
    assert_eq!(saved.appearance_mode.as_deref(), Some("dark"));
    assert_eq!(saved.glass_enabled, Some(false));
}

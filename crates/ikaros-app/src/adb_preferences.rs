use crate::{app_config, App, AppWindow};
use slint::ComponentHandle;
use std::path::PathBuf;

pub(crate) fn bind(ui: &AppWindow, config: &app_config::AppConfig, path: Option<PathBuf>) {
    let app = ui.global::<App>();
    app.set_stop_adb_on_exit(config.stop_adb_on_exit);
    let weak = ui.as_weak();
    app.on_stop_adb_on_exit_changed(move || {
        let Some(ui) = weak.upgrade() else { return };
        let app = ui.global::<App>();
        let Some(path) = path.as_deref() else {
            app.set_stop_adb_save_failed(true);
            return;
        };
        let enabled = app.get_stop_adb_on_exit();
        let result = app_config::try_update_at(path, |config| config.stop_adb_on_exit = enabled);
        app.set_stop_adb_save_failed(result.is_err());
        if let Err(error) = result {
            tracing::warn!("保存退出时停止 ADB 服务的设置失败: {error}");
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
    use slint::platform::{Platform, PlatformError, WindowAdapter};
    use std::{fs, path::Path, rc::Rc};

    struct TestPlatform;

    impl Platform for TestPlatform {
        fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
            Ok(MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer))
        }
    }

    fn settings(path: &Path) -> AppWindow {
        let ui = AppWindow::new().unwrap();
        bind(&ui, &app_config::load_from(path), Some(path.to_owned()));
        ui
    }

    #[test]
    fn exit_preference_defaults_off_and_survives_restart() {
        slint::platform::set_platform(Box::new(TestPlatform)).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        let legacy = r#"{"ui_font_size":16}"#;
        fs::write(&path, legacy).unwrap();
        let ui = settings(&path);
        let app = ui.global::<App>();
        assert!(!app.get_stop_adb_on_exit());
        assert_eq!(fs::read_to_string(&path).unwrap(), legacy);

        app.set_stop_adb_on_exit(true);
        app.invoke_stop_adb_on_exit_changed();
        assert!(!app.get_stop_adb_save_failed());
        assert_eq!(app_config::load_from(&path).ui_font_size, Some(16));
        let next = settings(&path);
        let app = next.global::<App>();
        assert!(app.get_stop_adb_on_exit());
        app.set_stop_adb_on_exit(false);
        app.invoke_stop_adb_on_exit_changed();
        assert!(!app_config::load_from(&path).stop_adb_on_exit);
    }

    #[test]
    fn save_failure_keeps_session_choice_and_preserves_damaged_file() {
        slint::platform::set_platform(Box::new(TestPlatform)).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        fs::write(&path, "broken").unwrap();
        let ui = settings(&path);
        let app = ui.global::<App>();
        assert!(!app.get_stop_adb_on_exit());
        app.set_stop_adb_on_exit(true);
        app.invoke_stop_adb_on_exit_changed();
        assert!(app.get_stop_adb_save_failed());
        assert!(app.get_stop_adb_on_exit());
        assert_eq!(fs::read_to_string(&path).unwrap(), "broken");

        fs::write(&path, "{}").unwrap();
        app.invoke_stop_adb_on_exit_changed();
        assert!(!app.get_stop_adb_save_failed());
        assert!(app_config::load_from(&path).stop_adb_on_exit);
    }
}

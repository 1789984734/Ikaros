//! 应用全局配置的本地持久化 (JSON 文件)

use crate::scrcpy::ScrcpyPreferences;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

static CONFIG_IO: Mutex<()> = Mutex::new(());

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AppConfig {
    /// 未指定时跟随系统，手动模式保存为 light 或 dark。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub appearance_mode: Option<String>,
    /// 未指定字体时，界面跟随系统，日志与终端使用默认等宽字体。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ui_font: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code_font: Option<String>,
    /// Slint 逻辑像素。未指定时使用对应区域的默认字号。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ui_font_size: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code_font_size: Option<i32>,
    /// 原生材质不可用时保留用户的选择。强度以百分比存储。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub glass_enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub glass_transparency: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub glass_blur: Option<i32>,
    /// ADB 服务可能由其他工具共用，默认在退出后保留。
    #[serde(default)]
    pub stop_adb_on_exit: bool,
    /// 旧版全局自定义参数，作为尚未配置的设备的初始值。
    #[serde(default)]
    pub scrcpy_extra_args: String,
    #[serde(default)]
    pub scrcpy_devices: BTreeMap<String, ScrcpyPreferences>,
    /// 文件下载默认保存目录（缺省为系统 Downloads）
    #[serde(default)]
    pub default_download_dir: Option<String>,
    /// 无线连接地址历史（最新在前，最多保留 8 条）
    #[serde(default)]
    pub wireless_history: Vec<String>,
    /// Logcat 最近筛选条件历史（最新在前，最多保留 10 条）
    #[serde(default)]
    pub log_filter_history: Vec<String>,
}

impl AppConfig {
    pub fn scrcpy_preferences(&self, serial: &str) -> ScrcpyPreferences {
        self.scrcpy_devices
            .get(serial)
            .cloned()
            .unwrap_or_else(|| ScrcpyPreferences {
                extra_args: self.scrcpy_extra_args.clone(),
                ..Default::default()
            })
    }
}

pub(crate) fn config_file_path() -> Option<PathBuf> {
    let base = if cfg!(target_os = "macos") {
        std::env::var_os("HOME")
            .map(|home| PathBuf::from(home).join("Library/Application Support/Ikaros"))
    } else if cfg!(target_os = "windows") {
        std::env::var_os("APPDATA").map(|dir| PathBuf::from(dir).join("Ikaros"))
    } else {
        std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config/ikaros"))
    }?;
    Some(base.join("config.json"))
}

/// 启动时读取配置；文件缺失或损坏时返回默认值
pub fn load() -> AppConfig {
    let Some(path) = config_file_path() else {
        return AppConfig::default();
    };
    load_from(&path)
}

/// 从指定路径读取配置；文件缺失或损坏时返回默认值
pub(crate) fn load_from(path: &Path) -> AppConfig {
    let _guard = CONFIG_IO.lock().unwrap_or_else(|error| error.into_inner());
    read_config(path).unwrap_or_default()
}

fn read_config(path: &Path) -> io::Result<AppConfig> {
    match fs::read_to_string(path) {
        Ok(raw) => Ok(serde_json::from_str(&raw)?),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(AppConfig::default()),
        Err(error) => Err(error),
    }
}

/// 读取并更新同一份配置，防止并行的偏好与历史记录写入覆盖彼此。
pub fn update(change: impl FnOnce(&mut AppConfig)) -> AppConfig {
    if let Some(path) = config_file_path() {
        update_at(&path, change)
    } else {
        let mut config = AppConfig::default();
        change(&mut config);
        config
    }
}

pub(crate) fn update_at(path: &Path, change: impl FnOnce(&mut AppConfig)) -> AppConfig {
    let _guard = CONFIG_IO.lock().unwrap_or_else(|error| error.into_inner());
    let mut config = read_config(path).unwrap_or_default();
    if let Err(error) = update_config(path, &mut config, change) {
        tracing::warn!("保存应用配置失败: {error}");
    }
    config
}

pub(crate) fn try_update_at(
    path: &Path,
    change: impl FnOnce(&mut AppConfig),
) -> io::Result<AppConfig> {
    let _guard = CONFIG_IO.lock().unwrap_or_else(|error| error.into_inner());
    let mut config = read_config(path)?;
    update_config(path, &mut config, change)?;
    Ok(config)
}

fn update_config(
    path: &Path,
    config: &mut AppConfig,
    change: impl FnOnce(&mut AppConfig),
) -> io::Result<()> {
    let before = config.clone();
    change(config);
    if *config != before {
        write_config(path, config)?;
    }
    Ok(())
}

fn write_config(path: &Path, config: &AppConfig) -> io::Result<()> {
    let directory = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(directory)?;
    let mut file = tempfile::NamedTempFile::new_in(directory)?;
    file.write_all(&serde_json::to_vec_pretty(config)?)?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_roundtrips_all_fields() {
        let config = AppConfig {
            appearance_mode: Some("dark".into()),
            ui_font: Some("苹方-简".into()),
            code_font: Some("Cascadia Mono".into()),
            ui_font_size: Some(15),
            code_font_size: Some(17),
            glass_enabled: Some(false),
            glass_transparency: Some(25),
            glass_blur: Some(90),
            stop_adb_on_exit: true,
            scrcpy_extra_args: "--turn-screen-off '--record=/tmp/a b.mp4'".into(),
            scrcpy_devices: BTreeMap::from([(
                "serial".into(),
                ScrcpyPreferences {
                    codec_index: 2,
                    ..Default::default()
                },
            )]),
            default_download_dir: Some("/Users/demo/Downloads".into()),
            wireless_history: vec!["192.168.1.8:5555".into()],
            log_filter_history: vec!["package:com.example -tag:Noise".into()],
        };
        let json = serde_json::to_string(&config).unwrap();
        let parsed: AppConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, config);
    }

    #[test]
    fn legacy_scrcpy_path_is_ignored_without_losing_other_settings() {
        let parsed: AppConfig = serde_json::from_str(
            r#"{
                "scrcpy_path": "/Applications/scrcpy",
                "scrcpy_extra_args": "--stay-awake",
                "default_download_dir": "/Users/demo/Downloads",
                "wireless_history": ["192.168.1.8:5555"]
            }"#,
        )
        .unwrap();
        assert!(serde_json::to_value(&parsed)
            .unwrap()
            .get("scrcpy_path")
            .is_none());
        assert_eq!(
            parsed,
            AppConfig {
                scrcpy_extra_args: "--stay-awake".into(),
                default_download_dir: Some("/Users/demo/Downloads".into()),
                wireless_history: vec!["192.168.1.8:5555".into()],
                ..AppConfig::default()
            }
        );
    }

    #[test]
    fn load_and_update_roundtrip_and_handle_missing_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested/config.json");
        assert_eq!(load_from(&path), AppConfig::default());

        let config = AppConfig {
            log_filter_history: vec!["tag:Network".into(), "timeout".into()],
            ..AppConfig::default()
        };
        update_at(&path, |current| *current = config.clone());
        assert_eq!(load_from(&path), config);
    }

    #[test]
    fn broken_config_file_falls_back_to_default() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        std::fs::write(&path, "not json").unwrap();
        assert_eq!(load_from(&path), AppConfig::default());
    }
}

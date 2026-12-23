//! 数据与偏好路径。数据目录默认 `%LOCALAPPDATA%\SoulTraffic`，可用 `SOUL_TRAFFIC_HOME` 覆盖。

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::format::SpeedUnit;

pub const HOME_ENV: &str = "SOUL_TRAFFIC_HOME";

/// 数据目录：`SOUL_TRAFFIC_HOME` > `%LOCALAPPDATA%\SoulTraffic` > `$HOME/.local/share/SoulTraffic`。
pub fn data_home() -> PathBuf {
    if let Ok(value) = std::env::var(HOME_ENV) {
        let trimmed = value.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        if !local.trim().is_empty() {
            return PathBuf::from(local).join("SoulTraffic");
        }
    }
    let base = std::env::var("XDG_DATA_HOME")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var("HOME")
                .ok()
                .map(|h| PathBuf::from(h).join(".local").join("share"))
        })
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("SoulTraffic")
}

pub fn data_path_in(home: &Path) -> PathBuf {
    home.join("data.sqlite")
}

pub fn config_path_in(home: &Path) -> PathBuf {
    home.join("config.json")
}

pub fn data_path() -> PathBuf {
    data_path_in(&data_home())
}

pub fn config_path() -> PathBuf {
    config_path_in(&data_home())
}

/// 用户偏好，只写本机 `config.json`。字段只增不改。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Config {
    pub speed_unit: SpeedUnit,
    /// 小浮窗是否显示；用户关闭浮窗后写 false，重启恢复。
    pub show_float: bool,
    /// 浮窗位置（物理像素）；None 表示默认位置。
    pub float_x: Option<i32>,
    pub float_y: Option<i32>,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            speed_unit: SpeedUnit::Bytes,
            show_float: true,
            float_x: None,
            float_y: None,
        }
    }
}

impl Config {
    pub fn load(path: &Path) -> (Config, Option<String>) {
        match std::fs::read_to_string(path) {
            Ok(text) => match serde_json::from_str::<Config>(&text) {
                Ok(config) => (config, None),
                Err(err) => (
                    Config::default(),
                    Some(format!("配置文件损坏，已使用默认设置：{err}")),
                ),
            },
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => (Config::default(), None),
            Err(err) => (
                Config::default(),
                Some(format!("无法读取配置：{err}")),
            ),
        }
    }

    pub fn load_default() -> (Config, Option<String>) {
        Self::load(&config_path())
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("无法创建配置目录：{e}"))?;
        }
        let text = serde_json::to_string_pretty(self).map_err(|e| e.to_string())? + "\n";
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, text).map_err(|e| format!("无法写配置：{e}"))?;
        if std::fs::rename(&tmp, path).is_err() {
            let _ = std::fs::remove_file(path);
            std::fs::rename(&tmp, path).map_err(|e| format!("无法保存配置：{e}"))?;
        }
        Ok(())
    }

    pub fn save_default(&self) -> Result<(), String> {
        self.save(&config_path())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_defaults() {
        let dir = std::env::temp_dir().join(format!("soul-traffic-config-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.json");
        let _ = std::fs::remove_file(&path);
        let (config, error) = Config::load(&path);
        assert!(error.is_none());
        assert_eq!(config, Config::default());
        assert!(config.show_float);
        assert_eq!(config.speed_unit, SpeedUnit::Bytes);

        let custom = Config {
            speed_unit: SpeedUnit::Bits,
            show_float: false,
            float_x: Some(100),
            float_y: Some(200),
        };
        custom.save(&path).unwrap();
        let (loaded, error) = Config::load(&path);
        assert!(error.is_none());
        assert_eq!(loaded, custom);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("speedUnit"));
        assert!(text.contains("showFloat"));

        std::fs::write(&path, "{ broken").unwrap();
        let (fallback, error) = Config::load(&path);
        assert_eq!(fallback, Config::default());
        assert!(error.is_some());
    }

    #[test]
    fn unknown_fields_are_ignored_for_forward_compat() {
        let config: Config =
            serde_json::from_str(r#"{"speedUnit":"bits","futureField":123}"#).unwrap();
        assert_eq!(config.speed_unit, SpeedUnit::Bits);
        assert!(config.show_float);
    }
}

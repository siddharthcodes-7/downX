use serde::{Deserialize, Serialize};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct AppConfig {
    pub default_save_dir: PathBuf,
    pub default_chunks: u8,
    pub max_concurrent_downloads: usize,
    pub global_speed_limit_kbps: u64,
    pub minimize_to_tray: bool,
    pub monitor_clipboard: bool,
}

impl Default for AppConfig {
    fn default() -> Self {
        let default_save_dir = dirs::download_dir().unwrap_or_else(|| {
            dirs::home_dir()
                .unwrap_or_else(|| PathBuf::from("."))
                .join("Downloads")
        });

        Self {
            default_save_dir,
            default_chunks: 8,
            max_concurrent_downloads: 3,
            global_speed_limit_kbps: 0,
            minimize_to_tray: true,
            monitor_clipboard: true,
        }
    }
}

impl AppConfig {
    /// Returns `%APPDATA%\downX` (falling back to `.downX` if unavailable).
    pub fn app_data_dir() -> PathBuf {
        dirs::config_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("downX")
    }

    pub fn config_path() -> PathBuf {
        Self::app_data_dir().join("config.json")
    }

    pub fn db_path() -> PathBuf {
        Self::app_data_dir().join("downx.db")
    }

    pub fn bridge_token_path() -> PathBuf {
        Self::app_data_dir().join("bridge_token")
    }

    pub fn load() -> Self {
        Self::load_from_path(&Self::config_path())
    }

    pub fn load_from_path(path: &Path) -> Self {
        let Ok(raw) = fs::read_to_string(path) else {
            let cfg = Self::default();
            let _ = cfg.save_to_path(path);
            return cfg;
        };

        let mut cfg: Self = serde_json::from_str(&raw).unwrap_or_default();
        cfg.sanitize();
        cfg
    }

    pub fn save(&self) -> io::Result<()> {
        self.save_to_path(&Self::config_path())
    }

    pub fn save_to_path(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut sanitized = self.clone();
        sanitized.sanitize();
        let json = serde_json::to_string_pretty(&sanitized)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;

        let tmp_path = path.with_extension("json.tmp");
        fs::write(&tmp_path, json)?;
        if path.exists() {
            let _ = fs::remove_file(path);
        }
        fs::rename(tmp_path, path)
    }

    pub fn sanitize(&mut self) {
        self.default_chunks = self.default_chunks.clamp(1, 16);
        self.max_concurrent_downloads = self.max_concurrent_downloads.clamp(1, 16);
        if self.default_save_dir.as_os_str().is_empty() {
            self.default_save_dir = Self::default().default_save_dir;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_roundtrip_and_sanitization() {
        let dir = std::env::temp_dir().join(format!("downx_cfg_test_{}", uuid::Uuid::new_v4()));
        let path = dir.join("config.json");

        let cfg = AppConfig {
            default_save_dir: dir.clone(),
            default_chunks: 99,
            max_concurrent_downloads: 0,
            global_speed_limit_kbps: 2048,
            minimize_to_tray: false,
            monitor_clipboard: false,
        };
        cfg.save_to_path(&path).expect("save config");

        let loaded = AppConfig::load_from_path(&path);
        assert_eq!(loaded.default_chunks, 16);
        assert_eq!(loaded.max_concurrent_downloads, 1);
        assert_eq!(loaded.global_speed_limit_kbps, 2048);
        assert!(!loaded.minimize_to_tray);
        assert!(!loaded.monitor_clipboard);

        let _ = fs::remove_dir_all(dir);
    }
}

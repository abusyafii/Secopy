// SPDX-License-Identifier: GPL-3.0-or-later

use std::fs;
use std::path::{Path, PathBuf};

use directories::ProjectDirs;
use serde::{Deserialize, Serialize};

use crate::error::{CoreError, Result};
use crate::guard::{ClipboardGuard, MimeLimitRule};
use crate::shortcut::DEFAULT_QUICK_SEARCH_SHORTCUT;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeMode {
    #[default]
    Dark,
    Light,
    System,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub max_items_per_tab: usize,
    pub max_text_bytes: usize,
    pub max_image_bytes: usize,
    pub ignore_whitespace_only: bool,
    pub monitoring_enabled: bool,
    pub hide_on_copy: bool,
    pub auto_paste: bool,
    pub expand_snippets: bool,
    pub start_hidden: bool,
    pub theme: ThemeMode,
    /// Global hotkey to summon or dismiss the Quick-Search popup (e.g. `Super+Shift+V`).
    pub toggle_shortcut: String,
    #[serde(deserialize_with = "deserialize_u32_lenient")]
    pub window_width: u32,
    #[serde(deserialize_with = "deserialize_u32_lenient")]
    pub window_height: u32,
    pub auto_detect_sensitive: bool,
    pub mask_sensitive_items: bool,
    pub ignore_password_managers: bool,
    pub ignored_apps: Vec<String>,
    pub sensitive_ttl_seconds: u64,
    pub vault_auto_lock_minutes: u64,
    pub use_os_keyring: bool,
}

fn deserialize_u32_lenient<'de, D>(deserializer: D) -> std::result::Result<u32, D::Error>
where
    D: serde::Deserializer<'de>,
{
    struct LenientU32Visitor;

    impl serde::de::Visitor<'_> for LenientU32Visitor {
        type Value = u32;

        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("a positive integer or floating-point number")
        }

        fn visit_u64<E>(self, v: u64) -> std::result::Result<Self::Value, E>
        where
            E: serde::de::Error,
        {
            u32::try_from(v).map_err(E::custom)
        }

        fn visit_i64<E>(self, v: i64) -> std::result::Result<Self::Value, E>
        where
            E: serde::de::Error,
        {
            u32::try_from(v).map_err(E::custom)
        }

        fn visit_f64<E>(self, v: f64) -> std::result::Result<Self::Value, E>
        where
            E: serde::de::Error,
        {
            if !v.is_finite() || v < 0.0 || v > f64::from(u32::MAX) {
                return Err(E::custom(format!("out-of-range numeric value: {v}")));
            }
            Ok(v.round() as u32)
        }
    }

    deserializer.deserialize_any(LenientU32Visitor)
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            max_items_per_tab: 500,
            max_text_bytes: 10 * 1024 * 1024,
            max_image_bytes: 50 * 1024 * 1024,
            ignore_whitespace_only: true,
            monitoring_enabled: true,
            hide_on_copy: true,
            auto_paste: false,
            expand_snippets: true,
            start_hidden: false,
            theme: ThemeMode::Dark,
            toggle_shortcut: DEFAULT_QUICK_SEARCH_SHORTCUT.to_string(),
            window_width: 680,
            window_height: 540,
            auto_detect_sensitive: true,
            mask_sensitive_items: true,
            ignore_password_managers: true,
            ignored_apps: vec![
                "keepassxc".to_string(),
                "bitwarden".to_string(),
                "1password".to_string(),
                "enpass".to_string(),
                "seahorse".to_string(),
            ],
            sensitive_ttl_seconds: 120,
            vault_auto_lock_minutes: 15,
            use_os_keyring: true,
        }
    }
}

impl AppConfig {
    pub fn load_from_path(path: &Path) -> Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let raw = fs::read_to_string(path)?;
        let config = toml::from_str(&raw)?;
        Ok(config)
    }

    pub fn save_to_path(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let serialized = toml::to_string_pretty(self)?;
        let tmp_path = path.with_extension("toml.tmp");
        fs::write(&tmp_path, serialized)?;
        fs::rename(&tmp_path, path)?;
        Ok(())
    }

    #[must_use]
    pub fn build_guard(&self) -> ClipboardGuard {
        ClipboardGuard {
            rules: vec![
                MimeLimitRule::new("image/", self.max_image_bytes),
                MimeLimitRule::new("text/", self.max_text_bytes),
            ],
            default_max_bytes: self.max_text_bytes.max(self.max_image_bytes),
            ignore_whitespace_only: self.ignore_whitespace_only,
            ignore_password_manager_hints: self.ignore_password_managers,
        }
    }

    /// Returns `true` if `app_id` (`WM_CLASS` / desktop app id) matches any entry in `ignored_apps`.
    #[must_use]
    pub fn is_app_ignored(&self, app_id: &str) -> bool {
        let lower = app_id.to_ascii_lowercase();
        self.ignored_apps.iter().any(|entry| {
            let needle = entry.trim().to_ascii_lowercase();
            !needle.is_empty() && lower.contains(&needle)
        })
    }
}

/// Standard XDG/OS-compliant directories for Secopy.
#[derive(Debug, Clone)]
pub struct AppPaths {
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
    pub state_dir: PathBuf,
    pub runtime_dir: PathBuf,
}

impl AppPaths {
    pub fn resolve() -> Result<Self> {
        let project = ProjectDirs::from("io.github.abusyafii", "Secopy", "secopy")
            .ok_or(CoreError::MissingAppDirs)?;

        let config_dir = project.config_dir().to_path_buf();
        let data_dir = project.data_dir().to_path_buf();
        let state_dir = project
            .state_dir()
            .map_or_else(|| data_dir.clone(), Path::to_path_buf);
        let runtime_dir = project
            .runtime_dir()
            .map_or_else(std::env::temp_dir, Path::to_path_buf);

        Ok(Self {
            config_dir,
            data_dir,
            state_dir,
            runtime_dir,
        })
    }

    pub fn ensure_dirs(&self) -> Result<()> {
        fs::create_dir_all(&self.config_dir)?;
        fs::create_dir_all(self.scripts_dir())?;
        fs::create_dir_all(&self.data_dir)?;
        fs::create_dir_all(&self.state_dir)?;
        fs::create_dir_all(self.blobs_dir())?;
        Ok(())
    }

    #[must_use]
    pub fn config_file(&self) -> PathBuf {
        self.config_dir.join("config.toml")
    }

    #[must_use]
    pub fn database_file(&self) -> PathBuf {
        self.data_dir.join("history.db")
    }

    #[must_use]
    pub fn blobs_dir(&self) -> PathBuf {
        self.data_dir.join("blobs")
    }

    #[must_use]
    pub fn ipc_socket_path(&self) -> PathBuf {
        self.runtime_dir.join("secopy.sock")
    }

    #[must_use]
    pub fn scripts_dir(&self) -> PathBuf {
        self.config_dir.join("scripts")
    }
}

#[cfg(test)]
mod tests {
    use tempfile::tempdir;

    use super::*;

    #[test]
    fn config_roundtrip_toml() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("config.toml");

        let cfg = AppConfig {
            max_items_per_tab: 250,
            theme: ThemeMode::Light,
            toggle_shortcut: "Ctrl+Alt+V".to_string(),
            ..AppConfig::default()
        };
        cfg.save_to_path(&path).unwrap();

        let loaded = AppConfig::load_from_path(&path).unwrap();
        assert_eq!(cfg, loaded);
    }

    #[test]
    fn config_parses_float_window_dimensions() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("legacy.toml");
        fs::write(
            &path,
            "theme = \"dark\"\nwindow_width = 980.0\nwindow_height = 680.0\n",
        )
        .unwrap();

        let loaded = AppConfig::load_from_path(&path).unwrap();
        assert_eq!(loaded.window_width, 980);
        assert_eq!(loaded.window_height, 680);
    }
}

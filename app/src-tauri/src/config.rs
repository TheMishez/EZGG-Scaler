//! Saved settings: one default plus per-game profiles keyed by exe name (e.g. "cs2.exe"),
//! and app-wide preferences. Stored at %APPDATA%\EZGG Scaler\config.json.

use std::collections::BTreeMap;
use std::path::PathBuf;

use ezgg_engine::{Hotkey, Settings};
use serde::{Deserialize, Serialize};

/// Rebindable hotkeys. A binding with key 0 is disabled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Hotkeys {
    pub toggle_scale: Hotkey,
    pub toggle_frame_gen: Hotkey,
    pub cycle_scaler: Hotkey,
    pub toggle_overlay: Hotkey,
}

impl Default for Hotkeys {
    fn default() -> Self {
        Self {
            toggle_scale: Hotkey::ctrl_alt('S'),
            toggle_frame_gen: Hotkey::ctrl_alt('F'),
            cycle_scaler: Hotkey::ctrl_alt('D'),
            toggle_overlay: Hotkey::default(),
        }
    }
}

impl Hotkeys {
    /// In action order (index = action id).
    pub fn list(&self) -> Vec<Hotkey> {
        vec![
            self.toggle_scale,
            self.toggle_frame_gen,
            self.cycle_scaler,
            self.toggle_overlay,
        ]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppPrefs {
    pub start_with_windows: bool,
    pub start_minimized: bool,
    pub close_to_tray: bool,
    /// Start scaling automatically when a game with a saved profile is in front.
    pub auto_scale: bool,
    pub check_updates: bool,
    pub hotkeys: Hotkeys,
}

impl Default for AppPrefs {
    fn default() -> Self {
        Self {
            start_with_windows: false,
            start_minimized: true,
            close_to_tray: true,
            auto_scale: true,
            check_updates: true,
            hotkeys: Hotkeys::default(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub default: Settings,
    pub profiles: BTreeMap<String, Settings>,
    pub app: AppPrefs,
}

impl AppConfig {
    fn path() -> PathBuf {
        let base = std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        base.join("EZGG Scaler").join("config.json")
    }

    pub fn load() -> Self {
        std::fs::read_to_string(Self::path())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) -> Result<(), String> {
        let path = Self::path();
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let json = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        // Write then rename so a crash can never leave a half-written config.
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, json).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, &path).map_err(|e| e.to_string())
    }

    pub fn has_profile(&self, exe: &str) -> bool {
        self.profiles.contains_key(&exe.to_lowercase())
    }

    /// Settings for a game: its own profile if one exists, otherwise the default.
    pub fn settings_for(&self, exe: &str) -> Settings {
        self.profiles
            .get(&exe.to_lowercase())
            .cloned()
            .unwrap_or_else(|| self.default.clone())
    }
}

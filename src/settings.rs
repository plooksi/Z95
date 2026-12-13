//! Persistent settings and window placement.
//!
//! Both are stored as JSON in the per-user AppData folder: %APPDATA%\z95 on Windows,
//! which is the Roaming AppData location Windows apps normally use.

use std::fs;
use std::io;
use std::path::PathBuf;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

const SETTINGS_FILE: &str = "settings.json";
const WINDOW_FILE: &str = "window.json";

/// The folder that holds all Z95 data.
pub fn app_dir() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("z95")
}

/// The WebView2 profile folder for the verification browser (see
/// `crate::webview`): its cookies (including Cloudflare clearance) and cache
/// live here between runs. Deliberately under the *local* app-data folder,
/// not the roaming one — a browser profile is per-machine cache, and roaming
/// it would be both wrong (clearance is bound to this machine) and heavy.
pub fn webview_profile_dir() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(app_dir)
        .join("z95")
        .join("webview2-profile")
}

fn load_json<T: DeserializeOwned + Default>(file: &str) -> T {
    fs::read_to_string(app_dir().join(file))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

/// Writes to a temporary file first, so a crash mid-write can't corrupt the saved file.
fn save_json<T: Serialize>(file: &str, value: &T) -> io::Result<()> {
    let dir = app_dir();
    fs::create_dir_all(&dir)?;

    let json = serde_json::to_string_pretty(value).map_err(io::Error::other)?;
    let temp = dir.join(format!("{file}.tmp"));
    fs::write(&temp, json)?;
    fs::rename(&temp, dir.join(file))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeChoice {
    /// Follow the Windows light or dark app setting.
    #[default]
    System,
    Light,
    Dark,
}

impl ThemeChoice {
    pub fn label(self) -> &'static str {
        match self {
            ThemeChoice::System => "System",
            ThemeChoice::Light => "Light",
            ThemeChoice::Dark => "Dark",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub theme: ThemeChoice,
    // (The former Mica preference is gone with the backdrop itself; old settings
    // files that still contain it simply have the unknown field ignored.)
    /// Use the Windows accent colour when one is available. Otherwise F95 red is used.
    pub use_accent: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: ThemeChoice::Dark,
            use_accent: false,
        }
    }
}

impl Settings {
    pub fn load() -> Self {
        load_json(SETTINGS_FILE)
    }

    pub fn save(&self) -> io::Result<()> {
        save_json(SETTINGS_FILE, self)
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct WindowState {
    pub x: Option<f32>,
    pub y: Option<f32>,
    pub width: f32,
    pub height: f32,
    pub maximized: bool,
}

impl Default for WindowState {
    fn default() -> Self {
        Self {
            x: None,
            y: None,
            width: 1180.0,
            height: 700.0,
            maximized: false,
        }
    }
}

impl WindowState {
    pub fn load() -> Self {
        load_json(WINDOW_FILE)
    }

    pub fn save(&self) -> io::Result<()> {
        save_json(WINDOW_FILE, self)
    }

    /// The saved position, if it is plausibly on a screen. This guards against a
    /// monitor that has since been disconnected.
    pub fn position(&self) -> Option<[f32; 2]> {
        match (self.x, self.y) {
            (Some(x), Some(y))
                if (-100.0..=8000.0).contains(&x) && (-100.0..=8000.0).contains(&y) =>
            {
                Some([x, y])
            }
            _ => None,
        }
    }
}

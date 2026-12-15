//! Persistent settings and window placement.
//!
//! Both are stored as JSON in the per-user AppData folder: %APPDATA%\z95 on Windows,
//! which is the Roaming AppData location Windows apps normally use.
//!
//! Saving is crash-safe and corruption-resistant: each write goes to a
//! unique temporary file in the same folder, is synced to disk, the
//! previous file is kept as `<file>.bak`, and the temp file is renamed
//! over the target. Loading never silently discards a corrupt file: an
//! unparseable file is moved aside to `<file>.corrupt-<timestamp>` (so
//! the next save cannot destroy the only copy) and defaults are used.

use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

const SETTINGS_FILE: &str = "settings.json";
const WINDOW_FILE: &str = "window.json";
const LOCK_FILE: &str = "z95.lock";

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

/// A process-unique stamp for temp/quarantine file names: pid plus a
/// nanosecond timestamp, so two instances (or a leftover from a crashed
/// run) can never collide on the same temp path.
fn unique_stamp() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{}-{nanos}", std::process::id())
}

/// Moves an unparseable data file aside (`<file>.corrupt-<stamp>`) so its
/// bytes survive for manual recovery instead of being overwritten by the
/// next save. Best-effort: if the rename fails the file is left in place
/// and the caller still proceeds with defaults (a later save then keeps
/// it as `.bak` first — see `save_json_at`).
fn quarantine(path: &Path) {
    let stamp = unique_stamp();
    let target = path.with_file_name(format!(
        "{}.corrupt-{stamp}",
        path.file_name().map(|n| n.to_string_lossy()).unwrap_or_default()
    ));
    match fs::rename(path, &target) {
        Ok(()) => eprintln!(
            "z95: {} was unreadable and has been preserved at {}",
            path.display(),
            target.display()
        ),
        Err(e) => eprintln!(
            "z95: {} was unreadable ({e}) and could not be moved aside",
            path.display()
        ),
    }
}

/// Loads and parses the JSON file at `path`. Returns `None` when the file
/// is absent. A present-but-unparseable file is quarantined (see above)
/// and also reported as `None`, so callers fall back to defaults (or a
/// legacy file) without ever overwriting the bad bytes in place.
pub(crate) fn load_json_at<T: DeserializeOwned>(path: &Path) -> Option<T> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return None,
        Err(e) => {
            eprintln!("z95: could not read {}: {e}", path.display());
            return None;
        }
    };
    match serde_json::from_str(&text) {
        Ok(value) => Some(value),
        Err(e) => {
            eprintln!("z95: {} is corrupt ({e}); quarantining it", path.display());
            quarantine(path);
            None
        }
    }
}

/// Moves `path` aside as a `.corrupt-<stamp>` copy (see `quarantine`).
/// Used by the library loader, which parses tolerantly by hand and so
/// detects whole-file corruption itself.
pub(crate) fn quarantine_file(path: &Path) {
    quarantine(path);
}

fn load_json<T: DeserializeOwned + Default>(file: &str) -> T {
    load_json_at(&app_dir().join(file)).unwrap_or_default()
}

/// Writes `value` as pretty JSON to `path`, crash-safely: unique temp
/// file in the same directory, flushed and synced, previous contents
/// copied to `<path>.bak`, then an atomic rename over the target.
pub(crate) fn save_json_at<T: Serialize>(path: &Path, value: &T) -> io::Result<()> {
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(dir)?;

    let json = serde_json::to_string_pretty(value).map_err(io::Error::other)?;
    let temp = dir.join(format!(
        ".{}.tmp-{}",
        path.file_name()
            .map(|n| n.to_string_lossy())
            .unwrap_or_default(),
        unique_stamp()
    ));
    {
        use std::io::Write;
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        file.write_all(json.as_bytes())?;
        file.sync_all()?;
    }
    // Keep the previous file as a .bak before replacing it, so a save
    // that lands over a hand-broken (but parseable) file never destroys
    // the only copy wholesale. Failure to copy is not fatal: the rename
    // still proceeds.
    if path.exists() {
        let backup = path.with_file_name(format!(
            "{}.bak",
            path.file_name()
                .map(|n| n.to_string_lossy())
                .unwrap_or_default()
        ));
        let _ = fs::copy(path, &backup);
    }
    let result = fs::rename(&temp, path);
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

/// Writes to a temporary file first, so a crash mid-write can't corrupt the saved file.
fn save_json<T: Serialize>(file: &str, value: &T) -> io::Result<()> {
    save_json_at(&app_dir().join(file), value)
}

/// Takes the single-instance lock for this machine/user profile, held for
/// the process lifetime (the returned file must stay alive in `main`).
/// Returns `None` when another Z95 instance already holds it — two
/// instances sharing one library file would overwrite each other's whole
/// library and double every network check. The lock is released by the
/// OS when the process exits (including on crash), so no stale-lock
/// recovery is needed.
pub fn acquire_single_instance() -> Option<File> {
    let dir = app_dir();
    fs::create_dir_all(&dir).ok()?;
    let file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join(LOCK_FILE))
        .ok()?;
    match file.try_lock() {
        Ok(()) => Some(file),
        Err(_) => None,
    }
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
            // Matches `ThemeChoice`'s own `#[default]`: first run, a
            // missing field and "reset to default" must all agree.
            theme: ThemeChoice::System,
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
    /// monitor that has since been disconnected. Coordinates may legitimately
    /// be negative (multi-monitor layouts left/above the primary), so only
    /// finiteness and a generous bound are enforced.
    pub fn position(&self) -> Option<[f32; 2]> {
        match (self.x, self.y) {
            (Some(x), Some(y))
                if x.is_finite() && y.is_finite() && (-32_768.0..=32_768.0).contains(&x)
                    && (-32_768.0..=32_768.0).contains(&y) =>
            {
                Some([x, y])
            }
            _ => None,
        }
    }

    /// Width/height clamped to finite, sane values (a hand-edited or
    /// corrupt file must not reopen with a NaN or monitor-sized window).
    pub fn sane_size(&self) -> (f32, f32) {
        let clamp = |v: f32, fallback: f32| {
            if v.is_finite() {
                v.clamp(320.0, 16_384.0)
            } else {
                fallback
            }
        };
        (clamp(self.width, 1180.0), clamp(self.height, 700.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("z95-settings-{tag}-{}", unique_stamp()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn corrupt_file_is_quarantined_not_overwritten() {
        let dir = temp_dir("corrupt");
        let path = dir.join("settings.json");
        fs::write(&path, "{not json").unwrap();

        let loaded: Option<Settings> = load_json_at(&path);
        assert!(loaded.is_none());
        assert!(!path.exists(), "corrupt file must be moved aside");
        let preserved: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .contains(".corrupt-")
            })
            .collect();
        assert_eq!(preserved.len(), 1, "exactly one quarantined copy");
        assert_eq!(
            fs::read_to_string(preserved[0].path()).unwrap(),
            "{not json",
            "the original bytes survive for recovery"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_keeps_previous_file_as_bak() {
        let dir = temp_dir("bak");
        let path = dir.join("settings.json");
        let first = Settings {
            theme: ThemeChoice::Dark,
            use_accent: true,
        };
        save_json_at(&path, &first).unwrap();
        let second = Settings {
            theme: ThemeChoice::Light,
            use_accent: false,
        };
        save_json_at(&path, &second).unwrap();

        let loaded: Settings = load_json_at(&path).unwrap();
        assert_eq!(loaded.theme, ThemeChoice::Light);
        let bak: Settings = load_json_at(&dir.join("settings.json.bak")).unwrap();
        assert_eq!(bak.theme, ThemeChoice::Dark);
        // No temp litter left behind.
        let leftovers: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp-"))
            .collect();
        assert!(leftovers.is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn window_position_rejects_nan_and_accepts_negative_monitors() {
        let mut window = WindowState {
            x: Some(-1920.0),
            y: Some(0.0),
            ..WindowState::default()
        };
        assert_eq!(window.position(), Some([-1920.0, 0.0]));
        window.x = Some(f32::NAN);
        assert_eq!(window.position(), None);
        window.x = Some(8000.0);
        window.y = Some(f32::INFINITY);
        assert_eq!(window.position(), None);
        window.y = Some(10.0);
        window.width = f32::NAN;
        assert_eq!(window.sane_size().0, 1180.0);
    }

    #[test]
    fn settings_default_theme_matches_enum_default() {
        assert_eq!(Settings::default().theme, ThemeChoice::default());
    }
}

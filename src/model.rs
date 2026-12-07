use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

use regex::Regex;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Game {
    pub id: u64,
    pub name: String,
    /// The game's folder on disk.
    pub folder: PathBuf,
    /// The F95Zone thread, e.g. https://f95zone.to/threads/some-game.12345/
    #[serde(default)]
    pub thread_url: String,
    /// Title of the thread as last seen on F95Zone.
    #[serde(default)]
    pub thread_title: String,
    /// Version you have installed (guessed from the folder name, editable).
    #[serde(default)]
    pub installed_version: String,
    /// Version found on the thread the last time it was checked.
    #[serde(default)]
    pub latest_version: Option<String>,
    /// Unix timestamp (seconds) of the last successful check.
    #[serde(default)]
    pub last_checked: Option<u64>,
    /// False until the user confirms the installed version or types their own.
    #[serde(default)]
    pub version_confirmed: bool,

    // Runtime-only state, never saved.
    #[serde(skip)]
    pub busy: bool,
    #[serde(skip)]
    pub error: Option<String>,
}

impl Game {
    pub fn has_update(&self) -> bool {
        match &self.latest_version {
            Some(latest) => is_newer(latest, &self.installed_version),
            None => false,
        }
    }

    pub fn status_text(&self) -> String {
        if self.busy {
            "Checking...".into()
        } else if let Some(err) = &self.error {
            format!("Error: {err}")
        } else if self.thread_url.is_empty() {
            "Needs thread URL".into()
        } else if self.latest_version.is_none() {
            "Not checked".into()
        } else if !self.version_confirmed {
            "Confirm installed version".into()
        } else if self.has_update() {
            "UPDATE AVAILABLE".into()
        } else {
            "Up to date".into()
        }
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Library {
    /// Folders the user asked us to watch. Each immediate subfolder is treated as a game.
    #[serde(default)]
    pub folders: Vec<PathBuf>,
    /// Game folders the user explicitly forgot, so they are not re-added on rescan.
    #[serde(default)]
    pub ignored: Vec<PathBuf>,
    #[serde(default)]
    pub games: Vec<Game>,
}

impl Library {
    pub fn load() -> Self {
        let path = if config_path().exists() {
            config_path()
        } else {
            legacy_config_path()
        };
        fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) -> std::io::Result<()> {
        let path = config_path();
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let json = serde_json::to_string_pretty(self).map_err(std::io::Error::other)?;
        fs::write(path, json)
    }

    fn next_id(&self) -> u64 {
        self.games.iter().map(|g| g.id).max().unwrap_or(0) + 1
    }

    /// Adds a watched folder and immediately scans it. Returns how many games were added.
    pub fn add_folder(&mut self, path: PathBuf) -> usize {
        if !self.folders.contains(&path) {
            self.folders.push(path);
        }
        self.scan()
    }

    pub fn remove_folder(&mut self, folder: &Path) {
        self.folders.retain(|f| f.as_path() != folder);
        self.games.retain(|g| !g.folder.starts_with(folder));
    }

    pub fn forget_game(&mut self, id: u64) {
        if let Some(pos) = self.games.iter().position(|g| g.id == id) {
            let game = self.games.remove(pos);
            self.ignored.push(game.folder);
        }
    }

    /// Looks at every watched folder and adds any new subfolders as games.
    pub fn scan(&mut self) -> usize {
        let mut added = 0;

        for folder in self.folders.clone() {
            let Ok(entries) = fs::read_dir(&folder) else {
                continue;
            };

            for entry in entries.flatten() {
                let path = entry.path();
                if !path.is_dir()
                    || self.ignored.contains(&path)
                    || self.games.iter().any(|g| g.folder == path)
                {
                    continue;
                }

                let raw = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let (name, version) = parse_folder_name(&raw);

                let id = self.next_id();
                self.games.push(Game {
                    id,
                    name,
                    folder: path,
                    thread_url: String::new(),
                    thread_title: String::new(),
                    installed_version: version.unwrap_or_default(),
                    latest_version: None,
                    last_checked: None,
                    version_confirmed: false,
                    busy: false,
                    error: None,
                });
                added += 1;
            }
        }

        self.games.sort_by_key(|g| g.name.to_lowercase());
        added
    }
}

fn config_path() -> PathBuf {
    let base = dirs::config_dir().unwrap_or_else(|| PathBuf::from("."));
    base.join("z95").join("library.json")
}

/// Where the library was saved before the app was renamed to Z95. Read only when the
/// new file does not exist yet. The next save writes to the new location.
fn legacy_config_path() -> PathBuf {
    let base = dirs::config_dir().unwrap_or_else(|| PathBuf::from("."));
    base.join("f95-update-checker").join("library.json")
}

/// Turns a folder name such as "Some Game-v0.5-pc" into ("Some Game -pc", Some("v0.5")).
/// This is a heuristic; the user can correct the name and version in the UI.
pub fn parse_folder_name(raw: &str) -> (String, Option<String>) {
    static VERSION: OnceLock<Regex> = OnceLock::new();
    let re = VERSION.get_or_init(|| {
        Regex::new(r"(?i)[-_ .]*[\[(]?(v?\d+(?:\.\d+)+[a-z0-9.]*)[\])]?").unwrap()
    });

    let version = re
        .captures(raw)
        .map(|c| c[1].trim_end_matches('.').to_string());

    let without_version = re.replace_all(raw, " ");
    let name = without_version
        .replace('_', " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let name = name.trim_matches(|c: char| !c.is_alphanumeric()).to_string();

    let name = if name.is_empty() { raw.to_string() } else { name };
    (name, version)
}

/// Returns true only if `latest` is clearly newer than `installed`.
/// Compares the numeric parts ("v1.10" > "v1.9"). Letter suffixes are ignored.
/// Returns false when either version has no numbers, so unknown versions never show as updates.
pub fn is_newer(latest: &str, installed: &str) -> bool {
    let a = version_numbers(latest);
    let b = version_numbers(installed);
    if a.is_empty() || b.is_empty() {
        return false;
    }

    for i in 0..a.len().max(b.len()) {
        let x = a.get(i).copied().unwrap_or(0);
        let y = b.get(i).copied().unwrap_or(0);
        if x != y {
            return x > y;
        }
    }
    false
}

fn version_numbers(version: &str) -> Vec<u64> {
    static NUMBER: OnceLock<Regex> = OnceLock::new();
    let re = NUMBER.get_or_init(|| Regex::new(r"\d+").unwrap());
    re.find_iter(version)
        .filter_map(|m| m.as_str().parse().ok())
        .collect()
}

pub fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn time_ago(timestamp: u64) -> String {
    let secs = now_unix().saturating_sub(timestamp);
    if secs < 60 {
        "just now".into()
    } else if secs < 3600 {
        format!("{} min ago", secs / 60)
    } else if secs < 86_400 {
        format!("{} h ago", secs / 3600)
    } else {
        format!("{} day(s) ago", secs / 86_400)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_comparison() {
        assert!(is_newer("v0.6", "0.5"));
        assert!(is_newer("1.10", "1.9"));
        assert!(!is_newer("0.5", "0.5"));
        assert!(!is_newer("0.4", "0.5"));
        assert!(!is_newer("0.5", ""));
    }

    #[test]
    fn folder_name_parsing() {
        let (name, version) = parse_folder_name("Some_Game-v0.5-pc");
        assert_eq!(name, "Some Game -pc");
        assert_eq!(version.as_deref(), Some("v0.5"));

        let (_, version) = parse_folder_name("Plain Name");
        assert_eq!(version, None);
    }
}

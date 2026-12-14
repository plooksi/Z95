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
    /// The game's folder. Updated when the folder is renamed.
    pub folder: PathBuf,
    /// When the folder was created. A rename keeps this value, so it identifies the game
    /// even after the folder has been renamed (including while the app was closed).
    #[serde(default)]
    pub created: Option<u64>,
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
    /// True once the onboarding prompt for this game was skipped. The game is then
    /// not asked about again, and update fetching for it stays paused until the
    /// user manually adds and confirms a version (which clears this).
    #[serde(default)]
    pub onboarding_skipped: bool,
    /// Fingerprint of the game folder's sentinel files (root executables
    /// and `package.json`, plus `data`/`js`/`www` directory stamps; see
    /// `folder_fingerprint`) as last observed. Empty in library files from
    /// before this was tracked: the first scan establishes the baseline
    /// silently. A change for a version-confirmed game sets
    /// `update_suspected` — the files changed underneath a version the
    /// user confirmed (a manual update, a patch applied outside the app),
    /// so the installed version may be stale.
    #[serde(default)]
    pub folder_fingerprint: String,
    /// True when the folder fingerprint changed since the installed
    /// version was confirmed/acknowledged. The details pane asks the user
    /// to confirm the (new) installed version; confirming or dismissing
    /// refreshes the fingerprint baseline and clears this.
    #[serde(default)]
    pub update_suspected: bool,

    // Runtime-only state, never saved.
    #[serde(skip)]
    pub busy: bool,
    /// True while a thread-link search for this game is in flight.
    #[serde(skip)]
    pub finding_link: bool,
    /// The name an in-flight thread-link search was submitted under
    /// (the details pane's typed name may differ from the saved one), so a
    /// search DuckDuckGo blocks can be resumed in the embedded browser
    /// under exactly the same name. Runtime-only.
    #[serde(skip)]
    pub pending_search_name: Option<String>,
    /// A thread-link suggestion from the finder, waiting for the user to
    /// confirm it is really this game's thread before it is stored (matching
    /// is generous, so a suggestion can be wrong). Runtime-only.
    #[serde(skip)]
    pub pending_thread_url: Option<String>,
    #[serde(skip)]
    pub pending_thread_title: Option<String>,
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

    /// True while fetching updates for this game is paused: the onboarding prompt
    /// was skipped and no version has been manually confirmed since.
    pub fn fetch_paused(&self) -> bool {
        self.onboarding_skipped && !self.version_confirmed
    }

    /// True when the installed version needs the user's attention before
    /// it can be trusted: never confirmed, or confirmed but the game's
    /// files have since changed (`update_suspected`). Summary counts and
    /// row status key on this so the two never disagree.
    pub fn needs_version_confirmation(&self) -> bool {
        !self.version_confirmed || self.update_suspected
    }

    /// Sets the installed version and whether it is confirmed, owning the
    /// rule the call sites used to repeat by hand: confirming a version
    /// ends any onboarding-skip pause (`confirmed` ⇒ `onboarding_skipped`
    /// cleared) and any suspected-update prompt (`confirmed` ⇒ the current
    /// folder fingerprint becomes the new baseline). Setting an
    /// unconfirmed version (e.g. clearing it) leaves a skip untouched.
    pub fn set_installed_version(&mut self, version: String, confirmed: bool) {
        self.installed_version = version;
        self.version_confirmed = confirmed;
        if confirmed {
            self.onboarding_skipped = false;
            self.mark_folder_seen();
        }
    }

    /// Records the folder's current fingerprint as seen and clears any
    /// suspected-update prompt: used when a version is confirmed, and when
    /// the user dismisses the prompt ("not an update" — don't ask again
    /// until the files change *again*). A folder that can't be read keeps
    /// its previous baseline.
    pub fn mark_folder_seen(&mut self) {
        let fingerprint = folder_fingerprint(&self.folder);
        if !fingerprint.is_empty() {
            self.folder_fingerprint = fingerprint;
        }
        self.update_suspected = false;
    }

    /// Compares the folder's current fingerprint with the stored baseline.
    /// Returns true exactly once per change: when this observation newly
    /// suspects an update (confirmed game, fingerprint differs), so scan
    /// reporting can tell the user. An empty baseline (library file from
    /// before fingerprinting) is established silently, as are changes for
    /// unconfirmed games (their version is untrusted anyway — onboarding
    /// or the details pane is already asking about it).
    pub fn observe_folder(&mut self) -> bool {
        let fingerprint = folder_fingerprint(&self.folder);
        if fingerprint.is_empty() {
            return false;
        }
        if !self.folder_fingerprint.starts_with(FINGERPRINT_PREFIX) {
            // No baseline yet (pre-fingerprint library file), or one from
            // an older sentinel set: establish the current one silently
            // and drop any suspicion the old format raised — comparing
            // across formats would suspect every game at once.
            self.folder_fingerprint = fingerprint;
            self.update_suspected = false;
            return false;
        }
        if fingerprint == self.folder_fingerprint {
            return false;
        }
        self.folder_fingerprint = fingerprint;
        if self.version_confirmed && !self.update_suspected {
            self.update_suspected = true;
            true
        } else {
            false
        }
    }

    /// Short status used in the game list. Follows the same order as the status icon.
    pub fn status_text(&self) -> String {
        if self.busy {
            "Checking...".into()
        } else if self.finding_link {
            "Finding thread link...".into()
        } else if self.pending_thread_url.is_some() {
            "Thread found — confirm link".into()
        } else if let Some(err) = &self.error {
            format!("Error: {err}")
        } else if self.fetch_paused() {
            // The unconfirmed warning itself lives by the installed version
            // in the list (see ui::game_row); this must stay short enough
            // for the status block.
            "Checks paused".into()
        } else if self.update_suspected {
            // Files changed under a confirmed version: until the user
            // confirms/dismisses in Details, the installed version (and
            // any update comparison against it) is stale.
            "Confirm installed version".into()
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
    /// Folders the user asked us to watch. Each immediate subfolder that
    /// looks like a game (see `looks_like_game`) becomes a game entry.
    #[serde(default)]
    pub folders: Vec<PathBuf>,
    /// Game folders the user explicitly forgot, so they are not re-added on rescan.
    #[serde(default)]
    pub ignored: Vec<PathBuf>,
    /// Creation times of forgotten folders. Matching by time keeps a renamed forgotten
    /// folder ignored too.
    #[serde(default)]
    pub ignored_created: Vec<u64>,
    /// Subfolders the user confirmed *are* games despite not looking like
    /// one (`looks_like_game` is a heuristic): admitted on scan regardless
    /// of detection. The counterpart of `ignored` (see `force_game_folder`).
    #[serde(default)]
    pub forced: Vec<PathBuf>,
    #[serde(default)]
    pub games: Vec<Game>,
    /// Runtime-only: non-game folders already reported as skipped (see
    /// `looks_like_game`), so scans every few seconds don't re-toast the
    /// same folders. Cleared per-folder when it later gains a game marker
    /// (and forgotten again when the folder disappears).
    #[serde(skip)]
    pub skipped_reported: Vec<PathBuf>,
}

/// What a scan changed. Used to tell the user what happened.
#[derive(Debug, Default)]
pub struct ScanReport {
    pub added: usize,
    /// (old folder name, new folder name) for each game that was found under a new name.
    pub renamed: Vec<(String, String)>,
    /// Display names of games removed because their folders no longer exist anywhere
    /// in the watched folders.
    pub removed: Vec<String>,
    /// Display names of games whose files changed under a confirmed
    /// installed version (see `Game::observe_folder`): newly suspected
    /// updates, reported once per change.
    pub updated: Vec<String>,
    /// Display names of subfolders skipped because nothing in them looks
    /// like a game (see `looks_like_game`), reported once per folder.
    pub skipped: Vec<String>,
}

impl ScanReport {
    pub fn changed(&self) -> bool {
        self.added > 0
            || !self.renamed.is_empty()
            || !self.removed.is_empty()
            || !self.updated.is_empty()
            || !self.skipped.is_empty()
    }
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
        // Write to a temporary file first, like settings saving, so a crash
        // mid-write can't corrupt the library.
        let temp = path.with_extension("json.tmp");
        fs::write(&temp, json)?;
        fs::rename(&temp, &path)
    }

    fn next_id(&self) -> u64 {
        self.games.iter().map(|g| g.id).max().unwrap_or(0) + 1
    }

    /// Adds a watched folder and scans it.
    pub fn add_folder(&mut self, path: PathBuf) -> ScanReport {
        if !self.folders.contains(&path) {
            self.folders.push(path);
        }
        self.scan()
    }

    pub fn remove_folder(&mut self, folder: &Path) {
        self.folders.retain(|f| f.as_path() != folder);
        // Drop only games the removed folder actually covered: a game under a
        // remaining (e.g. nested) watched folder stays, facts intact.
        let remaining = self.folders.clone();
        self.games.retain(|g| {
            !g.folder.starts_with(folder)
                || remaining.iter().any(|f| g.folder.starts_with(f))
        });
    }

    pub fn forget_game(&mut self, id: u64) {
        if let Some(pos) = self.games.iter().position(|g| g.id == id) {
            let game = self.games.remove(pos);
            if let Some(created) = game.created {
                self.ignored_created.push(created);
            }
            self.ignored.push(game.folder);
        }
    }

    /// The subfolders of watched folders that look like neither games nor
    /// anything the user has decided about yet: not already games, not
    /// ignored, not forced, and failing `looks_like_game`. These are what
    /// the library page offers for the user to confirm or dismiss; the
    /// detection gate alone would leave them in limbo (invisible, but
    /// never admitted). Sorted by folder name for a stable listing.
    pub fn skipped_folders(&self) -> Vec<PathBuf> {
        let mut skipped: Vec<PathBuf> = Vec::new();
        for root in &self.folders {
            let Ok(entries) = fs::read_dir(root) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if !path.is_dir() || skipped.contains(&path) {
                    continue;
                }
                let created = created_secs(&path);
                let decided = self.games.iter().any(|g| g.folder == path)
                    || self.ignored.contains(&path)
                    || created.is_some_and(|c| self.ignored_created.contains(&c))
                    || self.forced.contains(&path);
                if !decided && !looks_like_game(&path) {
                    skipped.push(path);
                }
            }
        }
        skipped.sort_by_key(|p| folder_name(p).to_lowercase());
        skipped
    }

    /// The user confirmed this folder is a game despite detection: admit
    /// it on the next scan regardless of markers. (No creation-time
    /// record: admission happens in the same action that forces it, and
    /// once admitted the normal rename matching takes over. Matching by
    /// second-granularity creation time here would force-admit untouched
    /// neighbours created in the same second.)
    pub fn force_game_folder(&mut self, folder: &Path) {
        if !self.forced.iter().any(|p| p.as_path() == folder) {
            self.forced.push(folder.to_path_buf());
        }
        self.skipped_reported.retain(|p| p != folder);
    }

    /// The user confirmed this folder is not a game (or not one they want
    /// tracked): ignore it permanently. Deliberately path-only, unlike
    /// `forget_game`'s creation-time record: these folders are typically
    /// created alongside their neighbours (one extraction, one second),
    /// and a shared creation second here would exclude those neighbours
    /// from scans too. A renamed dismissed folder may be offered once
    /// more — the lesser evil.
    pub fn ignore_folder(&mut self, folder: &Path) {
        if !self.ignored.iter().any(|p| p.as_path() == folder) {
            self.ignored.push(folder.to_path_buf());
        }
        self.skipped_reported.retain(|p| p != folder);
    }

    /// Brings the library in line with the disk.
    ///
    /// - A game whose folder is still at the same path keeps its data.
    /// - A game whose folder has been renamed is matched by creation time and keeps its data.
    ///   Its entry is updated, not duplicated.
    /// - Any other new subfolder that looks like a game becomes a new game
    ///   (see `looks_like_game`); one that doesn't is skipped and reported
    ///   once, not silently dropped. Games already in the library are kept
    ///   regardless — only admission of new folders is gated.
    /// - A game whose folder can't be found at all (neither at its old path nor under
    ///   a new name) is removed from the library. It is not added to the ignored list,
    ///   so if the folder comes back it is simply scanned as a new game again.
    pub fn scan(&mut self) -> ScanReport {
        let mut report = ScanReport::default();

        // Every subfolder of every watched folder that hasn't been forgotten.
        let mut found: Vec<(PathBuf, Option<u64>)> = Vec::new();
        for root in &self.folders {
            let Ok(entries) = fs::read_dir(root) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if !path.is_dir() {
                    continue;
                }
                let created = created_secs(&path);
                let forgotten = self.ignored.contains(&path)
                    || created.map_or(false, |c| self.ignored_created.contains(&c));
                if !forgotten {
                    found.push((path, created));
                }
            }
        }

        // Forget skip-reports for folders that are gone (if one comes back
        // still gameless, reporting it once again is correct).
        self.skipped_reported.retain(|path| path.is_dir());

        // 1. Games whose folder is still where it was.
        let mut claimed = vec![false; found.len()];
        let mut matched = vec![false; self.games.len()];
        for (gi, game) in self.games.iter_mut().enumerate() {
            if let Some(fi) = found.iter().position(|(path, _)| *path == game.folder) {
                matched[gi] = true;
                claimed[fi] = true;
                if game.created.is_none() {
                    game.created = found[fi].1;
                }
                // Files changed in place (a manual update, an external
                // patcher) leave the folder name — and every other scan
                // signal — untouched: the fingerprint is how that shows up.
                if game.observe_folder() {
                    report.updated.push(game.name.clone());
                }
            }
        }

        // 2. Games whose folder moved. A folder keeps its creation time when renamed, so an
        //    unclaimed folder with the same creation time is the same game.
        for (gi, game) in self.games.iter_mut().enumerate() {
            if matched[gi] {
                continue;
            }
            let Some(created) = game.created else {
                continue;
            };
            let Some(fi) = found
                .iter()
                .enumerate()
                .position(|(i, (_, c))| !claimed[i] && *c == Some(created))
            else {
                continue;
            };

            claimed[fi] = true;
            let new_path = found[fi].0.clone();
            let old_name = folder_name(&game.folder);
            let new_name = folder_name(&new_path);
            let (old_parsed, _) = parse_folder_name(&old_name);
            let (new_parsed, new_version) = parse_folder_name(&new_name);

            // Follow the folder name unless the user has given the game its own name.
            if game.name == old_parsed {
                game.name = new_parsed;
            }
            // Re-read the version from the new name unless the user has confirmed it.
            if !game.version_confirmed {
                game.installed_version = new_version.unwrap_or_default();
            }
            report.renamed.push((old_name, new_name));
            game.folder = new_path;
            matched[gi] = true;
            // A folder replaced wholesale under a new name is both a
            // rename and a file change; observe against the new path.
            if game.observe_folder() {
                report.updated.push(game.name.clone());
            }
        }

        // 3. Games matched by neither their old path nor a rename no longer exist in
        //    any watched folder (deleted, or moved outside them). Remove them rather
        //    than leaving "folder not found" entries behind for good. They are not
        //    put on the ignored list, so a folder that comes back is found again.
        let mut removed_names = Vec::new();
        let mut index = 0;
        self.games.retain(|game| {
            let keep = matched[index];
            index += 1;
            if !keep {
                removed_names.push(game.name.clone());
            }
            keep
        });
        report.removed = removed_names;

        // 4. Anything left over that looks like a game is a new game.
        //    Leftovers that don't are skipped (reported once, above) —
        //    a watched folder can hold tools/docs alongside games, and
        //    treating every subfolder as a game buries the library in
        //    entries the user then has to forget one by one. This gate
        //    only applies to admission: existing entries matched above
        //    are kept whatever their contents now look like, and a folder
        //    the user forced (confirmed as a game in the skipped-folders
        //    panel) is admitted regardless of detection.
        for (fi, (path, created)) in found.iter().enumerate() {
            if claimed[fi] {
                continue;
            }
            let forced = self.forced.contains(path);
            if !forced && !looks_like_game(path) {
                if !self.skipped_reported.contains(path) {
                    self.skipped_reported.push(path.clone());
                    report.skipped.push(folder_name(path));
                }
                continue;
            }
            self.skipped_reported.retain(|p| p != path);
            let (name, version) = parse_folder_name(&folder_name(path));
            let fingerprint = folder_fingerprint(path);
            let id = self.next_id();
            self.games.push(Game {
                id,
                name,
                folder: path.clone(),
                created: *created,
                thread_url: String::new(),
                thread_title: String::new(),
                installed_version: version.unwrap_or_default(),
                latest_version: None,
                last_checked: None,
                version_confirmed: false,
                onboarding_skipped: false,
                folder_fingerprint: fingerprint,
                update_suspected: false,
                busy: false,
                finding_link: false,
                pending_search_name: None,
                pending_thread_url: None,
                pending_thread_title: None,
                error: None,
            });
            report.added += 1;
        }

        self.games.sort_by_key(|g| g.name.to_lowercase());
        report
    }
}

/// Whether a folder looks like it holds a game, as opposed to tools,
/// docs or other neighbours in a watched folder. Heuristic by necessity —
/// engines launch games every way there is — so it only gates *admission*
/// of new folders (existing entries are always kept, and anything skipped
/// is reported to the user once, never silently dropped):
///
/// - strong markers: a root executable, `package.json`/`project.godot`,
///   Godot `.pck`, Wolf `.wolf`, Flash `.swf`, Java `.jar`, a macOS `.app`
///   bundle, a Ren'Py `game/` folder of compiled `.rpyc` scripts;
/// - entry pages/scripts: `index.html` (HTML5/NW.js/Tyrano exports) and
///   conventional Python entries (`main.py`, `run.py`, …);
/// - combinations for the weaker signals: any other root `.html`/`.py`
///   plus a content directory (`data`, `js`, `game`, `assets`, …), or a
///   Ren'Py `game/` folder of `.rpy` sources plus content.
///
/// A lone readme, a docs folder, an empty folder: none of these. A lone
/// Python *utility* or a manual's `index.html` can still false-positive —
/// the user forgets such an entry once and it stays forgotten.
pub fn looks_like_game(folder: &Path) -> bool {
    let Ok(entries) = fs::read_dir(folder) else {
        return false;
    };
    let mut strong = false;
    let mut index_html = false;
    let mut any_html = false;
    let mut python_entry = false;
    let mut any_python = false;
    let mut renpy_compiled = false;
    let mut renpy_source = false;
    let mut content_dir = false;
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_lowercase();
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase);
        if path.is_dir() {
            if ext.as_deref() == Some("app") {
                strong = true;
            }
            if matches!(
                name.as_str(),
                "data" | "js" | "www" | "game" | "assets" | "audio" | "images" | "video" | "lib"
            ) {
                content_dir = true;
            }
            if name == "game" {
                // Ren'Py: scripts live in game/ (.rpyc compiled, .rpy source).
                if let Ok(scripts) = fs::read_dir(&path) {
                    for script in scripts.flatten() {
                        match script.path().extension().and_then(|e| e.to_str()) {
                            Some(e) if e.eq_ignore_ascii_case("rpyc") => renpy_compiled = true,
                            Some(e) if e.eq_ignore_ascii_case("rpy") => renpy_source = true,
                            _ => {}
                        }
                    }
                }
            }
        } else if path.is_file() {
            match ext.as_deref() {
                Some("exe" | "pck" | "wolf" | "swf" | "jar") => strong = true,
                Some("html" | "htm") => {
                    any_html = true;
                    if name == "index.html" || name == "index.htm" {
                        index_html = true;
                    }
                }
                Some("py") => {
                    any_python = true;
                    let stem = path
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .map(str::to_ascii_lowercase);
                    if matches!(
                        stem.as_deref(),
                        Some("main" | "game" | "run" | "start" | "launch" | "play")
                    ) {
                        python_entry = true;
                    }
                }
                _ => {}
            }
            if name == "package.json" || name == "project.godot" {
                strong = true;
            }
        }
    }
    strong
        || index_html
        || renpy_compiled
        || python_entry
        || (any_html && content_dir)
        || (any_python && content_dir)
        || (renpy_source && content_dir)
}

/// Prefix/version of the stored fingerprint format. Bump whenever the
/// sentinel set changes: fingerprints without the current prefix are
/// re-baselined silently by `Game::observe_folder` instead of mismatching
/// every game at once. (`v2` = the broad HTML/Python/Ren'Py-aware set;
/// unprefixed hex was `v1`, executables + `package.json` only.)
const FINGERPRINT_PREFIX: &str = "v2:";

/// A cheap fingerprint of a game folder's sentinel entries, for noticing
/// updates applied *in place* (manual install over the old folder, an
/// external patcher) — the folder name, creation time and every other scan
/// signal stay identical in that case, while the installed version the
/// user confirmed goes stale.
///
/// Sentinels are deliberately few and shallow (this runs on folder scans,
/// it must stay cheap), and follow the same marker family as
/// `looks_like_game` so non-exe games are covered too: launchable/entry
/// files at the root (executables, `package.json`/`project.godot`, HTML
/// entry pages, Python scripts, Godot `.pck`, Wolf `.wolf`, `.swf`,
/// `.jar`), Ren'Py `game/*.rpy|*.rpyc` scripts, and modification stamps
/// of content directories (`data`/`js`/`www`/`game`/`assets`, Unity
/// `<Game>_Data`) — files added or removed there bump the stamp. Sizes
/// are hashed alongside mtimes because
/// archive extraction preserves the *archive's* timestamps — a patched-in
/// file can be older than what it replaced, but rarely the same size.
/// Returns "" for an unreadable folder, which callers treat as "no
/// observation" rather than a baseline of nothing.
pub fn folder_fingerprint(folder: &Path) -> String {
    let Ok(entries) = fs::read_dir(folder) else {
        return String::new();
    };
    // (lowercased name, size, mtime in nanoseconds since the epoch)
    let mut sentinels: Vec<(String, u64, u128)> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        let name = entry.file_name().to_string_lossy().to_lowercase();
        let modified = metadata
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_nanos());
        if metadata.is_file() {
            let ext = path.extension().and_then(|e| e.to_str());
            let launchable = matches!(
                ext.map(str::to_ascii_lowercase).as_deref(),
                Some("exe" | "py" | "html" | "htm" | "swf" | "jar" | "pck" | "wolf")
            );
            if launchable || name == "package.json" || name == "project.godot" {
                sentinels.push((name, metadata.len(), modified));
            }
        } else if metadata.is_dir() {
            if matches!(name.as_str(), "data" | "js" | "www" | "game" | "assets")
                || name.ends_with("_data")
            {
                sentinels.push((format!("{name}/"), 0, modified));
            }
            if name == "game" {
                // Ren'Py scripts: a patch replacing them in place leaves
                // the directory stamp alone, so hash the scripts too.
                if let Ok(scripts) = fs::read_dir(&path) {
                    for script in scripts.flatten() {
                        let spath = script.path();
                        let sext = spath.extension().and_then(|e| e.to_str());
                        if !matches!(
                            sext.map(str::to_ascii_lowercase).as_deref(),
                            Some("rpy" | "rpyc")
                        ) {
                            continue;
                        }
                        if let Ok(smeta) = script.metadata() {
                            let smodified = smeta
                                .modified()
                                .ok()
                                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                                .map_or(0, |d| d.as_nanos());
                            sentinels.push((
                                format!(
                                    "game/{}",
                                    script.file_name().to_string_lossy().to_lowercase()
                                ),
                                smeta.len(),
                                smodified,
                            ));
                        }
                    }
                }
            }
        }
    }
    sentinels.sort();
    // FNV-1a (64-bit): no new dependency for a change-detection hash.
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mut mix = |bytes: &[u8]| {
        for byte in bytes {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    };
    for (name, size, modified) in &sentinels {
        mix(name.as_bytes());
        mix(&size.to_le_bytes());
        mix(&modified.to_le_bytes());
        mix(b"\n");
    }
    format!("{FINGERPRINT_PREFIX}{hash:016x}")
}

fn created_secs(path: &Path) -> Option<u64> {
    fs::metadata(path)
        .ok()?
        .created()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|d| d.as_secs())
}

/// The last component of a path, as display text.
fn folder_name(path: &Path) -> String {
    path.file_name()
        .map(|n| sanitize(&n.to_string_lossy()))
        .unwrap_or_else(|| sanitize(&path.display().to_string()))
}

fn config_path() -> PathBuf {
    crate::settings::app_dir().join("library.json")
}

/// Where the library was saved before the app was renamed to Z95. Read only when the
/// new file does not exist yet. The next save writes to the new location.
fn legacy_config_path() -> PathBuf {
    let base = dirs::config_dir().unwrap_or_else(|| PathBuf::from("."));
    base.join("f95-update-checker").join("library.json")
}

/// Removes control characters and bidirectional override or isolate marks. Folder names and
/// web pages can contain these to make text look different on screen from what it is.
pub fn sanitize(text: &str) -> String {
    text.chars()
        .filter(|&c| !c.is_control() && !is_bidi_override(c))
        .collect()
}

fn is_bidi_override(c: char) -> bool {
    matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

/// Platform tags games' folders and thread titles carry ("-pc", "Win",
/// "Web", …) that are not part of the game name. One list for both contexts
/// that consume it — trailing-tag stripping in `parse_folder_name` and
/// token dropping in `f95::name_tokens` — so they cannot drift apart
/// (previously "win" was only stripped and "web" only dropped).
pub(crate) const PLATFORM_TAGS: [&str; 7] =
    ["pc", "windows", "win", "android", "mac", "linux", "web"];

/// Turns a folder name such as "Some_Game-v0.5-pc" into ("Some Game", Some("v0.5")):
/// the version is extracted and trailing platform tags ("-pc", "Windows", …) are
/// dropped rather than left dangling in the display name.
/// Works for any Unicode name. This is a heuristic; the user can correct the name and version.
pub fn parse_folder_name(raw: &str) -> (String, Option<String>) {
    static VERSION: OnceLock<Regex> = OnceLock::new();
    let re = VERSION.get_or_init(|| {
        Regex::new(r"(?i)[-_ .]*[\[(]?(v?\d+(?:\.\d+)+[a-z0-9.]*)[])]?").unwrap()
    });

    let version = re
        .captures(raw)
        .map(|c| c[1].trim_end_matches('.').to_string());

    let cleaned = sanitize(raw);
    let without_version = re.replace_all(&cleaned, " ");
    let spaced = without_version.replace('_', " ");
    let mut tokens: Vec<&str> = spaced.split_whitespace().collect();
    while matches!(
        tokens
            .last()
            .map(|t| t.trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase()),
        Some(t) if PLATFORM_TAGS.contains(&t.as_str())
    ) {
        tokens.pop();
    }
    let name = tokens.join(" ");
    let name = name
        .trim_matches(|c: char| c.is_ascii_punctuation() || c.is_whitespace())
        .to_string();

    let name = if name.is_empty() { sanitize(raw) } else { name };
    (name, version)
}

/// Returns true only if `latest` is clearly newer than `installed`.
/// Compares every numeric part in order ("v1.10" > "v1.9"; numbers in letter
/// suffixes count too, e.g. "1.0-final2" > "1.0").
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

/// A version as displayed everywhere: trimmed, with exactly one leading
/// "v" when it is numeric-looking. Stored versions come from inconsistent
/// sources — folder names ("v1.04" or "1.04"), F95Zone's tracker, starter
/// posts, title brackets — so the same pair could read "v1.04" next to
/// "1.0.10". Display-only: storage and comparison (`is_newer`, which
/// ignores the prefix) are untouched, and non-numeric versions ("Final")
/// pass through unchanged.
pub fn display_version(version: &str) -> String {
    let version = version.trim();
    let mut chars = version.chars();
    match (chars.next(), chars.next()) {
        (Some(c), _) if c.is_ascii_digit() => format!("v{version}"),
        (Some('v' | 'V'), Some(c)) if c.is_ascii_digit() => format!("v{}", &version[1..]),
        _ => version.to_string(),
    }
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

/// A counted noun phrase: `"1 game"` / `"3 games"`. Centralizes the
/// singular/plural choice user-facing messages used to spell out as
/// `game(s)`, `update(s)`, … (verb agreement, where a message needs it,
/// stays at the call site).
pub fn counted(n: usize, singular: &str, plural: &str) -> String {
    format!("{n} {}", if n == 1 { singular } else { plural })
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
        format!("{} ago", counted((secs / 86_400) as usize, "day", "days"))
    }
}

/// A `Game` fixture for tests in other modules (app logic, ui rendering):
/// confirmed/skipped as given, with a thread URL and in-memory-only folder.
#[cfg(test)]
pub(crate) fn test_game(id: u64, confirmed: bool, skipped: bool) -> Game {
    Game {
        id,
        name: format!("game{id}"),
        folder: PathBuf::from("games"),
        created: None,
        thread_url: "https://f95zone.to/threads/game.1/".into(),
        thread_title: String::new(),
        installed_version: "v1.0".into(),
        latest_version: None,
        last_checked: None,
        version_confirmed: confirmed,
        onboarding_skipped: skipped,
        folder_fingerprint: String::new(),
        update_suspected: false,
        busy: false,
        finding_link: false,
        pending_search_name: None,
        pending_thread_url: None,
        pending_thread_title: None,
        error: None,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Library,
        sanitize,
        parse_folder_name,
        is_newer,
        display_version,
        folder_fingerprint,
        looks_like_game,
        now_unix,
        test_game,
        fs,
        PathBuf,
    };

    #[test]
    fn version_comparison() {
        assert!(is_newer("v0.6", "0.5"));
        assert!(is_newer("1.10", "1.9"));
        assert!(!is_newer("0.5", "0.5"));
        assert!(!is_newer("0.4", "0.5"));
        assert!(!is_newer("0.5", ""));
    }

    #[test]
    fn display_version_normalises_the_leading_v() {
        // The inconsistent pairs storage could produce side by side.
        assert_eq!(display_version("v1.04"), "v1.04");
        assert_eq!(display_version("1.0.10"), "v1.0.10");
        assert_eq!(display_version("V2"), "v2");
        assert_eq!(display_version(" 1.2.1 "), "v1.2.1");
        // Non-numeric versions pass through; placeholders unaffected.
        assert_eq!(display_version("Final"), "Final");
        assert_eq!(display_version(""), "");
        assert_eq!(display_version("vFinal"), "vFinal");
    }

    #[test]
    fn folder_name_parsing() {
        let (name, version) = parse_folder_name("Some_Game-v0.5-pc");
        assert_eq!(name, "Some Game");
        assert_eq!(version.as_deref(), Some("v0.5"));

        let (_, version) = parse_folder_name("Plain Name");
        assert_eq!(version, None);

        // Every platform tag strips trailing, "Win"/"Web" included (the
        // shared PLATFORM_TAGS list; see its doc comment).
        for tagged in ["Some_Game_Win", "Some_Game_Web"] {
            assert_eq!(
                parse_folder_name(tagged),
                ("Some Game".to_string(), None),
                "{tagged}"
            );
        }
    }

    #[test]
    fn setting_installed_version_owns_the_skip_clearing_rule() {
        // Confirming clears an onboarding skip (and so lifts the pause).
        let mut game = test_game(1, false, true);
        game.set_installed_version("v2.0".into(), true);
        assert_eq!(game.installed_version, "v2.0");
        assert!(game.version_confirmed);
        assert!(!game.onboarding_skipped);
        assert!(!game.fetch_paused());

        // Setting an unconfirmed (e.g. cleared) version leaves a skip alone.
        let mut game = test_game(2, false, true);
        game.set_installed_version(String::new(), false);
        assert!(game.installed_version.is_empty());
        assert!(!game.version_confirmed);
        assert!(game.onboarding_skipped);
        assert!(game.fetch_paused());
    }

    #[test]
    fn unicode_folder_names() {
        let (name, version) = parse_folder_name("日本語ゲーム-v1.0");
        assert_eq!(name, "日本語ゲーム");
        assert_eq!(version.as_deref(), Some("v1.0"));
    }

    #[test]
    fn bidi_overrides_are_removed() {
        assert_eq!(sanitize("Gam\u{202E}e"), "Game");
    }

    /// A temporary watched folder (with one game folder in it) that cleans itself up.
    struct TempWatched {
        root: PathBuf,
        game: PathBuf,
    }

    impl TempWatched {
        fn new(test: &str) -> Self {
            let unique = format!(
                "z95-test-{test}-{}-{}",
                std::process::id(),
                now_unix()
            );
            let root = std::env::temp_dir().join(unique).join("watched");
            let game = root.join("Some_Game-v0.5");
            fs::create_dir_all(&game).unwrap();
            // A marker so the folder passes the looks-like-a-game gate.
            fs::write(game.join("Game.exe"), "").unwrap();
            Self { root, game }
        }

        fn library(&self) -> Library {
            let mut library = Library {
                folders: vec![self.root.clone()],
                ..Library::default()
            };
            library.scan();
            library
        }
    }

    impl Drop for TempWatched {
        fn drop(&mut self) {
            let _ = self.root.parent().map(|d| fs::remove_dir_all(d));
        }
    }

    #[test]
    fn missing_game_is_removed_automatically() {
        let temp = TempWatched::new("removed");
        let mut library = temp.library();
        assert_eq!(library.games.len(), 1);

        fs::remove_dir_all(&temp.game).unwrap();
        let report = library.scan();

        assert!(library.games.is_empty());
        assert_eq!(report.removed, vec!["Some Game".to_string()]);
        assert!(report.changed());
        // Not ignored: if the folder comes back it is scanned as a new game again.
        assert!(library.ignored.is_empty());
        assert!(library.ignored_created.is_empty());
    }

    #[test]
    fn renamed_game_keeps_its_entry_instead_of_being_removed() {
        let temp = TempWatched::new("renamed");
        let mut library = temp.library();
        let id = library.games[0].id;
        let new_path = temp.root.join("Some_Game-v0.6");

        fs::rename(&temp.game, &new_path).unwrap();
        let report = library.scan();

        assert_eq!(library.games.len(), 1);
        assert_eq!(library.games[0].id, id);
        assert_eq!(library.games[0].folder, new_path);
        assert_eq!(report.renamed.len(), 1);
        assert!(report.removed.is_empty());
    }

    #[test]
    fn skipped_onboarding_pauses_fetching_until_version_confirmed() {
        let temp = TempWatched::new("paused");
        let mut library = temp.library();
        let game = &mut library.games[0];
        // A freshly scanned game has been neither confirmed nor skipped.
        assert!(!game.version_confirmed);
        assert!(!game.fetch_paused());

        // Skipping onboarding pauses fetching and says so in the status line,
        // ahead of the generic "not checked" it would otherwise show.
        game.onboarding_skipped = true;
        assert!(game.fetch_paused());
        assert!(game.status_text().contains("paused"), "{}", game.status_text());

        // Manually confirming a version lifts the pause.
        game.version_confirmed = true;
        assert!(!game.fetch_paused());
        assert!(!game.status_text().contains("paused"));
    }

    #[test]
    fn in_place_file_changes_suspect_an_update_for_confirmed_games() {
        // The reported blind spot: a game patched/updated in place (folder
        // name unchanged) — scans otherwise see nothing at all.
        let temp = TempWatched::new("inplace");
        let mut library = temp.library();
        // Confirming a version baselines the folder fingerprint.
        library.games[0].set_installed_version("v0.5".into(), true);
        assert!(!library.games[0].folder_fingerprint.is_empty());

        // A sentinel file appears (as an overlay patch would add/replace).
        fs::write(temp.game.join("package.json"), "{}").unwrap();
        let report = library.scan();
        assert_eq!(report.updated, vec!["Some Game".to_string()]);
        assert!(library.games[0].update_suspected);
        assert!(library.games[0].needs_version_confirmation());
        assert_eq!(library.games[0].status_text(), "Confirm installed version");

        // Reported once per change, not on every scan while suspected.
        let report = library.scan();
        assert!(report.updated.is_empty());
        assert!(library.games[0].update_suspected);

        // Dismissing ("not an update") re-baselines: quiet until files
        // change again, which then suspects again.
        library.games[0].mark_folder_seen();
        assert!(!library.games[0].update_suspected);
        fs::write(temp.game.join("package.json"), "{\"version\":2}").unwrap();
        let report = library.scan();
        assert_eq!(report.updated, vec!["Some Game".to_string()]);
        assert!(library.games[0].update_suspected);

        // Confirming the new version clears the suspicion and re-baselines.
        library.games[0].set_installed_version("v0.6".into(), true);
        assert!(!library.games[0].update_suspected);
        assert!(!library.games[0].needs_version_confirmation());
        let report = library.scan();
        assert!(report.updated.is_empty());
        assert!(!library.games[0].update_suspected);
    }

    #[test]
    fn folder_changes_do_not_suspect_unconfirmed_or_legacy_games() {
        let temp = TempWatched::new("inplace-unconfirmed");
        let mut library = temp.library();
        // Unconfirmed: the version is already untrusted (onboarding asks),
        // so file changes just refresh the baseline silently.
        fs::write(temp.game.join("package.json"), "{}").unwrap();
        let report = library.scan();
        assert!(report.updated.is_empty());
        assert!(!library.games[0].update_suspected);

        // Legacy library file (no baseline recorded): the first scan after
        // upgrading establishes it silently, even for a confirmed game.
        library.games[0].version_confirmed = true;
        library.games[0].folder_fingerprint.clear();
        fs::write(temp.game.join("package.json"), "{\"version\":2}").unwrap();
        let report = library.scan();
        assert!(report.updated.is_empty());
        assert!(!library.games[0].update_suspected);
        assert!(!library.games[0].folder_fingerprint.is_empty());

        // A baseline from the previous (unprefixed) fingerprint format —
        // and a suspicion it raised en masse when the sentinel set grew —
        // migrates the same way: silently re-baselined under the current
        // format, suspicion dropped, no update reported.
        library.games[0].folder_fingerprint = "0123456789abcdef".into();
        library.games[0].update_suspected = true;
        let report = library.scan();
        assert!(report.updated.is_empty());
        assert!(!library.games[0].update_suspected);
        assert!(library.games[0].folder_fingerprint.starts_with("v2:"));
    }

    #[test]
    fn looks_like_game_covers_engines_beyond_executables() {
        let temp = TempWatched::new("markers");
        let case = |name: &str| temp.root.join(name);
        let file = |dir: &PathBuf, name: &str| {
            fs::create_dir_all(dir).unwrap();
            fs::write(dir.join(name), "").unwrap();
        };

        // Strong single markers, one per engine family.
        file(&case("exe"), "Game.exe");
        file(&case("nwjs"), "package.json");
        file(&case("godot-proj"), "project.godot");
        file(&case("godot-pck"), "game.pck");
        file(&case("wolf"), "Data.wolf");
        file(&case("flash"), "game.swf");
        file(&case("java"), "game.jar");
        fs::create_dir_all(case("macos").join("Game.app")).unwrap();
        file(&case("renpy").join("game"), "script.rpyc");
        for name in ["exe", "nwjs", "godot-proj", "godot-pck", "wolf", "flash", "java", "macos", "renpy"] {
            assert!(looks_like_game(&case(name)), "{name} should look like a game");
        }

        // HTML/Python: entry names alone, weaker names with content dirs.
        file(&case("html-index"), "index.html");
        assert!(looks_like_game(&case("html-index")));
        file(&case("html-named"), "MyGame.html");
        assert!(!looks_like_game(&case("html-named")), "a lone non-index html could be docs");
        fs::create_dir_all(case("html-named").join("data")).unwrap();
        assert!(looks_like_game(&case("html-named")), "html plus content dir is a game");
        file(&case("py-main"), "main.py");
        assert!(looks_like_game(&case("py-main")));
        file(&case("py-util"), "scraper.py");
        assert!(!looks_like_game(&case("py-util")), "a lone utility script is not a game");
        fs::create_dir_all(case("py-util").join("assets")).unwrap();
        assert!(looks_like_game(&case("py-util")), "python plus assets is a game");

        // Not games: empty, docs-only.
        fs::create_dir_all(case("empty")).unwrap();
        file(&case("docs"), "readme.txt");
        file(&case("docs"), "manual.html");
        assert!(!looks_like_game(&case("empty")));
        assert!(!looks_like_game(&case("docs")));
        assert!(!looks_like_game(&case("does-not-exist")));

        // The fingerprint follows the same markers: rewriting an HTML
        // entry page (no exe involved) changes it.
        let before = folder_fingerprint(&case("html-index"));
        assert!(!before.is_empty());
        fs::write(case("html-index").join("index.html"), "<html>v2</html>").unwrap();
        assert_ne!(folder_fingerprint(&case("html-index")), before);
    }

    #[test]
    fn non_game_folders_are_skipped_once_and_existing_games_are_kept() {
        let temp = TempWatched::new("skip-non-games");
        // A docs folder beside the game folder in the same watched root.
        let notes = temp.root.join("Notes");
        fs::create_dir_all(&notes).unwrap();
        fs::write(notes.join("readme.txt"), "hi").unwrap();

        let mut library = temp.library();
        assert_eq!(library.games.len(), 1, "only the exe folder was admitted");
        // library() already scanned once (reporting the skip then); the
        // stored report set means a rescan stays quiet about it.
        let report = library.scan();
        assert!(report.skipped.is_empty(), "skip reported once, not every scan");
        assert_eq!(library.games.len(), 1);

        // Gaining a marker admits it on a later scan.
        fs::write(notes.join("index.html"), "<html></html>").unwrap();
        let report = library.scan();
        assert_eq!(report.added, 1);
        assert_eq!(library.games.len(), 2);

        // Admission is gated, retention is not: stripping the original
        // game's exe afterwards does not evict or re-skip its entry.
        fs::remove_file(temp.game.join("Game.exe")).unwrap();
        let report = library.scan();
        assert!(report.skipped.is_empty());
        assert_eq!(library.games.len(), 2);
        assert!(library.games.iter().any(|g| g.folder == temp.game));
    }

    #[test]
    fn skipped_folders_can_be_forced_or_ignored_by_the_user() {
        // Detection is confirmable: a folder the user says *is* a game is
        // admitted despite failing detection; one they dismiss is never
        // offered again. Neither decision is a scan-time accident.
        let temp = TempWatched::new("confirm-detection");
        let odd_game = temp.root.join("Odd_Layout_Game");
        fs::create_dir_all(&odd_game).unwrap();
        fs::write(odd_game.join("notes.txt"), "no markers here").unwrap();
        let junk = temp.root.join("Junk");
        fs::create_dir_all(&junk).unwrap();
        fs::write(junk.join("readme.txt"), "also none").unwrap();

        let mut library = temp.library();
        assert_eq!(library.games.len(), 1, "only the exe folder admitted outright");
        let mut skipped = library.skipped_folders();
        assert_eq!(skipped.len(), 2, "both unlikely folders listed: {skipped:?}");

        // Force the odd one: admitted on the next scan, listing shrinks.
        library.force_game_folder(&odd_game);
        assert!(!library.skipped_folders().contains(&odd_game));
        let report = library.scan();
        assert_eq!(report.added, 1);
        assert!(library.games.iter().any(|g| g.folder == odd_game));
        skipped = library.skipped_folders();
        assert_eq!(skipped, vec![junk.clone()]);

        // Dismiss the junk folder: ignored permanently, never re-offered,
        // and scans stay quiet about it.
        library.ignore_folder(&junk);
        assert!(library.skipped_folders().is_empty());
        let report = library.scan();
        assert!(report.skipped.is_empty());
        assert_eq!(library.games.len(), 2);

        // Once admitted, the forced game renames like any other (the
        // normal creation-time rename matching takes over).
        let renamed = odd_game.with_file_name("Odd_Layout_Game_Renamed");
        fs::rename(&odd_game, &renamed).unwrap();
        let report = library.scan();
        assert!(report.renamed.len() == 1 && report.added == 0, "{report:?}");
        assert!(library.games.iter().any(|g| g.folder == renamed));
    }
}

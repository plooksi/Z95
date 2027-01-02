//! Application state and logic: everything that is not drawing.
//!
//! `App` owns the library, the background worker, settings/window state and
//! the transient UI state (selection, edit buffers, onboarding and licenses
//! page state). This module implements the commands the UI asks for (check a
//! game, save an edit, confirm a found link, …), polls the worker and the
//! operating system, and hosts the `eframe::App` lifecycle. All rendering
//! lives in the `ui` module; the `eframe::App::ui` hook here just hands the
//! frame to `ui::shell`.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32};

use crate::model::{counted, display_version, now_unix, Checkable, Game, Library, ScanReport};
use crate::settings::{Settings, ThemeChoice, WindowState};
use crate::theme::{self, Mode};
use crate::webview::BrowserView;
use crate::widgets::Severity;
use crate::worker::{CheckKind, CheckOutcome, CheckRequest, Worker};
use crate::{f95, system, webview};

/// How often watched folders are checked for renames, new folders and removals.
const FOLDER_CHECK: Duration = Duration::from_secs(5);

/// How often Windows settings (accent colour, registry theme fallback) are re-read.
const SYSTEM_POLL: Duration = Duration::from_secs(2);

/// How long a toast notification stays up before it dismisses itself.
const TOAST_DURATION: Duration = Duration::from_secs(5);

/// How often the verification browser (see `webview`) is asked whether its
/// page has got past the Cloudflare challenge yet. Sessions deliberately
/// have no overall deadline: they end when the page is read, when it is
/// hard-blocked, or when the user cancels — a human solving a check may
/// legitimately take longer than any arbitrary cap, and the window (with
/// its Cancel button) always surfaces within `HIDDEN_SHOW_MAX`, so
/// nothing can trap the user invisibly.
const VERIFY_POLL: Duration = Duration::from_millis(500);

/// How long a challenge (Cloudflare interstitial / DuckDuckGo bot-check)
/// must be showing *continuously* in a hidden browser session before the
/// window is shown for the user to solve it. A blocked plain-HTTP request
/// usually means nothing more than "wrong user-agent": the embedded
/// browser's regular profile often loads the page outright, or passes an
/// automatic JavaScript challenge, within this window — and then the
/// session completes without the window ever appearing. Only a challenge
/// that persists this long is actually stuck (see `webview`'s probes).
const CHALLENGE_SHOW_DELAY: Duration = Duration::from_secs(6);

/// Absolute cap on the hidden phase: if a session has neither become
/// ready nor shown for a stuck challenge within this long, show the
/// window anyway. The probe script may never answer (or never classify)
/// while the page is invisible — hidden-page JS can be throttled — and
/// without this cap such a session would sit hidden indefinitely, with
/// the user staring at a blank pane.
const HIDDEN_SHOW_MAX: Duration = Duration::from_secs(12);

/// Whether a hidden session should surface its window at `now`: either a
/// challenge has persisted continuously for `CHALLENGE_SHOW_DELAY`, or
/// the hidden phase has lasted `HIDDEN_SHOW_MAX` regardless of probe
/// answers (the safety valve described there).
fn session_should_show(started: Instant, challenge_since: Option<Instant>, now: Instant) -> bool {
    challenge_since.is_some_and(|since| now.duration_since(since) >= CHALLENGE_SHOW_DELAY)
        || now.duration_since(started) >= HIDDEN_SHOW_MAX
}

/// Setting this environment variable (to anything) opens a demo
/// verification session on a sample thread at startup, so the verification
/// pane can be inspected in the real shell without library setup. The demo
/// session belongs to no game (id 0): it touches nothing persisted, and its
/// outcome is reported by toast. See `start_demo_verify`.
pub(crate) const DEMO_VERIFY_ENV: &str = "Z95_DEMO_VERIFY";

/// Setting this environment variable (to anything) opens the onboarding
/// page at startup over synthetic demo games (see
/// `demo_onboarding_games`), so it can be inspected in the real shell
/// without touching the library: demo actions mutate only the demo list
/// and never persist. Takes precedence over `DEMO_VERIFY_ENV` if both are
/// set (the onboarding page is full-screen).
pub(crate) const DEMO_ONBOARDING_ENV: &str = "Z95_DEMO_ONBOARDING";
const DEMO_VERIFY_URL: &str =
    "https://f95zone.to/threads/a-night-with-yoruichi-v1-0-naughty-narratives.247448/";

/// A transient notification hovering at the top of the window (see
/// `ui::show_toast`). Every user-facing notification (`App::notify`) uses
/// this overlay form, so feedback never pushes the page content around.
#[derive(Clone)]
pub(crate) struct ToastState {
    pub(crate) severity: Severity,
    pub(crate) message: String,
    pub(crate) expires: Instant,
}

impl ToastState {
    /// Fraction of the toast's lifetime remaining at `now` (1 = just shown,
    /// 0 = expired), for its draining bottom-edge bar.
    pub(crate) fn remaining_fraction(&self, now: Instant) -> f32 {
        (self.expires.saturating_duration_since(now).as_secs_f32()
            / TOAST_DURATION.as_secs_f32())
        .clamp(0.0, 1.0)
    }
}

#[derive(Clone, Copy)]
pub(crate) enum DetailAction {
    Save,
    Check,
    FindLink,
    ConfirmLink,
    RejectLink,
    ConfirmVersion,
    ConfirmUpdatedVersion,
    DismissUpdatedVersion,
    Open,
    Forget,
    Close,
}

/// What an in-flight browser session is for (see `crate::webview`): reading
/// one game's *thread page* past Cloudflare's challenge, or reading
/// DuckDuckGo's *search results* past its bot check after the plain HTTP
/// search was blocked (`f95::is_search_blocked_error`). The two differ in
/// where the browser may navigate, what counts as "ready", and what a
/// successful read produces (a thread check result vs. search candidates
/// to verify).
#[derive(Clone)]
pub(crate) enum VerifyKind {
    Thread,
    /// A find-thread-link search for the game named by the session's game
    /// id, searched under this name (the details pane's typed name if there
    /// was one, else the saved name — mirroring the HTTP search).
    Search { name: String, version: String },
}

/// A blocked operation waiting for its turn in the embedded browser (see
/// `poll_results`): a thread check whose page Cloudflare challenged, or a
/// thread-link search DuckDuckGo blocked. Sessions run one at a time;
/// completing (or failing) one starts the next, and cancelling one drops
/// the whole queue.
#[derive(Clone, PartialEq, Eq)]
pub(crate) enum QueuedVerify {
    /// The thread URL is snapshotted at enqueue time: re-reading the
    /// game's current URL when the session starts would silently
    /// retarget it if the user edited the address in between.
    Thread { id: u64, url: String },
    Search {
        id: u64,
        name: String,
        version: String,
    },
}

/// One in-flight browser verification (see `crate::webview`): the embedded
/// browser showing one page, the slots its page-HTML/probe answers land
/// in, and the poll bookkeeping. At most one at a time — the user solves
/// challenges one page at a time, and one solve usually clearances the
/// shared profile for the next. No deadline: it ends on ready, hard
/// block, or cancel (see `VERIFY_POLL`).
pub(crate) struct VerifySession {
    pub(crate) game_id: u64,
    pub(crate) url: String,
    pub(crate) kind: VerifyKind,
    pub(crate) view: BrowserView,
    extracted: Arc<Mutex<Option<String>>>,
    /// Slot for probe answers (`ready` / `blocked` / `challenge` /
    /// `loading`, see `crate::webview`), driving the hidden-first flow.
    probe: Arc<Mutex<Option<String>>>,
    /// Whether the native window has been shown to the user. Sessions
    /// start hidden and are only shown once a challenge has persisted
    /// for `CHALLENGE_SHOW_DELAY` (see `poll_verify`); a session whose
    /// page becomes ready on its own never shows at all. The demo
    /// session starts shown, since inspecting it is its whole point.
    pub(crate) shown: bool,
    /// When the current continuous challenge observation started (reset
    /// whenever the probe stops reporting `challenge`).
    challenge_since: Option<Instant>,
    /// When the session began (the hidden-phase cap keys off this; see
    /// `HIDDEN_SHOW_MAX`).
    started: Instant,
    last_poll: Instant,
}

/// Buffers for the details pane's editable fields, copied from the selected
/// game on selection and written back on Save — and flushed first when a
/// Confirm-link / Confirm-version action commits its own field, so edits
/// typed alongside are never silently stranded in the buffers.
#[derive(Default)]
pub(crate) struct EditBuffers {
    pub(crate) name: String,
    pub(crate) url: String,
    pub(crate) version: String,
}

/// State of the full-screen version-confirmation onboarding page. Opened at
/// launch when unconfirmed, never-asked games exist, and reopenable from
/// Settings over all unconfirmed games (previously skipped ones included,
/// for that showing only). Leaving it unfinished — via the
/// page's "Not now", or by closing the app — simply defers the remaining
/// games to the next launch; only confirming or skipping (per game, or
/// "Skip all") changes their persisted state.
#[derive(Default)]
pub(crate) struct OnboardingState {
    pub(crate) open: bool,
    /// Whether this showing also asks about games skipped on a previous
    /// showing ("Handle all unconfirmed games" in Settings). Session-only:
    /// never persisted, so a showing started this way and then deferred
    /// does not re-ask about skipped games at the next launch — they go
    /// back to being skipped-for-good unless the user asks again.
    pub(crate) include_skipped: bool,
    /// Incremented on every `start`, so the progress bar's animation (keyed
    /// by run) begins each showing from zero instead of sweeping back from
    /// the previous run's final value.
    pub(crate) run_id: u64,
    /// How many games have been confirmed/skipped on the current page showing,
    /// for the progress bar (total = answered + remaining).
    pub(crate) answered: usize,
    /// Games answered on this showing, by id. The queue drops these
    /// unconditionally — in a "handle all" showing (`include_skipped`) a
    /// game skipped *now* must still leave the queue, or Skip appears to
    /// do nothing and the same game is asked again immediately.
    pub(crate) answered_ids: Vec<u64>,
    /// Which game the onboarding form buffers currently belong to (they are
    /// reset whenever the current onboarding game changes).
    pub(crate) current: Option<u64>,
    pub(crate) version: String,
    pub(crate) url: String,
    /// The queue snapshotted when this showing started (see
    /// `snapshot_queue`): derived live on every frame, a background
    /// scan adding/removing a game would reset the form buffers
    /// mid-typing and move the progress denominator. `None` until a
    /// showing snapshots one (tests may derive live).
    pub(crate) snapshot: Option<Vec<u64>>,
    /// Demo-mode games (see `DEMO_ONBOARDING_ENV`): when non-empty, the
    /// onboarding page runs over these synthetic games instead of the
    /// library — actions mutate only this list and never persist, so
    /// inspecting the page cannot touch real library state. Empty in
    /// normal runs.
    pub(crate) demo: Vec<Game>,
}

/// State of the dependency-licenses list in Settings. The filter result is
/// cached and recomputed only when the query changes — the list is
/// virtualized, and filtering every crate per frame was its own lag source.
#[derive(Default)]
pub(crate) struct LicensesState {
    pub(crate) query: String,
    /// Cached filter result for `query` (indices into the embedded crate list).
    pub(crate) filter_cache: Option<String>,
    pub(crate) filtered: Vec<usize>,
    /// Crate currently open in the licenses list (at most one at a time),
    /// expanded in place below its row.
    pub(crate) selected: Option<usize>,
    /// The crate that was open before the current one, still animating closed
    /// while the new one opens (cross-animation), cleared once fully closed.
    pub(crate) prev_open: Option<usize>,
    /// Measured detail heights per crate (keyed by crate index and list width),
    /// for animating the expansion to the right height without laying the
    /// detail out twice.
    pub(crate) detail_heights: HashMap<(usize, u32), f32>,
}

/// The whole application state. Fields are `pub(crate)`: the `ui` module
/// renders from (and asks logic in this module to act on) this state.
pub(crate) struct App {
    pub(crate) library: Library,
    /// Subfolders currently failing game detection and awaiting the
    /// user's confirm/skip decision (see `Library::skipped_folders`),
    /// refreshed by every folder scan for the library page's panel.
    pub(crate) skipped_folders: Vec<PathBuf>,
    pub(crate) worker: Worker,
    /// Checks sent to the worker that have not come back yet.
    pub(crate) pending: usize,
    /// Failed checks in the current batch, reported once the batch finishes.
    pub(crate) batch_failed: usize,
    /// A game in the current batch failed because the version tracker
    /// itself blocked the connection (HTTP 403): the batch summary names
    /// that reason instead of a bare failure count.
    pub(crate) batch_tracker_blocked: bool,
    /// Games whose thread checks finished since the last batch summary.
    /// The summary's update count is scoped to these, so checking one
    /// up-to-date game does not toast about another game's update.
    pub(crate) checked_since_summary: Vec<u64>,
    /// Identity of the in-flight batch ("Check confirmed" sweep): the game
    /// ids it was submitted for. Empty = no batch. The batch summary fires
    /// when every id here has finished (success in
    /// `checked_since_summary`, failure in `batch_failed`, or resolution
    /// of a browser escalation in `batch_deferred`) — keyed by this set,
    /// *not* by the shared `pending` counter, which single checks and
    /// find-link searches also move (an interleaved find-link used to be
    /// able to swallow a batch summary entirely).
    pub(crate) batch_ids: Vec<u64>,
    /// Batch games whose check escalated to a browser verification: not
    /// yet finished (the summary must wait for their verify outcome)
    /// and not yet failed. Resolved by `resolve_deferred_verify`.
    pub(crate) batch_deferred: Vec<u64>,
    /// When the window placement last changed on screen and still needs
    /// persisting (debounced save in `logic`; see `capture_window`).
    /// Replaces the old save-in-`Drop`, which wrote to the real user
    /// config even when an `App` was dropped during tests.
    pub(crate) window_dirty_since: Option<Instant>,
    pub(crate) settings: Settings,
    pub(crate) window: WindowState,
    pub(crate) system_dark: bool,
    /// The light or dark mode in use, resolved from the theme setting.
    pub(crate) mode: Mode,
    /// The Windows accent colour, when one can be read.
    pub(crate) accent: Option<Color32>,
    pub(crate) system_checked: Option<Instant>,
    pub(crate) folders_checked: Option<Instant>,
    /// The (mode, accent) combination the visuals were last applied for.
    pub(crate) applied: Option<(Mode, Color32)>,
    /// Clear colour for the window: always the opaque page colour, so resizes and
    /// maximises never flash a wrong-coloured frame.
    pub(crate) clear: [f32; 4],
    /// Row the pointer was over last frame, used to paint its hover fill this frame
    /// (a row's rect is only known after it has been laid out).
    pub(crate) row_hover: Option<u64>,
    pub(crate) settings_open: bool,
    pub(crate) onboarding: OnboardingState,
    pub(crate) licenses: LicensesState,
    /// None means "All games".
    pub(crate) selected_folder: Option<PathBuf>,
    pub(crate) selected: Option<u64>,
    /// Whether the central pane shows the tracked-games tab (the list
    /// of non-installed games) instead of the installed library.
    /// Mutually exclusive with the installed-game selection in effect:
    /// selecting an installed game (or a folder filter, or Settings)
    /// leaves the tab; opening the tab clears the installed selection.
    pub(crate) show_tracked: bool,
    /// The watch-list entry selected *within* the tracked tab (its
    /// details pane on the right), if any. Mutually exclusive with
    /// `selected`: an installed game and a tracked entry are never
    /// both selected (selecting either kind clears the other).
    pub(crate) selected_tracked: Option<u64>,
    /// Whether the tracked tab's "track a game" form is open, and its
    /// field buffers (kept across frames like the details pane's edits).
    pub(crate) watch_add_open: bool,
    pub(crate) watch_add_name: String,
    pub(crate) watch_add_url: String,
    pub(crate) edit: EditBuffers,
    pub(crate) search: String,
    pub(crate) toast: Option<ToastState>,
    /// Whether the updates-available table above the game list is collapsed
    /// to just its heading (session state, toggled by clicking the heading).
    pub(crate) updates_collapsed: bool,
    /// Whether the WebView2 Runtime is installed (checked once at startup;
    /// see `webview::runtime_available`). When false blocked checks/searches
    /// simply keep their plain HTTP error — never an install prompt:
    /// tracked-version checks do not need a browser at all.
    pub(crate) webview2_available: bool,
    /// Handle to the root window for creating embedded views in it (see
    /// `webview::BrowserView::create`); captured at startup.
    pub(crate) embedded_views: Option<eframe::EmbeddedViews>,
    /// The in-flight browser verification, if any (see `VerifySession`).
    pub(crate) verify: Option<VerifySession>,
    /// Blocked checks/searches waiting for the browser, in the order they
    /// were blocked (see `QueuedVerify`). Drained automatically by
    /// `poll_verify` whenever no session is active.
    pub(crate) verify_queue: VecDeque<QueuedVerify>,
    /// Set when the user cancels a browser session: no further automatic
    /// browser sessions are opened (and the queue is dropped) until the
    /// user next initiates a check or search themselves.
    pub(crate) auto_verify_suppressed: bool,
    /// Thread-index build state (see `start_thread_index_build`): whether
    /// the worker's `EnsureThreadIndex` job is in flight, whether an index
    /// is usable this run, and the failure to show instead of silently
    /// falling back. `thread_index_dismissed` hides the build/error screen
    /// after "Continue without index" (the job may still be running; its
    /// outcome then only updates ready/error, never re-opens the screen).
    pub(crate) thread_index_building: bool,
    pub(crate) thread_index_ready: bool,
    pub(crate) thread_index_error: Option<String>,
    pub(crate) thread_index_dismissed: bool,
}

/// Games the onboarding prompt still needs to ask about: version not confirmed
/// and not previously skipped (a skipped game is never asked again). In library
/// order, so the prompt works through them alphabetically.
pub(crate) fn onboarding_candidates(games: &[Game]) -> Vec<u64> {
    onboarding_candidates_for(games, false)
}

/// The games an onboarding showing asks about: every unconfirmed game, plus
/// — only when the user explicitly asked to handle *all* unconfirmed games
/// (`include_skipped`, from Settings) — the ones skipped on a previous
/// showing. The automatic launch showing never includes skipped games.
pub(crate) fn onboarding_candidates_for(games: &[Game], include_skipped: bool) -> Vec<u64> {
    games
        .iter()
        .filter(|g| !g.version_confirmed && (include_skipped || !g.onboarding_skipped))
        .map(|g| g.id)
        .collect()
}

impl OnboardingState {
    /// Opens a fresh onboarding showing: progress and form buffers reset,
    /// and `include_skipped` decides whether previously skipped games are
    /// asked about again this time (see `onboarding_candidates_for`).
    pub(crate) fn start(&mut self, include_skipped: bool) {
        self.open = true;
        self.include_skipped = include_skipped;
        self.run_id = self.run_id.wrapping_add(1);
        self.answered = 0;
        self.answered_ids.clear();
        self.current = None;
        // The buffers its doc promises reset: a showing after a previous
        // one must not inherit the last game's typed version/URL.
        self.version.clear();
        self.url.clear();
        self.snapshot = None;
    }

    /// Snapshots the queue for this showing (see `snapshot`): callers that
    /// open a showing pass the queue derived at that moment.
    pub(crate) fn snapshot_queue(&mut self, library_games: &[Game]) {
        let queue = if self.demo.is_empty() {
            onboarding_candidates_for(library_games, self.include_skipped)
        } else {
            onboarding_candidates_for(&self.demo, self.include_skipped)
        };
        self.snapshot = Some(queue);
    }

    /// The queue this showing works through (see
    /// `onboarding_candidates_for`): the snapshot taken at `start` when
    /// there is one, else derived live from the demo games in demo mode,
    /// else the library's.
    pub(crate) fn queue(&self, library_games: &[Game]) -> Vec<u64> {
        let source: &[Game] = if self.demo.is_empty() {
            library_games
        } else {
            &self.demo
        };
        if let Some(snapshot) = &self.snapshot {
            // Frozen membership (a scan mid-showing adds/removes nobody),
            // live progress: games answered since the snapshot drop out.
            return snapshot
                .iter()
                .copied()
                .filter(|id| {
                    !self.answered_ids.contains(id)
                        && source.iter().any(|g| {
                            g.id == *id
                                && !g.version_confirmed
                                && (self.include_skipped || !g.onboarding_skipped)
                        })
                })
                .collect();
        }
        onboarding_candidates_for(source, self.include_skipped)
            .into_iter()
            .filter(|id| !self.answered_ids.contains(id))
            .collect()
    }

    /// Closes this showing, clearing demo games too: demo ids must not
    /// stay resolvable for the rest of the session (they previously
    /// shadowed real games whenever demo mode had been entered).
    pub(crate) fn close(&mut self) {
        self.open = false;
        self.demo.clear();
        self.snapshot = None;
        self.current = None;
        self.answered_ids.clear();
    }
}

/// Synthetic games for the onboarding demo mode (see `DEMO_ONBOARDING_ENV`):
/// three unconfirmed, unskipped candidates in the shapes the page must
/// handle — a guessed version with a thread link, neither, and a guessed
/// version awaiting a link. They live only in `OnboardingState::demo` for
/// the session and are never persisted or written to the library file.
pub(crate) fn demo_onboarding_games() -> Vec<Game> {
    let demo = |id: u64, name: &str, version: &str, thread_url: &str| Game {
        id,
        name: name.to_string(),
        folder: PathBuf::from("demo-games").join(name.to_lowercase().replace(' ', "-")),
        created: None,
        thread_url: thread_url.to_string(),
        thread_title: String::new(),
        installed_version: version.to_string(),
        latest_version: None,
        last_checked: None,
        version_confirmed: false,
        onboarding_skipped: false,
        folder_fingerprint: String::new(),
        update_suspected: false,
        busy: false,
        finding_link: false,
        pending_search_name: None,
        pending_search_version: None,
        pending_thread_url: None,
        pending_thread_title: None,
        error: None,
    };
    vec![
        // The thread address is a fictitious F95Zone-shaped placeholder:
        // the demo never fetches or opens it, it only fills the form field
        // and exercises URL validation like a real stored link would.
        // Ids come from the top of the u64 space: real libraries allocate
        // small sequential ids, and colliding with them (1, 2, 3) made
        // demo games shadow / be shadowed by real ones in id lookups.
        demo(
            u64::MAX,
            "Demo Game One",
            "v0.6",
            "https://f95zone.to/threads/demo-game-one.12345/",
        ),
        demo(u64::MAX - 1, "Demo Game Two", "", ""),
        demo(u64::MAX - 2, "Demo Game Three", "1.2.3", ""),
    ]
}

/// Resolves the theme setting to a light or dark mode.
fn mode_for(theme: ThemeChoice, system_dark: bool) -> Mode {
    let dark = match theme {
        ThemeChoice::System => system_dark,
        ThemeChoice::Light => false,
        ThemeChoice::Dark => true,
    };
    if dark {
        Mode::Dark
    } else {
        Mode::Light
    }
}

impl App {
    /// Test construction: the full state with no config/env/folder access
    /// (unlike `new`, which loads the real user config and scans real
    /// folders). Dropping the result is safe — nothing writes on drop.
    #[cfg(test)]
    pub(crate) fn test_app(library: Library) -> Self {
        Self {
            library,
            skipped_folders: Vec::new(),
            worker: Worker::spawn(theme::test_context(Mode::Dark)),
            pending: 0,
            batch_failed: 0,
            batch_tracker_blocked: false,
            checked_since_summary: Vec::new(),
            batch_ids: Vec::new(),
            batch_deferred: Vec::new(),
            window_dirty_since: None,
            settings: Settings::default(),
            window: WindowState::default(),
            system_dark: true,
            mode: Mode::Dark,
            accent: None,
            system_checked: None,
            folders_checked: None,
            applied: None,
            clear: [0.0; 4],
            row_hover: None,
            onboarding: OnboardingState::default(),
            licenses: LicensesState::default(),
            settings_open: false,
            selected_folder: None,
            show_tracked: false,
            selected_tracked: None,
            watch_add_open: false,
            watch_add_name: String::new(),
            watch_add_url: String::new(),
            selected: None,
            edit: EditBuffers::default(),
            search: String::new(),
            toast: None,
            updates_collapsed: false,
            webview2_available: false,
            embedded_views: None,
            verify: None,
            verify_queue: Default::default(),
            auto_verify_suppressed: false,
            thread_index_building: false,
            thread_index_ready: false,
            thread_index_error: None,
            thread_index_dismissed: false,
        }
    }

    pub(crate) fn new(cc: &eframe::CreationContext<'_>) -> Self {
        egui_extras::install_image_loaders(&cc.egui_ctx);
        theme::install_fonts(&cc.egui_ctx);
        // The window frame is custom-drawn, so egui must not try to sync a native
        // window theme (title bar colours) behind the app's back.
        cc.egui_ctx
            .options_mut(|options| options.sync_window_theme = false);

        let settings = Settings::load();
        let system_dark = system::apps_use_dark();
        let mode = mode_for(settings.theme, system_dark);

        let mut app = Self {
            library: Library::load(),
            skipped_folders: Vec::new(),
            worker: Worker::spawn(cc.egui_ctx.clone()),
            pending: 0,
            batch_failed: 0,
            batch_tracker_blocked: false,
            checked_since_summary: Vec::new(),
            batch_ids: Vec::new(),
            batch_deferred: Vec::new(),
            window_dirty_since: None,
            settings,
            window: WindowState::load(),
            system_dark,
            mode,
            accent: system::accent_color(),
            system_checked: Some(Instant::now()),
            folders_checked: Some(Instant::now()),
            applied: None,
            clear: [0.0; 4],
            row_hover: None,
            onboarding: OnboardingState::default(),
            licenses: LicensesState::default(),
            settings_open: false,
            selected_folder: None,
            show_tracked: false,
            selected_tracked: None,
            watch_add_open: false,
            watch_add_name: String::new(),
            watch_add_url: String::new(),
            selected: None,
            edit: EditBuffers::default(),
            search: String::new(),
            toast: None,
            updates_collapsed: false,
            webview2_available: webview::runtime_available(),
            embedded_views: Some(cc.embedded_views().clone()),
            verify: None,
            verify_queue: Default::default(),
            auto_verify_suppressed: false,
            thread_index_building: false,
            thread_index_ready: false,
            thread_index_error: None,
            thread_index_dismissed: false,
        };
        // Picks up folders renamed or added while the app was closed.
        app.sync_folders();
        // Manual UI inspection aids (see `DEMO_VERIFY_ENV` /
        // `DEMO_ONBOARDING_ENV`): demo modes show on startup instead of the
        // real onboarding question, and the onboarding demo wins over the
        // verification demo if both are set (it is full-screen).
        // Demo modes are developer inspection aids only: in release
        // builds these env vars are inert (a shared-profile env var must
        // not navigate the real browser profile to a real thread, or
        // open a fake onboarding over real games, on a shipped binary).
        let demo_onboarding =
            cfg!(debug_assertions) && std::env::var_os(DEMO_ONBOARDING_ENV).is_some();
        let demo_verify = cfg!(debug_assertions) && std::env::var_os(DEMO_VERIFY_ENV).is_some();
        if demo_onboarding {
            app.onboarding.demo = demo_onboarding_games();
            app.onboarding.open = true;
            app.onboarding.snapshot_queue(&app.library.games.clone());
        } else if !onboarding_candidates(&app.library.games).is_empty() && !demo_verify {
            // Ask once about every game whose version was never confirmed
            // or skipped.
            app.onboarding.open = true;
            app.onboarding.snapshot_queue(&app.library.games.clone());
            // Build the thread index up front, behind its own screen, so
            // the first "Find thread link" is not the moment it stalls.
            app.start_thread_index_build();
        }
        if demo_verify && !demo_onboarding {
            app.start_demo_verify();
        }
        app
    }

    /// The accent colour in use: the Windows accent when enabled and available, else F95 red.
    fn effective_accent(&self) -> Color32 {
        match (self.settings.use_accent, self.accent) {
            (true, Some(colour)) => colour,
            _ => theme::f95_red(),
        }
    }

    /// Re-reads the Windows accent colour at a slow cadence, follows system light/dark
    /// (from egui's reported system theme when available, else the registry), and
    /// resolves the mode in use.
    fn refresh_system(&mut self, ctx: &egui::Context) {
        // egui/winit reports the system theme every frame; prefer it so following the
        // system reacts immediately, and fall back to polling the registry.
        let reported = ctx.input(|i| i.raw.system_theme);
        if let Some(theme) = reported {
            self.system_dark = theme == egui::Theme::Dark;
        }

        let due = self
            .system_checked
            .is_none_or(|t| t.elapsed() >= SYSTEM_POLL);
        if due {
            self.system_checked = Some(Instant::now());
            self.accent = system::accent_color();
            if reported.is_none() {
                self.system_dark = system::apps_use_dark();
            }
        }

        self.mode = mode_for(self.settings.theme, self.system_dark);
    }

    /// Applies visuals for the current mode and accent. The clear colour matches the
    /// page colour, so an opaque window never flashes on resize.
    fn apply_theme(&mut self, ctx: &egui::Context, accent: Color32) {
        theme::apply(ctx, self.mode, accent);
        self.clear = theme::palette(self.mode, accent)
            .layer
            .to_normalized_gamma_f32();
    }

    /// Records the window placement while it is normal (not maximised or minimised).
    fn capture_window(&mut self, ctx: &egui::Context) {
        let (outer, inner, maximized, minimized) = ctx.input(|i| {
            let v = i.viewport();
            (
                v.outer_rect,
                v.inner_rect,
                v.maximized.unwrap_or(false),
                v.minimized.unwrap_or(false),
            )
        });

        let previous = self.window;
        self.window.maximized = maximized;
        if !maximized && !minimized {
            if let Some(rect) = inner {
                self.window.width = rect.width();
                self.window.height = rect.height();
            }
            if let Some(rect) = outer {
                self.window.x = Some(rect.min.x);
                self.window.y = Some(rect.min.y);
            }
        }
        // Persist placement from here (debounced in `logic`), not from
        // `Drop`: IO in Drop meant merely dropping an `App` in a test
        // wrote window state to the developer's real config, which tests
        // dodged with `mem::forget`. Mark dirty on any real change; the
        // debounced flush also covers a close requested right after.
        let changed = self.window.x != previous.x
            || self.window.y != previous.y
            || self.window.width != previous.width
            || self.window.height != previous.height
            || self.window.maximized != previous.maximized;
        if changed && self.window_dirty_since.is_none() {
            self.window_dirty_since = Some(Instant::now());
        }
    }

    /// Flushes a debounced window-placement save (see `capture_window`):
    /// after the placement has been stable for a moment, or immediately
    /// when a close is requested.
    fn flush_window_save(&mut self, ctx: &egui::Context) {
        let Some(dirty_since) = self.window_dirty_since else {
            return;
        };
        let closing = ctx.input(|i| i.viewport().close_requested());
        if closing || dirty_since.elapsed() >= Duration::from_millis(750) {
            let _ = self.window.save();
            self.window_dirty_since = None;
        }
    }

    /// Shows a transient notification. All notifications go through the
    /// toast overlay (`ui::show_toast`): it hovers at the top of the window
    /// and dismisses itself after `TOAST_DURATION`, so feedback never
    /// pushes the page content (and the game list) around as an in-flow
    /// banner used to.
    ///
    /// Notification policy — keep new outcomes consistent with it:
    /// - Multi-game/batch completions and library-wide reports (scan
    ///   results, batch-check summaries): toast, once, at completion.
    /// - Single-game failures: set `game.error` (row status, details-pane
    ///   and onboarding-form text) instead of toasting — the toast would
    ///   only duplicate it and then vanish.
    /// - Single-game completions: toast only when the result isn't
    ///   otherwise visible where the user is looking (a save, a confirmed
    ///   link/version in the persistent details pane, a found-link
    ///   suggestion). Stay silent when the UI change itself is the
    ///   feedback (selection, theme/accent, wizard progression in
    ///   onboarding, an external app opening).
    /// - Form validation failures: both — toast here and `game.error`, so
    ///   the reason persists in the form after the toast fades (see
    ///   `save_edit`).
    pub(crate) fn notify(&mut self, severity: Severity, message: impl Into<String>) {
        self.notify_toast(severity, message);
    }

    pub(crate) fn notify_toast(&mut self, severity: Severity, message: impl Into<String>) {
        // A live error toast is never overwritten by a lesser-severity
        // notification in the same breath: save failures used to vanish
        // instantly, replaced by the success/summary toast queued right
        // behind them (call ordering differed per path). Equal-or-higher
        // severity still replaces, so a fresh error always surfaces.
        fn rank(severity: Severity) -> u8 {
            match severity {
                Severity::Error => 3,
                Severity::Warning => 2,
                Severity::Success | Severity::Info => 1,
            }
        }
        if let Some(existing) = &self.toast
            && existing.expires > Instant::now()
            && rank(severity) < rank(existing.severity)
        {
            return;
        }
        self.toast = Some(ToastState {
            severity,
            message: message.into(),
            expires: Instant::now() + TOAST_DURATION,
        });
    }

    pub(crate) fn persist(&mut self) {
        if let Err(e) = self.library.save() {
            self.notify(Severity::Error, format!("Could not save library: {e}"));
        }
    }

    pub(crate) fn save_settings(&mut self) {
        if let Err(e) = self.settings.save() {
            self.notify(Severity::Error, format!("Could not save settings: {e}"));
        }
    }

    /// Scans the watched folders and tells the user about renames and new games. A renamed
    /// folder updates its existing entry rather than adding a new one.
    fn sync_folders(&mut self) -> ScanReport {
        let report = self.library.scan();
        // The library page's skipped-folders panel keys off this: refresh
        // on every scan, including unchanged ones (a folder can stop
        // being skipped by disappearing, which no report field covers).
        self.skipped_folders = self.library.skipped_folders();

        // A game that was just removed (its folder no longer exists) can't stay selected.
        if let Some(id) = self.selected
            && !self.library.games.iter().any(|g| g.id == id) {
                self.selected = None;
            }
        // Same for a tracked entry (promoted/removed elsewhere this
        // session): its page must not outlive it.
        if let Some(id) = self.selected_tracked
            && !self.library.watchlist.iter().any(|g| g.id == id) {
                self.selected_tracked = None;
            }

        if report.changed() {
            let mut parts: Vec<String> = report
                .renamed
                .iter()
                .map(|(old, new)| format!("Renamed \"{old}\" to \"{new}\""))
                .collect();
            if report.added > 0 {
                parts.push(format!(
                    "Found new {}",
                    counted(report.added, "game folder", "game folders")
                ));
            }
            if !report.removed.is_empty() {
                let names = report.removed.join(", ");
                parts.push(format!(
                    "Removed {} whose folders no longer exist: {names}",
                    counted(report.removed.len(), "game", "games")
                ));
            }
            if !report.updated.is_empty() {
                let names = report.updated.join(", ");
                parts.push(format!(
                    "{} changed on disk: {names} — confirm the installed version in its details if it was updated",
                    counted(report.updated.len(), "game", "games")
                ));
            }
            if !report.skipped.is_empty() {
                let names = report.skipped.join(", ");
                parts.push(format!(
                    "Skipped {} that {} look like games: {names}",
                    counted(report.skipped.len(), "folder", "folders"),
                    if report.skipped.len() == 1 { "doesn't" } else { "don't" }
                ));
            }
            self.notify(Severity::Info, parts.join(". "));
            self.persist();
        }
        report
    }

    /// The user confirmed a skipped folder really is a game: force-admit
    /// it (persisted, so detection needn't agree ever again) and scan it in.
    pub(crate) fn add_skipped_as_game(&mut self, path: &Path) {
        self.library.force_game_folder(path);
        let report = self.library.scan();
        self.skipped_folders = self.library.skipped_folders();
        self.persist();
        let name = path
            .file_name()
            .map(|n| crate::model::sanitize(&n.to_string_lossy()))
            .unwrap_or_else(|| path.display().to_string());
        if report.added > 0 {
            self.notify(Severity::Success, format!("Added \"{name}\" as a game"));
        } else {
            self.notify(Severity::Warning, format!("\"{name}\" couldn't be found to add"));
        }
    }

    /// The user confirmed a skipped folder is not a game they want
    /// tracked: ignore it permanently (same mechanism as forgetting a
    /// game folder) so it stops being offered.
    pub(crate) fn dismiss_skipped_folder(&mut self, path: &Path) {
        self.library.ignore_folder(path);
        self.skipped_folders.retain(|p| p != path);
        self.persist();
        let name = path
            .file_name()
            .map(|n| crate::model::sanitize(&n.to_string_lossy()))
            .unwrap_or_else(|| path.display().to_string());
        self.notify(Severity::Info, format!("\"{name}\" will be skipped from now on"));
    }

    pub(crate) fn add_folder(&mut self) {
        let Some(path) = rfd::FileDialog::new()
            .set_title("Choose a folder that contains your game folders")
            .pick_folder()
        else {
            return;
        };

        let report = self.library.add_folder(path);
        self.skipped_folders = self.library.skipped_folders();
        let mut message = format!(
            "Folder added. {} found.",
            counted(report.added, "new game", "new games")
        );
        if !report.skipped.is_empty() {
            message.push_str(&format!(
                " Skipped {} that {} look like games: {}",
                counted(report.skipped.len(), "folder", "folders"),
                if report.skipped.len() == 1 { "doesn't" } else { "don't" },
                report.skipped.join(", ")
            ));
        }
        self.notify(Severity::Success, message);
        self.persist();
    }

    pub(crate) fn rescan(&mut self) {
        let report = self.sync_folders();
        if !report.changed() {
            self.notify(Severity::Info, "No changes found in the watched folders");
        }
    }

    /// The entry (installed game or watch-list entry) with this id, for
    /// the shared check/search plumbing. Ids are unique across both
    /// lists (see `Library::next_id`).
    fn checkable_mut(&mut self, id: u64) -> Option<&mut (dyn Checkable + '_)> {
        if let Some(game) = self.library.games.iter_mut().find(|g| g.id == id) {
            return Some(game);
        }
        self.library
            .watchlist
            .iter_mut()
            .find(|g| g.id == id)
            .map(|g| g as &mut dyn Checkable)
    }

    fn checkable(&self, id: u64) -> Option<&(dyn Checkable + '_)> {
        if let Some(game) = self.library.games.iter().find(|g| g.id == id) {
            return Some(game);
        }
        self.library
            .watchlist
            .iter()
            .find(|g| g.id == id)
            .map(|g| g as &dyn Checkable)
    }

    /// The display name of either entry kind with this id.
    fn entry_name(&self, id: u64) -> String {
        self.checkable(id)
            .map(|entry| entry.check_name().to_string())
            .unwrap_or_default()
    }

    pub(crate) fn select(&mut self, id: u64) {
        self.selected = Some(id);
        self.selected_tracked = None;
        self.show_tracked = false;
        if let Some(game) = self.library.games.iter().find(|g| g.id == id) {
            self.edit.name = game.name.clone();
            self.edit.url = game.thread_url.clone();
            self.edit.version = game.installed_version.clone();
        }
    }

    /// Opens the tracked-games tab (the sidebar's single "Tracked
    /// games" entry below the watched folders): the central pane lists
    /// every non-installed game being followed. Any entry selected
    /// before stays selected in its details pane; the installed-game
    /// selection and folder filter clear.
    pub(crate) fn select_tracked_tab(&mut self) {
        self.show_tracked = true;
        self.selected = None;
        self.selected_folder = None;
        self.settings_open = false;
    }

    /// Selects a watch-list entry within the tracked tab: the entry
    /// shows in the tab's details pane (see `ui::watchlist`), the tab
    /// opens if it was not showing, and the shared edit buffers take
    /// the entry's name/URL/current version.
    pub(crate) fn select_tracked(&mut self, id: u64) {
        self.selected_tracked = Some(id);
        self.show_tracked = true;
        self.selected = None;
        self.selected_folder = None;
        self.settings_open = false;
        if let Some(entry) = self.library.watchlist.iter().find(|g| g.id == id) {
            self.edit.name = entry.name.clone();
            self.edit.url = entry.thread_url.clone();
            self.edit.version = entry.current_version.clone();
        }
    }

    /// Adds a watch-list entry from the tracked tab's form. The name is
    /// required; the URL is optional but must be an F95Zone thread when
    /// given. A thread already tracked — or already installed as a
    /// normal game — is refused so the same thread cannot sit in both
    /// lists. On success the new entry is selected (its details open).
    /// Returns whether the entry was added.
    pub(crate) fn add_tracked(&mut self, name: &str, raw_url: &str) -> bool {
        let name = name.trim();
        if name.is_empty() {
            self.notify(Severity::Warning, "Give the tracked game a name first");
            return false;
        }
        let raw_url = raw_url.trim();
        let url = if raw_url.is_empty() {
            String::new()
        } else {
            match f95::normalize_thread_url(raw_url) {
                Some(u) => u,
                None => {
                    self.notify(
                        Severity::Error,
                        "That doesn't look like an F95Zone thread URL \
                         (https://f95zone.to/threads/...) — leave it empty to find the link later",
                    );
                    return false;
                }
            }
        };
        if !url.is_empty() {
            // Stored addresses are already canonical, but a hand-edited
            // library file might not be — normalise both sides.
            let same_thread = |stored: &str| {
                !stored.is_empty()
                    && f95::normalize_thread_url(stored).is_some_and(|u| u == url)
            };
            let known = self.library.games.iter().any(|g| same_thread(&g.thread_url))
                || self
                    .library
                    .watchlist
                    .iter()
                    .any(|g| same_thread(&g.thread_url));
            if known {
                self.notify(
                    Severity::Warning,
                    "That thread is already in your library or watch list",
                );
                return false;
            }
        } else if self
            .library
            .watchlist
            .iter()
            .any(|g| g.thread_url.is_empty() && g.name.eq_ignore_ascii_case(name))
        {
            self.notify(
                Severity::Warning,
                format!("\"{name}\" is already on your watch list"),
            );
            return false;
        }
        let id = self.library.add_watchlist_entry(name.to_string(), url);
        self.watch_add_open = false;
        self.watch_add_name.clear();
        self.watch_add_url.clear();
        self.select_tracked(id);
        self.notify(
            Severity::Success,
            format!("Now tracking \"{name}\" — Z95 will watch its thread for new versions"),
        );
        self.persist();
        true
    }

    /// Writes the tracked page's buffers (name, thread URL, current
    /// version) to the entry. The tracked twin of `save_edit`, minus
    /// the installed-version confirmation semantics: setting a current
    /// version is what enables update detection for the entry.
    /// Returns false on a validation refusal (the reason is left on
    /// the entry's error and toasted).
    pub(crate) fn save_tracked_edit(&mut self, id: u64) -> bool {
        let raw_url = self.edit.url.trim().to_string();
        let url = if raw_url.is_empty() {
            String::new()
        } else {
            match f95::normalize_thread_url(&raw_url) {
                Some(u) => u,
                None => {
                    let message = "That doesn't look like an F95Zone thread URL (https://f95zone.to/threads/...)";
                    if let Some(entry) = self.library.watchlist.iter_mut().find(|g| g.id == id) {
                        entry.error = Some(message.into());
                    }
                    self.notify(Severity::Error, message);
                    return false;
                }
            }
        };
        let name = self.edit.name.trim().to_string();
        if name.is_empty() {
            let message = "Give the game a name first";
            if let Some(entry) = self.library.watchlist.iter_mut().find(|g| g.id == id) {
                entry.error = Some(message.into());
            }
            self.notify(Severity::Error, message);
            return false;
        }
        let Some(entry) = self.library.watchlist.iter_mut().find(|g| g.id == id) else {
            return false;
        };
        if url != entry.thread_url {
            entry.error = None;
        }
        entry.name = name;
        entry.thread_url = url;
        entry.current_version = self.edit.version.trim().to_string();
        if self.selected_tracked == Some(id)
            && let Some(entry) = self.library.watchlist.iter().find(|g| g.id == id)
        {
            self.edit.name = entry.name.clone();
            self.edit.url = entry.thread_url.clone();
            self.edit.version = entry.current_version.clone();
        }
        self.library.watchlist.sort_by_key(|a| a.name.to_lowercase());
        self.notify(Severity::Success, "Changes saved");
        self.persist();
        true
    }

    /// Stops tracking an entry: the watch-list twin of forgetting an
    /// installed game, minus the ignored-folder bookkeeping (there is
    /// no folder a rescan could re-admit).
    pub(crate) fn remove_tracked(&mut self, id: u64) {
        let name = self.entry_name(id);
        self.library.forget_watchlist_entry(id);
        if self.selected_tracked == Some(id) {
            self.selected_tracked = None;
        }
        self.notify(Severity::Info, format!("Stopped tracking \"{name}\""));
        self.persist();
    }

    /// Promotes a watch-list entry to an installed game: the user picks
    /// the actual game folder, the entry keeps its id and thread data
    /// (see `Library::promote_watchlist_entry`), and the new installed
    /// game is selected with its guessed version unconfirmed — the
    /// details pane (and the next launch's onboarding) asks about it
    /// like any other newly found game. Cancelling the picker is a
    /// silent no-op.
    pub(crate) fn promote_tracked(&mut self, id: u64) {
        let Some(path) = rfd::FileDialog::new()
            .set_title("Choose the installed game folder")
            .pick_folder()
        else {
            return;
        };
        match self.library.promote_watchlist_entry(id, &path) {
            Some(promoted_id) => {
                self.selected_tracked = None;
                self.select(promoted_id);
                let name = self.entry_name(promoted_id);
                self.notify(
                    Severity::Success,
                    format!("\"{name}\" is now an installed game — confirm its installed version in its details"),
                );
                self.persist();
            }
            None => {
                // The entry still exists but promotion refused: an
                // installed game already sits at the picked folder.
                if self.library.watchlist.iter().any(|g| g.id == id) {
                    self.notify(
                        Severity::Warning,
                        "An installed game already uses that folder — pick the game folder itself, or remove the installed entry first",
                    );
                }
            }
        }
    }

    /// Shared submit tail of `check_game` / `find_thread_link`: queue the
    /// request and count it pending. Callers validate first and set their
    /// busy flag (`busy` / `finding_link`) and clear `error` on the game —
    /// that needs the borrow they already hold, so it stays with them.
    /// Returns false (and does *not* count pending) when the worker is
    /// gone: the caller must then roll its busy flag back and report the
    /// failure on the game, or the game would show "Checking…" forever
    /// waiting for a response that can never come.
    fn submit_check(&mut self, kind: CheckKind) -> bool {
        match self.worker.submit(CheckRequest { kind }) {
            Ok(()) => {
                self.pending += 1;
                true
            }
            Err(_) => false,
        }
    }

    /// Rolls back a game's in-flight flags after a failed worker submit
    /// and records why on the game itself.
    fn fail_submit(&mut self, id: u64) {
        if let Some(entry) = self.checkable_mut(id) {
            entry.set_check_busy(false);
            entry.set_check_finding_link(false);
            let _ = entry.take_pending_search_name();
            let _ = entry.take_pending_search_version();
            entry.set_check_error(Some(
                "the background worker is no longer running — restart Z95 to check again".into(),
            ));
        }
    }

    /// Validates that a thread check may be sent for `id` and, when it may,
    /// marks the game busy (clearing its error) and returns the normalized
    /// thread URL to fetch. On any refusal the reason is left in the game's
    /// `error` (except when the game is already busy) and None is returned.
    /// Shared by the single-game check and the batch sweep.
    fn prepare_thread_check(&mut self, id: u64) -> Option<String> {
        let entry = self.checkable_mut(id)?;
        if entry.check_busy() {
            return None;
        }
        if entry.check_thread_url().is_empty() {
            entry.set_check_error(Some("Set an F95Zone thread URL first".into()));
            return None;
        }
        // Check the stored address again, in case the library file was edited by hand.
        let Some(url) = f95::normalize_thread_url(entry.check_thread_url()) else {
            entry.set_check_error(Some(
                "The thread URL must be an F95Zone thread address".into(),
            ));
            return None;
        };
        // An installed game whose onboarding prompt was skipped is not
        // fetched at all until its version is manually added and
        // confirmed (`check_paused` is always false for tracked entries).
        if entry.check_paused() {
            entry.set_check_error(Some(
                "Checks are paused for this game until its installed version is added and confirmed"
                    .into(),
            ));
            return None;
        }

        entry.set_check_busy(true);
        entry.set_check_error(None);
        Some(url)
    }

    pub(crate) fn check_game(&mut self, id: u64) -> bool {
        let Some(url) = self.prepare_thread_check(id) else {
            return false;
        };
        // The user initiated this themselves: any earlier cancel's
        // suppression of automatic browser sessions no longer applies.
        self.auto_verify_suppressed = false;
        let sent = self.submit_check(CheckKind::Thread { id, url });
        if !sent {
            self.fail_submit(id);
        }
        sent
    }

    /// Opens the verification browser on a game's thread page (see
    /// `crate::webview`) for a queued blocked check (see
    /// `start_next_queued_verify`): an invalid address lands in the game's
    /// error plus a toast and opens nothing.
    pub(crate) fn start_verify_url(&mut self, id: u64, url: &str) {
        if self.verify.is_some() || !self.webview2_available {
            return;
        }
        let normalized = {
            let Some(entry) = self.checkable_mut(id) else {
                return;
            };
            if entry.check_busy() || entry.check_finding_link() {
                return;
            }
            let Some(normalized) = f95::normalize_thread_url(url) else {
                let message = "That doesn't look like an F95Zone thread URL — fix it or clear it to continue";
                entry.set_check_error(Some(message.into()));
                self.notify(Severity::Error, message);
                return;
            };
            normalized
        };
        self.begin_verify(id, normalized, VerifyKind::Thread);
    }

    /// Opens the embedded browser on the DuckDuckGo search page for `name`
    /// (see `crate::webview`) for a queued blocked search (see
    /// `start_next_queued_verify`): the user passes DuckDuckGo's bot check
    /// there if one is shown, `poll_verify` reads the results page back,
    /// and the candidates are verified and suggested exactly like an HTTP
    /// search's — the search the user started simply continues, with no
    /// manual navigation. The game's blocked-search error is left in
    /// place until the outcome replaces it, so cancelling restores the
    /// explanation the user came in with. Inert without the WebView2
    /// Runtime, and in the onboarding demo (whose games are not real and
    /// whose link search is disabled).
    pub(crate) fn start_search_verify(&mut self, id: u64, name: &str, version: &str) {
        if self.verify.is_some() || !self.webview2_available {
            return;
        }
        if self.onboarding.demo.iter().any(|g| g.id == id) {
            return;
        }
        let name = name.trim();
        {
            let Some(entry) = self.checkable_mut(id) else {
                return;
            };
            if entry.check_busy() || entry.check_finding_link() {
                return;
            }
            if name.is_empty() {
                let message = "Give the game a name first, then their thread can be searched for";
                entry.set_check_error(Some(message.into()));
                self.notify(Severity::Error, message);
                return;
            }
        }
        let url = match f95::search_url(name) {
            Ok(url) => url.to_string(),
            Err(e) => {
                self.notify(Severity::Error, e);
                return;
            }
        };
        self.begin_verify(
            id,
            url,
            VerifyKind::Search {
                name: name.to_string(),
                version: version.trim().to_string(),
            },
        );
    }

    /// Queues a blocked operation for automatic resumption in the browser
    /// (see `QueuedVerify`): a duplicate of an already-queued item is
    /// dropped. Nothing is queued without the WebView2 Runtime, or while
    /// the user has cancelled automatic sessions (see
    /// `auto_verify_suppressed`).
    fn enqueue_verify(&mut self, request: QueuedVerify) {
        if !self.webview2_available || self.auto_verify_suppressed {
            return;
        }
        if !self.verify_queue.contains(&request) {
            self.verify_queue.push_back(request);
        }
    }

    /// Starts the next queued blocked operation in the browser, if no
    /// session is active. Called every frame from `poll_verify`, so a
    /// completion/failure hands straight over to the next queued item and
    /// a queue formed while a session ran starts when it ends. Items that
    /// can no longer start (game forgotten, address since invalidated, no
    /// window to create a browser in) are dropped in favour of the next.
    fn start_next_queued_verify(&mut self) {
        if self.verify.is_some() || self.auto_verify_suppressed {
            return;
        }
        if !self.webview2_available {
            self.verify_queue.clear();
            return;
        }
        while let Some(request) = self.verify_queue.pop_front() {
            match &request {
                QueuedVerify::Thread { id, url } => {
                    self.start_verify_url(*id, url);
                }
                QueuedVerify::Search { id, name, version } => {
                    self.start_search_verify(*id, name, version)
                }
            }
            if self.verify.is_some() {
                break;
            }
        }
    }

    /// Creates the browser for a verification of `url` on behalf of game
    /// `id` (0 for the demo session, which has no game to mark) for the
    /// given `kind`, and installs it as the active session. A thread
    /// session marks the game busy, a search session marks it finding a
    /// link — the states their `poll_verify` outcomes clear. Reports
    /// creation failure by toast.
    fn begin_verify(&mut self, id: u64, url: String, kind: VerifyKind) {
        // A verification session takes over the central page: close
        // Settings so the session — hidden-first included — can never be
        // stranded invisibly behind it with its Cancel button
        // unreachable. (Onboarding is *covered*, not closed: the shell
        // already resumes it after the session, see `ui::shell`.)
        self.settings_open = false;
        let Some(parent) = self.embedded_views.as_ref() else {
            self.notify(
                Severity::Error,
                "Browser verification is unavailable".to_string(),
            );
            return;
        };
        let created = match &kind {
            VerifyKind::Thread => BrowserView::create(parent, &url),
            VerifyKind::Search { .. } => BrowserView::create_search(parent, &url),
        };
        match created {
            Ok(view) => {
                if let Some(entry) = self.checkable_mut(id) {
                    match &kind {
                        VerifyKind::Thread => entry.set_check_busy(true),
                        VerifyKind::Search { .. } => entry.set_check_finding_link(true),
                    }
                }
                let now = Instant::now();
                self.verify = Some(VerifySession {
                    game_id: id,
                    url,
                    kind,
                    view,
                    extracted: Arc::new(Mutex::new(None)),
                    probe: Arc::new(Mutex::new(None)),
                    shown: false,
                    challenge_since: None,
                    started: now,
                    last_poll: now,
                });
            }
            Err(e) => self.notify(Severity::Error, e),
        }
    }

    /// Opens the demo verification session (see `DEMO_VERIFY_ENV`): a sample
    /// thread page in the verification pane, belonging to no game, purely so
    /// the pane can be inspected in the real shell. Inert when the WebView2
    /// Runtime is missing, like the real thing.
    pub(crate) fn start_demo_verify(&mut self) {
        if self.verify.is_some() || !self.webview2_available {
            return;
        }
        self.begin_verify(0, DEMO_VERIFY_URL.to_string(), VerifyKind::Thread);
        // The demo exists to inspect the pane, so it starts shown instead
        // of waiting out the hidden-first challenge delay.
        if let Some(session) = &mut self.verify {
            session.shown = true;
        }
    }

    /// Abandons an in-flight verification, leaving the game's previous
    /// error untouched. Cancelling also drops every queued blocked
    /// operation and suppresses further automatic sessions until the user
    /// next initiates a check or search (see `auto_verify_suppressed`) —
    /// a cancel means "stop opening the browser", not "skip this one".
    pub(crate) fn cancel_verify(&mut self) {
        // Cancelling drops every queued session: resolve any deferred
        // batch games among them (and the active session's game) as
        // failed, or the batch summary would wait on them forever.
        let queued: Vec<u64> = self
            .verify_queue
            .iter()
            .filter_map(|q| match q {
                QueuedVerify::Thread { id, .. } => Some(*id),
                QueuedVerify::Search { .. } => None,
            })
            .collect();
        self.verify_queue.clear();
        self.auto_verify_suppressed = true;
        let mut to_resolve = queued;
        if let Some(session) = self.verify.take() {
            to_resolve.push(session.game_id);
            if let Some(entry) = self.checkable_mut(session.game_id) {
                entry.set_check_busy(false);
                entry.set_check_finding_link(false);
            }
        }
        for id in to_resolve {
            self.resolve_deferred_verify(id, false);
        }
    }

    /// Ends a verification with an error on its game (and a toast).
    fn fail_verify(&mut self, id: u64, message: String) {
        if let Some(entry) = self.checkable_mut(id) {
            entry.set_check_busy(false);
            entry.set_check_finding_link(false);
            entry.set_check_error(Some(message.clone()));
        }
        // A deferred batch game resolves as failed here; when it was the
        // last outstanding id the batch summary speaks for the whole run,
        // so this failure's own toast would only overwrite it.
        let was_deferred = self.resolve_deferred_verify(id, false);
        if !was_deferred {
            self.notify(Severity::Error, message);
        }
    }

    /// Applies a verified thread page to its game, mirroring how
    /// `poll_results` applies a worker check (including retaining a stored
    /// title when the result carries none — never the case here, where the
    /// page was read whole, but the rule is the same).
    fn apply_verified_thread(&mut self, id: u64, info: f95::ThreadInfo) {
        let f95::ThreadInfo { title, version } = info;
        let missing = version.is_none();
        let shown = version.as_deref().map(display_version);
        // No game to apply to (the demo session, or a game forgotten
        // mid-verification): nothing is persisted, but the outcome is still
        // reported below.
        if let Some(entry) = self.checkable_mut(id) {
            entry.set_check_busy(false);
            if !title.is_empty() {
                entry.set_check_thread_title(title);
            }
            entry.set_check_last_checked(now_unix());
            match version {
                Some(version) => {
                    entry.set_check_latest_version(Some(version));
                    entry.set_check_error(None);
                }
                None => entry.set_check_error(Some(
                    "No version found on the verified thread page".into(),
                )),
            }
            self.persist();
        }
        // A deferred batch game resolves through the batch summary (which
        // may fire here); its single-game toast would only overwrite it.
        let was_deferred = self.resolve_deferred_verify(id, !missing);
        if was_deferred {
            return;
        }
        if missing {
            self.notify(
                Severity::Warning,
                "Thread verified, but no version was found on its page".to_string(),
            );
        } else if let Some(shown) = shown {
            self.notify(
                Severity::Success,
                format!("Thread verified — latest version {shown}"),
            );
        }
    }

    /// Applies a search-results page read back from the browser (the user
    /// passed DuckDuckGo's bot check in-app; see `start_search_verify`):
    /// parses its candidates and hands them to the worker for the same
    /// verification an HTTP search's candidates get, so a confident match
    /// arrives as the usual confirm-before-storing suggestion via
    /// `poll_results`. The game stays `finding_link` throughout — submitted
    /// here, cleared by that result. A still-blocked or result-less page
    /// fails plainly on the game instead.
    fn apply_browser_search(&mut self, id: u64, name: &str, version: &str, html: &str) {
        if f95::search_was_blocked(html) {
            self.fail_verify(
                id,
                format!(
                    "{} (bot check) — try again later, or enter the thread URL manually",
                    f95::SEARCH_BLOCKED_PREFIX
                ),
            );
            return;
        }
        let candidates = f95::parse_search_results(html);
        if candidates.is_empty() {
            self.fail_verify(
                id,
                "DuckDuckGo returned no usable F95Zone thread results — \
                 enter the thread URL manually"
                    .into(),
            );
            return;
        }
        if let Some(entry) = self.checkable_mut(id) {
            entry.set_check_busy(false);
            entry.set_check_finding_link(true);
        }
        if !self.submit_check(CheckKind::VerifyCandidates {
            id,
            name: name.to_string(),
            version: version.to_string(),
            candidates,
        }) {
            self.fail_submit(id);
        }
    }

    /// Drives an in-flight verification: pulls any page HTML the browser
    /// has handed back, asks again on the poll cadence while the challenge
    /// is still up, and ends the session on ready or hard block (there is
    /// deliberately no overall timeout — see `VERIFY_POLL`). Called every
    /// frame from `logic`; keeps the UI waking at the poll cadence while
    /// active.
    fn poll_verify(&mut self, ctx: &egui::Context) {
        // Resume the next blocked operation in the browser, if any is
        // queued and no session is active.
        self.start_next_queued_verify();
        // Hidden-first bookkeeping: show the window only once a challenge
        // has been reported continuously for `CHALLENGE_SHOW_DELAY`. Any
        // other probe answer (`ready`/`loading`) resets the clock, so a
        // transient interstitial the browser clears by itself never
        // surfaces a window.
        let probe_answer = self
            .verify
            .as_ref()
            .and_then(|session| session.probe.lock().ok())
            .and_then(|mut slot| slot.take())
            .and_then(|raw| serde_json::from_str::<String>(&raw).ok());
        let mut hard_blocked = false;
        if let (Some(answer), Some(session)) = (probe_answer, self.verify.as_mut()) {
            let now = Instant::now();
            if answer == "blocked" {
                hard_blocked = true;
            } else if answer == "challenge" {
                session.challenge_since.get_or_insert(now);
            } else {
                session.challenge_since = None;
            }
            if !session.shown
                && session_should_show(session.started, session.challenge_since, now)
            {
                session.shown = true;
            }
        } else if let Some(session) = &mut self.verify {
            // No probe answer this frame (script throttled while hidden,
            // page still loading): the hidden-phase cap still applies, so
            // a session can never sit invisible indefinitely.
            if !session.shown
                && session_should_show(session.started, session.challenge_since, Instant::now())
            {
                session.shown = true;
            }
        }
        if hard_blocked {
            // A hard block page offers no check to solve: leaving the
            // session hanging (per queued game!) would just sit on a
            // dead end.
            // Fail this session at once, drop the queue and suppress
            // further automatic sessions until the user next initiates a
            // check/search — the same block would greet every one.
            let Some(session) = self.verify.take() else {
                return;
            };
            let message = match &session.kind {
                VerifyKind::Thread => {
                    "Cloudflare blocked the embedded browser (it offered no solvable \
                     check) — try again later, or open the thread in your regular browser."
                }
                VerifyKind::Search { .. } => {
                    "DuckDuckGo blocked the embedded browser (it offered no solvable \
                     check) — try again later, or enter the thread URL manually."
                }
            };
            let queued: Vec<u64> = self
                .verify_queue
                .iter()
                .filter_map(|q| match q {
                    QueuedVerify::Thread { id, .. } => Some(*id),
                    QueuedVerify::Search { .. } => None,
                })
                .collect();
            self.verify_queue.clear();
            self.auto_verify_suppressed = true;
            for queued_id in queued {
                self.resolve_deferred_verify(queued_id, false);
            }
            self.fail_verify(session.game_id, message.into());
            return;
        }
        // A landed answer: the JSON-quoted page HTML ("" while the
        // challenge is still showing), size-capped like an HTTP body.
        let ready_html = self
            .verify
            .as_ref()
            .and_then(|session| session.extracted.lock().ok())
            .and_then(|mut slot| slot.take())
            .and_then(|raw| serde_json::from_str::<String>(&raw).ok())
            .filter(|html| !html.is_empty());
        if let Some(html) = ready_html {
            let session = self.verify.take().expect("verify checked above");
            if html.len() as u64 > f95::MAX_BODY_BYTES {
                let message = match &session.kind {
                    VerifyKind::Thread => "The verified page was too large to read",
                    VerifyKind::Search { .. } => "The search results page was too large to read",
                };
                self.fail_verify(session.game_id, message.into());
            } else {
                match &session.kind {
                    VerifyKind::Thread => {
                        match f95::thread_info_from_html(&html, &session.url) {
                            Ok(info) => self.apply_verified_thread(session.game_id, info),
                            Err(e) => self.fail_verify(session.game_id, e),
                        }
                    }
                    VerifyKind::Search { name, version } => {
                        self.apply_browser_search(session.game_id, name, version, &html);
                    }
                }
            }
            return;
        }

        let Some(session) = &mut self.verify else {
            return;
        };
        ctx.request_repaint_after(VERIFY_POLL);
        let now = Instant::now();
        if now.duration_since(session.last_poll) >= VERIFY_POLL {
            session.last_poll = now;
            let extracted = session.extracted.clone();
            let probe = session.probe.clone();
            match &session.kind {
                VerifyKind::Thread => {
                    let url = session.url.clone();
                    session.view.request_page_html(extracted, &url);
                    session.view.request_thread_probe(probe, &url);
                }
                VerifyKind::Search { .. } => {
                    session.view.request_search_html(extracted);
                    session.view.request_search_probe(probe);
                }
            }
        }
    }

    /// Starts the thread-index build (see `CheckKind::EnsureThreadIndex`)
    /// unless an index is already usable, in flight, or known-bad for this
    /// run. Called when onboarding opens and before the first find-link
    /// search, so the download is a visible step with its own screen
    /// (see `ui::thread_index_page`) rather than a silent stall inside a
    /// find. The worker queue is FIFO, so a find submitted right after
    /// this job still runs only once the index outcome is known.
    pub(crate) fn start_thread_index_build(&mut self) {
        if self.thread_index_ready
            || self.thread_index_building
            || f95::thread_index_disabled()
        {
            return;
        }
        self.thread_index_building = true;
        self.thread_index_error = None;
        self.thread_index_dismissed = false;
        if !self.submit_check(CheckKind::EnsureThreadIndex) {
            self.thread_index_building = false;
            self.thread_index_error = Some(
                "the background worker is no longer running — restart Z95 to build the thread index"
                    .into(),
            );
        }
    }

    /// Retries a failed thread-index build (clears the known-bad flag the
    /// failure set, so the download is attempted again).
    pub(crate) fn retry_thread_index(&mut self) {
        f95::set_thread_index_disabled(false);
        self.thread_index_ready = false;
        self.start_thread_index_build();
    }

    /// Continues without the thread index: hides the build/error screen
    /// and keeps finding on web search only. A build still in flight
    /// finishes in the background (its result then only marks the index
    /// ready); a failed one stays dismissed until an explicit retry.
    pub(crate) fn continue_without_thread_index(&mut self) {
        f95::set_thread_index_disabled(true);
        self.thread_index_dismissed = true;
        self.thread_index_error = None;
    }

    /// Whether the thread-index build/error screen should currently take
    /// over the page (see `ui::thread_index_page`).
    pub(crate) fn thread_index_screen_visible(&self) -> bool {
        !self.thread_index_dismissed
            && (self.thread_index_building || self.thread_index_error.is_some())
    }

    /// Searches for this game's F95Zone thread by name and, on a confident
    /// match, fills in its thread URL (see `poll_results`). `version` is
    /// the installed version as currently typed in the calling form (or
    /// the saved one): a ranking signal for the finder, never a filter.
    /// Returns false when a search is already running for the game or it
    /// has no usable name.
    pub(crate) fn find_thread_link(&mut self, id: u64, name: &str, version: &str) -> bool {
        let name = name.trim();
        let version = version.trim();
        let mut effective_version = version.to_string();
        {
            let Some(entry) = self.checkable_mut(id) else {
                return false;
            };
            if entry.check_busy() || entry.check_finding_link() {
                return false;
            }
            if name.is_empty() {
                entry.set_check_error(Some(
                    "Give the game a name first, then their thread can be searched for".into(),
                ));
                return false;
            }
            entry.set_check_finding_link(true);
            // Remember the exact name searched under (it may be the details
            // pane's typed name, not the saved one): if DuckDuckGo blocks
            // this search, `poll_results` resumes it in the browser under
            // the same name, automatically. Same for the version signal
            // (see `pending_search_version` on `Game`): an empty typed
            // version falls back to the entry's own (installed version
            // for a game, empty for a tracked entry), so the HTTP search
            // and a browser resumption rank identically.
            if version.is_empty() {
                effective_version = entry.search_version_fallback();
            }
            entry.set_pending_search(name.to_string(), effective_version.clone());
            entry.set_check_error(None);
        }
        self.auto_verify_suppressed = false;
        // The first find of a run queues the index build ahead of itself
        // (worker FIFO): the build screen shows while it runs, and this
        // search's sitemap stage then finds the index ready — or, if the
        // build failed and the user continued without it, skips straight
        // to web search instead of re-downloading silently.
        if !self.thread_index_ready {
            self.start_thread_index_build();
        }
        let sent = self.submit_check(CheckKind::FindThread {
            id,
            name: name.to_string(),
            version: effective_version,
        });
        if !sent {
            self.fail_submit(id);
        }
        sent
    }

    /// Accepts a suggested thread link for `id`: takes the pending
    /// suggestion, revalidates it as a canonical F95Zone thread (the finder
    /// already validated it; revalidate anyway before it touches the
    /// library), and stores it as the game's thread link, clearing any
    /// stale error. Returns the accepted (normalized) URL so callers can
    /// sync their form buffer. Returns `None` — storing nothing — when
    /// there is no complete suggestion or it fails revalidation; either
    /// way the pending suggestion is consumed. Persistence stays with the
    /// caller: the details pane notifies before saving, so a failed save
    /// can replace that notification with the error.
    pub(crate) fn accept_found_link(&mut self, id: u64) -> Option<String> {
        let entry = self.checkable_mut(id)?;
        let (url, title) = entry.take_pending_thread()?;
        let url = f95::normalize_thread_url(&url)?;
        entry.set_check_thread_url(url.clone());
        entry.set_check_thread_title(title);
        entry.set_check_error(None);
        Some(url)
    }

    /// Stores the suggested thread link the user confirmed in the details
    /// pane, syncing the edit buffer and notifying.
    pub(crate) fn confirm_found_link(&mut self, id: u64) {
        let Some(url) = self.accept_found_link(id) else {
            return;
        };
        if self.selected == Some(id) || self.selected_tracked == Some(id) {
            self.edit.url = url;
        }
        let name = self.entry_name(id);
        self.notify(
            Severity::Success,
            format!("Thread link saved for {name}"),
        );
        self.persist();
    }

    /// Drops a suggested thread link the user rejected. Nothing was stored.
    pub(crate) fn reject_found_link(&mut self, id: u64) {
        if let Some(entry) = self.checkable_mut(id) {
            entry.clear_pending_thread();
        }
    }

    /// Games a batch fetch may be sent for right now: version confirmed, has a
    /// thread URL, not already being checked, and not paused by a skipped
    /// onboarding prompt (redundant given confirmed, kept as a safety net).
    /// Only confirmed entries are ever fetched in a batch.
    fn fetchable(games: &[Game]) -> Vec<u64> {
        games
            .iter()
            .filter(|g| {
                g.version_confirmed && !g.thread_url.is_empty() && !g.busy && !g.fetch_paused()
            })
            .map(|g| g.id)
            .collect()
    }

    /// Sends checks for every fetchable (confirmed) game as one batch
    /// request (the worker asks F95Zone's version tracker in batches of ids
    /// and reports one response per game, each counted pending here).
    /// Returns how many were sent; fetchable games whose stored URL no
    /// longer validates keep the refusal in their `error` instead.
    fn submit_confirmed_checks(&mut self) -> usize {
        let ids = Self::fetchable(&self.library.games);
        let threads: Vec<(u64, String)> = ids
            .into_iter()
            .filter_map(|id| self.prepare_thread_check(id).map(|url| (id, url)))
            .collect();
        let count = threads.len();
        if !threads.is_empty() {
            let ids: Vec<u64> = threads.iter().map(|(id, _)| *id).collect();
            self.auto_verify_suppressed = false;
            match self
                .worker
                .submit(CheckRequest { kind: CheckKind::Threads { threads } })
            {
                Ok(()) => {
                    self.pending += count;
                    // The batch's identity: its summary fires when exactly
                    // these ids have finished (see `maybe_fire_batch_summary`).
                    // A second sweep while one is in flight merges rather
                    // than replacing (its games are busy, hence excluded).
                    if self.batch_ids.is_empty() {
                        self.batch_deferred.clear();
                        self.checked_since_summary.clear();
                        self.batch_failed = 0;
                        self.batch_tracker_blocked = false;
                    }
                    let fresh: Vec<u64> = ids
                        .into_iter()
                        .filter(|id| !self.batch_ids.contains(id))
                        .collect();
                    self.batch_ids.extend(fresh);
                }
                Err(_) => {
                    for id in ids {
                        self.fail_submit(id);
                    }
                    return 0;
                }
            }
        }
        count
    }

    /// The one batch fetch: games whose installed version has been confirmed —
    /// the ones an update comparison can be trusted for. (There used to be a
    /// separate "Check all" button doing exactly this once batch fetching was
    /// made confirmed-only; it was removed as redundant.)
    /// Sends checks for every watch-list entry that has a thread URL,
    /// as one batch request. Participates in the same batch summary as
    /// `check_confirmed` (keyed by `batch_ids`): entries with a current
    /// version set count towards the update toast when the thread's
    /// latest version is newer, like installed games.
    /// Returns how many were sent.
    pub(crate) fn check_all_tracked(&mut self) -> usize {
        let ids: Vec<u64> = self
            .library
            .watchlist
            .iter()
            .filter(|g| !g.thread_url.is_empty() && !g.busy && !g.finding_link)
            .map(|g| g.id)
            .collect();
        let threads: Vec<(u64, String)> = ids
            .into_iter()
            .filter_map(|id| self.prepare_thread_check(id).map(|url| (id, url)))
            .collect();
        let count = threads.len();
        if count == 0 {
            return 0;
        }
        let ids: Vec<u64> = threads.iter().map(|(id, _)| *id).collect();
        self.auto_verify_suppressed = false;
        match self.worker.submit(CheckRequest {
            kind: CheckKind::Threads { threads },
        }) {
            Ok(()) => {
                self.pending += count;
                // Batch identity, same as `submit_confirmed_checks`: a
                // second sweep while one is in flight merges rather
                // than replacing (its games are busy, hence excluded).
                if self.batch_ids.is_empty() {
                    self.batch_deferred.clear();
                    self.checked_since_summary.clear();
                    self.batch_failed = 0;
                    self.batch_tracker_blocked = false;
                }
                let fresh: Vec<u64> = ids
                    .into_iter()
                    .filter(|id| !self.batch_ids.contains(id))
                    .collect();
                self.batch_ids.extend(fresh);
                count
            }
            Err(_) => {
                for id in ids {
                    self.fail_submit(id);
                }
                0
            }
        }
    }

    pub(crate) fn check_confirmed(&mut self) {
        // No "Checking…" banner on success: the Check confirmed button
        // itself shows the loading state while checks are in flight, and
        // the batch summary arrives as a toast when they finish.
        if self.submit_confirmed_checks() == 0 {
            self.notify(
                Severity::Info,
                "No confirmed games to check. Confirm a game's installed version first.",
            );
        }
    }

    /// Writes the details pane's buffers (name, thread URL, installed
    /// version) to the game. Returns false — without changing anything —
    /// when the typed URL is not an F95Zone thread address, so callers
    /// chaining another action (confirming a link/version) can abort.
    fn save_edit(&mut self, id: u64) -> bool {
        let raw_url = self.edit.url.trim().to_string();
        let url = if raw_url.is_empty() {
            String::new()
        } else {
            match f95::normalize_thread_url(&raw_url) {
                Some(u) => u,
                None => {
                    let message = "That doesn't look like an F95Zone thread URL (https://f95zone.to/threads/...)";
                    // Persist the error on the game as well as toasting it:
                    // the toast fades in 5s, the details pane keeps showing
                    // why the save was refused until the URL is fixed.
                    if let Some(game) = self.library.games.iter_mut().find(|g| g.id == id) {
                        game.error = Some(message.into());
                    }
                    self.notify(Severity::Error, message);
                    return false;
                }
            }
        };

        let name = self.edit.name.trim().to_string();
        let version = self.edit.version.trim().to_string();

        if name.is_empty() {
            // An empty name is a form error, not a silent no-op with a
            // success toast: refuse the save and say so on the game.
            let message = "Give the game a name first";
            if let Some(game) = self.library.games.iter_mut().find(|g| g.id == id) {
                game.error = Some(message.into());
            }
            self.notify(Severity::Error, message);
            return false;
        }

        let Some(game) = self.library.games.iter_mut().find(|g| g.id == id) else {
            // Forgotten/unknown id: no phantom "Changes saved".
            return false;
        };
        {
            game.name = name;
            if url != game.thread_url {
                // The newly saved address supersedes any error about the
                // old one (a failed check against it, or the invalid-URL
                // error above from a previous save attempt).
                game.error = None;
            }
            game.thread_url = url;
            // A manually entered (changed) version counts as confirmed;
            // clearing it does not. An unchanged version keeps its
            // confirmed state, and confirming ends any onboarding-skip
            // pause — `set_installed_version` owns that rule.
            let confirmed = if version == game.installed_version {
                game.version_confirmed
            } else {
                !version.is_empty()
            };
            game.set_installed_version(version, confirmed);
        }

        // Re-sync the buffers from the saved game: normalisation (a
        // scheme-less typed URL, trimming) must not leave Save looking
        // permanently enabled over text that is already stored.
        if self.selected == Some(id)
            && let Some(game) = self.library.games.iter().find(|g| g.id == id)
        {
            self.edit.name = game.name.clone();
            self.edit.url = game.thread_url.clone();
            self.edit.version = game.installed_version.clone();
        }

        self.notify(Severity::Success, "Changes saved");
        self.persist();
        true
    }

    /// Confirms the version currently shown in the details pane (guessed or typed).
    fn confirm_version(&mut self, id: u64) {
        let version = self.edit.version.trim().to_string();
        if version.is_empty() {
            self.notify(Severity::Warning, "Enter the installed version before confirming it");
            return;
        }

        let Some(game) = self.library.games.iter_mut().find(|g| g.id == id) else {
            return;
        };
        game.set_installed_version(version, true);

        self.notify(Severity::Success, "Installed version confirmed");
        self.persist();
    }

    /// Confirms a suspected external update (see `Game::observe_folder`):
    /// flushes the details pane's other edits first, then — when the last
    /// checked version is newer than the stored installed one — marks
    /// that version installed; otherwise confirms whatever version the
    /// pane shows. Either way `set_installed_version(.., true)` clears
    /// the suspicion and re-baselines the folder fingerprint.
    fn confirm_updated_version(&mut self, id: u64) {
        if !self.save_edit(id) {
            return;
        }
        let newer_latest = self.library.games.iter().find(|g| g.id == id).and_then(|game| {
            game.latest_version
                .clone()
                .filter(|latest| crate::model::is_newer(latest, &game.installed_version))
        });
        match newer_latest {
            Some(latest) => {
                if let Some(game) = self.library.games.iter_mut().find(|g| g.id == id) {
                    game.set_installed_version(latest.clone(), true);
                }
                if self.selected == Some(id) {
                    self.edit.version = latest.clone();
                }
                self.notify(
                    Severity::Success,
                    format!("Installed version updated to {}", display_version(&latest)),
                );
                self.persist();
            }
            None => self.confirm_version(id),
        }
    }

    /// Dismisses a suspected external update without changing the
    /// installed version: the current folder fingerprint becomes the new
    /// baseline, so this change is not asked about again (a later one
    /// will be).
    fn dismiss_updated_version(&mut self, id: u64) {
        if let Some(game) = self.library.games.iter_mut().find(|g| g.id == id) {
            game.mark_folder_seen();
        }
        self.notify(Severity::Info, "Changes marked as seen — installed version unchanged");
        self.persist();
    }

    pub(crate) fn open_game_page(&mut self, id: u64) {
        let Some(url) = self
            .checkable(id)
            .map(|entry| entry.check_thread_url().to_string())
        else {
            return;
        };
        // Only ever open a validated F95Zone address, never anything else from the library file.
        let Some(safe) = f95::normalize_thread_url(&url) else {
            self.notify(
                Severity::Error,
                "The saved thread address is not an F95Zone thread, so it was not opened",
            );
            return;
        };
        if let Err(e) = open::that(&safe) {
            self.notify(Severity::Error, format!("Could not open the game page: {e}"));
        }
    }

    /// The name a details-pane link search (HTTP or browser) runs under:
    /// the name as currently typed in the pane if there is one, else the
    /// saved name.
    fn detail_search_name(&self, id: u64) -> String {
        let typed = self.edit.name.trim().to_string();
        if !typed.is_empty() {
            typed
        } else {
            self.entry_name(id)
        }
    }

    pub(crate) fn handle_detail(&mut self, id: u64, action: DetailAction) {
        match action {
            DetailAction::Save => {
                self.save_edit(id);
            }
            // Confirming a suggestion/version must not strand other edits
            // still sitting in the pane's buffers (a rename or a version
            // typed alongside): flush them first, aborting if the typed
            // URL is invalid.
            DetailAction::ConfirmVersion => {
                if self.save_edit(id) {
                    self.confirm_version(id);
                }
            }
            // `confirm_updated_version` flushes the pane's edits itself
            // (the prompt's primary action must not strand them either).
            DetailAction::ConfirmUpdatedVersion => self.confirm_updated_version(id),
            DetailAction::DismissUpdatedVersion => self.dismiss_updated_version(id),
            DetailAction::Check => {
                // Check the address *as typed* in the field above the
                // button: flushing first validates/saves it (or refuses
                // with the usual error), so a just-typed new thread is
                // checked — not silently the previously saved one.
                if self.save_edit(id) {
                    self.check_game(id);
                }
            }
            DetailAction::ConfirmLink => {
                if self.save_edit(id) {
                    self.confirm_found_link(id);
                }
            }
            DetailAction::RejectLink => self.reject_found_link(id),
            DetailAction::FindLink => {
                let name = self.detail_search_name(id);
                // The version as typed in the pane (unsaved edits count:
                // that is the version the user says is installed).
                let version = self.edit.version.clone();
                self.find_thread_link(id, &name, &version);
            }
            DetailAction::Open => {
                if let Some(game) = self.library.games.iter().find(|g| g.id == id) {
                    if !game.folder.is_dir() {
                        self.notify(Severity::Error, "That folder can't be found");
                    } else if let Err(e) = open::that(&game.folder) {
                        self.notify(Severity::Error, format!("Could not open folder: {e}"));
                    }
                }
            }
            DetailAction::Forget => {
                self.library.forget_game(id);
                self.selected = None;
                self.notify(Severity::Info, "Game removed from the library");
                self.persist();
            }
            DetailAction::Close => self.selected = None,
        }
    }

    /// Applies results the background worker has finished since the last frame.
    /// Thread checks and thread-link searches share the worker; link finds are
    /// reported on their own and do not count towards a checking batch.
    ///
    /// A result that failed only because a bot check stopped the HTTP
    /// request — DuckDuckGo blocking the search, or Cloudflare challenging
    /// the thread page — is queued to resume automatically in the embedded
    /// browser, where the user passes the check; the operation then
    /// completes on its own. (Cancelling a session suppresses this until
    /// the user next initiates a check/search; see
    /// `auto_verify_suppressed`.)
    /// Fires the batch summary when the current batch (see `batch_ids`)
    /// has fully finished: every submitted id accounted for as a success
    /// (`checked_since_summary`), a failure (`batch_failed`), and no
    /// browser escalation still deferred. Keyed by the batch id set, so
    /// interleaved single checks / find-link searches (which share the
    /// `pending` counter) can neither fire it early nor swallow it, and
    /// a 1-success/1-error batch still gets its summary (the gate is the
    /// batch size, not the success count).
    fn maybe_fire_batch_summary(&mut self) {
        if self.batch_ids.is_empty() || !self.batch_deferred.is_empty() {
            return;
        }
        let finished = self.checked_since_summary.len() + self.batch_failed;
        if finished < self.batch_ids.len() {
            return;
        }
        let expected = self.batch_ids.len();
        let mut checked = std::mem::take(&mut self.checked_since_summary);
        checked.sort_unstable();
        checked.dedup();
        // Tracked entries with a current version count too: their
        // `has_update` is latest newer than that version.
        let updates = self
            .library
            .games
            .iter()
            .filter(|g| g.has_update() && checked.contains(&g.id))
            .count()
            + self
                .library
                .watchlist
                .iter()
                .filter(|g| g.has_update() && checked.contains(&g.id))
                .count();
        // A checked tracked entry without a current version cannot be
        // "up to date" (nothing to compare against), so the all-clear
        // toast below would mislead when such an entry was in the batch.
        let tracked_without_current = self
            .library
            .watchlist
            .iter()
            .any(|g| g.current_version.is_empty() && checked.contains(&g.id));
        let failed = self.batch_failed;
        let tracker_blocked = std::mem::take(&mut self.batch_tracker_blocked);
        self.batch_ids.clear();
        self.batch_failed = 0;
        // A single-game batch reports on its own game (row status,
        // details-pane error) — a batch toast would merely duplicate it.
        if expected > 1 {
            if failed > 0 {
                let message = if tracker_blocked {
                    format!(
                        "{} could not be checked — F95Zone's version tracker is blocking requests (HTTP 403)",
                        counted(failed, "game", "games")
                    )
                } else {
                    format!("{} could not be checked", counted(failed, "game", "games"))
                };
                self.notify_toast(Severity::Warning, message);
            } else if updates > 0 {
                self.notify_toast(
                    Severity::Info,
                    format!(
                        "{} {} updates available",
                        counted(updates, "game", "games"),
                        if updates == 1 { "has" } else { "have" }
                    ),
                );
            } else if tracked_without_current {
                self.notify_toast(
                    Severity::Info,
                    "Tracked games checked. Add a current version in a game's details to get update alerts.",
                );
            } else {
                self.notify_toast(Severity::Success, "All checked games are up to date");
            }
        }
    }

    /// Resolves one deferred (browser-escalated) batch game: success adds
    /// it to the checked set, failure counts it failed; then the batch
    /// summary fires if it was the last outstanding id. Returns whether
    /// the id was deferred (callers use it to avoid double-reporting).
    fn resolve_deferred_verify(&mut self, id: u64, success: bool) -> bool {
        let Some(pos) = self.batch_deferred.iter().position(|&deferred| deferred == id) else {
            return false;
        };
        self.batch_deferred.remove(pos);
        if success {
            if !self.checked_since_summary.contains(&id) {
                self.checked_since_summary.push(id);
            }
        } else {
            self.batch_failed += 1;
        }
        self.maybe_fire_batch_summary();
        true
    }

    /// The worker thread is gone (see `WorkerPoll::Dead`): nothing queued
    /// will ever answer, so clear every in-flight flag instead of leaving
    /// games on "Checking…" forever, and abandon the batch accumulators
    /// (the toast below is the summary for this run).
    fn handle_worker_dead(&mut self) {
        if self.pending == 0 && self.batch_ids.is_empty() {
            return;
        }
        for game in &mut self.library.games {
            if game.busy || game.finding_link {
                game.busy = false;
                game.finding_link = false;
                game.pending_search_name = None;
                game.pending_search_version = None;
                game.error = Some(
                    "the background worker stopped — restart Z95 to check again".into(),
                );
            }
        }
        for entry in &mut self.library.watchlist {
            if entry.busy || entry.finding_link {
                entry.busy = false;
                entry.finding_link = false;
                entry.pending_search_name = None;
                entry.pending_search_version = None;
                entry.error = Some(
                    "the background worker stopped — restart Z95 to check again".into(),
                );
            }
        }
        self.pending = 0;
        self.batch_ids.clear();
        self.batch_deferred.clear();
        self.checked_since_summary.clear();
        self.batch_failed = 0;
        self.batch_tracker_blocked = false;
        self.notify(
            Severity::Error,
            "Background checks stopped unexpectedly — restart Z95 to try again",
        );
    }

    fn poll_results(&mut self) {
        let mut thread_finished = 0;
        let mut found_count = 0;
        let mut escalations: Vec<QueuedVerify> = Vec::new();

        loop {
            let resp = match self.worker.try_recv() {
                crate::worker::WorkerPoll::Response(resp) => resp,
                crate::worker::WorkerPoll::Empty => break,
                crate::worker::WorkerPoll::Dead => {
                    self.handle_worker_dead();
                    break;
                }
            };
            self.pending = self.pending.saturating_sub(1);
            let id = resp.id;

            // The thread-index job has no game: record its outcome for the
            // build/error screen and move on (finds queued behind it read
            // the outcome from `f95`'s own state when they run).
            if id == crate::worker::INDEX_JOB_ID {
                self.thread_index_building = false;
                match resp.result {
                    Ok(_) => {
                        self.thread_index_ready = true;
                        self.thread_index_error = None;
                    }
                    Err(e) => {
                        self.thread_index_error = Some(e);
                    }
                }
                continue;
            }

            // Read before borrowing the entry mutably (the helper
            // borrows all of `self`, unlike the old direct field access).
            let in_batch = self.batch_ids.contains(&id);
            let Some(entry) = self.checkable_mut(id) else {
                continue;
            };
            let was_finding = entry.check_finding_link();
            let search_name = entry.take_pending_search_name();
            let search_version = entry.take_pending_search_version();
            entry.set_check_busy(false);
            entry.set_check_finding_link(false);

            match resp.result {
                Ok(CheckOutcome::Thread(info)) => {
                    thread_finished += 1;
                    // A checker-only result carries no title (the thread page
                    // was not fetched); keep the last seen one rather than
                    // erasing it.
                    if !info.title.is_empty() {
                        entry.set_check_thread_title(info.title);
                    }
                    entry.set_check_last_checked(now_unix());
                    let version_missing = info.version.is_none();
                    match info.version {
                        Some(v) => {
                            entry.set_check_latest_version(Some(v));
                            entry.set_check_error(None);
                        }
                        None => {
                            entry.set_check_error(Some(
                                "No version found in the thread title".into(),
                            ));
                        }
                    }
                    // Batch bookkeeping after the entry borrow's last
                    // use (see `in_batch` above).
                    if in_batch {
                        self.checked_since_summary.push(id);
                        if version_missing {
                            self.batch_failed += 1;
                        }
                    }
                }
                // The index outcome proper is handled by id above; this
                // variant cannot arrive attached to a game response.
                Ok(CheckOutcome::ThreadIndexBuilt) => {}
                Ok(CheckOutcome::FoundThread(candidate)) => {
                    // A suggestion, not a save: matching is generous, so the
                    // user confirms in Details (or onboarding) that this really
                    // is the game's thread before it is stored.
                    entry.set_pending_thread(candidate.url, candidate.title);
                    entry.set_check_error(None);
                    found_count += 1;
                }
                Err(e) => {
                    // The version tracker itself blocked this connection:
                    // remembered for the batch summary toast (and, by
                    // `is_page_blocked_error`'s shape, never escalated).
                    let tracker_blocked =
                        e.contains("version tracker check failed: HTTP 403");
                    // Bot-check failures resume automatically in the
                    // browser (queued now, started by `poll_verify`):
                    // a blocked link search under the name it was
                    // submitted with, a challenged thread page for its
                    // check. Everything else is just reported below.
                    // A game skipped while its find was running stays
                    // skipped: its blocked search must not hijack the
                    // window with a browser session afterwards.
                    if was_finding && !entry.check_paused() && f95::is_search_blocked_error(&e) {
                        escalations.push(QueuedVerify::Search {
                            id,
                            name: search_name
                                .unwrap_or_else(|| entry.check_name().to_string()),
                            version: search_version
                                .unwrap_or_else(|| entry.search_version_fallback()),
                        });
                    } else if !was_finding && f95::is_page_blocked_error(&e) {
                        escalations.push(QueuedVerify::Thread {
                            id,
                            url: entry.check_thread_url().to_string(),
                        });
                    }
                    entry.set_check_error(Some(e));
                    // A failed link search is reported on the game itself; only
                    // failed thread checks count towards the batch summary.
                    // A batch game escalating to the browser is *deferred*,
                    // not failed yet: its verify outcome resolves it (see
                    // `resolve_deferred_verify`), so the summary cannot fire
                    // before the retry it is about to start.
                    if !was_finding && self.batch_ids.contains(&id) {
                        if tracker_blocked {
                            self.batch_tracker_blocked = true;
                        }
                        // Deferred only if the escalation can actually be
                        // queued (`enqueue_verify` drops it otherwise — no
                        // runtime, or user-cancelled sessions): a deferred
                        // game whose session never starts would otherwise
                        // block the batch summary forever.
                        let escalated = self.webview2_available
                            && !self.auto_verify_suppressed
                            && escalations.iter().any(|q| matches!(q, QueuedVerify::Thread { id: qid, .. } if *qid == id));
                        if escalated {
                            if !self.batch_deferred.contains(&id) {
                                self.batch_deferred.push(id);
                            }
                        } else {
                            self.batch_failed += 1;
                        }
                    }
                }
            }
        }

        for request in escalations {
            self.enqueue_verify(request);
        }

        if thread_finished == 0 && found_count == 0 {
            // Responses for games since forgotten (or only find-link failures,
            // already shown on the game) need no save. A batch finishing on
            // failures alone is still summarized (keyed by `batch_ids`, not
            // by this frame's successes).
            self.maybe_fire_batch_summary();
            return;
        }
        self.persist();

        if found_count > 0 {
            self.notify(
                Severity::Info,
                format!(
                    "Possible thread {} found for {} — confirm {} in its details",
                    if found_count == 1 { "link" } else { "links" },
                    counted(found_count, "game", "games"),
                    if found_count == 1 { "it" } else { "each" },
                ),
            );
        }

        // Batch summary: fires exactly when the batch id set is fully
        // accounted for (see `maybe_fire_batch_summary`), regardless of
        // what else is pending.
        self.maybe_fire_batch_summary();
    }

    /// The game the onboarding form acts on: in demo mode the synthetic
    /// demo games, otherwise the library's. Callers that mutate must not
    /// persist in demo mode (see `OnboardingState::demo`).
    pub(crate) fn onboarding_game_mut(&mut self, id: u64) -> Option<&mut Game> {
        if self.onboarding.demo.is_empty() {
            self.library.games.iter_mut().find(|g| g.id == id)
        } else {
            self.onboarding.demo.iter_mut().find(|g| g.id == id)
        }
    }

    /// Marks every game still waiting on onboarding as skipped (and persists).
    /// Used by the page's "Skip all" action. (App exit deliberately does not
    /// call this: unanswered games stay candidates and are picked up again at
    /// next launch, exactly like choosing "Not now".)
    pub(crate) fn skip_remaining_onboarding(&mut self) {
        // Demo mode: mutate only the demo games, never the real library.
        if !self.onboarding.demo.is_empty() {
            let remaining = self.onboarding.queue(&self.library.games);
            for game in &mut self.onboarding.demo {
                if remaining.contains(&game.id) {
                    game.onboarding_skipped = true;
                    game.error = None;
                }
            }
            return;
        }
        // The current showing's queue: a "handle all unconfirmed" showing
        // skips its previously-skipped games too (they stay skipped).
        let remaining = self.onboarding.queue(&self.library.games);
        if remaining.is_empty() {
            return;
        }
        for game in &mut self.library.games {
            if remaining.contains(&game.id) {
                game.onboarding_skipped = true;
                // A validation error from a half-filled form is not a
                // fetch failure: a skipped game shows as paused, not error.
                game.error = None;
            }
        }
        self.persist();
    }
}

// No `Drop` impl: window placement is saved debounced from `logic`
// (see `capture_window`/`flush_window_save`), never as a side effect of
// dropping state — a dropped `App` (e.g. in a test) must not write to
// the real user config. Deliberately no onboarding handling on close
// either: games still unconfirmed/unskipped simply remain candidates
// for the next launch, exactly like choosing "Not now".

impl eframe::App for App {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        self.clear
    }

    /// Everything that isn't drawing: background results, folder checks, Windows settings and the
    /// theme. eframe runs this before it builds the root Ui for the frame, so a style change made
    /// here applies to the same frame.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // The custom window frame is drawn in `ui` and set once at creation; nothing
        // toggles decorations or touches native window styles at run time.
        self.poll_results();
        self.poll_verify(ctx);
        self.capture_window(ctx);
        self.flush_window_save(ctx);

        // Minimised: idle quietly — no folder scans (they block on dead
        // roots), no registry polls, and a slow wake cadence instead of
        // the 2s loop below. Restoring the window re-runs everything.
        if ctx.input(|i| i.viewport().minimized.unwrap_or(false)) {
            ctx.request_repaint_after(Duration::from_secs(10));
            return;
        }

        // Renames, new folders and removals are picked up while the app is open.
        if self.folders_checked.is_none_or(|t| t.elapsed() >= FOLDER_CHECK) {
            self.folders_checked = Some(Instant::now());
            self.sync_folders();
        }

        self.refresh_system(ctx);

        let accent = self.effective_accent();
        let key = (self.mode, accent);
        if self.applied != Some(key) {
            self.apply_theme(ctx, accent);
            self.applied = Some(key);
        }

        // Wake periodically so changes to Windows settings are noticed when the app is idle.
        ctx.request_repaint_after(SYSTEM_POLL);
    }
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let accent = self.effective_accent();
        let p = theme::palette(self.mode, accent);
        crate::ui::shell(self, ui, p);
    }

    /// Moves the verification browser into the rect the UI reserved for it
    /// this pass (see `webview::view_id`), hiding it whenever that rect was
    /// not shown (no session, or the pane off screen) — and while the
    /// session is still in its hidden-first phase (`session.shown` false:
    /// the browser may yet load the page on its own, with no window ever
    /// shown). Bounds/visibility are only forwarded on change (see
    /// `webview::BrowserView`), so this per-frame hook no longer
    /// re-activates the child window and steals egui's keyboard focus.
    /// Rects arrive rounded to physical pixels; scaled back to physical
    /// units for the child window. Note the placement is *above* egui's
    /// surface, so anything egui paints over the rect itself (a toast
    /// drifting over the pane) is covered by the webview — the pane keeps
    /// its own controls outside the rect, so nothing interactive is ever
    /// under it.
    fn output_hook(&mut self, ctx: &egui::Context, output: &mut egui::FullOutput) {
        let Some(session) = &self.verify else {
            return;
        };
        let scale = ctx.pixels_per_point();
        match output
            .platform_output
            .embedded_views
            .iter()
            .find(|view| view.id == webview::view_id())
        {
            Some(view) => {
                // Bounds are applied even while hidden: a never-sized
                // webview (wry's CW_USEDEFAULT creation size) can stall
                // or mis-render its page load. Visibility is the only
                // part gated on `shown`.
                let rect = view.visible;
                session.view.set_bounds_physical(
                    (rect.min.x * scale).round() as i32,
                    (rect.min.y * scale).round() as i32,
                    (rect.width() * scale).round().max(0.0) as u32,
                    (rect.height() * scale).round().max(0.0) as u32,
                );
                session.view.set_visible(session.shown);
            }
            None => session.view.set_visible(false),
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::model::test_game as game;

    use super::{
        CHALLENGE_SHOW_DELAY,
        HIDDEN_SHOW_MAX,
        TOAST_DURATION,
        ToastState,
        App,
        OnboardingState,
        demo_onboarding_games,
        onboarding_candidates,
        onboarding_candidates_for,
        session_should_show,
        Duration,
        Instant,
        Game,
        Severity,
    };

    #[test]
    fn onboarding_asks_once_per_unconfirmed_unskipped_game() {
        let games = vec![
            game(1, false, false), // never asked -> ask
            game(2, true, false),   // confirmed -> don't ask
            game(3, false, true),   // skipped -> never ask again
            game(4, false, false),  // never asked -> ask
            game(5, true, true),    // confirmed (skip cleared in practice) -> don't ask
        ];
        assert_eq!(onboarding_candidates(&games), vec![1, 4]);
        assert!(onboarding_candidates(&[]).is_empty());
    }

    #[test]
    fn handle_all_unconfirmed_queue_includes_previously_skipped_games() {
        // The automatic showing never re-asks skipped games; a "handle all
        // unconfirmed" showing (from Settings) does, for that showing only.
        let games = vec![
            game(1, false, false), // never asked -> ask
            game(2, true, false),  // confirmed -> never ask
            game(3, false, true),  // skipped -> only when handling all
            game(4, false, false), // never asked -> ask
            game(5, true, true),   // confirmed -> never ask
        ];
        assert_eq!(onboarding_candidates_for(&games, false), vec![1, 4]);
        assert_eq!(onboarding_candidates_for(&games, true), vec![1, 3, 4]);

        // Starting a showing resets its progress/form state, records
        // whether skipped games are included, and bumps the run id the
        // progress animation keys on.
        let mut state = OnboardingState {
            answered: 7,
            current: Some(1),
            ..Default::default()
        };
        state.start(true);
        assert!(state.open);
        assert!(state.include_skipped);
        assert_eq!(state.answered, 0);
        assert_eq!(state.current, None);
        assert_eq!(state.queue(&games), vec![1, 3, 4]);
        state.start(false);
        assert!(!state.include_skipped);
        assert_eq!(state.queue(&games), vec![1, 4]);
        assert_eq!(state.run_id, 2);

        // Regression: in an include-skipped showing, a game *skipped during
        // the showing* must still leave the queue (via answered_ids) —
        // otherwise Skip keeps re-asking the same game forever there.
        state.start(true);
        state.answered_ids.push(3);
        assert_eq!(state.queue(&games), vec![1, 4]);
        state.answered_ids.push(1);
        assert_eq!(state.queue(&games), vec![4]);

        // Demo mode overrides the library queue either way.
        state.demo = demo_onboarding_games();
        state.start(true);
        let demo_ids: Vec<u64> = state.demo.iter().map(|g| g.id).collect();
        assert_eq!(state.queue(&games), demo_ids);
    }

    #[test]
    fn fetchable_only_includes_confirmed_games_with_url() {
        let paused = game(1, false, true); // skipped, unconfirmed
        let confirmed = game(2, true, false);
        let no_url = Game {
            thread_url: String::new(),
            ..game(3, true, false)
        };
        let unconfirmed = game(4, false, false); // never asked about
        let games = vec![paused, confirmed, no_url, unconfirmed];

        // Batch fetching is confirmed-only: the
        // paused, URL-less and merely-unconfirmed games are all excluded.
        assert_eq!(App::fetchable(&games), vec![2]);
    }

    #[test]
    fn demo_onboarding_games_are_all_candidates() {
        // The demo list must drive the page like real candidates: all
        // unconfirmed and unskipped, in the shapes the form must handle.
        let games = demo_onboarding_games();
        // All demo games are candidates, and their ids are disjoint from
        // the small sequential ids real libraries allocate (so demo games
        // can never shadow a real game in id lookups).
        let demo_ids: Vec<u64> = games.iter().map(|g| g.id).collect();
        assert_eq!(onboarding_candidates(&games), demo_ids);
        assert!(
            demo_ids.iter().all(|&id| id > 1_000_000),
            "demo ids must stay clear of real library ids: {demo_ids:?}"
        );
        assert_eq!(games[0].installed_version, "v0.6");
        assert!(!games[0].thread_url.is_empty());
        assert!(games[1].installed_version.is_empty());
        assert!(games[1].thread_url.is_empty());
        assert_eq!(games[2].installed_version, "1.2.3");
        assert!(games[2].thread_url.is_empty());
    }

    #[test]
    fn hidden_session_shows_on_stuck_challenge_or_hidden_cap() {
        // The stuck-screen regression: a session whose probe never
        // reports a continuous challenge (throttled/absent while hidden)
        // must still surface within the hidden cap, not sit invisible
        // indefinitely (sessions have no overall timeout).
        let started = Instant::now();
        let challenge_since = Some(started);

        assert!(!session_should_show(started, challenge_since, started));
        // Boundaries derive from the constants, not copies of their values:
        // retuning a constant must not break a correct implementation.
        assert!(!session_should_show(
            started,
            challenge_since,
            started + CHALLENGE_SHOW_DELAY - Duration::from_secs(1)
        ));
        assert!(
            session_should_show(started, challenge_since, started + CHALLENGE_SHOW_DELAY),
            "continuous challenge for the grace period shows"
        );
        assert!(
            session_should_show(started, None, started + HIDDEN_SHOW_MAX),
            "no probe classification at all still shows at the hidden cap"
        );
        assert!(!session_should_show(
            started,
            None,
            started + HIDDEN_SHOW_MAX - Duration::from_secs(1)
        ));
    }

    #[test]
    fn toast_bar_drains_over_its_lifetime() {
        let now = Instant::now();
        let toast = ToastState {
            severity: Severity::Info,
            message: String::new(),
            expires: now + TOAST_DURATION / 2,
        };
        // Half the lifetime left at `now`, nothing left at expiry.
        assert!((toast.remaining_fraction(now) - 0.5).abs() < 0.02);
        assert_eq!(toast.remaining_fraction(now + TOAST_DURATION), 0.0);
    }

    #[test]
    fn verified_thread_without_a_game_still_reports_outcome() {
        // The demo session (game id 0, see `DEMO_VERIFY_ENV`) and a game
        // forgotten mid-verification have nothing to apply to, but the
        // extraction outcome must still reach the user instead of closing
        // the pane in silence.
        use crate::f95::ThreadInfo;
        use crate::worker::Worker;

        let ctx = crate::theme::test_context(crate::theme::Mode::Dark);
        let mut app = App {
            library: crate::model::Library::default(),
            skipped_folders: Vec::new(),
            worker: Worker::spawn(ctx),
            pending: 0,
            batch_failed: 0,
            batch_tracker_blocked: false,
            checked_since_summary: Vec::new(),
            batch_ids: Vec::new(),
            batch_deferred: Vec::new(),
            window_dirty_since: None,
            settings: Default::default(),
            window: Default::default(),
            system_dark: true,
            mode: crate::theme::Mode::Dark,
            accent: None,
            system_checked: None,
            folders_checked: None,
            applied: None,
            clear: [0.0; 4],
            row_hover: None,
            settings_open: false,
            onboarding: Default::default(),
            licenses: Default::default(),
            selected_folder: None,
            show_tracked: false,
            selected_tracked: None,
            watch_add_open: false,
            watch_add_name: String::new(),
            watch_add_url: String::new(),
            selected: None,
            edit: Default::default(),
            search: String::new(),
            toast: None,
            updates_collapsed: false,
            webview2_available: false,
            embedded_views: None,
            verify: None,
            verify_queue: Default::default(),
            auto_verify_suppressed: false,
            thread_index_building: false,
            thread_index_ready: false,
            thread_index_error: None,
            thread_index_dismissed: false,
        };

        app.apply_verified_thread(
            0,
            ThreadInfo {
                title: "Some Game [v1.2]".into(),
                version: Some("1.2".into()),
            },
        );
        assert!(
            app.toast
                .as_ref()
                .is_some_and(|toast| toast.message.contains("latest version v1.2")),
            "{:?}",
            app.toast.as_ref().map(|toast| &toast.message)
        );

        app.apply_verified_thread(
            0,
            ThreadInfo {
                title: "Some Game".into(),
                version: None,
            },
        );
        assert!(
            app.toast
                .as_ref()
                .is_some_and(|toast| toast.message.contains("no version was found")),
            "{:?}",
            app.toast.as_ref().map(|toast| &toast.message)
        );

        // Dropping the app is safe now: window placement is saved from
        // `logic`, not `Drop`, so nothing writes to the real user config.
        drop(app);
    }

    #[test]
    fn verify_from_url_validates_before_opening_a_browser() {
        // The shared verify entry point validates the address first, and
        // never opens a session (or marks the game busy) when the address
        // is bad or no window is attached.
        use crate::worker::Worker;

        let ctx = crate::theme::test_context(crate::theme::Mode::Dark);
        let mut app = App {
            library: crate::model::Library {
                games: vec![game(1, true, false)],
                ..Default::default()
            },
            skipped_folders: Vec::new(),
            worker: Worker::spawn(ctx),
            pending: 0,
            batch_failed: 0,
            batch_tracker_blocked: false,
            checked_since_summary: Vec::new(),
            batch_ids: Vec::new(),
            batch_deferred: Vec::new(),
            window_dirty_since: None,
            settings: Default::default(),
            window: Default::default(),
            system_dark: true,
            mode: crate::theme::Mode::Dark,
            accent: None,
            system_checked: None,
            folders_checked: None,
            applied: None,
            clear: [0.0; 4],
            row_hover: None,
            settings_open: false,
            onboarding: Default::default(),
            licenses: Default::default(),
            selected_folder: None,
            show_tracked: false,
            selected_tracked: None,
            watch_add_open: false,
            watch_add_name: String::new(),
            watch_add_url: String::new(),
            selected: None,
            edit: Default::default(),
            search: String::new(),
            toast: None,
            updates_collapsed: false,
            webview2_available: true,
            embedded_views: None,
            verify: None,
            verify_queue: Default::default(),
            auto_verify_suppressed: false,
            thread_index_building: false,
            thread_index_ready: false,
            thread_index_error: None,
            thread_index_dismissed: false,
        };

        app.start_verify_url(1, "https://evil.example/threads/game.1/");
        assert!(app.verify.is_none());
        let game = &app.library.games[0];
        assert!(!game.busy);
        assert!(
            game.error
                .as_deref()
                .is_some_and(|e| e.contains("doesn't look like an F95Zone thread URL")),
            "{:?}",
            game.error
        );
        assert!(
            app.toast
                .as_ref()
                .is_some_and(|toast| toast.message.contains("doesn't look like")),
            "{:?}",
            app.toast.as_ref().map(|toast| &toast.message)
        );

        // A valid address gets as far as browser creation, which here has
        // no window handle to create one in: reported, no session, not busy.
        app.start_verify_url(1, "https://f95zone.to/threads/game.1/");
        assert!(app.verify.is_none());
        assert!(!app.library.games[0].busy);
        assert!(
            app.toast
                .as_ref()
                .is_some_and(|toast| toast.message.contains("unavailable")),
            "{:?}",
            app.toast.as_ref().map(|toast| &toast.message)
        );

        // The browser-search entry point validates the name the same way
        // the HTTP search does, and likewise never opens a session (or
        // marks the game finding) without a window to create one in.
        app.start_search_verify(1, "  ", "");
        assert!(app.verify.is_none());
        assert!(!app.library.games[0].finding_link);
        assert!(
            app.library.games[0]
                .error
                .as_deref()
                .is_some_and(|e| e.contains("Give the game a name first")),
            "{:?}",
            app.library.games[0].error
        );
        app.start_search_verify(1, "Some Game", "v1.0");
        assert!(app.verify.is_none());
        assert!(!app.library.games[0].finding_link);
        assert!(
            app.toast
                .as_ref()
                .is_some_and(|toast| toast.message.contains("unavailable")),
            "{:?}",
            app.toast.as_ref().map(|toast| &toast.message)
        );

        drop(app);
    }

    #[test]
    fn browser_search_results_are_handed_to_candidate_verification() {
        // A results page read back from the browser (bot check passed
        // in-app) becomes a worker candidate-verification request, with
        // the game finding until its result lands; a still-blocked page
        // instead fails with the blocked-search error the UI's solve
        // action keys on.
        use crate::worker::Worker;

        let ctx = crate::theme::test_context(crate::theme::Mode::Dark);
        let mut app = App {
            library: crate::model::Library {
                games: vec![game(1, false, false)],
                ..Default::default()
            },
            skipped_folders: Vec::new(),
            worker: Worker::spawn(ctx),
            pending: 0,
            batch_failed: 0,
            batch_tracker_blocked: false,
            checked_since_summary: Vec::new(),
            batch_ids: Vec::new(),
            batch_deferred: Vec::new(),
            window_dirty_since: None,
            settings: Default::default(),
            window: Default::default(),
            system_dark: true,
            mode: crate::theme::Mode::Dark,
            accent: None,
            system_checked: None,
            folders_checked: None,
            applied: None,
            clear: [0.0; 4],
            row_hover: None,
            settings_open: false,
            onboarding: Default::default(),
            licenses: Default::default(),
            selected_folder: None,
            show_tracked: false,
            selected_tracked: None,
            watch_add_open: false,
            watch_add_name: String::new(),
            watch_add_url: String::new(),
            selected: None,
            edit: Default::default(),
            search: String::new(),
            toast: None,
            updates_collapsed: false,
            webview2_available: true,
            embedded_views: None,
            verify: None,
            verify_queue: Default::default(),
            auto_verify_suppressed: false,
            thread_index_building: false,
            thread_index_ready: false,
            thread_index_error: None,
            thread_index_dismissed: false,
        };

        let results_html = r#"<a rel="nofollow" class="result__a" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Ff95zone.to%2Fthreads%2Fa-night-with-yoruichi.247448%2F&amp;rut=x">A Night With: Yoruichi [v1.0] [Naughty Narratives] - F95zone</a>"#;
        app.apply_browser_search(1, "A Night With: Yoruichi", "v1.0", results_html);
        assert_eq!(app.pending, 1, "verification request submitted");
        assert!(app.library.games[0].finding_link);
        assert!(!app.library.games[0].busy);

        // Still blocked (the check was not actually passed): plain failure
        // on the game, no longer finding, and the error is the
        // blocked-search one the details/onboarding solve buttons key on.
        app.library.games[0].finding_link = false;
        app.pending = 0;
        app.apply_browser_search(1, "A Night With: Yoruichi", "", "<div class=\"anomaly-modal\">x</div>");
        assert_eq!(app.pending, 0);
        assert!(!app.library.games[0].finding_link);
        assert!(
            app.library.games[0]
                .error
                .as_deref()
                .is_some_and(crate::f95::is_search_blocked_error),
            "{:?}",
            app.library.games[0].error
        );

        drop(app);
    }

    #[test]
    fn queued_verifies_dedupe_drain_and_cancel_suppresses() {
        // Blocked operations queue for automatic browser resumption,
        // deduped, one session at a time; cancelling drops the queue and
        // suppresses further automatic sessions.
        use super::QueuedVerify;
        use crate::worker::Worker;

        let ctx = crate::theme::test_context(crate::theme::Mode::Dark);
        let mut app = App {
            library: crate::model::Library {
                games: vec![game(1, true, false)],
                ..Default::default()
            },
            skipped_folders: Vec::new(),
            worker: Worker::spawn(ctx),
            pending: 0,
            batch_failed: 0,
            batch_tracker_blocked: false,
            checked_since_summary: Vec::new(),
            batch_ids: Vec::new(),
            batch_deferred: Vec::new(),
            window_dirty_since: None,
            settings: Default::default(),
            window: Default::default(),
            system_dark: true,
            mode: crate::theme::Mode::Dark,
            accent: None,
            system_checked: None,
            folders_checked: None,
            applied: None,
            clear: [0.0; 4],
            row_hover: None,
            settings_open: false,
            onboarding: Default::default(),
            licenses: Default::default(),
            selected_folder: None,
            show_tracked: false,
            selected_tracked: None,
            watch_add_open: false,
            watch_add_name: String::new(),
            watch_add_url: String::new(),
            selected: None,
            edit: Default::default(),
            search: String::new(),
            toast: None,
            updates_collapsed: false,
            webview2_available: true,
            embedded_views: None,
            verify: None,
            verify_queue: Default::default(),
            auto_verify_suppressed: false,
            thread_index_building: false,
            thread_index_ready: false,
            thread_index_error: None,
            thread_index_dismissed: false,
        };

        app.enqueue_verify(QueuedVerify::Thread { id: 1, url: String::new() });
        app.enqueue_verify(QueuedVerify::Thread { id: 1, url: String::new() });
        app.enqueue_verify(QueuedVerify::Search {
            id: 1,
            name: "game1".into(),
            version: String::new(),
        });
        assert_eq!(app.verify_queue.len(), 2, "duplicate thread verify dropped");

        // With no window to create a browser in, starting drains the queue
        // (each item reported unavailable) instead of retrying forever.
        app.start_next_queued_verify();
        assert!(app.verify.is_none());
        assert!(app.verify_queue.is_empty());

        app.enqueue_verify(QueuedVerify::Thread { id: 1, url: String::new() });
        assert_eq!(app.verify_queue.len(), 1);
        app.cancel_verify();
        assert!(app.verify_queue.is_empty());
        assert!(app.auto_verify_suppressed);
        app.enqueue_verify(QueuedVerify::Thread { id: 1, url: String::new() });
        assert!(
            app.verify_queue.is_empty(),
            "suppressed: nothing queues until the user next initiates a check/search"
        );

        drop(app);
    }

    #[test]
    fn batch_summary_counts_successes_and_failures_against_the_batch_set() {
        // Regression: the gate used to be "successes > 1", so a 2-game
        // batch with 1 success + 1 error produced no summary at all.
        let mut app = App::test_app(crate::model::Library {
            games: vec![game(1, true, false), game(2, true, false)],
            ..Default::default()
        });
        app.batch_ids = vec![1, 2];
        app.checked_since_summary = vec![1];
        app.batch_failed = 1;
        app.maybe_fire_batch_summary();
        assert!(app.batch_ids.is_empty(), "batch consumed");
        assert!(
            app.toast
                .as_ref()
                .is_some_and(|t| t.message.contains("1 game could not be checked")),
            "{:?}",
            app.toast.as_ref().map(|t| &t.message)
        );
        drop(app);
    }

    #[test]
    fn batch_summary_waits_for_deferred_verify_outcomes() {
        // An escalated batch game must hold the summary until its browser
        // outcome lands — firing at pending==0 used to report the batch
        // before the retry even started.
        let mut app = App::test_app(crate::model::Library {
            games: vec![game(1, true, false), game(2, true, false)],
            ..Default::default()
        });
        app.batch_ids = vec![1, 2];
        app.checked_since_summary = vec![1];
        app.batch_deferred = vec![2];
        app.maybe_fire_batch_summary();
        assert!(app.toast.is_none(), "summary must wait for the deferred game");
        assert_eq!(app.batch_ids.len(), 2);

        assert!(app.resolve_deferred_verify(2, true));
        assert!(app.batch_ids.is_empty(), "batch consumed on resolution");
        assert!(
            app.toast
                .as_ref()
                .is_some_and(|t| t.message.contains("up to date")),
            "{:?}",
            app.toast.as_ref().map(|t| &t.message)
        );
        drop(app);
    }

    #[test]
    fn save_edit_refuses_empty_name_and_unknown_game_without_phantom_success() {
        let mut app = App::test_app(crate::model::Library {
            games: vec![game(1, true, false)],
            ..Default::default()
        });
        app.selected = Some(1);
        app.edit.name = "  ".into();
        app.edit.url = String::new();
        app.edit.version = "v1.0".into();
        assert!(!app.save_edit(1), "empty name refuses the save");
        assert_eq!(app.library.games[0].name, "game1", "stored name untouched");

        app.edit.name = "Renamed".into();
        assert!(!app.save_edit(999), "unknown id: no phantom success");
        assert!(
            app.toast
                .as_ref()
                .is_none_or(|t| !t.message.contains("Changes saved")),
            "no success toast for a game that does not exist"
        );
        drop(app);
    }
}

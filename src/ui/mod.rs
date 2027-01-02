//! All rendering.
//!
//! `shell` lays out the window (custom title bar, navigation pane, optional
//! details pane, central page, window border/resize grips) and dispatches to
//! the per-page submodules. Page functions are `impl App` methods defined in
//! those submodules, so they read `self` exactly as they did when everything
//! lived in `main.rs`; commands that mutate state live in `crate::app`.

mod details;
mod library;
mod licenses;
mod nav;
mod onboarding;
mod settings;
mod watchlist;

use std::time::{Duration, Instant};

use eframe::egui;

use crate::app::{App, VerifyKind};
use crate::theme::Palette;
use crate::{frame, icons, widgets};

/// Width of the navigation (left) panel.
const NAV_WIDTH: f32 = 248.0;

/// Width of the details (right) panel.
const DETAILS_WIDTH: f32 = 320.0;

/// How often the app wakes while a toast is showing, so its timer bar
/// drains smoothly (and it still dismisses on time) while idle.
const TOAST_REPAINT: Duration = Duration::from_millis(16);

/// What the full-screen onboarding page-progression renders this frame:
/// the onboarding page itself, a browser verification covering it (also
/// full-scope — see the `Verify` arm in `shell`), or the normal panes.
/// Extracted as a pure decision so the precedence is testable without a
/// real browser session.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum OnboardingMode {
    Page,
    Verify,
    Normal,
}

fn onboarding_mode(open: bool, has_candidates: bool, verify_active: bool) -> OnboardingMode {
    if open && has_candidates {
        if verify_active {
            OnboardingMode::Verify
        } else {
            OnboardingMode::Page
        }
    } else {
        OnboardingMode::Normal
    }
}

/// Draws the panels of the main window and the page under them. Called once
/// per frame from `eframe::App::ui` (see `crate::app`).
pub(crate) fn shell(app: &mut App, ui: &mut egui::Ui, p: Palette) {
    // Custom title bar: badge + title left, caption buttons right, drag area
    // in between (see frame.rs). One uniform shade for the whole app — title
    // bar, side panes and page all share the page colour; game entries
    // differentiate themselves with alternating grey row shades instead.
    egui::Panel::top("title_bar")
        .exact_size(frame::TITLE_BAR_HEIGHT)
        .resizable(false)
        .show_separator_line(false)
        .frame(egui::Frame::NONE.fill(p.layer))
        .show(ui, |ui| frame::title_bar(ui, &p));

    // Full-screen onboarding takes the whole area under the title bar while
    // it is showing; the normal panes only appear once it is done. In demo
    // mode the candidates are the synthetic demo games, not the library's.
    let has_onboarding_candidates = !app.onboarding.queue(&app.library.games).is_empty();
    match onboarding_mode(
        app.onboarding.open,
        has_onboarding_candidates,
        app.verify.is_some(),
    ) {
        OnboardingMode::Page => {
            // The thread-index build (or its failure) interrupts onboarding
            // up front, before the first game is asked about.
            let mut index_action = None;
            egui::CentralPanel::default()
                .frame(
                    egui::Frame::NONE
                        .fill(p.layer)
                        .inner_margin(egui::Margin::same(24)),
                )
                .show(ui, |ui| {
                    if app.thread_index_screen_visible() {
                        index_action = thread_index_page(app, ui, &p);
                    } else {
                        app.onboarding_page(ui, &p);
                    }
                });
            match index_action {
                Some(ThreadIndexAction::Retry) => app.retry_thread_index(),
                Some(ThreadIndexAction::ContinueWithout) => {
                    app.continue_without_thread_index()
                }
                None => {}
            }
            show_toast(app, ui, &p);
            frame::window_border(ui, &p, app.window.maximized);
            frame::resize_handles(ui, app.window.maximized);
            return;
        }
        OnboardingMode::Verify => {
            // A browser verification started from onboarding (a find-link
            // search or thread check the bot check blocked) takes over
            // the *full* scope too — no sidebar, no details pane — so
            // there is no way to wander off and escape the onboarding
            // page behind the session. The session keeps polling, and
            // onboarding simply resumes when it ends.
            let mut cancel_verify = false;
            egui::CentralPanel::default()
                .frame(
                    egui::Frame::NONE
                        .fill(p.layer)
                        .inner_margin(egui::Margin::same(24)),
                )
                .show(ui, |ui| {
                    cancel_verify = verify_page(app, ui, &p);
                });
            if cancel_verify {
                app.cancel_verify();
            }
            show_toast(app, ui, &p);
            frame::window_border(ui, &p, app.window.maximized);
            frame::resize_handles(ui, app.window.maximized);
            return;
        }
        OnboardingMode::Normal => {}
    }
    if app.onboarding.open && !has_onboarding_candidates {
        // The queue drained (last game answered on the previous frame).
        // (Not merely because a verification is covering the page: that
        // must leave `open` set so onboarding resumes afterwards.)
        app.onboarding.close();
    }

    egui::Panel::left("nav")
        .exact_size(NAV_WIDTH)
        .resizable(false)
        .show_separator_line(true)
        .frame(
            egui::Frame::NONE
                .fill(p.layer)
                .inner_margin(egui::Margin::symmetric(12, 12)),
        )
        .show(ui, |ui| app.nav_pane(ui, &p));

    // The details pane belongs to the library page: while Settings replaces
    // the central page it is hidden (not deselected), so closing Settings
    // returns to the same game with its edit buffers intact. On the
    // tracked-games tab the same pane shows the selected tracked entry
    // instead (see `ui::watchlist`) — the tab is the list, the pane is
    // the per-game editor, exactly like installed games.
    if !app.settings_open {
        if let Some(id) = app.selected {
            let action = egui::Panel::right("details")
                .exact_size(DETAILS_WIDTH)
                .resizable(false)
                .show_separator_line(true)
                .frame(
                    egui::Frame::NONE
                        .fill(p.layer)
                        .inner_margin(egui::Margin::same(16)),
                )
                .show(ui, |ui| app.detail_panel(ui, &p, id))
                .inner;

            if let Some(action) = action {
                app.handle_detail(id, action);
            }
        } else if app.show_tracked
            && let Some(id) = app.selected_tracked
        {
            let action = egui::Panel::right("tracked-details")
                .exact_size(DETAILS_WIDTH)
                .resizable(false)
                .show_separator_line(true)
                .frame(
                    egui::Frame::NONE
                        .fill(p.layer)
                        .inner_margin(egui::Margin::same(16)),
                )
                .show(ui, |ui| app.tracked_detail_panel(ui, &p, id))
                .inner;

            if let Some(action) = action {
                app.handle_tracked_detail(id, action);
            }
        }
    }

    // An active browser verification (see `crate::webview`) replaces the
    // central page: egui only draws its header/instructions around the
    // reserved rect, the native webview itself is placed by the app's
    // `output_hook`. Controls stay outside that rect, so the webview
    // (which sits above egui's surface) never covers anything clickable.
    let mut cancel_verify = false;
    let mut index_action = None;
    egui::CentralPanel::default()
        .frame(
            egui::Frame::NONE
                .fill(p.layer)
                .inner_margin(egui::Margin::same(24)),
        )
        .show(ui, |ui| {
            // Verify takes precedence over every other central page
            // (Settings included): a session — hidden-first included —
            // must never be stranded invisible with its Cancel button
            // unreachable behind another page.
            if app.verify.is_some() {
                cancel_verify = verify_page(app, ui, &p);
            } else if app.thread_index_screen_visible() {
                // A first find-link search queues the index build ahead of
                // itself: the build (or its failure) shows here, in place
                // of the page, instead of stalling the search silently.
                index_action = thread_index_page(app, ui, &p);
            } else {
                app.content(ui, &p);
            }
        });
    if cancel_verify {
        app.cancel_verify();
    }
    match index_action {
        Some(ThreadIndexAction::Retry) => app.retry_thread_index(),
        Some(ThreadIndexAction::ContinueWithout) => app.continue_without_thread_index(),
        None => {}
    }

    show_toast(app, ui, &p);

    // Window border and resize grips last, on top of everything.
    frame::window_border(ui, &p, app.window.maximized);
    frame::resize_handles(ui, app.window.maximized);
}

/// What the user chose in a suggested-thread prompt.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum SuggestedLinkAction {
    /// Accept the suggestion.
    Confirm,
    /// Dismiss the suggestion.
    Reject,
}

/// The "Suggested thread — is this the right game?" prompt shared by the
/// details pane and onboarding: the suggestion's title and URL with
/// Confirm/Reject buttons. `confirm_with_icon` selects the details pane's
/// icon-button flavour for Confirm; onboarding uses a plain text button.
/// Returns the choice, if a button was clicked.
pub(crate) fn suggested_thread_prompt(
    ui: &mut egui::Ui,
    p: &Palette,
    title: &str,
    url: &str,
    confirm_with_icon: bool,
) -> Option<SuggestedLinkAction> {
    ui.label(
        egui::RichText::new("Suggested thread — is this the right game?")
            .small()
            .strong()
            .color(p.accent_text),
    );
    ui.label(egui::RichText::new(title).small().color(p.text_secondary));
    ui.label(egui::RichText::new(url).small().color(p.text_secondary));
    ui.add_space(4.0);
    let mut action = None;
    ui.horizontal(|ui| {
        let confirm = if confirm_with_icon {
            widgets::button(ui, p, icons::checkmark(), "Confirm link", true, true)
        } else {
            widgets::button_text(ui, p, "Confirm link", true, true)
        };
        if confirm.clicked() {
            action = Some(SuggestedLinkAction::Confirm);
        }
        if widgets::button_text(ui, p, "Reject", false, true).clicked() {
            action = Some(SuggestedLinkAction::Reject);
        }
    });
    action
}

/// What the user chose on the thread-index screen.
#[derive(Clone, Copy, PartialEq)]
enum ThreadIndexAction {
    /// Download failed: try building the index again.
    Retry,
    /// Proceed without the index (web search only for finding threads).
    ContinueWithout,
}

/// The thread-index build/error screen: shown while the first index
/// download runs and when it has failed, in place of the page the user was
/// on, so neither state reads as a hang. Returns the user's choice, if any.
fn thread_index_page(app: &mut App, ui: &mut egui::Ui, p: &Palette) -> Option<ThreadIndexAction> {
    let mut action = None;
    ui.vertical_centered(|ui| {
        ui.add_space(48.0);
        if let Some(error) = &app.thread_index_error {
            ui.label(egui::RichText::new("Couldn't download the thread index").size(24.0).strong());
            ui.add_space(8.0);
            ui.label(
                egui::RichText::new(error.as_str())
                    .small()
                    .color(p.text_secondary),
            );
            ui.add_space(16.0);
            ui.horizontal(|ui| {
                if widgets::button_text(ui, p, "Try again", true, true).clicked() {
                    action = Some(ThreadIndexAction::Retry);
                }
                if widgets::button_text(ui, p, "Continue without index", false, true).clicked() {
                    action = Some(ThreadIndexAction::ContinueWithout);
                }
            });
        } else {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(egui::RichText::new("Building the thread index").size(24.0).strong());
            });
            ui.add_space(8.0);
            ui.label(
                egui::RichText::new(
                    "Downloading the list of F95Zone threads (about 28 MB, first time only). \
                     Finding a thread by name uses this list, so it waits until the download finishes.",
                )
                .small()
                .color(p.text_secondary),
            );
            ui.add_space(16.0);
            if widgets::button_text(ui, p, "Continue without index", false, true).clicked() {
                action = Some(ThreadIndexAction::ContinueWithout);
            }
        }
    });
    action
}

/// The browser-verification page (see `crate::webview`): header and
/// instructions in egui around the rect reserved for the native webview,
/// which the app's `output_hook` moves into place. Returns true when the
/// user cancels (the caller then ends the session).
fn verify_page(app: &mut App, ui: &mut egui::Ui, p: &Palette) -> bool {
    let game_name = app
        .verify
        .as_ref()
        .and_then(|session| {
            app.library
                .games
                .iter()
                .find(|game| game.id == session.game_id)
                .map(|game| game.name.clone())
                .or_else(|| {
                    app.library
                        .watchlist
                        .iter()
                        .find(|game| game.id == session.game_id)
                        .map(|game| game.name.clone())
                })
        })
        // Gameless sessions (the demo, or a game forgotten mid-verification)
        // still get a sane heading.
        .unwrap_or_else(|| "thread".to_string());
    // Thread sessions verify a thread page; search sessions solve
    // DuckDuckGo's bot check and read its results. Heading and
    // instructions say which is happening.
    let is_search = app
        .verify
        .as_ref()
        .is_some_and(|session| matches!(session.kind, VerifyKind::Search { .. }));
    // Sessions start hidden (see `crate::webview`): while `shown` is false
    // the browser may still load the page on its own, so the pane says so
    // instead of presenting an empty area as if a browser were showing.
    let shown = app.verify.as_ref().is_some_and(|session| session.shown);
    let heading = match (is_search, shown) {
        (true, true) => format!("Solve the search check for {game_name}"),
        (true, false) => format!("Checking the search for {game_name}"),
        (false, true) => format!("Pass the Cloudflare check for {game_name}"),
        (false, false) => format!("Checking {game_name}"),
    };
    let instructions = if !shown {
        "The browser is checking in the background. If a check needs you, it will appear \
         here — the page is loaded for you, there is nowhere to navigate."
    } else if is_search {
        "If a DuckDuckGo check appears below, complete it — the search results then load \
         normally and this app reads them automatically. Candidates are still verified \
         against F95Zone and only ever suggested, never saved unchecked."
    } else {
        "If a Cloudflare check appears below, complete it — the thread then loads \
         normally and this app reads it automatically. The page is only read, \
         nothing is submitted or downloaded."
    };
    let mut cancel = false;
    ui.horizontal(|ui| {
        // Fit the heading into the width left by Cancel: game names can
        // exceed the pane (the screenshot that motivated this), and an
        // untruncated label shoved the button off-screen — leaving no way
        // out of a stuck session. `fitted_label` ellipsizes and offers
        // the full heading on hover.
        let heading_width = (ui.available_width() - 104.0).max(40.0);
        widgets::fitted_label(
            ui,
            &heading,
            egui::FontId::proportional(18.0),
            p.text,
            heading_width,
            true,
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if widgets::button(ui, p, icons::dismiss(), "Cancel", false, true).clicked() {
                cancel = true;
            }
        });
    });
    ui.add_space(4.0);
    ui.add(
        egui::Label::new(
            egui::RichText::new(instructions)
                .small()
                .color(p.text_secondary),
        )
        .wrap(),
    );
    ui.add_space(8.0);
    // Above egui's surface: the native child window draws here and takes
    // its own input (see `App::output_hook`).
    ui.add(egui::EmbeddedView::new(crate::webview::view_id()).above());
    cancel
}

/// The transient toast (batch-check summaries): a card hovering at the top
/// of the window — over the panes, pushing nothing around — that dismisses
/// itself when its lifetime runs out. The draining bar flush with its
/// bottom edge shows how long it has left; the card's own dismiss button
/// also closes it early. Returns nothing; expiry/dismissal clears the toast.
pub(crate) fn show_toast(app: &mut App, ui: &mut egui::Ui, p: &Palette) {
    let Some(toast) = &app.toast else {
        return;
    };
    let now = Instant::now();
    if now >= toast.expires {
        app.toast = None;
        return;
    }
    let fraction = toast.remaining_fraction(now);
    let (severity, message) = (toast.severity, toast.message.clone());

    // Wake periodically so the bar drains smoothly and the toast still
    // dismisses on time while the app is otherwise idle.
    ui.ctx().request_repaint_after(TOAST_REPAINT);

    let response = egui::Area::new(ui.make_persistent_id("toast"))
        .anchor(
            egui::Align2::CENTER_TOP,
            egui::vec2(0.0, frame::TITLE_BAR_HEIGHT + 12.0),
        )
        .order(egui::Order::Foreground)
        .show(ui.ctx(), |ui| {
            ui.set_max_width(520.0);
            let (dismissed, card_rect) = widgets::info_bar(ui, p, severity, &message);

            // Bottom-edge timer bar, flush with the card's bottom edge and
            // exactly the card's width (sized from the card's own rect —
            // the area's `min_rect` can be wider than the shrink-wrapped
            // card, which made earlier versions of this bar overshoot).
            // Drawn over the card's bottom 3px, with the card's corner
            // radius (4, as in `info_bar`) on its lower corners.
            let bar_rect = egui::Rect::from_min_size(
                egui::pos2(card_rect.left(), card_rect.bottom() - 3.0),
                egui::vec2(card_rect.width(), 3.0),
            );
            let bottom_radius = egui::CornerRadius {
                nw: 0,
                ne: 0,
                sw: 4,
                se: 4,
            };
            let painter = ui.painter();
            painter.rect_filled(bar_rect, bottom_radius, p.divider);
            let filled = egui::Rect::from_min_size(
                bar_rect.min,
                egui::vec2(bar_rect.width() * fraction, bar_rect.height()),
            );
            painter.rect_filled(filled, bottom_radius, widgets::severity_color(p, severity));
            dismissed
        });
    if response.inner {
        app.toast = None;
    }
}

#[cfg(test)]
mod tests {
    use crate::app::{App, ToastState};
    use crate::model::{test_game, test_tracked_game};
    use crate::theme::{self, Mode};
    use crate::worker::Worker;

    use super::{shell, Duration, Instant, egui, widgets};

    fn shape_texts(shapes: &[egui::epaint::ClippedShape], out: &mut String) {
        fn collect(shape: &egui::epaint::Shape, out: &mut String) {
            match shape {
                egui::epaint::Shape::Text(text) => out.push_str(text.galley.text()),
                egui::epaint::Shape::Vec(nested) => {
                    for shape in nested {
                        collect(shape, out);
                    }
                }
                _ => {}
            }
        }
        for clipped in shapes {
            collect(&clipped.shape, out);
        }
    }

    /// Renders the whole shell headlessly with one game selected and
    /// returns every text drawn, for asserting which panes were shown.
    fn rendered_text(
        settings_open: bool,
        pending: usize,
        toast: Option<ToastState>,
        onboarding_demo: bool,
    ) -> String {
        let ctx = theme::test_context(Mode::Dark);

        let mut app = App {
            library: crate::model::Library {
                games: vec![test_game(1, true, false)],
                ..Default::default()
            },
            skipped_folders: Vec::new(),
            worker: Worker::spawn(ctx.clone()),
            pending,
            batch_failed: 0,
            batch_tracker_blocked: false,
            checked_since_summary: Vec::new(),
            batch_ids: Vec::new(),
            batch_deferred: Vec::new(),
            window_dirty_since: None,
            settings: Default::default(),
            window: Default::default(),
            system_dark: true,
            mode: Mode::Dark,
            accent: None,
            system_checked: None,
            folders_checked: None,
            applied: None,
            clear: [0.0; 4],
            row_hover: None,
            settings_open,
            onboarding: Default::default(),
            licenses: Default::default(),
            selected_folder: None,
            show_tracked: false,
            selected_tracked: None,
            watch_add_open: false,
            watch_add_name: String::new(),
            watch_add_url: String::new(),
            selected: Some(1),
            edit: Default::default(),
            search: String::new(),
            toast,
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
        if onboarding_demo {
            app.onboarding.demo = crate::app::demo_onboarding_games();
            app.onboarding.open = true;
        }
        // Warm-up frame: egui areas position themselves from the previous
        // frame's rect, so an anchored area's first frame is not its
        // steady state.
        theme::run_headless(&ctx, Mode::Dark, egui::vec2(1400.0, 800.0), |ui, p| {
            shell(&mut app, ui, *p);
        });
        let output = theme::run_headless(&ctx, Mode::Dark, egui::vec2(1400.0, 800.0), |ui, p| {
            shell(&mut app, ui, *p);
        });
        // Dropping is safe: window placement saves from `logic`, not `Drop`.
        drop(app);

        let mut text = String::new();
        shape_texts(&output.shapes, &mut text);
        text
    }

    /// Regression: opening Settings with a game selected showed the
    /// Settings page squeezed next to the still-visible details pane.
    /// The pane must hide while Settings is open (selection itself is
    /// retained, so closing Settings brings it back).
    #[test]
    fn details_pane_hides_while_settings_is_open() {
        let with_settings = rendered_text(true, 0, None, false);
        assert!(with_settings.contains("Settings"), "settings page drawn");
        assert!(
            !with_settings.contains("Display name"),
            "details pane must be hidden while Settings is open"
        );

        let without_settings = rendered_text(false, 0, None, false);
        assert!(
            without_settings.contains("Display name"),
            "details pane drawn when Settings is closed"
        );
    }

    /// Checking state lives on the Check confirmed button (no inline
    /// status row), and the batch summary toasts at the top until it
    /// expires instead of taking layout space above the list.
    #[test]
    fn checking_state_on_button_and_summary_toasts() {
        let checking = rendered_text(false, 2, None, false);
        assert!(
            checking.contains("Checking...") && !checking.contains("Checking 2"),
            "button shows a constant checking label, whatever the count: {checking:?}"
        );

        let toast = ToastState {
            severity: widgets::Severity::Info,
            message: "3 games have updates available".to_string(),
            expires: Instant::now() + Duration::from_secs(5),
        };
        let toasted = rendered_text(false, 0, Some(toast), false);
        assert!(
            toasted.contains("have updates available"),
            "active toast drawn: {toasted:?}"
        );

        let expired = ToastState {
            severity: widgets::Severity::Info,
            message: "3 games have updates available".to_string(),
            expires: Instant::now() - Duration::from_secs(1),
        };
        let gone = rendered_text(false, 0, Some(expired), false);
        assert!(
            !gone.contains("have updates available"),
            "expired toast must not be drawn"
        );
    }

    /// The sidebar carries a single "Tracked games" tab entry (with
    /// count) below the watched folders; opening it shows the tracked
    /// tab page (explanation, check-all, the entry's latest version)
    /// with the selected entry's editor in the details pane — and no
    /// installed-version confirmation anywhere.
    #[test]
    fn tracked_tab_and_details_pane_render() {
        let ctx = theme::test_context(Mode::Dark);
        let mut entry = test_tracked_game(9);
        entry.name = "Wanted Game".into();
        entry.current_version = "v1.2".into();
        entry.latest_version = Some("v1.3".into());
        let mut app = App::test_app(crate::model::Library {
            games: vec![test_game(1, true, false)],
            watchlist: vec![entry],
            ..Default::default()
        });
        app.select_tracked(9);
        assert!(app.show_tracked, "selecting a tracked entry opens the tab");
        assert_eq!(app.selected_tracked, Some(9));
        assert_eq!(app.selected, None, "selecting tracked clears installed selection");
        assert_eq!(app.edit.name, "Wanted Game");
        assert_eq!(app.edit.url, "https://f95zone.to/threads/game.1/");

        theme::run_headless(&ctx, Mode::Dark, egui::vec2(1400.0, 800.0), |ui, p| {
            shell(&mut app, ui, *p);
        });
        let output = theme::run_headless(&ctx, Mode::Dark, egui::vec2(1400.0, 800.0), |ui, p| {
            shell(&mut app, ui, *p);
        });
        drop(app);

        let mut text = String::new();
        shape_texts(&output.shapes, &mut text);
        assert!(text.contains("Tracked games (1)"), "sidebar tab entry with count: {text:?}");
        assert!(text.contains("Check all tracked"), "tab bulk-check command: {text:?}");
        assert!(text.contains("Track a game"), "tab add command: {text:?}");
        assert!(text.contains("Wanted Game"), "entry listed in the tab: {text:?}");
        assert!(
            text.contains("Current v1.2 · Latest v1.3"),
            "both versions in the list row: {text:?}"
        );
        assert!(text.contains("UPDATE AVAILABLE"), "update status from current version: {text:?}");
        assert!(text.contains("Current version"), "current version field in details: {text:?}");
        assert!(text.contains("Not installed yet"), "details pane note: {text:?}");
        assert!(text.contains("Mark as installed"), "promote action in details: {text:?}");
        assert!(text.contains("Stop tracking"), "remove action in details: {text:?}");
        assert!(
            !text.contains("Confirm version"),
            "tracked UI must not ask to confirm an installed version: {text:?}"
        );
    }

    /// The tracked tab (list row plus the selected entry's details
    /// pane) also lays out at the minimum window size, where the
    /// central pane is only a few hundred points wide and the row
    /// buttons must stack under the text instead of overflowing.
    #[test]
    fn tracked_tab_renders_at_minimum_window_size() {
        let ctx = theme::test_context(Mode::Dark);
        let mut entry = test_tracked_game(9);
        entry.name = "Wanted Game".into();
        entry.current_version = "v1.2".into();
        entry.latest_version = Some("v1.3".into());
        let mut app = App::test_app(crate::model::Library {
            games: vec![test_game(1, true, false)],
            watchlist: vec![entry],
            ..Default::default()
        });
        app.select_tracked(9);

        theme::run_headless(&ctx, Mode::Dark, egui::vec2(960.0, 560.0), |ui, p| {
            shell(&mut app, ui, *p);
        });
        let output = theme::run_headless(&ctx, Mode::Dark, egui::vec2(960.0, 560.0), |ui, p| {
            shell(&mut app, ui, *p);
        });
        drop(app);

        let mut text = String::new();
        shape_texts(&output.shapes, &mut text);
        assert!(text.contains("Wanted Game"), "row name at minimum size: {text:?}");
        assert!(text.contains("Details"), "row actions at minimum size: {text:?}");
        assert!(text.contains("Game page"), "row actions at minimum size: {text:?}");
        assert!(text.contains("Current version"), "details field at minimum size: {text:?}");
        assert!(text.contains("Mark as installed"), "promote action at minimum size: {text:?}");
    }

    /// While onboarding is showing, a running browser verification
    /// covers the *whole* window (no sidebar to escape through) — the
    /// precedence decision behind that, for every combination.
    #[test]
    fn onboarding_mode_verify_covers_the_full_scope() {
        use super::{OnboardingMode, onboarding_mode};
        assert_eq!(onboarding_mode(true, true, false), OnboardingMode::Page);
        assert_eq!(onboarding_mode(true, true, true), OnboardingMode::Verify);
        assert_eq!(onboarding_mode(true, false, true), OnboardingMode::Normal);
        assert_eq!(onboarding_mode(false, true, true), OnboardingMode::Normal);
        assert_eq!(onboarding_mode(false, false, false), OnboardingMode::Normal);
    }

    /// The onboarding demo mode (`Z95_DEMO_ONBOARDING=1`) shows the real
    /// full-screen onboarding page over synthetic games in the real shell:
    /// heading, progress, first demo game and its form, and none of the
    /// normal panes behind it.
    #[test]
    fn onboarding_demo_page_renders_over_demo_games() {
        let text = rendered_text(false, 0, None, true);
        assert!(text.contains("Set up your games"), "heading drawn: {text:?}");
        assert!(text.contains("3 to go"), "progress drawn: {text:?}");
        assert!(text.contains("Demo Game One"), "first demo game drawn: {text:?}");
        assert!(text.contains("Confirm version"), "confirm action drawn: {text:?}");
        assert!(
            !text.contains("Display name"),
            "normal details pane must not show behind onboarding: {text:?}"
        );
    }
}


//! The full-screen onboarding page: confirm each unconfirmed game's
//! installed version (and optionally its thread link), or skip it — for this
//! launch ("Not now") or for good ("Skip all").

use eframe::egui::{self, FontId, RichText};

use crate::app::{onboarding_candidates, App};
use crate::f95;
use crate::theme::{Palette, FONT_SMALL};
use crate::widgets::{fitted_label, Severity};
use crate::{icons, widgets};

/// Width of the onboarding form's text fields (version and thread URL).
const FIELD_WIDTH: f32 = 500.0;

/// Width of the onboarding progress bar.
const PROGRESS_WIDTH: f32 = 540.0;

/// What the user chose on the onboarding page for the current game, or for
/// the remaining games as a whole.
#[derive(Clone, Copy)]
enum OnboardAction {
    /// Confirm this game's version (and the URL in the form, if any).
    Confirm,
    /// Skip this game for good.
    Skip,
    /// Search for this game's thread link.
    FindLink,
    /// Accept the suggested thread link into the form's URL field.
    ConfirmLink,
    /// Dismiss the suggested thread link.
    RejectLink,
    /// Skip every remaining game for good.
    SkipAll,
    /// Stop for now: remaining games are asked again at next launch.
    Defer,
}

impl App {
    /// Full-screen onboarding, one game at a time: confirm its installed
    /// version (correcting the guessed one if needed), optionally fill in or
    /// auto-find its thread link, or skip the game. Skipping is permanent for
    /// that game — never asked again, fetching paused until a version is
    /// manually confirmed in its details. The footer offers the same choice
    /// for *all* remaining games, compactly: "Skip all" (for good) or
    /// "Not now" (asked again next launch).
    pub(crate) fn onboarding_page(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let candidates = onboarding_candidates(&self.library.games);
        let Some(id) = candidates.first().copied() else {
            self.onboarding.open = false;
            return;
        };
        let Some(game) = self.library.games.iter().find(|g| g.id == id).cloned() else {
            self.onboarding.open = false;
            return;
        };
        if self.onboarding.current != Some(id) {
            self.onboarding.current = Some(id);
            self.onboarding.version = game.installed_version.clone();
            self.onboarding.url = game.thread_url.clone();
        }
        let remaining = candidates.len();
        let answered = self.onboarding.answered;

        let mut action: Option<OnboardAction> = None;

        egui::ScrollArea::vertical()
            .id_salt("onboarding")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                // Notifications (find-link results, URL validation, save
                // errors) are toasts overlaid by the shell, which covers
                // this page too — no in-flow banner to draw here.
                ui.vertical_centered(|ui| {
                    ui.add_space(18.0);
                    ui.label(RichText::new("Set up your games").size(28.0).strong());
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new("Confirm each game's installed version. Skipped games aren't checked for updates.")
                            .small()
                            .color(p.text_secondary),
                    );
                    ui.add_space(10.0);
                    let total = (answered + remaining) as f32;
                    let fraction = if total > 0.0 {
                        answered as f32 / total
                    } else {
                        1.0
                    };
                    ui.add(egui::ProgressBar::new(fraction).desired_width(PROGRESS_WIDTH));
                    ui.label(
                        RichText::new(format!("{remaining} to go"))
                            .small()
                            .color(p.text_secondary),
                    );
                    ui.add_space(16.0);

                    widgets::card_frame(p, egui::Margin::same(16)).show(ui, |ui| {
                            let width = ui.available_width();
                            fitted_label(ui, &game.name, FontId::proportional(20.0), p.text, width, true);
                            fitted_label(
                                ui,
                                &game.folder.display().to_string(),
                                FONT_SMALL,
                                p.text_secondary,
                                width,
                                false,
                            );
                            ui.add_space(10.0);
                            ui.label(
                                RichText::new("Installed version")
                                    .small()
                                    .color(p.text_secondary),
                            );
                            ui.add(
                                egui::TextEdit::singleline(&mut self.onboarding.version)
                                    .desired_width(FIELD_WIDTH),
                            );
                            ui.add_space(8.0);
                            ui.label(
                                RichText::new("F95Zone thread URL")
                                    .small()
                                    .color(p.text_secondary),
                            );
                            ui.add(
                                egui::TextEdit::singleline(&mut self.onboarding.url)
                                    .hint_text("https://f95zone.to/threads/...")
                                    .desired_width(FIELD_WIDTH),
                            );
                            if self.onboarding.url.trim().is_empty() {
                                ui.add_space(8.0);
                                let can_find = !game.busy && !game.finding_link;
                                let label = if game.finding_link {
                                    "Finding thread link..."
                                } else {
                                    "Find thread link automatically"
                                };
                                if widgets::button(ui, p, icons::search(), label, false, can_find)
                                    .on_hover_text("Search by name and fill in the URL.")
                                    .clicked()
                                {
                                    action = Some(OnboardAction::FindLink);
                                }
                            }
                            // A found link is only a suggestion until confirmed
                            // (matching is generous): accepting it fills the URL
                            // field above, rejecting clears it.
                            if let (Some(url), Some(title)) =
                                (&game.pending_thread_url, &game.pending_thread_title)
                            {
                                ui.add_space(8.0);
                                match super::suggested_thread_prompt(ui, p, title, url.as_str(), false) {
                                    Some(super::SuggestedLinkAction::Confirm) => {
                                        action = Some(OnboardAction::ConfirmLink);
                                    }
                                    Some(super::SuggestedLinkAction::Reject) => {
                                        action = Some(OnboardAction::RejectLink);
                                    }
                                    None => {}
                                }
                            }
                            if let Some(err) = &game.error {
                                ui.add_space(6.0);
                                ui.label(RichText::new(err.as_str()).small().color(p.error));
                            }
                        });

                    ui.add_space(14.0);
                    ui.horizontal(|ui| {
                        let can_confirm = !self.onboarding.version.trim().is_empty();
                        if widgets::button_text(ui, p, "Confirm version", true, can_confirm).clicked() {
                            action = Some(OnboardAction::Confirm);
                        }
                        if widgets::button_text(ui, p, "Skip this game", false, true)
                            .on_hover_text("Don't ask again. Checks stay paused until a version is added in Details.")
                            .clicked()
                        {
                            action = Some(OnboardAction::Skip);
                        }
                    });

                    ui.add_space(20.0);
                    // Compact global exits: skip everything for good, or defer
                    // everything to the next launch. Details are in the tooltips.
                    ui.horizontal(|ui| {
                        if widgets::button_text(ui, p, "Skip all", false, true)
                            .on_hover_text("Skip all remaining games for good. Checks stay paused until a version is added in Details.")
                            .clicked()
                        {
                            action = Some(OnboardAction::SkipAll);
                        }
                        ui.label(RichText::new("·").color(p.text_secondary));
                        if widgets::button_text(ui, p, "Not now", false, true)
                            .on_hover_text("Stop for now — remaining games are asked again next launch.")
                            .clicked()
                        {
                            action = Some(OnboardAction::Defer);
                        }
                    });
                    ui.add_space(18.0);
                });
            });

        match action {
            Some(OnboardAction::Confirm) => {
                let version = self.onboarding.version.trim().to_string();
                if version.is_empty() {
                    return;
                }
                let raw_url = self.onboarding.url.trim().to_string();
                let url = if raw_url.is_empty() {
                    String::new()
                } else {
                    match f95::normalize_thread_url(&raw_url) {
                        Some(u) => u,
                        None => {
                            let message = "That doesn't look like an F95Zone thread URL — fix it or clear it to continue";
                            // Persist on the game too (shown under the form):
                            // the toast alone would fade before the user
                            // has necessarily fixed the field.
                            if let Some(game) =
                                self.library.games.iter_mut().find(|g| g.id == id)
                            {
                                game.error = Some(message.into());
                            }
                            self.notify(Severity::Error, message);
                            return;
                        }
                    }
                };
                if let Some(game) = self.library.games.iter_mut().find(|g| g.id == id) {
                    game.set_installed_version(version, true);
                    game.thread_url = url;
                    // The form validated, so any earlier form/check error
                    // for this game is moot.
                    game.error = None;
                }
                self.persist();
                self.onboarding.answered += 1;
                self.onboarding.current = None;
            }
            Some(OnboardAction::Skip) => {
                if let Some(game) = self.library.games.iter_mut().find(|g| g.id == id) {
                    game.onboarding_skipped = true;
                }
                self.persist();
                self.onboarding.answered += 1;
                self.onboarding.current = None;
            }
            Some(OnboardAction::FindLink) => {
                self.find_thread_link(id, &game.name);
            }
            Some(OnboardAction::ConfirmLink) => {
                // Accept the suggestion into the form (and the game, persisted
                // now; the form's Confirm will save it again with the version).
                if let Some(url) = self.accept_found_link(id) {
                    self.onboarding.url = url;
                    self.persist();
                }
            }
            Some(OnboardAction::RejectLink) => {
                self.reject_found_link(id);
            }
            Some(OnboardAction::SkipAll) => {
                self.skip_remaining_onboarding();
                self.onboarding.open = false;
                self.onboarding.current = None;
            }
            Some(OnboardAction::Defer) => {
                // Mark nothing: the remaining games stay unconfirmed and
                // unskipped, so they are simply asked again at next launch —
                // the same state closing the app window would leave behind.
                self.onboarding.open = false;
                self.onboarding.current = None;
            }
            None => {}
        }
    }
}

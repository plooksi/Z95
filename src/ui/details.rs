//! The right-hand details pane for the selected game: editable fields,
//! link finding/confirmation, version confirmation and per-game actions.

use eframe::egui::{self, FontId, RichText};

use crate::app::{App, DetailAction};
use crate::model::{display_version, time_ago};
use crate::theme::{Palette, FONT_SMALL};
use crate::widgets::fitted_label;
use crate::{icons, widgets};

impl App {
    pub(crate) fn detail_panel(&mut self, ui: &mut egui::Ui, p: &Palette, id: u64) -> Option<DetailAction> {
        let Some(game) = self.library.games.iter().find(|g| g.id == id).cloned() else {
            ui.label("This game is no longer in the library.");
            return Some(DetailAction::Close);
        };

        let mut action = None;

        ui.horizontal(|ui| {
            let width = ui.available_width() - widgets::CONTROL_HEIGHT - ui.spacing().item_spacing.x;
            fitted_label(
                ui,
                &game.name,
                FontId::proportional(18.0),
                p.text,
                width.max(40.0),
                true,
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if widgets::icon_button(ui, p, icons::dismiss(), "Close details").clicked() {
                    action = Some(DetailAction::Close);
                }
            });
        });

        // The panel is a fixed height, and the content below the header is taller than
        // a short window: without a scroll area everything from roughly "Latest
        // version" down (including the Forget button) is clipped off the bottom.
        // The header and its close button stay fixed above the scrolling body.
        egui::ScrollArea::vertical()
            .id_salt("details")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let width = ui.available_width();
                fitted_label(
                    ui,
                    &game.folder.display().to_string(),
                    FONT_SMALL,
                    p.text_secondary,
                    width,
                    false,
                );
                ui.add_space(12.0);

                labeled_input(ui, p, "Display name", &mut self.edit.name);
                labeled_input(ui, p, "F95Zone thread URL", &mut self.edit.url);

                let can_find = !game.busy
                    && !game.finding_link
                    && (!self.edit.name.trim().is_empty() || !game.name.trim().is_empty());
                let find_label = if game.finding_link {
                    "Finding thread link..."
                } else {
                    "Find thread link automatically"
                };
                if widgets::button(ui, p, icons::search(), find_label, false, can_find)
                    .on_hover_text("Search by name and fill in the URL (confident matches only).")
                    .clicked()
                {
                    action = Some(DetailAction::FindLink);
                }
                ui.add_space(8.0);

                // A found thread link is only a suggestion (matching is
                // generous): show it and let the user confirm it really is
                // this game's thread before anything is stored.
                if let (Some(url), Some(title)) =
                    (&game.pending_thread_url, &game.pending_thread_title)
                {
                    match super::suggested_thread_prompt(ui, p, title, url.as_str(), true) {
                        Some(super::SuggestedLinkAction::Confirm) => {
                            action = Some(DetailAction::ConfirmLink);
                        }
                        Some(super::SuggestedLinkAction::Reject) => {
                            action = Some(DetailAction::RejectLink);
                        }
                        None => {}
                    }
                    ui.add_space(8.0);
                }

                labeled_input(ui, p, "Installed version", &mut self.edit.version);

                if !game.version_confirmed {
                    let note = if game.fetch_paused() {
                        "Skipped in onboarding — confirm the installed version above to resume checks."
                    } else {
                        "Not confirmed. Confirm it below, or type a different one and save."
                    };
                    // Plain horizontal (not wrapped) so continuation lines
                    // align under the text after the icon instead of the
                    // pane's left edge — but the label must opt into
                    // wrapping explicitly: in a non-wrapping horizontal
                    // row eggi's default label mode is Extend, which lets
                    // the unwrapped text blow out the pane's width.
                    ui.horizontal_top(|ui| {
                        ui.add(icons::image(icons::warning(), p.warning));
                        ui.add(
                            egui::Label::new(RichText::new(note).small().color(p.warning)).wrap(),
                        );
                    });
                    ui.add_space(6.0);
                    if widgets::button(
                        ui,
                        p,
                        icons::checkmark(),
                        "Confirm version",
                        false,
                        !self.edit.version.trim().is_empty(),
                    )
                    .clicked()
                    {
                        action = Some(DetailAction::ConfirmVersion);
                    }
                    ui.add_space(8.0);
                }

                // Save is only for edits the Confirm buttons don't cover
                // (renaming, a manually typed/cleared URL, changing the
                // version of an already-confirmed game); with nothing
                // unsaved it has nothing to do, so it is disabled rather
                // than a placebo that reports "Changes saved" for nothing.
                let dirty = self.edit.name.trim() != game.name
                    || self.edit.url.trim() != game.thread_url
                    || self.edit.version.trim() != game.installed_version;
                ui.horizontal_wrapped(|ui| {
                    if widgets::button(ui, p, icons::checkmark(), "Save", true, dirty).clicked() {
                        action = Some(DetailAction::Save);
                    }
                    if widgets::button(ui, p, icons::arrow_clockwise(), "Check now", false, !game.busy && !game.fetch_paused() && !game.thread_url.is_empty()).clicked() {
                        action = Some(DetailAction::Check);
                    }
                    if widgets::button(ui, p, icons::folder(), "Open folder", false, true).clicked() {
                        action = Some(DetailAction::Open);
                    }
                });

                ui.add_space(16.0);
                ui.separator();
                ui.add_space(8.0);

                info_row(
                    ui,
                    p,
                    "Latest version",
                    &game
                        .latest_version
                        .as_deref()
                        .map(display_version)
                        .unwrap_or_else(|| "Not checked yet".to_string()),
                );
                if !game.thread_title.is_empty() {
                    info_row(ui, p, "Thread title", &game.thread_title);
                }
                if let Some(ts) = game.last_checked {
                    info_row(ui, p, "Last checked", &time_ago(ts));
                }
                if let Some(err) = &game.error {
                    ui.label(RichText::new(err.as_str()).color(p.error));
                    // A Cloudflare-blocked page scrape (the tracker had no
                    // version for this thread either) can be retried through
                    // the embedded verification browser, where the user
                    // passes the challenge in-app. Disabled — never an
                    // install prompt — when the WebView2 Runtime is absent.
                    if err.contains("403") || err.contains("Cloudflare") {
                        ui.add_space(6.0);
                        let can_verify =
                            self.webview2_available && self.verify.is_none() && !game.busy;
                        let hover = if self.webview2_available {
                            "Open the thread in an embedded browser, pass the Cloudflare \
                             check there, and the page is read automatically."
                        } else {
                            "Needs the Microsoft Edge WebView2 Runtime (built into modern \
                             Windows 10/11), which is not installed on this PC."
                        };
                        if widgets::button(ui, p, icons::open(), "Verify in browser", false, can_verify)
                            .on_hover_text(hover)
                            .clicked()
                        {
                            action = Some(DetailAction::Verify);
                        }
                    }
                }
                if game.has_update() {
                    ui.label(RichText::new("An update is available.").color(p.accent_text));
                }

                ui.add_space(16.0);
                ui.separator();
                ui.add_space(8.0);
                if widgets::button(ui, p, icons::delete(), "Forget game", false, true)
                    .on_hover_text("Remove from the library. The folder won't be re-added automatically.")
                    .clicked()
                {
                    action = Some(DetailAction::Forget);
                }
            });

        action
    }
}

fn labeled_input(ui: &mut egui::Ui, p: &Palette, label: &str, value: &mut String) {
    ui.label(RichText::new(label).small().color(p.text_secondary));
    ui.add(egui::TextEdit::singleline(value).desired_width(f32::INFINITY));
    ui.add_space(8.0);
}

fn info_row(ui: &mut egui::Ui, p: &Palette, label: &str, value: &str) {
    ui.label(RichText::new(label).small().color(p.text_secondary));
    ui.label(value);
    ui.add_space(6.0);
}

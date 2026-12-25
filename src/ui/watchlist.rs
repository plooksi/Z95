//! The tracked-games tab: games the user follows but has not installed
//! yet. The sidebar carries one entry for this tab (below the watched
//! folders); the tab itself is a list page like the installed library —
//! `tracked_tab_page` explains what tracking is for, adds new entries,
//! checks them in bulk and lists each entry's latest known version,
//! while the per-game editing (name/URL, find-link, promote, stop
//! tracking) lives in the right-hand details pane
//! (`tracked_detail_panel`), exactly as for installed games.

use eframe::egui::{self, FontId, RichText};

use crate::app::App;
use crate::model::{counted, display_version, time_ago};
use crate::theme::{Palette, FONT_BODY, FONT_SMALL};
use crate::widgets::{fitted_label, Severity};
use crate::{icons, widgets};

/// What the user asked for in a tracked entry's details pane.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum TrackedAction {
    Close,
    FindLink,
    Save,
    Check,
    OpenPage,
    Promote,
    Remove,
    ConfirmLink,
    RejectLink,
}

impl App {
    /// The tracked-games tab page (central pane): header explaining the
    /// feature, bulk check + add-form commands, and one row per tracked
    /// game with its latest known version and quick actions. Selecting
    /// a row opens its editor in the details pane.
    pub(crate) fn tracked_tab_page(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let total = self.library.watchlist.len();
        let with_url = self.library.watchlist.iter().filter(|g| !g.thread_url.is_empty()).count();
        let checked = self
            .library
            .watchlist
            .iter()
            .filter(|g| g.latest_version.is_some())
            .count();
        let summary = format!(
            "{}, {} {} a thread link, {} checked",
            counted(total, "tracked game", "tracked games"),
            counted(with_url, "game", "games"),
            if with_url == 1 { "has" } else { "have" },
            counted(checked, "game", "games"),
        );

        let width = ui.available_width();
        fitted_label(ui, "Tracked games", FontId::proportional(28.0), p.text, width, true);
        fitted_label(ui, &summary, FONT_BODY, p.text_secondary, width, false);
        ui.add_space(4.0);
        ui.add(
            egui::Label::new(
                RichText::new(
                    "Follow games you haven't installed yet: Z95 watches their F95Zone \
                     threads and records the latest version, so you can see what's \
                     current before you download. Once you've installed one, select \
                     it here and choose “Mark as installed” in its details to start \
                     comparing versions against your copy.",
                )
                .small()
                .color(p.text_secondary),
            )
            .wrap(),
        );
        ui.add_space(12.0);

        let mut check_all_requested = false;
        let mut form_action: Option<bool> = None;
        let mut add_requested: Option<(String, String)> = None;
        ui.horizontal_wrapped(|ui| {
            let any_busy = self.library.watchlist.iter().any(|g| g.busy);
            let any_fetchable = self
                .library
                .watchlist
                .iter()
                .any(|g| !g.thread_url.is_empty() && !g.busy && !g.finding_link);
            if any_busy {
                widgets::button_spinner(ui, p, "Checking...")
                    .on_hover_text("Checking tracked games for new versions");
            } else if widgets::button(
                ui,
                p,
                icons::arrow_clockwise(),
                "Check all tracked",
                true,
                any_fetchable,
            )
            .on_hover_text("Fetch the latest version of every tracked game that has a thread link")
            .clicked()
            {
                check_all_requested = true;
            }
            if widgets::button(ui, p, icons::bookmark(), "Track a game", false, true)
                .on_hover_text("Follow another game you haven't installed yet")
                .clicked()
            {
                form_action = Some(!self.watch_add_open);
            }
        });
        ui.add_space(12.0);

        if self.watch_add_open {
            widgets::card_frame(p, egui::Margin::same(12)).show(ui, |ui| {
                ui.label(RichText::new("Track a game").strong());
                ui.label(
                    RichText::new(
                        "Add a game you want to follow before installing it. A thread URL \
                         lets Z95 watch it for new versions right away; leave it empty \
                         and find the link later from the game's details.",
                    )
                    .small()
                    .color(p.text_secondary),
                );
                ui.add_space(8.0);
                ui.label(RichText::new("Game name").small().color(p.text_secondary));
                ui.add(
                    egui::TextEdit::singleline(&mut self.watch_add_name)
                        .hint_text("Name (as on F95Zone)")
                        .desired_width(420.0),
                );
                ui.add_space(4.0);
                ui.label(
                    RichText::new("F95Zone thread URL (optional)")
                        .small()
                        .color(p.text_secondary),
                );
                ui.add(
                    egui::TextEdit::singleline(&mut self.watch_add_url)
                        .hint_text("https://f95zone.to/threads/…")
                        .desired_width(420.0),
                );
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if widgets::button(
                        ui,
                        p,
                        icons::checkmark(),
                        "Add to tracked games",
                        true,
                        !self.watch_add_name.trim().is_empty(),
                    )
                    .clicked()
                    {
                        add_requested =
                            Some((self.watch_add_name.clone(), self.watch_add_url.clone()));
                    }
                    if widgets::button_text(ui, p, "Cancel", false, true).clicked() {
                        form_action = Some(false);
                    }
                });
            });
            ui.add_space(12.0);
        }

        let mut select: Option<u64> = None;
        let mut check: Option<u64> = None;
        let mut find_link: Option<(u64, String)> = None;
        let mut open_page: Option<u64> = None;

        if self.library.watchlist.is_empty() {
            ui.label(
                RichText::new(
                    "No tracked games yet. Use “Track a game” above to follow a game \
                     you haven't installed.",
                )
                .color(p.text_secondary),
            );
        } else {
            let entries = self.library.watchlist.clone();
            let selected = self.selected_tracked;
            egui::ScrollArea::vertical()
                .id_salt("tracked-list")
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    for entry in &entries {
                        widgets::card_frame(p, egui::Margin::same(12)).show(ui, |ui| {
                            ui.horizontal(|ui| {
                                // Buttons on the right: Check/Find link, Details, Game page.
                                let text_w = (ui.available_width() - 320.0).max(120.0);
                                ui.vertical(|ui| {
                                    ui.set_width(text_w);
                                    fitted_label(
                                        ui,
                                        &entry.name,
                                        FontId::proportional(14.0),
                                        p.text,
                                        text_w,
                                        true,
                                    );
                                    let (line, color) = if entry.error.is_some() {
                                        (entry.status_text(), p.error)
                                    } else if let Some(latest) = &entry.latest_version {
                                        (
                                            format!("Latest {}", display_version(latest)),
                                            p.accent_text,
                                        )
                                    } else {
                                        (entry.status_text(), p.text_secondary)
                                    };
                                    fitted_label(ui, &line, FONT_SMALL, color, text_w, false);
                                });
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if widgets::button(
                                            ui,
                                            p,
                                            icons::open(),
                                            "Game page",
                                            false,
                                            !entry.thread_url.is_empty(),
                                        )
                                        .clicked()
                                        {
                                            open_page = Some(entry.id);
                                        }
                                        if widgets::button_text(ui, p, "Details", false, true)
                                            .clicked()
                                        {
                                            select = Some(entry.id);
                                        }
                                        if entry.busy {
                                            let _ = widgets::button_spinner(ui, p, "Checking...");
                                        } else if entry.thread_url.is_empty() {
                                            let label = if entry.finding_link {
                                                "Finding..."
                                            } else {
                                                "Find link"
                                            };
                                            if widgets::button(
                                                ui,
                                                p,
                                                icons::search(),
                                                label,
                                                false,
                                                !entry.finding_link,
                                            )
                                            .clicked()
                                            {
                                                find_link = Some((entry.id, entry.name.clone()));
                                            }
                                        } else if widgets::button(
                                            ui,
                                            p,
                                            icons::arrow_clockwise(),
                                            "Check",
                                            false,
                                            !entry.finding_link,
                                        )
                                        .clicked()
                                        {
                                            check = Some(entry.id);
                                        }
                                    },
                                );
                            });
                            if selected == Some(entry.id) {
                                ui.label(
                                    RichText::new("Selected — editing in the details pane")
                                        .small()
                                        .color(p.accent_text),
                                );
                            }
                        });
                        ui.add_space(8.0);
                    }
                });
        }

        if check_all_requested && self.check_all_tracked() == 0 {
            self.notify(
                Severity::Info,
                "No tracked games with a thread URL to check — add a link on a tracked game's details",
            );
        }
        match form_action {
            Some(true) => self.watch_add_open = true,
            Some(false) => {
                self.watch_add_open = false;
                self.watch_add_name.clear();
                self.watch_add_url.clear();
            }
            None => {}
        }
        if let Some((name, url)) = add_requested {
            self.add_tracked(&name, &url);
        }
        if let Some(id) = select {
            self.select_tracked(id);
        }
        if let Some(id) = check {
            self.check_game(id);
        }
        if let Some((id, name)) = find_link {
            self.find_thread_link(id, &name, "");
        }
        if let Some(id) = open_page {
            self.open_game_page(id);
        }
    }

    /// The tracked entry's editor in the right-hand details pane (the
    /// tracked twin of the installed game's `detail_panel`): name/URL
    /// fields, find-link with confirmation, save/check/open, latest
    /// version info, then the watch-list-only actions — promote to an
    /// installed game, or stop tracking.
    pub(crate) fn tracked_detail_panel(
        &mut self,
        ui: &mut egui::Ui,
        p: &Palette,
        id: u64,
    ) -> Option<TrackedAction> {
        let Some(entry) = self
            .library
            .watchlist
            .iter()
            .find(|g| g.id == id)
            .cloned()
        else {
            ui.label("This game is no longer being tracked.");
            return Some(TrackedAction::Close);
        };

        let mut action: Option<TrackedAction> = None;

        ui.horizontal(|ui| {
            let width = ui.available_width() - widgets::CONTROL_HEIGHT - ui.spacing().item_spacing.x;
            fitted_label(
                ui,
                &entry.name,
                FontId::proportional(18.0),
                p.text,
                width.max(40.0),
                true,
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if widgets::icon_button(ui, p, icons::dismiss(), "Close details").clicked() {
                    action = Some(TrackedAction::Close);
                }
            });
        });

        egui::ScrollArea::vertical()
            .id_salt("tracked-details")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let width = ui.available_width();
                ui.add(
                    egui::Label::new(
                        RichText::new(
                            "Not installed yet — following its thread for the latest \
                             version. Mark it installed once you have it, to start \
                             comparing against your copy.",
                        )
                        .small()
                        .color(p.text_secondary),
                    )
                    .wrap(),
                );
                fitted_label(ui, &entry.status_text(), FONT_SMALL, p.text_secondary, width, false);
                ui.add_space(12.0);

                labeled_field(ui, p, "Display name", &mut self.edit.name);
                labeled_field(ui, p, "F95Zone thread URL", &mut self.edit.url);

                let can_find = !entry.busy
                    && !entry.finding_link
                    && (!self.edit.name.trim().is_empty() || !entry.name.trim().is_empty());
                let find_label = if entry.finding_link {
                    "Finding thread link..."
                } else {
                    "Find thread link automatically"
                };
                if widgets::button(ui, p, icons::search(), find_label, false, can_find)
                    .on_hover_text("Search by name and fill in the URL (confident matches only).")
                    .clicked()
                {
                    action = Some(TrackedAction::FindLink);
                }
                ui.add_space(8.0);

                // A found thread link is only a suggestion (matching is
                // generous): show it and let the user confirm it really
                // is this game's thread before anything is stored —
                // exactly as in the installed game's details pane.
                if let (Some(url), Some(title)) =
                    (&entry.pending_thread_url, &entry.pending_thread_title)
                {
                    match super::suggested_thread_prompt(ui, p, title, url.as_str(), true) {
                        Some(super::SuggestedLinkAction::Confirm) => {
                            action = Some(TrackedAction::ConfirmLink);
                        }
                        Some(super::SuggestedLinkAction::Reject) => {
                            action = Some(TrackedAction::RejectLink);
                        }
                        None => {}
                    }
                    ui.add_space(8.0);
                }

                let dirty = self.edit.name.trim() != entry.name
                    || self.edit.url.trim() != entry.thread_url;
                ui.horizontal_wrapped(|ui| {
                    if widgets::button(ui, p, icons::checkmark(), "Save", true, dirty).clicked() {
                        action = Some(TrackedAction::Save);
                    }
                    if entry.busy {
                        widgets::button_spinner(ui, p, "Checking...")
                            .on_hover_text("Checking the thread for the latest version");
                    } else if widgets::button(
                        ui,
                        p,
                        icons::arrow_clockwise(),
                        "Check now",
                        false,
                        !entry.thread_url.is_empty() || dirty,
                    )
                    .on_hover_text("Fetch the latest version from the thread (saves edits first)")
                    .clicked()
                    {
                        action = Some(TrackedAction::Check);
                    }
                    if widgets::button(
                        ui,
                        p,
                        icons::open(),
                        "Open thread page",
                        false,
                        !entry.thread_url.is_empty(),
                    )
                    .clicked()
                    {
                        action = Some(TrackedAction::OpenPage);
                    }
                });

                ui.add_space(16.0);
                ui.separator();
                ui.add_space(8.0);

                info_row(
                    ui,
                    p,
                    "Latest version",
                    &entry
                        .latest_version
                        .as_deref()
                        .map(display_version)
                        .unwrap_or_else(|| "Not checked yet".to_string()),
                );
                if !entry.thread_title.is_empty() {
                    info_row(ui, p, "Thread title", &entry.thread_title);
                }
                if let Some(ts) = entry.last_checked {
                    info_row(ui, p, "Last checked", &time_ago(ts));
                }
                if let Some(latest) = &entry.latest_version {
                    ui.label(
                        RichText::new(format!(
                            "Latest version on the thread: {}",
                            display_version(latest)
                        ))
                        .color(p.accent_text),
                    );
                }

                ui.add_space(16.0);
                ui.separator();
                ui.add_space(8.0);
                // Promotion flushes unsaved edits first (see
                // `handle_tracked_detail`), so name/URL typed alongside
                // the pick are never stranded.
                if widgets::button(
                    ui,
                    p,
                    icons::folder_add(),
                    "Mark as installed…",
                    false,
                    true,
                )
                .on_hover_text("Pick the installed game folder — this entry becomes a normal installed game")
                .clicked()
                {
                    action = Some(TrackedAction::Promote);
                }
                ui.add_space(8.0);
                // Two-click confirmation: stopping tracking discards the
                // entry (but touches no folder — nothing was installed).
                if widgets::confirm_button(
                    ui,
                    p,
                    icons::delete(),
                    "Stop tracking",
                    "Click again to stop tracking",
                    false,
                    true,
                ) {
                    action = Some(TrackedAction::Remove);
                }
            });

        action
    }

    /// Applies a tracked details-pane action, flushing unsaved edits
    /// first for the actions that commit the entry (mirrors
    /// `handle_detail` for installed games).
    pub(crate) fn handle_tracked_detail(&mut self, id: u64, action: TrackedAction) {
        let Some(entry) = self.library.watchlist.iter().find(|g| g.id == id).cloned() else {
            if matches!(action, TrackedAction::Close) {
                self.selected_tracked = None;
            }
            return;
        };
        let dirty = self.edit.name.trim() != entry.name
            || self.edit.url.trim() != entry.thread_url;
        let flush = |app: &mut App| -> bool { !dirty || app.save_tracked_edit(id) };
        match action {
            TrackedAction::Close => self.selected_tracked = None,
            TrackedAction::Save => {
                self.save_tracked_edit(id);
            }
            TrackedAction::FindLink => {
                let name = if self.edit.name.trim().is_empty() {
                    entry.name.clone()
                } else {
                    self.edit.name.trim().to_string()
                };
                self.find_thread_link(id, &name, "");
            }
            TrackedAction::ConfirmLink => {
                if flush(self) {
                    self.confirm_found_link(id);
                }
            }
            TrackedAction::RejectLink => self.reject_found_link(id),
            TrackedAction::Check => {
                if flush(self) {
                    self.check_game(id);
                }
            }
            TrackedAction::OpenPage => self.open_game_page(id),
            TrackedAction::Promote => {
                if flush(self) {
                    self.promote_tracked(id);
                }
            }
            TrackedAction::Remove => self.remove_tracked(id),
        }
    }
}

fn labeled_field(ui: &mut egui::Ui, p: &Palette, label: &str, value: &mut String) {
    ui.label(RichText::new(label).small().color(p.text_secondary));
    // Name the field for assistive technology, like the details pane.
    let response = ui.add(egui::TextEdit::singleline(value).desired_width(f32::INFINITY));
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::TextInput, true, label)
    });
    ui.add_space(8.0);
}

fn info_row(ui: &mut egui::Ui, p: &Palette, label: &str, value: &str) {
    ui.label(RichText::new(label).small().color(p.text_secondary));
    ui.label(value);
    ui.add_space(6.0);
}

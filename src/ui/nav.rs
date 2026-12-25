//! The left navigation pane: library filters, watched folders, the
//! tracked-games tab entry (non-installed games being followed),
//! Settings entry.

use std::path::PathBuf;

use eframe::egui::{self, RichText};

use crate::app::App;
use crate::model;
use crate::theme::Palette;
use crate::widgets::Severity;
use crate::{icons, widgets};

impl App {
    pub(crate) fn nav_pane(&mut self, ui: &mut egui::Ui, p: &Palette) {
        // No logo or app name here: the native window frame already shows the Z95
        // icon and title in the top left.
        ui.label(RichText::new("Library").small().color(p.text_secondary));
        ui.add_space(4.0);

        let width = ui.available_width();
        let mut new_filter: Option<Option<PathBuf>> = None;
        let mut open_tracked_tab = false;
        let all_selected = self.selected_folder.is_none()
            && !self.settings_open
            && !self.show_tracked;
        if widgets::nav_item(ui, p, icons::folder(), "All games", all_selected, width).clicked() {
            new_filter = Some(None);
        }

        ui.add_space(14.0);

        let mut to_remove: Option<PathBuf> = None;
        // Watched folders and tracked games share one scrolling column
        // (tracked below the folders), so neither list can overflow
        // down over the pinned Settings item at the pane bottom, whatever
        // the pane height.
        let lists_scroll_h = (ui.available_height() - 70.0).max(80.0);
        egui::ScrollArea::vertical()
            .id_salt("nav-lists")
            .max_height(lists_scroll_h)
            .auto_shrink([false, false])
            .show(ui, |ui| {
        ui.label(RichText::new("Watched folders").small().color(p.text_secondary));
        ui.add_space(4.0);

        if self.library.folders.is_empty() {
            ui.label(RichText::new("No folders yet. Use Add folder to start.").color(p.text_secondary));
        }

        for folder in &self.library.folders {
            let name = folder
                .file_name()
                .map(|n| model::sanitize(&n.to_string_lossy()))
                .unwrap_or_else(|| folder.display().to_string());
            let selected = !self.settings_open && self.selected_folder.as_deref() == Some(folder.as_path());

            ui.horizontal(|ui| {
                // Leave room on the right for the dismiss button.
                let item_width = ui.available_width() - widgets::CONTROL_HEIGHT - ui.spacing().item_spacing.x;
                if widgets::nav_item(ui, p, icons::folder(), &name, selected, item_width)
                    .on_hover_text(folder.display().to_string())
                    .clicked()
                {
                    new_filter = Some(Some(folder.clone()));
                }
                // Two-click confirmation: stop-watching also drops the
                // folder's games from the library, and the × sits
                // immediately beside the folder name it acts on.
                if widgets::confirm_icon_button(
                    ui,
                    p,
                    icons::dismiss(),
                    "Stop watching this folder",
                    "Click again to stop watching",
                    &folder.display().to_string(),
                ) {
                    to_remove = Some(folder.clone());
                }
            });
        }

        ui.add_space(14.0);
        // One tab for every tracked (not installed) game — the list
        // itself lives in the central pane, like "All games" (see
        // `ui::watchlist`); the sidebar only carries the destination,
        // with the count so its contents are visible at a glance.
        let tracked_label = if self.library.watchlist.is_empty() {
            "Tracked games".to_string()
        } else {
            format!("Tracked games ({})", self.library.watchlist.len())
        };
        let tracked_selected = !self.settings_open && self.show_tracked;
        if widgets::nav_item(
            ui,
            p,
            icons::bookmark(),
            &tracked_label,
            tracked_selected,
            ui.available_width(),
        )
        .on_hover_text(
            "Games you follow before installing them — Z95 watches their \
             F95Zone threads and records the latest version",
        )
        .clicked()
        {
            open_tracked_tab = true;
        }
            });

        if let Some(folder) = to_remove {
            self.library.remove_folder(&folder);
            if self.selected_folder.as_ref() == Some(&folder) {
                self.selected_folder = None;
            }
            self.notify(Severity::Info, format!("Stopped watching {}", folder.display()));
            self.persist();
        }
        if let Some(filter) = new_filter {
            self.selected_folder = filter;
            self.settings_open = false;
            self.selected_tracked = None;
            self.show_tracked = false;
        }
        if open_tracked_tab {
            self.select_tracked_tab();
        }

        ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
            let width = ui.available_width();
            if widgets::nav_item(ui, p, icons::settings(), "Settings", self.settings_open, width)
                .clicked()
            {
                self.settings_open = true;
            }
            // A running browser verification owns the central page (see
            // `ui::shell` precedence): say so here so opening Settings
            // during one is never mistaken for a stranded session.
            if self.verify.is_some() {
                ui.add_space(6.0);
                let queued = self.verify_queue.len();
                let text = if queued > 0 {
                    format!("Browser verification in progress… (+{queued} queued)")
                } else {
                    "Browser verification in progress…".to_string()
                };
                ui.label(RichText::new(text).small().color(p.accent_text));
            }
        });
    }
}

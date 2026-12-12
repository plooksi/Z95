//! The left navigation pane: library filters, watched folders, Settings entry.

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
        let all_selected = self.selected_folder.is_none() && !self.settings_open;
        if widgets::nav_item(ui, p, icons::folder(), "All games", all_selected, width).clicked() {
            new_filter = Some(None);
        }

        ui.add_space(14.0);
        ui.label(RichText::new("Watched folders").small().color(p.text_secondary));
        ui.add_space(4.0);

        if self.library.folders.is_empty() {
            ui.label(RichText::new("No folders yet. Use Add folder to start.").color(p.text_secondary));
        }

        let mut to_remove: Option<PathBuf> = None;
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
                if widgets::icon_button(ui, p, icons::dismiss(), "Stop watching this folder").clicked() {
                    to_remove = Some(folder.clone());
                }
            });
        }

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
        }

        ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
            let width = ui.available_width();
            if widgets::nav_item(ui, p, icons::settings(), "Settings", self.settings_open, width)
                .clicked()
            {
                self.settings_open = true;
            }
        });
    }
}

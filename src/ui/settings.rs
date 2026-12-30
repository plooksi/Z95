//! The Settings page: appearance (theme + Windows accent), the onboarding
//! review row and the About card. The Licenses card lives in
//! `super::licenses`.

use eframe::egui::{self, RichText};

use crate::app::{onboarding_candidates, App};
use crate::model::counted;
use crate::settings::{self, ThemeChoice};
use crate::theme::Palette;
use crate::{icons, widgets};

impl App {
    pub(crate) fn settings_page(&mut self, ui: &mut egui::Ui, p: &Palette) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Settings").size(28.0).strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if widgets::icon_button(ui, p, icons::dismiss(), "Close settings").clicked() {
                    self.settings_open = false;
                }
            });
        });
        ui.add_space(16.0);

        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                settings_section(ui, p, "Appearance", |ui| {
                    self.theme_row(ui, p);
                    ui.add_space(8.0);
                    ui.separator();
                    ui.add_space(8.0);
                    self.accent_row(ui, p);
                    ui.add_space(8.0);
                    ui.separator();
                    ui.add_space(8.0);
                    if widgets::confirm_button_text(
                        ui,
                        p,
                        "Reset to default settings",
                        "Click again to reset",
                        false,
                        true,
                    ) {
                        self.settings = settings::Settings::default();
                        self.save_settings();
                        self.notify(
                            crate::widgets::Severity::Success,
                            "Settings reset to defaults",
                        );
                    }
                });

                ui.add_space(20.0);
                settings_section(ui, p, "Games", |ui| {
                    self.onboarding_row(ui, p);
                });

                ui.add_space(20.0);
                settings_section(ui, p, "About", |ui| {
                    ui.label(RichText::new(format!("Z95 {}", env!("CARGO_PKG_VERSION"))).strong());
                    ui.label(
                        RichText::new(format!(
                            "Settings and window position are saved in {}",
                            settings::app_dir().display()
                        ))
                        .small()
                        .color(p.text_secondary),
                    );
                });

                ui.add_space(20.0);
                settings_section(ui, p, "Licenses", |ui| {
                    self.licenses_card(ui, p);
                });
            });
    }

    fn theme_row(&mut self, ui: &mut egui::Ui, p: &Palette) {
        ui.horizontal_wrapped(|ui| {
            ui.vertical(|ui| {
                ui.label(RichText::new("Theme").strong());
                ui.label(
                    RichText::new("Light, dark, or follow the Windows setting.")
                        .small()
                        .color(p.text_secondary),
                );
            });
            // Segmented choices rather than a dropdown: the selected mode is visible
            // at a glance and applies immediately (still on the next logic pass).
            // These are the custom primary buttons when selected, so the selected
            // segment is accent-filled with white text (egui's selectable label
            // would paint its text in the selection stroke colour on the accent
            // fill, which reads poorly in light mode).
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let before = self.settings.theme;
                for choice in [ThemeChoice::Dark, ThemeChoice::Light, ThemeChoice::System] {
                    let selected = self.settings.theme == choice;
                    if widgets::button_text(ui, p, choice.label(), selected, true).clicked() {
                        self.settings.theme = choice;
                    }
                }
                if self.settings.theme != before {
                    self.save_settings();
                }
            });
        });
    }

    fn accent_row(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let available = self.accent.is_some();
        // Shown as off when Windows has no accent colour. The saved choice is kept.
        let mut shown = available && self.settings.use_accent;
        let note = if available {
            "Uses the accent colour set in Windows. Off uses the F95 red instead."
        } else {
            "No Windows accent colour is available, so the F95 red is used."
        };

        ui.horizontal_wrapped(|ui| {
            ui.vertical(|ui| {
                ui.label(RichText::new("Use Windows accent colour").strong());
                ui.label(RichText::new(note).small().color(p.text_secondary));
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if widgets::checkbox(ui, p, &mut shown, available).changed() {
                    self.settings.use_accent = shown;
                    self.save_settings();
                }
            });
        });
    }

    /// Settings row for (re)running the version-confirmation onboarding
    /// over *all* unconfirmed games — including ones skipped on an earlier
    /// showing, whose checks are paused. Starting it this way asks about
    /// the skipped ones again for this showing only (see
    /// `OnboardingState::start`); it does not un-skip them permanently.
    fn onboarding_row(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let waiting = onboarding_candidates(&self.library.games).len();
        let paused = self.library.games.iter().filter(|g| g.fetch_paused()).count();
        // Every unconfirmed game: the never-asked (`waiting`) plus the
        // previously skipped (`paused`), which are disjoint.
        let unconfirmed = waiting + paused;
        // Confirmed games whose files changed underneath them also need
        // their version re-confirmed — in Details, via the suspected-
        // update prompt there, not via onboarding (whose queue is the
        // unconfirmed games above). Counted separately so this row never
        // claims every version is confirmed while prompts are pending.
        let suspected = self.library.games.iter().filter(|g| g.update_suspected).count();
        let suspected_note = if suspected == 1 {
            "1 game changed on disk since its version was confirmed — confirm it in its details if it was updated."
                .to_string()
        } else if suspected > 1 {
            format!(
                "{suspected} games changed on disk since their versions were confirmed — confirm them in their details if they were updated."
            )
        } else {
            String::new()
        };
        let mut note = if unconfirmed == 0 {
            if suspected == 0 {
                "Every game's installed version is confirmed.".to_string()
            } else {
                suspected_note.clone()
            }
        } else if paused > 0 && waiting > 0 {
            format!(
                "{} still {} a confirmed installed version ({} {} skipped in onboarding).",
                counted(unconfirmed, "game", "games"),
                if unconfirmed == 1 { "needs" } else { "need" },
                counted(paused, "game", "games"),
                if paused == 1 { "was" } else { "were" }
            )
        } else if paused > 0 {
            format!(
                "All asked about. {} {} checks paused until a version is added.",
                counted(paused, "skipped game", "skipped games"),
                if paused == 1 { "has" } else { "have" }
            )
        } else {
            format!(
                "{} still {} a confirmed installed version.",
                counted(waiting, "game", "games"),
                if waiting == 1 { "needs" } else { "need" }
            )
        };
        if unconfirmed > 0 && suspected > 0 {
            note.push(' ');
            note.push_str(&suspected_note);
        }

        ui.horizontal_wrapped(|ui| {
            ui.vertical(|ui| {
                ui.label(RichText::new("Installed versions").strong());
                ui.label(RichText::new(note).small().color(p.text_secondary));
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if widgets::button_text(ui, p, "Handle all unconfirmed games", false, unconfirmed > 0)
                    .on_hover_text(
                        "Run the onboarding prompt again over every game without a confirmed \
                         installed version, including any skipped earlier.",
                    )
                    .clicked()
                {
                    // Onboarding is full-screen: close Settings so the
                    // showing never starts invisibly behind it.
                    self.settings_open = false;
                    self.onboarding.start(true);
                    self.onboarding.snapshot_queue(&self.library.games);
                    self.start_thread_index_build();
                }
            });
        });
    }
}

/// One Settings section: its caption above its card. Sections after the
/// first add their own `add_space(20.0)` separator before calling this.
fn settings_section(
    ui: &mut egui::Ui,
    p: &Palette,
    title: &str,
    contents: impl FnOnce(&mut egui::Ui),
) {
    settings_caption(ui, p, title);
    settings_card(ui, p, contents);
}

fn settings_caption(ui: &mut egui::Ui, p: &Palette, text: &str) {
    ui.label(RichText::new(text).small().strong().color(p.text_secondary));
    ui.add_space(4.0);
}

fn settings_card(ui: &mut egui::Ui, p: &Palette, add_contents: impl FnOnce(&mut egui::Ui)) {
    widgets::card_frame(p, egui::Margin::symmetric(16, 12)).show(ui, add_contents);
}

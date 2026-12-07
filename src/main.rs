mod backdrop;
mod f95;
mod icons;
mod model;
mod settings;
mod theme;
mod widgets;
mod worker;

use std::path::PathBuf;

use eframe::egui::{self, Color32, RichText, Sense, Stroke};

use backdrop::{Backdrop, MicaStatus};
use model::{now_unix, time_ago, Game, Library};
use settings::{Settings, ThemeChoice, WindowState};
use theme::{Mode, Palette};
use widgets::Severity;
use worker::{CheckRequest, Worker};

fn main() -> eframe::Result<()> {
    let window = WindowState::load();
    let mut viewport = egui::ViewportBuilder::default()
        .with_inner_size([window.width.max(760.0), window.height.max(480.0)])
        .with_min_inner_size([760.0, 480.0])
        .with_maximized(window.maximized)
        .with_title("Z95")
        .with_icon(icons::window_icon())
        // Transparent only where Mica can be shown, so the window can switch between
        // Mica and opaque at runtime. Opaque painting keeps it solid when Mica is off.
        .with_transparent(backdrop::device_supports_mica());
    if let Some(position) = window.position() {
        viewport = viewport.with_position(position);
    }

    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    eframe::run_native(
        "Z95",
        options,
        Box::new(|cc| Ok(Box::new(App::new(cc)))),
    )
}

#[derive(Clone, Copy)]
enum DetailAction {
    Save,
    Check,
    ConfirmVersion,
    Open,
    Forget,
    Close,
}

#[derive(Clone, Copy, PartialEq)]
enum RowAction {
    Nothing,
    Select,
    Check,
    OpenPage,
}

struct App {
    library: Library,
    worker: Worker,
    /// Checks sent to the worker that have not come back yet.
    pending: usize,
    /// Failed checks in the current batch, reported once the batch finishes.
    batch_failed: usize,
    settings: Settings,
    window: WindowState,
    backdrop: Backdrop,
    system_dark: bool,
    /// The light or dark mode in use, resolved from the theme setting.
    mode: Mode,
    /// Clear colour for the window: transparent under Mica, otherwise the opaque layer colour.
    clear: [f32; 4],
    settings_open: bool,
    /// None means "All games".
    selected_folder: Option<PathBuf>,
    selected: Option<u64>,
    edit_name: String,
    edit_url: String,
    edit_version: String,
    search: String,
    banner: Option<(Severity, String)>,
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
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        egui_extras::install_image_loaders(&cc.egui_ctx);
        theme::install_fonts(&cc.egui_ctx);

        let backdrop = Backdrop::new(backdrop::window_handle(cc));
        let settings = Settings::load();
        let system_dark = backdrop.system_dark();
        let mode = mode_for(settings.theme, system_dark);

        let mut library = Library::load();
        let added = library.scan();

        let mut app = Self {
            library,
            worker: Worker::spawn(cc.egui_ctx.clone()),
            pending: 0,
            batch_failed: 0,
            settings,
            window: WindowState::load(),
            backdrop,
            system_dark,
            mode,
            clear: [0.0; 4],
            settings_open: false,
            selected_folder: None,
            selected: None,
            edit_name: String::new(),
            edit_url: String::new(),
            edit_version: String::new(),
            search: String::new(),
            banner: None,
        };
        app.apply_theme(&cc.egui_ctx);

        if added > 0 {
            app.notify(Severity::Info, format!("Discovered {added} new game folder(s)"));
            app.persist();
        }
        app
    }

    /// Re-applies visuals for the current mode and Mica state. The clear colour
    /// matches, so an opaque window never shows through.
    fn apply_theme(&mut self, ctx: &egui::Context) {
        let mica = self.backdrop.is_active();
        theme::apply(ctx, self.mode, mica);
        self.clear = if mica {
            [0.0; 4]
        } else {
            Palette::for_mode(self.mode, false)
                .layer
                .to_normalized_gamma_f32()
        };
    }

    /// Records the window placement while it is normal (not maximised or minimised), so
    /// it can be restored on the next launch.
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

        self.window.maximized = maximized;
        if maximized || minimized {
            return;
        }
        if let Some(rect) = inner {
            self.window.width = rect.width();
            self.window.height = rect.height();
        }
        if let Some(rect) = outer {
            self.window.x = Some(rect.min.x);
            self.window.y = Some(rect.min.y);
        }
    }

    fn notify(&mut self, severity: Severity, message: impl Into<String>) {
        self.banner = Some((severity, message.into()));
    }

    fn persist(&mut self) {
        if let Err(e) = self.library.save() {
            self.notify(Severity::Error, format!("Could not save library: {e}"));
        }
    }

    fn save_settings(&mut self) {
        if let Err(e) = self.settings.save() {
            self.notify(Severity::Error, format!("Could not save settings: {e}"));
        }
    }

    fn add_folder(&mut self) {
        let Some(path) = rfd::FileDialog::new()
            .set_title("Choose a folder that contains your game folders")
            .pick_folder()
        else {
            return;
        };

        let added = self.library.add_folder(path);
        self.notify(Severity::Success, format!("Folder added. {added} new game(s) found."));
        self.persist();
    }

    fn rescan(&mut self) {
        let added = self.library.scan();
        self.notify(Severity::Info, format!("Rescan found {added} new game folder(s)"));
        self.persist();
    }

    fn select(&mut self, id: u64) {
        self.selected = Some(id);
        if let Some(game) = self.library.games.iter().find(|g| g.id == id) {
            self.edit_name = game.name.clone();
            self.edit_url = game.thread_url.clone();
            self.edit_version = game.installed_version.clone();
        }
    }

    fn check_game(&mut self, id: u64) -> bool {
        let Some(game) = self.library.games.iter_mut().find(|g| g.id == id) else {
            return false;
        };
        if game.busy {
            return false;
        }
        if game.thread_url.is_empty() {
            game.error = Some("Set an F95Zone thread URL first".into());
            return false;
        }

        game.busy = true;
        game.error = None;
        let url = game.thread_url.clone();

        self.worker.submit(CheckRequest { id, url });
        self.pending += 1;
        true
    }

    fn check_all(&mut self) {
        let ids: Vec<u64> = self
            .library
            .games
            .iter()
            .filter(|g| !g.thread_url.is_empty() && !g.busy)
            .map(|g| g.id)
            .collect();
        let skipped = self
            .library
            .games
            .iter()
            .filter(|g| g.thread_url.is_empty())
            .count();

        for id in &ids {
            self.check_game(*id);
        }

        if skipped > 0 {
            self.notify(
                Severity::Info,
                format!("Checking {} game(s). {skipped} without a thread URL skipped.", ids.len()),
            );
        } else {
            self.notify(Severity::Info, format!("Checking {} game(s)...", ids.len()));
        }
    }

    fn save_edit(&mut self, id: u64) {
        let raw_url = self.edit_url.trim().to_string();
        let url = if raw_url.is_empty() {
            String::new()
        } else {
            match f95::normalize_thread_url(&raw_url) {
                Some(u) => u,
                None => {
                    self.notify(
                        Severity::Error,
                        "That doesn't look like an F95Zone thread URL (https://f95zone.to/threads/...)",
                    );
                    return;
                }
            }
        };

        let name = self.edit_name.trim().to_string();
        let version = self.edit_version.trim().to_string();

        if let Some(game) = self.library.games.iter_mut().find(|g| g.id == id) {
            if !name.is_empty() {
                game.name = name;
            }
            game.thread_url = url;
            if version != game.installed_version {
                // A manually entered version counts as confirmed. Clearing it does not.
                game.version_confirmed = !version.is_empty();
                game.installed_version = version;
            }
        }

        self.notify(Severity::Success, "Changes saved");
        self.persist();
    }

    /// Confirms the version currently shown in the details pane (guessed or typed).
    fn confirm_version(&mut self, id: u64) {
        let version = self.edit_version.trim().to_string();
        if version.is_empty() {
            self.notify(Severity::Warning, "Enter the installed version before confirming it");
            return;
        }

        if let Some(game) = self.library.games.iter_mut().find(|g| g.id == id) {
            game.installed_version = version;
            game.version_confirmed = true;
        }

        self.notify(Severity::Success, "Installed version confirmed");
        self.persist();
    }

    fn open_game_page(&mut self, id: u64) {
        let Some(url) = self
            .library
            .games
            .iter()
            .find(|g| g.id == id)
            .map(|g| g.thread_url.clone())
        else {
            return;
        };
        if url.is_empty() {
            return;
        }
        if let Err(e) = open::that(&url) {
            self.notify(Severity::Error, format!("Could not open the game page: {e}"));
        }
    }

    fn handle_detail(&mut self, id: u64, action: DetailAction) {
        match action {
            DetailAction::Save => self.save_edit(id),
            DetailAction::ConfirmVersion => self.confirm_version(id),
            DetailAction::Check => {
                self.check_game(id);
            }
            DetailAction::Open => {
                if let Some(game) = self.library.games.iter().find(|g| g.id == id) {
                    if let Err(e) = open::that(&game.folder) {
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
    fn poll_results(&mut self) {
        let mut finished = 0;

        while let Some(resp) = self.worker.try_recv() {
            self.pending = self.pending.saturating_sub(1);
            finished += 1;

            let Some(game) = self.library.games.iter_mut().find(|g| g.id == resp.id) else {
                continue;
            };
            game.busy = false;

            match resp.result {
                Ok(info) => {
                    game.thread_title = info.title;
                    game.last_checked = Some(now_unix());
                    match info.version {
                        Some(v) => {
                            game.latest_version = Some(v);
                            game.error = None;
                        }
                        None => {
                            game.error = Some("No version found in the thread title".into());
                            self.batch_failed += 1;
                        }
                    }
                }
                Err(e) => {
                    game.error = Some(e);
                    self.batch_failed += 1;
                }
            }
        }

        if finished == 0 {
            return;
        }
        self.persist();

        if self.pending == 0 {
            let updates = self.library.games.iter().filter(|g| g.has_update()).count();
            if self.batch_failed > 0 {
                let failed = self.batch_failed;
                self.notify(Severity::Warning, format!("{failed} game(s) could not be checked"));
            } else if updates > 0 {
                self.notify(Severity::Info, format!("{updates} game(s) have updates available"));
            } else {
                self.notify(Severity::Success, "All checked games are up to date");
            }
            self.batch_failed = 0;
        }
    }

    /// Top of the navigation pane: the logo and app name. The logo is text-only under Mica
    /// and a badge otherwise, as the design calls for.
    fn nav_header(&self, ui: &mut egui::Ui, p: &Palette) {
        let logo = if self.backdrop.is_active() {
            icons::logo_text()
        } else {
            icons::logo_badge()
        };
        ui.horizontal(|ui| {
            ui.add(egui::Image::new(logo).fit_to_exact_size(egui::vec2(28.0, 28.0)));
            ui.vertical(|ui| {
                ui.label(RichText::new("Z95").size(16.0).strong());
                ui.label(RichText::new("Update checker").small().color(p.text_secondary));
            });
        });
        ui.add_space(16.0);
    }

    fn nav_pane(&mut self, ui: &mut egui::Ui, p: &Palette) {
        self.nav_header(ui, p);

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
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| folder.display().to_string());
            let selected = !self.settings_open && self.selected_folder.as_deref() == Some(folder.as_path());

            ui.horizontal(|ui| {
                // Leave room on the right for the dismiss button.
                let item_width = ui.available_width() - 34.0;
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

    fn content(&mut self, ui: &mut egui::Ui, p: &Palette) {
        if self.settings_open {
            self.settings_page(ui, p);
            return;
        }

        let title = match &self.selected_folder {
            Some(f) => f
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| f.display().to_string()),
            None => "All games".to_string(),
        };
        let total = self.library.games.len();
        let updates = self.library.games.iter().filter(|g| g.has_update()).count();
        let unconfirmed = self.library.games.iter().filter(|g| !g.version_confirmed).count();
        let can_check = self.pending == 0 && !self.library.games.is_empty();

        // Page header: title and summary on the left, commands on the right (WinUI style).
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(RichText::new(title).size(28.0).strong());
                ui.label(
                    RichText::new(format!(
                        "{total} game(s), {updates} update(s) available, {unconfirmed} need version confirmation"
                    ))
                    .color(p.text_secondary),
                );
            });
            // Items are added right to left, so the search box ends up furthest right.
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.search)
                        .hint_text("Search games")
                        .desired_width(200.0),
                );
                ui.add_space(8.0);
                if widgets::button(ui, p, icons::check_all(), "Check all", true, can_check).clicked() {
                    self.check_all();
                }
                if widgets::button(ui, p, icons::refresh(), "Rescan", false, true).clicked() {
                    self.rescan();
                }
                if widgets::button(ui, p, icons::folder_add(), "Add folder", false, true).clicked() {
                    self.add_folder();
                }
            });
        });
        ui.add_space(16.0);

        // Status shown inline, above the list.
        if self.pending > 0 {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(format!("Checking {} game(s)...", self.pending));
            });
            ui.add_space(8.0);
        }
        if let Some((severity, message)) = self.banner.clone() {
            if widgets::info_bar(ui, p, severity, &message) {
                self.banner = None;
            }
            ui.add_space(12.0);
        }

        let query = self.search.trim().to_lowercase();
        let visible: Vec<u64> = self
            .library
            .games
            .iter()
            .filter(|g| self.selected_folder.as_ref().map_or(true, |f| g.folder.starts_with(f)))
            .filter(|g| query.is_empty() || g.name.to_lowercase().contains(&query))
            .map(|g| g.id)
            .collect();

        if visible.is_empty() {
            let message = if total == 0 {
                "No games yet. Add a folder whose subfolders are your games."
            } else {
                "No games match this view."
            };
            ui.label(RichText::new(message).color(p.text_secondary));
            return;
        }

        let mut select = None;
        let mut check = None;
        let mut open_page = None;
        let selected = self.selected;

        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for id in visible {
                    let Some(game) = self.library.games.iter().find(|g| g.id == id) else {
                        continue;
                    };
                    match game_row(ui, p, game, selected == Some(id)) {
                        RowAction::Nothing => {}
                        RowAction::Select => select = Some(id),
                        RowAction::Check => check = Some(id),
                        RowAction::OpenPage => open_page = Some(id),
                    }
                    ui.add_space(6.0);
                }
            });

        if let Some(id) = select {
            self.select(id);
        }
        if let Some(id) = check {
            self.check_game(id);
        }
        if let Some(id) = open_page {
            self.open_game_page(id);
        }
    }

    fn settings_page(&mut self, ui: &mut egui::Ui, p: &Palette) {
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
                settings_caption(ui, p, "Appearance");
                settings_card(ui, p, |ui| {
                    self.theme_row(ui, p);
                    ui.add_space(8.0);
                    ui.separator();
                    ui.add_space(8.0);
                    self.mica_row(ui, p);
                });

                ui.add_space(20.0);
                settings_caption(ui, p, "About");
                settings_card(ui, p, |ui| {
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
            });
    }

    fn theme_row(&mut self, ui: &mut egui::Ui, p: &Palette) {
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(RichText::new("Theme").strong());
                ui.label(
                    RichText::new("Light, dark, or follow the Windows setting.")
                        .small()
                        .color(p.text_secondary),
                );
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let before = self.settings.theme;
                egui::ComboBox::from_id_salt("theme_choice")
                    .selected_text(self.settings.theme.label())
                    .show_ui(ui, |ui| {
                        for choice in [ThemeChoice::System, ThemeChoice::Light, ThemeChoice::Dark] {
                            ui.selectable_value(&mut self.settings.theme, choice, choice.label());
                        }
                    });
                if self.settings.theme != before {
                    self.save_settings();
                }
            });
        });
    }

    fn mica_row(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let status = self.backdrop.status();
        let available = status == MicaStatus::Available;
        // When the system blocks Mica, show it as off. The saved choice is kept.
        let mut shown = available && self.settings.mica;

        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(RichText::new("Mica backdrop").strong());
                ui.label(
                    RichText::new(mica_explanation(status))
                        .small()
                        .color(p.text_secondary),
                );
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add_enabled(available, egui::Checkbox::new(&mut shown, ""))
                    .changed()
                {
                    self.settings.mica = shown;
                    self.save_settings();
                }
            });
        });
    }

    fn detail_panel(&mut self, ui: &mut egui::Ui, p: &Palette, id: u64) -> Option<DetailAction> {
        let Some(game) = self.library.games.iter().find(|g| g.id == id).cloned() else {
            ui.label("This game is no longer in the library.");
            return Some(DetailAction::Close);
        };

        let mut action = None;

        ui.horizontal(|ui| {
            ui.label(RichText::new("Details").size(20.0).strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if widgets::icon_button(ui, p, icons::dismiss(), "Close details").clicked() {
                    action = Some(DetailAction::Close);
                }
            });
        });
        ui.label(
            RichText::new(game.folder.display().to_string())
                .small()
                .color(p.text_secondary),
        );
        ui.add_space(12.0);

        labeled_input(ui, p, "Display name", &mut self.edit_name);
        labeled_input(ui, p, "F95Zone thread URL", &mut self.edit_url);
        labeled_input(ui, p, "Installed version", &mut self.edit_version);

        if !game.version_confirmed {
            ui.horizontal(|ui| {
                ui.add(icons::image(icons::warning(), p.warning));
                ui.label(
                    RichText::new("Not confirmed. Confirm the version, or type a different one and save.")
                        .small()
                        .color(p.warning),
                );
            });
            ui.add_space(6.0);
            if widgets::button(
                ui,
                p,
                icons::check(),
                "Confirm version",
                false,
                !self.edit_version.trim().is_empty(),
            )
            .clicked()
            {
                action = Some(DetailAction::ConfirmVersion);
            }
            ui.add_space(8.0);
        }

        ui.horizontal_wrapped(|ui| {
            if widgets::button(ui, p, icons::check(), "Save", true, true).clicked() {
                action = Some(DetailAction::Save);
            }
            if widgets::button(ui, p, icons::refresh(), "Check now", false, !game.busy).clicked() {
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
            game.latest_version.as_deref().unwrap_or("Not checked yet"),
        );
        if !game.thread_title.is_empty() {
            info_row(ui, p, "Thread title", &game.thread_title);
        }
        if let Some(ts) = game.last_checked {
            info_row(ui, p, "Last checked", &time_ago(ts));
        }
        if let Some(err) = &game.error {
            ui.label(RichText::new(err.as_str()).color(p.error));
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

        action
    }
}

impl Drop for App {
    fn drop(&mut self) {
        // Settings are saved when they change. The window placement is saved on exit.
        let _ = self.window.save();
    }
}

impl eframe::App for App {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        self.clear
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_results();
        self.capture_window(ctx);

        // Re-read Mica, the saved Mica preference and the Windows light/dark setting.
        let mica_changed = self.backdrop.poll(self.settings.mica);
        self.system_dark = self.backdrop.system_dark();
        let mode = mode_for(self.settings.theme, self.system_dark);
        let mode_changed = mode != self.mode;
        self.mode = mode;
        self.backdrop.set_dark(self.mode == Mode::Dark);
        if mica_changed || mode_changed {
            self.apply_theme(ctx);
        }
        // Wake periodically so changes to Windows settings are noticed when the app is idle.
        ctx.request_repaint_after(backdrop::POLL_INTERVAL);

        let p = Palette::for_mode(self.mode, self.backdrop.is_active());

        egui::SidePanel::left("nav")
            .resizable(false)
            .exact_width(248.0)
            .frame(egui::Frame::none().fill(p.layer).inner_margin(egui::Margin::symmetric(12.0, 16.0)))
            .show(ctx, |ui| self.nav_pane(ui, &p));

        if let Some(id) = self.selected {
            let action = egui::SidePanel::right("details")
                .resizable(false)
                .exact_width(340.0)
                .frame(egui::Frame::none().fill(p.layer).inner_margin(egui::Margin::same(16.0)))
                .show(ctx, |ui| self.detail_panel(ui, &p, id))
                .inner;

            if let Some(action) = action {
                self.handle_detail(id, action);
            }
        }

        egui::CentralPanel::default()
            .frame(egui::Frame::none().fill(p.layer).inner_margin(egui::Margin::same(24.0)))
            .show(ctx, |ui| self.content(ui, &p));
    }
}

/// One row in the game list. The left block selects the game, the right block holds actions.
fn game_row(ui: &mut egui::Ui, p: &Palette, game: &Game, selected: bool) -> RowAction {
    let mut action = RowAction::Nothing;
    let (status_icon, status_color) = status_style(game, p);
    let installed = if game.installed_version.is_empty() {
        "?".to_string()
    } else {
        game.installed_version.clone()
    };
    let latest = game.latest_version.clone().unwrap_or_else(|| "-".to_string());

    egui::Frame::none()
        .fill(if selected { p.card_hover } else { p.card })
        .stroke(Stroke::new(1.0_f32, if selected { p.accent } else { p.divider }))
        .rounding(egui::Rounding::same(8.0))
        .inner_margin(egui::Margin::symmetric(14.0, 10.0))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                let left = ui
                    .scope(|ui| {
                        ui.horizontal(|ui| {
                            if !game.version_confirmed {
                                ui.add(icons::image(icons::warning(), p.warning))
                                    .on_hover_text("The installed version is not confirmed yet");
                            } else {
                                ui.add_space(16.0);
                            }
                            ui.vertical(|ui| {
                                ui.label(RichText::new(game.name.as_str()).strong());
                                ui.label(
                                    RichText::new(game.folder.display().to_string())
                                        .small()
                                        .color(p.text_secondary),
                                );
                            });
                        });
                    })
                    .response;
                if left.interact(Sense::click()).clicked() {
                    action = RowAction::Select;
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let can_check = !game.busy && !game.thread_url.is_empty();
                    if widgets::button(ui, p, icons::refresh(), "Check", false, can_check).clicked() {
                        action = RowAction::Check;
                    }
                    if game.has_update()
                        && widgets::button(
                            ui,
                            p,
                            icons::external(),
                            "Game page",
                            true,
                            !game.thread_url.is_empty(),
                        )
                        .clicked()
                    {
                        action = RowAction::OpenPage;
                    }
                    ui.add_space(12.0);
                    ui.vertical(|ui| {
                        ui.horizontal(|ui| {
                            ui.add(icons::image(status_icon, status_color));
                            ui.label(RichText::new(game.status_text()).color(status_color));
                            if game.busy {
                                ui.spinner();
                            }
                        });
                        ui.label(
                            RichText::new(format!("Installed {installed}   Latest {latest}"))
                                .small()
                                .color(p.text_secondary),
                        );
                    });
                });
            });
        });

    action
}

/// Icon and colour for a game's status. Follows the same order as `Game::status_text`.
fn status_style(game: &Game, p: &Palette) -> (egui::ImageSource<'static>, Color32) {
    if game.busy {
        (icons::refresh(), p.text_secondary)
    } else if game.error.is_some() {
        (icons::error(), p.error)
    } else if game.thread_url.is_empty() || game.latest_version.is_none() {
        (icons::info(), p.text_secondary)
    } else if !game.version_confirmed {
        (icons::warning(), p.warning)
    } else if game.has_update() {
        (icons::update(), p.accent_text)
    } else {
        (icons::check_circle(), p.success)
    }
}

fn mica_explanation(status: MicaStatus) -> &'static str {
    match status {
        MicaStatus::Unsupported => "Needs Windows 11 22H2 or later on this device.",
        MicaStatus::TransparencyOff => {
            "Off while transparency effects are turned off in Windows. Your choice is kept."
        }
        MicaStatus::BatterySaver => "Off while battery saver is on. Your choice is kept.",
        MicaStatus::Available => "Shows a translucent backdrop behind the window.",
    }
}

fn settings_caption(ui: &mut egui::Ui, p: &Palette, text: &str) {
    ui.label(RichText::new(text).small().strong().color(p.text_secondary));
    ui.add_space(4.0);
}

fn settings_card(ui: &mut egui::Ui, p: &Palette, add_contents: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::none()
        .fill(p.card)
        .stroke(Stroke::new(1.0_f32, p.divider))
        .rounding(egui::Rounding::same(8.0))
        .inner_margin(egui::Margin::symmetric(16.0, 12.0))
        .show(ui, add_contents);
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

//! The library page: header + commands, the "updates available" table and
//! the virtualized game list (rows, row actions and their helpers).

use std::path::PathBuf;

use eframe::egui::{self, Color32, FontId, RichText, Stroke};

use crate::app::App;
use crate::model::{self, counted, display_version, Game};
use crate::theme::{Palette, FONT_BODY, FONT_SMALL};
use crate::widgets::fitted_label;
use crate::{icons, widgets};

/// Width of one version column (INSTALLED resp. LATEST) in wide game rows
/// and in the updates table: same width in both, so the columns line up.
const VERSION_COL_W: f32 = 104.0;

/// Width of a wide row's status/buttons block. The updates table reserves
/// the same width at its right edge (its Game page button sits at the
/// block's right end), so its version columns land at the same x
/// positions as the rows below it. Sized from the widest contents it must
/// hold (measured at the body font size): the "Game page" + "Check" button
/// pair is ~220px and the widest status line ("Thread found — confirm
/// link") ~202px, so 228px leaves a small safety margin without giving
/// the versions/title any more width than the status block needs.
const STATUS_BLOCK_W: f32 = 228.0;

/// Inner margin of a game row's card frame, shared by the painter
/// (`game_row`) and the height measurer (`game_row_height`) so the two
/// cannot drift apart.
const ROW_MARGIN: egui::Margin = egui::Margin::symmetric(14, 10);

/// Total horizontal row margin (`ROW_MARGIN.left + right`): the frame's
/// footprint subtracted from the list width for the row's inner width and
/// the wide/narrow decision.
const ROW_MARGIN_X: f32 = (ROW_MARGIN.left + ROW_MARGIN.right) as f32;

/// Total vertical row margin (`ROW_MARGIN.top + bottom`), as measured by
/// `game_row_height`.
const ROW_MARGIN_Y: f32 = (ROW_MARGIN.top + ROW_MARGIN.bottom) as f32;

/// Vertical space between a row's sections (status/buttons in wide rows;
/// title/status/buttons when stacked). Shared by painter and measurer.
const ROW_SECTION_GAP: f32 = 4.0;

/// Extra height `game_row_height` adds beyond the measured content so rows
/// are never pitched under their real height. Kept small now that the
/// status line's interact-height slot is modeled directly (see
/// `game_row_height`); wide/narrow differ because the stacked layout's
/// estimate is rougher.
const ROW_SAFETY_WIDE: f32 = 4.0;
const ROW_SAFETY_NARROW: f32 = 6.0;

/// Width of the game-list search field.
const SEARCH_FIELD_W: f32 = 220.0;

/// What the user asked for on a game row (or in the updates table).
#[derive(Clone, Copy, Debug, PartialEq)]
enum RowAction {
    Nothing,
    Select,
    Check,
    FindLink,
    OpenPage,
}

impl App {
    pub(crate) fn content(&mut self, ui: &mut egui::Ui, p: &Palette) {
        if self.settings_open {
            self.settings_page(ui, p);
            return;
        }
        // The tracked-games tab (sidebar entry below the watched
        // folders) replaces the installed library list with the
        // non-installed games being followed.
        if self.show_tracked {
            self.tracked_tab_page(ui, p);
            return;
        }

        let title = match &self.selected_folder {
            Some(f) => f
                .file_name()
                .map(|n| model::sanitize(&n.to_string_lossy()))
                .unwrap_or_else(|| f.display().to_string()),
            None => "All games".to_string(),
        };
        let total = self.library.games.len();
        let updates = self.library.games.iter().filter(|g| g.has_update()).count();
        // Suspected external updates count too: their rows already say
        // "Confirm installed version", so the summary must not claim 0.
        let unconfirmed = self
            .library
            .games
            .iter()
            .filter(|g| g.needs_version_confirmation())
            .count();
        let can_check_confirmed = self.pending == 0
            && self
                .library
                .games
                .iter()
                .any(|g| g.version_confirmed && !g.thread_url.is_empty() && !g.fetch_paused());
        let summary = format!(
            "{}, {} available, {} {} version confirmation",
            counted(total, "game", "games"),
            counted(updates, "update", "updates"),
            counted(unconfirmed, "game", "games"),
            if unconfirmed == 1 { "needs" } else { "need" }
        );

        // Page header. Titles are shortened rather than allowed to run into other content.
        let width = ui.available_width();
        fitted_label(ui, &title, FontId::proportional(28.0), p.text, width, true);
        fitted_label(ui, &summary, FONT_BODY, p.text_secondary, width, false);
        ui.add_space(12.0);

        // Commands wrap onto a second line when the window is narrow.
        ui.horizontal_wrapped(|ui| {
            // While checks are in flight the button itself is the loading
            // indicator, not a status line above the list. The label is
            // constant — no count — so the button never resizes as checks
            // come back.
            if self.pending > 0 {
                widgets::button_spinner(ui, p, "Checking...")
                    .on_hover_text("Checking confirmed games for updates");
            } else if widgets::button(ui, p, icons::checkmark_circle(), "Check confirmed", true, can_check_confirmed)
                .on_hover_text("Fetch updates only for games whose installed version is confirmed")
                .clicked()
            {
                self.check_confirmed();
            }
            if widgets::button(ui, p, icons::arrow_clockwise(), "Rescan", false, true).clicked() {
                self.rescan();
            }
            if widgets::button(ui, p, icons::folder_add(), "Add folder", false, true).clicked() {
                self.add_folder();
            }
            ui.add(
                egui::TextEdit::singleline(&mut self.search)
                    .hint_text("Search games")
                    .desired_width(SEARCH_FIELD_W),
            );
        });
        ui.add_space(16.0);

        // Folders detection skipped, offered for the user to confirm:
        // detection is a heuristic, so "doesn't look like a game" is a
        // question, not a verdict. Add-as-game persists an override;
        // Skip ignores the folder for good. Shown even when the library
        // is otherwise empty (a watched folder full of unlikely folders
        // is exactly when this matters).
        let skipped_here: Vec<PathBuf> = self
            .skipped_folders
            .iter()
            .filter(|path| {
                self.selected_folder
                    .as_ref()
                    .is_none_or(|f| path.starts_with(f))
            })
            .cloned()
            .collect();
        if !skipped_here.is_empty() {
            let mut add_requested: Option<PathBuf> = None;
            let mut skip_requested: Option<PathBuf> = None;
            widgets::card_frame(p, egui::Margin::same(12)).show(ui, |ui| {
                ui.label(
                    RichText::new(format!(
                        "{} that {} look like a game",
                        counted(skipped_here.len(), "folder", "folders"),
                        if skipped_here.len() == 1 { "doesn't" } else { "don't" }
                    ))
                    .strong(),
                );
                ui.label(
                    RichText::new(
                        "These were left out of your library. Add any that actually are \
                         games, or skip the rest for good.",
                    )
                    .small()
                    .color(p.text_secondary),
                );
                ui.add_space(6.0);
                egui::ScrollArea::vertical()
                    .id_salt("skipped-folders")
                    .max_height(170.0)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        for path in &skipped_here {
                            let name = path
                                .file_name()
                                .map(|n| model::sanitize(&n.to_string_lossy()))
                                .unwrap_or_else(|| path.display().to_string());
                            ui.horizontal_wrapped(|ui| {
                                ui.vertical(|ui| {
                                    ui.label(RichText::new(name).strong());
                                    ui.label(
                                        RichText::new(path.display().to_string())
                                            .small()
                                            .color(p.text_secondary),
                                    );
                                });
                                if widgets::button(ui, p, icons::checkmark(), "Add as game", false, true)
                                    .clicked()
                                {
                                    add_requested = Some(path.clone());
                                }
                                if widgets::button_text(ui, p, "Skip", false, true)
                                    .on_hover_text("Not a game — don't offer this folder again.")
                                    .clicked()
                                {
                                    skip_requested = Some(path.clone());
                                }
                            });
                            ui.add_space(4.0);
                        }
                    });
            });
            ui.add_space(16.0);
            if let Some(path) = add_requested {
                self.add_skipped_as_game(&path);
            } else if let Some(path) = skip_requested {
                self.dismiss_skipped_folder(&path);
            }
        }

        let query = self.search.trim().to_lowercase();
        let visible: Vec<u64> = self
            .library
            .games
            .iter()
            .filter(|g| self.selected_folder.as_ref().is_none_or(|f| g.folder.starts_with(f)))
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
        let mut find_link = None;
        let mut open_page = None;
        let selected = self.selected;
        let prev_hover = self.row_hover;
        let mut hover_id = None;

        // The updates table (rendered as a preamble inside the list's
        // scroll area below, so it scrolls away with the list instead of
        // being pinned above it — and can never starve the list of height).
        let update_games: Vec<&Game> = visible
            .iter()
            .filter_map(|id| {
                self.library
                    .games
                    .iter()
                    .find(|g| g.id == *id && g.has_update())
            })
            .collect();

        // The list is virtualized manually inside `show_viewport` below
        // (mirroring `show_rows`, offset by the updates preamble): only
        // the rows inside the viewport are built each frame. (Building every row — labels with
        // binary-search text fitting, buttons, icons — on every frame is what
        // made long libraries lag.) Rows have a uniform height per layout
        // (wide two-column vs narrow stacked), measured from the actual font
        // metrics plus the layout spacing/breaks the row contains, with a
        // small safety margin. The wide/narrow decision is made once here from
        // the outer width (reserving scrollbar width when the list is long),
        // so every row agrees on it.
        let est_width = ui.available_width() - if visible.len() > 8 { 16.0 } else { 0.0 };
        // Wide rows need the name column plus both version columns plus the
        // status/buttons block (~160px left for the name at the threshold);
        // below that, rows stack versions under the name instead.
        let wide = (est_width - ROW_MARGIN_X).max(0.0) >= 620.0;

        // One scroll area for the whole list: the updates table is a
        // separate card above the game rows' own frame (both scroll
        // together, never pinned), and game rows are virtualized manually
        // below it (`show_rows` starts at the content top, so it cannot sit
        // under a preamble). The range math mirrors `show_rows`, offset by
        // the preamble height. The rows' frame sits on the uniform page
        // shade; entries differentiate themselves by alternating grey row
        // shades (see `game_row`).
        egui::ScrollArea::vertical()
            .id_salt("games")
            // Shrink to the content height when it fits: the rows' frame
            // then ends directly under the last entry instead of stretching
            // to the window bottom with empty space below it. Taller
            // content still fills the available height and scrolls as before.
            .auto_shrink([false, true])
            .show_viewport(ui, |ui, viewport| {
                        let content_top = ui.max_rect().top();
                        if !update_games.is_empty() {
                            ui.add_space(12.0);
                            let (table_select, table_open) = updates_table(
                                ui,
                                p,
                                &update_games,
                                selected,
                                &mut self.updates_collapsed,
                                wide,
                            );
                            if let Some(id) = table_select {
                                select = Some(id);
                            }
                            if let Some(id) = table_open {
                                open_page = Some(id);
                            }
                            ui.add_space(12.0);
                        }
                        // Measure the preamble to the layout cursor, not to
                        // the last allocation: the cursor sits one
                        // item-spacing below it, which is where the rows
                        // scope (and its reserved height) actually starts.
                        // Using the allocation bottom instead would reserve
                        // that spacing again below the last row — a visible
                        // strip above the frame's bottom border when the
                        // list shrink-wraps.
                        // (+1 for the rows frame's top stroke, which sits
                        // between its widget top — where the cursor is —
                        // and the content top the rows are built from.)
                        let preamble_h = ui.cursor().min.y - content_top + 1.0;

                        // The rows' own frame, below the updates table. Its
                        // only horizontal margin is its 1pt stroke on each
                        // side, which the scroll area already accounts for.
                        // Outer corners are rounded like the buttons': egui
                        // does not clip children to a frame's corner radius,
                        // so the first/last entries' fills get matching
                        // rounded corners instead (see `fill_radius` below).
                        widgets::card_frame_filled(
                            p.layer,
                            Stroke::new(1.0_f32, p.divider),
                            widgets::RADIUS,
                            egui::Margin::ZERO,
                        )
                        .show(ui, |ui| {
                        // Zero vertical spacing inside the frame: the rows
                        // area is allocated exactly below, and a default
                        // item-spacing before it would shift it (and the
                        // frame's bottom) below the last row by that much.
                        ui.spacing_mut().item_spacing.y = 0.0;
                        // No gap between rows: row height is measured and
                        // rows are built under zero vertical item spacing
                        // so zebra bands butt directly against each other
                        // (the pitch would otherwise leave a page-coloured
                        // slit between entries).
                        let row_height = ui
                            .scope(|ui| {
                                ui.spacing_mut().item_spacing.y = 0.0;
                                game_row_height(ui, p, wide)
                            })
                            .inner;
                        let pitch = row_height.max(1.0);

                        // Measure the list width once, before any row is
                        // added. egui expands a Ui's max rect to include
                        // every widget placed in it, so re-measuring
                        // `available_width` for each row would feed any
                        // small overflow from one row into the next, making
                        // every row slightly wider than the last. One
                        // captured width is used for every row.
                        let list_width = ui.available_width();

                        // Reserve the full rows height with one exact
                        // allocation in the frame's Ui, so the scrollbar
                        // range is stable even though only the visible rows
                        // are built, and the frame ends exactly under the
                        // last entry. (Reserving via `Ui::set_height` on a
                        // scope overshoots the rows by a couple of pixels,
                        // which showed as an empty strip above the frame's
                        // bottom border.)
                        let _ = ui.allocate_exact_size(
                            egui::vec2(list_width, pitch * visible.len() as f32),
                            egui::Sense::hover(),
                        );

                            let total = visible.len();
                            let rel_top = (viewport.min.y - preamble_h).max(0.0);
                            let rel_bottom = (viewport.max.y - preamble_h).max(0.0);
                            let mut min_row = (rel_top / pitch).floor() as usize;
                            let mut max_row = (rel_bottom / pitch).ceil() as usize + 1;
                            if max_row > total {
                                let diff = max_row.saturating_sub(min_row);
                                max_row = total;
                                min_row = total.saturating_sub(diff);
                            }
                            let y_min = content_top + preamble_h + min_row as f32 * pitch;
                            let y_max = content_top + preamble_h + max_row as f32 * pitch;
                            let rect = egui::Rect::from_x_y_ranges(
                                ui.max_rect().x_range(),
                                y_min..=y_max,
                            );
                            ui.skip_ahead_auto_ids(min_row);
                            let list_left = rect.left();
                                for (index, &id) in visible
                                    .iter()
                                    .enumerate()
                                    .take(max_row)
                                    .skip(min_row)
                                {
                            let Some(game) = self.library.games.iter().find(|g| g.id == id) else {
                                continue;
                            };
                            // Round the fill corners where this row meets
                            // the rows frame's own top/bottom corners (its
                            // first/last entries), matching the frame's
                            // rounding. By index, not viewport position:
                            // the frame scrolls with the content now.
                            let fill_radius = egui::CornerRadius {
                                nw: if index == 0 { widgets::RADIUS.nw } else { 0 },
                                ne: if index == 0 { widgets::RADIUS.ne } else { 0 },
                                sw: if index + 1 == total { widgets::RADIUS.sw } else { 0 },
                                se: if index + 1 == total { widgets::RADIUS.se } else { 0 },
                            };
                            // Place each row in its own absolute-rect scope:
                            // sequential allocation in one shared scope drifts
                            // (eggi's placer slots step less than the requested
                            // pitch after the first row), which left the last
                            // row short of the reserved area's bottom.
                            let row_top = y_min + (index - min_row) as f32 * pitch;
                            let row_rect = egui::Rect::from_min_size(
                                egui::pos2(list_left, row_top),
                                egui::vec2(list_width, pitch),
                            );
                            ui.scope_builder(egui::UiBuilder::new().max_rect(row_rect), |ui| {
                                ui.spacing_mut().item_spacing.y = 0.0;
                            match game_row(
                                ui,
                                p,
                                game,
                                selected == Some(id),
                                prev_hover == Some(id),
                                index % 2 == 1,
                                wide,
                                row_height,
                                list_width,
                                fill_radius,
                                &mut hover_id,
                            ) {
                                RowAction::Nothing => {}
                                RowAction::Select => select = Some(id),
                                RowAction::Check => check = Some(id),
                                RowAction::FindLink => find_link = Some(id),
                                RowAction::OpenPage => open_page = Some(id),
                            }
                            });
                                }
                    });
            });
        self.row_hover = hover_id;

        if let Some(id) = select {
            self.select(id);
        }
        if let Some(id) = check {
            self.check_game(id);
        }
        if let Some(id) = find_link {
            let (name, version) = self
                .library
                .games
                .iter()
                .find(|g| g.id == id)
                .map(|g| (g.name.clone(), g.installed_version.clone()))
                .unwrap_or_default();
            self.find_thread_link(id, &name, &version);
        }
        if let Some(id) = open_page {
            self.open_game_page(id);
        }
    }
}

/// Uniform height for one virtualized game row in the given layout, measured
/// from the actual font metrics plus the row's own margins/spacing, with a
/// safety margin. `show_rows` pitches rows at exactly this height, so it must
/// never be *under* the real content height (rows would paint over each
/// other); a test renders real rows and asserts they fit.
fn game_row_height(ui: &egui::Ui, p: &Palette, wide: bool) -> f32 {
    let painter = ui.painter();
    let line_height = |size: f32| {
        painter
            .layout_no_wrap("Ag".to_owned(), FontId::proportional(size), p.text)
            .size()
            .y
    };
    let gap = ui.spacing().item_spacing.y;
    let title_h = line_height(14.0) + gap + line_height(12.0);
    // 14pt line height, floored at the status icon's height
    // (`icons::ICON_SIZE`): how tall the name-only title block (wide rows)
    // is measured.
    let line_h = line_height(14.0).max(icons::ICON_SIZE);
    // The status line occupies the full interact height even though its
    // text/icon are shorter (its row slot is at least `interact_size.y`
    // tall, as painted rows confirm: status block = 32 + gap + 32). Model
    // that directly instead of absorbing it in the safety margin, which
    // fell ~2px short and let painted rows overshoot their pitch.
    let status_h = line_h.max(widgets::CONTROL_HEIGHT);
    if wide {
        // Frame margins + taller of name-only title block (versions are
        // single-line columns here) / status+button block. (The button
        // block has a layout gap on *both* sides of its section spacer.)
        ROW_MARGIN_Y
            + line_h.max(status_h + ROW_SECTION_GAP + 2.0 * gap + widgets::CONTROL_HEIGHT)
            + ROW_SAFETY_WIDE
    } else {
        // Frame margins + title + status + buttons, stacked with their gaps.
        ROW_MARGIN_Y + title_h + ROW_SECTION_GAP + status_h + ROW_SECTION_GAP
            + widgets::CONTROL_HEIGHT
            + 2.0 * gap
            + ROW_SAFETY_NARROW
    }
}

/// One row in the game list. Every card fills the list width. Wide windows place the name on
/// the left, left-aligned INSTALLED/LATEST version columns in the middle (at the same x
/// positions as the updates table above the list), and the status and buttons on the right.
/// Narrow windows stack everything in one column, versions under the name. All sections are
/// centred on the same line in wide mode, so they line up.
///
/// Clicking anywhere on the card, except on a button, selects the game.
///
/// `list_width` is the width captured once for the whole list before the first row
/// (see `content`). It must not be re-measured per row: egui expands the list Ui's
/// max rect to include each row, so a width derived from `ui.available_width()`
/// inside the loop grows a little with every row and pushes later rows off-screen.
/// `hovered` is last frame's hover state for this row (its rect is only known after
/// layout), and the row reports this frame's hover through `hover_next`.
/// `fill_radius` rounds the fill's corners where the row is the list
/// frame's first/last entry (the caller computes it from the row index),
/// so square zebra fills cannot poke past the frame's rounded corners.
///
/// The list is virtualized (`ScrollArea::show_rows` in `content`), so each row
/// allocates exactly the uniform `row_height` for its layout (`wide` or stacked)
/// and paints its zebra fill over that whole allocation; content sits inside
/// the frame margins at the top.
#[allow(clippy::too_many_arguments)] // one parameter per row-state the layout needs
fn game_row(
    ui: &mut egui::Ui,
    p: &Palette,
    game: &Game,
    selected: bool,
    hovered: bool,
    striped: bool,
    wide: bool,
    row_height: f32,
    list_width: f32,
    fill_radius: egui::CornerRadius,
    hover_next: &mut Option<u64>,
) -> RowAction {
    let (status_icon, status_color) = status_style(game, p);
    let (installed, latest) = display_versions(game);
    let versions = format!("Installed {installed}   Latest {latest}");
    let status = game.status_text();

    // Width inside the row's frame. The frame's total horizontal margin is
    // `ROW_MARGIN_X` plus its (zero) stroke. Never let the row
    // exceed the captured list width, however narrow the window gets. (Rows used
    // to be bordered cards whose 1pt stroke was not subtracted here; the 2pt
    // overflow per row is what widened the list.)
    let inner = (list_width - ROW_MARGIN_X).max(0.0);

    // The row's exact allocation (show_rows pitch). The zebra/hover fill paints
    // the whole allocation (rounded only where `fill_radius` says the row
    // meets the list frame's edge); the content frame inside it is
    // transparent and shrink-to-fit, top-aligned within the allocation.
    let (row_rect, _) =
        ui.allocate_exact_size(egui::vec2(list_width, row_height), egui::Sense::hover());
    // The row's click widget is registered *before* its buttons are drawn:
    // egui hit-tests in reverse addition order, so a widget registered
    // after the buttons sits on top of them and steals every press —
    // the buttons then never see a press and their `clicked()` never
    // fires (dead buttons, with the row's own select suppressed by the
    // `over_button` gate at the end). Registered first, the buttons
    // (added later) win presses on their own rects, and the row wins
    // everywhere else — the updates table does it this way round too.
    let hit_rect = row_rect.intersect(ui.clip_rect());
    let row_response = ui.interact(
        hit_rect,
        ui.make_persistent_id(("game-row", game.id)),
        egui::Sense::click(),
    );
    row_response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Button, true, game.name.clone())
    });
    let fill = if selected || hovered {
        p.surface_hover
    } else if striped {
        p.surface_alt
    } else {
        p.surface
    };
    ui.painter().rect_filled(row_rect, fill_radius, fill);

    let card = ui
        .scope_builder(egui::UiBuilder::new().max_rect(row_rect), |ui| {
            egui::Frame::NONE
                .fill(egui::Color32::TRANSPARENT)
                .stroke(Stroke::NONE)
                .corner_radius(egui::CornerRadius::ZERO)
                .inner_margin(ROW_MARGIN)
                .show(ui, |ui| {
            // Rows fill the list width whatever they contain.
            ui.set_min_width(inner);
            ui.set_max_width(inner);

            let mut chosen = None;
            // Set when the pointer is over a button, so a button click isn't also a card click.
            let mut over_button = false;

            if wide {
                let gap_x = ui.spacing().item_spacing.x;
                let right_w = STATUS_BLOCK_W;
                let left_w = (inner - right_w - 2.0 * VERSION_COL_W - 3.0 * gap_x).max(40.0);
                let latest_color = if game.has_update() {
                    p.accent_text
                } else {
                    p.text_secondary
                };
                // A horizontal row centres each child vertically, so the name,
                // version columns and status/buttons share one middle line.
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.set_width(left_w);
                        game_title_block(ui, p, game, None, left_w);
                    });
                    // Version columns, left-aligned at the same x positions
                    // as in the updates table (see `updates_table`), at the
                    // title's text size. The installed column always
                    // reserves a warning slot at its left edge — sign there
                    // when unconfirmed (hover explains), blank otherwise —
                    // so both the sign and the values sit at fixed x's.
                    for (index, (value, color)) in
                        [(&installed, p.text_secondary), (&latest, latest_color)]
                            .iter()
                            .enumerate()
                    {
                        ui.vertical(|ui| {
                            ui.set_width(VERSION_COL_W);
                            ui.horizontal(|ui| {
                                if index == 0 {
                                    if game.version_confirmed && !game.update_suspected {
                                        ui.add_space(24.0);
                                    } else {
                                        let hover = if game.update_suspected {
                                            "Files changed — confirm the installed version"
                                        } else {
                                            "Installed version not confirmed"
                                        };
                                        ui.add(icons::image(icons::warning(), p.warning))
                                            .on_hover_text(hover);
                                    }
                                }
                                let value_w = if index == 0 {
                                    VERSION_COL_W - 24.0
                                } else {
                                    VERSION_COL_W
                                };
                                fitted_label(
                                    ui,
                                    value,
                                    FONT_BODY,
                                    *color,
                                    value_w,
                                    false,
                                );
                            });
                        });
                    }
                    ui.vertical(|ui| {
                        ui.set_width(right_w);
                        ui.with_layout(egui::Layout::top_down(egui::Align::Max), |ui| {
                            status_line(ui, &status, status_icon, status_color, right_w, true, game.has_update());
                            ui.add_space(ROW_SECTION_GAP);
                            chosen = action_buttons(ui, p, game, true, &mut over_button);
                        });
                    });
                });
            } else {
                game_title_block(ui, p, game, Some(&versions), inner);
                ui.add_space(ROW_SECTION_GAP);
                status_line(ui, &status, status_icon, status_color, inner, false, game.has_update());
                ui.add_space(ROW_SECTION_GAP);
                chosen = action_buttons(ui, p, game, false, &mut over_button);
            }

            (chosen, over_button)
                })
        })
        .inner;

    let (chosen, over_button) = card.inner;

    // Selected rows get an accent bar on the left edge. Rows need no separator
    // hairlines: the alternating shades themselves separate them.
    let rect = row_rect;
    if selected {
        let bar = egui::Rect::from_min_max(
            egui::pos2(rect.left(), rect.top() + 6.0),
            egui::pos2(rect.left() + 3.0, rect.bottom() - 6.0),
        );
        ui.painter()
            .rect_filled(bar, egui::CornerRadius::same(1), p.accent);
    }

    if let Some(action) = chosen {
        return action;
    }

    // The card's click widget was registered at the top of this fn,
    // before the buttons (see there for why the order matters): egui's
    // `clicked()` requires the press to have started *on this row* and
    // been released on it, so pressing in the search field and releasing
    // over a row no longer selects that game, and presses on the row's
    // buttons belong to the buttons. The `over_button` gate below still
    // covers press-on-body/release-on-button. As a focusable widget the
    // row also participates in keyboard navigation (Tab to it, Enter/
    // Space to select) instead of being mouse-only.
    let response = row_response;
    if response.has_focus() {
        ui.painter().rect_stroke(
            hit_rect.expand(1.0),
            egui::CornerRadius::same(4),
            egui::Stroke::new(1.5, p.focus_stroke),
            egui::StrokeKind::Inside,
        );
    }
    let on_card = response.contains_pointer();
    if on_card {
        *hover_next = Some(game.id);
    }
    if on_card && !over_button {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        // Clicking the selected card again does nothing, so unsaved edits in the details are kept.
        if response.clicked() && !selected {
            return RowAction::Select;
        }
    }
    RowAction::Nothing
}

/// Separate table of games with an update available, shown above the main
/// list when there are any in the current view. Rows select the game (opening
/// its details); the button opens its F95Zone page. Clicking the heading
/// collapses the table body (`collapsed` is the caller's toggle state).
/// Returns (selected, open page).
/// Hover tooltip carrying the full name when a fitted label truncated it:
/// a truncated identity must be recoverable without opening the game.
fn name_hover(
    ui: &mut egui::Ui,
    left: f32,
    center_y: f32,
    width: f32,
    full: &str,
    shown: &str,
) {
    if shown == full {
        return;
    }
    let rect = egui::Rect::from_min_size(
        egui::pos2(left, center_y - 10.0),
        egui::vec2(width.max(1.0), 20.0),
    );
    ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
        let (_, resp) = ui.allocate_exact_size(rect.size(), egui::Sense::hover());
        resp.on_hover_text(full.to_string());
    });
}

/// Width of the overlaid "Game page" button in the updates table (icon +
/// label + padding). Narrow rows reserve only this, not the wide rows'
/// whole status block — reserving 228px for a ~122px button crushed the
/// name column to ~94px at minimum window widths.
const TABLE_BUTTON_W: f32 = 122.0;

fn updates_table(
    ui: &mut egui::Ui,
    p: &Palette,
    updates: &[&Game],
    selected: Option<u64>,
    collapsed: &mut bool,
    wide_layout: bool,
) -> (Option<u64>, Option<u64>) {
    let mut select = None;
    let mut open_page = None;

    // Accent-coloured frame (1pt, the current accent) with the buttons'
    // rounding, around the whole section including its heading: the
    // updates block should read as its own highlighted table, distinct
    // from the game list's divider border around it.
    widgets::card_frame_filled(
        p.surface,
        Stroke::new(1.0_f32, p.accent),
        widgets::RADIUS,
        egui::Margin::ZERO,
    )
    .show(ui, |ui| {
            // Spacing mirrors the regular game rows (`game_row`): 14pt names
            // and version values, 14px horizontal / 10px vertical margins.
            let pad = 14.0;
            let small = FONT_SMALL;
            let body = FONT_BODY;
            // Columns are laid out from the right edge, reserving the wide
            // rows' whole status/buttons block (`STATUS_BLOCK_W`, whose
            // right end is where the Game page button sits) plus one section
            // gap — so INSTALLED/LATEST land at the same x positions as in
            // the rows below, and can never run under the button overlay.
            let gap = ui.spacing().item_spacing.x;
            let width = ui.available_width();
            let latest_right = width - pad - STATUS_BLOCK_W - gap;
            let installed_right = latest_right - VERSION_COL_W - gap;
            // One wide/narrow decision for the whole list (the caller's,
            // from the list width): deciding again here from the table's
            // own width with a different threshold made table and rows
            // disagree in the band between the two thresholds, breaking
            // the column-alignment invariant both layouts claim.
            let wide_table = wide_layout;
            let name_w = if wide_table {
                (installed_right - VERSION_COL_W - pad).max(40.0)
            } else {
                (width - pad - TABLE_BUTTON_W - gap).max(40.0)
            };

            // Heading: also the collapse toggle (full-width click target).
            let (heading_rect, heading_response) =
                ui.allocate_exact_size(egui::vec2(width, 34.0), egui::Sense::click());
            if heading_response.clicked() {
                *collapsed = !*collapsed;
            }
            if heading_response.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            ui.painter().text(
                egui::pos2(heading_rect.left() + pad, heading_rect.center().y),
                egui::Align2::LEFT_CENTER,
                format!(
                    "{} Updates available ({})",
                    if *collapsed { "▸" } else { "▾" },
                    updates.len()
                ),
                FontId::proportional(16.0),
                p.accent_text,
            );

            if !*collapsed {

            // Header row.
            let (header, _) = ui.allocate_exact_size(
                egui::vec2(width, 34.0),
                egui::Sense::hover(),
            );
            let painter = ui.painter();
            painter.text(
                egui::pos2(header.left() + pad, header.center().y),
                egui::Align2::LEFT_CENTER,
                "GAME",
                small.clone(),
                p.text_secondary,
            );
            // Headers left-aligned over their values (INSTALLED over the
            // values, i.e. past the always-reserved warning slot). In the
            // narrow layout the versions line labels itself, so only GAME
            // is headed.
            for (label, left) in [
                ("INSTALLED", installed_right - VERSION_COL_W + 24.0),
                ("LATEST", latest_right - VERSION_COL_W),
            ]
            .into_iter()
            .filter(|_| wide_table)
            {
                painter.text(
                    egui::pos2(header.left() + left, header.center().y),
                    egui::Align2::LEFT_CENTER,
                    label,
                    small.clone(),
                    p.text_secondary,
                );
            }
            painter.hline(
                header.x_range(),
                header.bottom() - 0.5,
                Stroke::new(1.0_f32, p.divider),
            );

            for (index, game) in updates.iter().enumerate() {
                // Button height plus the regular rows' 10px top/bottom frame
                // margins, so the button sits inside the row like it sits
                // inside a game row instead of filling it edge to edge.
                let (rect, response) = ui.allocate_exact_size(
                    egui::vec2(
                        width,
                        if wide_table {
                            widgets::CONTROL_HEIGHT + 20.0
                        } else {
                            60.0
                        },
                    ),
                    egui::Sense::click(),
                );
                let is_selected = selected == Some(game.id);
                if is_selected || response.hovered() {
                    // The last row's fill follows the frame's rounded
                    // bottom corners; interior rows butt square.
                    let fill_radius = egui::CornerRadius {
                        nw: 0,
                        ne: 0,
                        sw: if index + 1 == updates.len() {
                            widgets::RADIUS.sw
                        } else {
                            0
                        },
                        se: if index + 1 == updates.len() {
                            widgets::RADIUS.se
                        } else {
                            0
                        },
                    };
                    ui.painter().rect_filled(rect, fill_radius, p.surface_hover);
                }
                if is_selected {
                    let bar = egui::Rect::from_min_max(
                        egui::pos2(rect.left(), rect.top() + 10.0),
                        egui::pos2(rect.left() + 3.0, rect.bottom() - 10.0),
                    );
                    ui.painter()
                        .rect_filled(bar, egui::CornerRadius::same(1), p.accent);
                }

                if wide_table {
                let (installed, latest) = display_versions(game);
                let painter = ui.painter();
                let name = widgets::fit_text(ui, &game.name, &body, p.text, name_w.max(40.0));
                painter.text(
                    egui::pos2(rect.left() + pad, rect.center().y),
                    egui::Align2::LEFT_CENTER,
                    name.clone(),
                    body.clone(),
                    p.text,
                );
                // Version values at the title's 14pt size (headers stay
                // 12pt), left-aligned: values start at a fixed x in every
                // row, and the installed column always reserves its left
                // 24px warning slot (sign there when unconfirmed, blank
                // otherwise), so the sign is at a fixed x too.
                let warn_version = !game.version_confirmed || game.update_suspected;
                let installed_left = installed_right - VERSION_COL_W;
                let latest_left = latest_right - VERSION_COL_W;
                let installed_shown = widgets::fit_text(
                    ui,
                    &installed,
                    &body,
                    p.text_secondary,
                    VERSION_COL_W - 24.0 - 8.0,
                );
                painter.text(
                    egui::pos2(rect.left() + installed_left + 24.0, rect.center().y),
                    egui::Align2::LEFT_CENTER,
                    installed_shown,
                    body.clone(),
                    p.text_secondary,
                );
                let latest_shown =
                    widgets::fit_text(ui, &latest, &body, p.accent_text, VERSION_COL_W - 8.0);
                painter.text(
                    egui::pos2(rect.left() + latest_left, rect.center().y),
                    egui::Align2::LEFT_CENTER,
                    latest_shown,
                    body.clone(),
                    p.accent_text,
                );
                // After the painter's last use above (the scope needs &mut ui).
                name_hover(ui, rect.left() + pad, rect.center().y, name_w, &game.name, &name);
                if warn_version {
                    let icon_rect = egui::Rect::from_center_size(
                        egui::pos2(rect.left() + installed_left + 8.0, rect.center().y),
                        egui::vec2(16.0, 16.0),
                    );
                    let hover = if game.update_suspected {
                        "Files changed — confirm the installed version"
                    } else {
                        "Installed version not confirmed"
                    };
                    ui.scope_builder(egui::UiBuilder::new().max_rect(icon_rect), |ui| {
                        let (_, resp) =
                            ui.allocate_exact_size(icon_rect.size(), egui::Sense::hover());
                        icons::image(icons::warning(), p.warning).paint_at(ui, icon_rect);
                        resp.on_hover_text(hover);
                    });
                }
                } else {
                // Narrow: name over a versions line, like the stacked game
                // rows. The Game page button overlay reserves the right
                // block, so both lines fit within `name_w`.
                let (installed, latest) = display_versions(game);
                {
                    let painter = ui.painter();
                    let name = widgets::fit_text(ui, &game.name, &body, p.text, name_w);
                    painter.text(
                        egui::pos2(rect.left() + pad, rect.top() + 18.0),
                        egui::Align2::LEFT_CENTER,
                        name.clone(),
                        body.clone(),
                        p.text,
                    );
                    name_hover(ui, rect.left() + pad, rect.top() + 18.0, name_w, &game.name, &name);
                }
                let warn_version = !game.version_confirmed || game.update_suspected;
                let text_x = if warn_version { pad + 24.0 } else { pad };
                if warn_version {
                    let icon_rect = egui::Rect::from_center_size(
                        egui::pos2(rect.left() + pad + 8.0, rect.top() + 39.0),
                        egui::vec2(16.0, 16.0),
                    );
                    let hover = if game.update_suspected {
                        "Files changed — confirm the installed version"
                    } else {
                        "Installed version not confirmed"
                    };
                    ui.scope_builder(egui::UiBuilder::new().max_rect(icon_rect), |ui| {
                        let (_, resp) =
                            ui.allocate_exact_size(icon_rect.size(), egui::Sense::hover());
                        icons::image(icons::warning(), p.warning).paint_at(ui, icon_rect);
                        resp.on_hover_text(hover);
                    });
                }
                let painter = ui.painter();
                let line2_y = rect.top() + 39.0;
                let inst_text = format!("Installed {installed}");
                let inst_shown =
                    widgets::fit_text(ui, &inst_text, &small, p.text_secondary, name_w);
                let inst_w = painter
                    .layout_no_wrap(inst_shown.clone(), small.clone(), p.text_secondary)
                    .size()
                    .x;
                painter.text(
                    egui::pos2(rect.left() + text_x, line2_y),
                    egui::Align2::LEFT_CENTER,
                    inst_shown,
                    small.clone(),
                    p.text_secondary,
                );
                let latest_text = format!("Latest {latest}");
                let latest_room = (name_w - (text_x - pad) - inst_w - 8.0).max(40.0);
                let latest_shown =
                    widgets::fit_text(ui, &latest_text, &small, p.accent_text, latest_room);
                painter.text(
                    egui::pos2(rect.left() + text_x + inst_w + 8.0, line2_y),
                    egui::Align2::LEFT_CENTER,
                    latest_shown,
                    small.clone(),
                    p.accent_text,
                );
                }

                // Game page button, overlaid at the row's right edge, inset
                // by the same 14px margin the regular rows' buttons sit at.
                let button_rect = egui::Rect::from_min_max(
                    rect.min,
                    egui::pos2(rect.right() - pad, rect.bottom()),
                );
                let page = ui
                    .scope_builder(egui::UiBuilder::new().max_rect(button_rect), |ui| {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            widgets::button(
                                ui,
                                p,
                                icons::open(),
                                "Game page",
                                true,
                                !game.thread_url.is_empty(),
                            )
                        })
                    })
                    .inner
                    .inner;
                if page.clicked() {
                    open_page = Some(game.id);
                } else if response.clicked() && !page.contains_pointer() {
                    select = Some(game.id);
                }
                if response.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
            }
            }
        });

    (select, open_page)
}

/// The game name, plus the versions line in the narrow layout (`versions`
/// is None in wide rows, where versions live in their own columns, with
/// the unconfirmed warning by the installed value). Each line is
/// shortened to fit `width`.
fn game_title_block(ui: &mut egui::Ui, p: &Palette, game: &Game, versions: Option<&str>, width: f32) {
    let text_w = width.max(40.0);
    ui.vertical(|ui| {
        fitted_label(ui, game.name.as_str(), FONT_BODY, p.text, text_w, true);
        if let Some(versions) = versions {
            fitted_label(ui, versions, FONT_SMALL, p.text_secondary, text_w, false);
        }
    });
}

/// Status icon and text on one line, aligned right or left.
fn status_line(
    ui: &mut egui::Ui,
    status: &str,
    icon: egui::ImageSource<'static>,
    color: Color32,
    width: f32,
    right: bool,
    strong: bool,
) {
    let text_w = (width - 24.0).max(40.0);
    if right {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            fitted_label(ui, status, FONT_BODY, color, text_w, strong);
            ui.add(icons::image(icon, color));
        });
    } else {
        ui.horizontal(|ui| {
            ui.add(icons::image(icon, color));
            fitted_label(ui, status, FONT_BODY, color, text_w, strong);
        });
    }
}

/// Check and, when an update exists, Game page. Returns the action the user chose. Sets
/// `over_button` when the pointer is over either button.
fn action_buttons(
    ui: &mut egui::Ui,
    p: &Palette,
    game: &Game,
    right: bool,
    over_button: &mut bool,
) -> Option<RowAction> {
    let can_check = !game.busy && !game.thread_url.is_empty() && !game.fetch_paused();
    let show_page = game.has_update();
    let page_enabled = !game.thread_url.is_empty();
    // Games without a thread link get a finder button instead of a dead Check.
    let show_find = game.thread_url.is_empty();
    let can_find = !game.busy && !game.finding_link && !game.name.trim().is_empty();
    let find_label = if game.finding_link {
        "Finding..."
    } else {
        "Find link"
    };
    let mut chosen = None;

    if right {
        // Added right to left, so Game page (the main action) sits furthest right.
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if show_page {
                let page = widgets::button(ui, p, icons::open(), "Game page", true, page_enabled);
                *over_button |= page.contains_pointer();
                if page.clicked() {
                    chosen = Some(RowAction::OpenPage);
                }
            }
            if show_find {
                let find = widgets::button(ui, p, icons::search(), find_label, false, can_find);
                *over_button |= find.contains_pointer();
                if find.clicked() {
                    chosen = Some(RowAction::FindLink);
                }
            }
            let check = widgets::button(ui, p, icons::arrow_clockwise(), "Check", false, can_check);
            *over_button |= check.contains_pointer();
            if check.clicked() {
                chosen = Some(RowAction::Check);
            }
        });
    } else {
        ui.horizontal(|ui| {
            let check = widgets::button(ui, p, icons::arrow_clockwise(), "Check", false, can_check);
            *over_button |= check.contains_pointer();
            if check.clicked() {
                chosen = Some(RowAction::Check);
            }
            if show_find {
                let find = widgets::button(ui, p, icons::search(), find_label, false, can_find);
                *over_button |= find.contains_pointer();
                if find.clicked() {
                    chosen = Some(RowAction::FindLink);
                }
            }
            if show_page {
                let page = widgets::button(ui, p, icons::open(), "Game page", true, page_enabled);
                *over_button |= page.contains_pointer();
                if page.clicked() {
                    chosen = Some(RowAction::OpenPage);
                }
            }
        });
    }
    chosen
}

/// Icon and colour for a game's status. Follows the same order as `Game::status_text`.
/// (installed, latest) as shown in the list row and the updates table:
/// normalised via `model::display_version`, with "?" / "-" placeholders.
fn display_versions(game: &Game) -> (String, String) {
    let installed = if game.installed_version.is_empty() {
        "?".to_string()
    } else {
        display_version(&game.installed_version)
    };
    let latest = game
        .latest_version
        .as_deref()
        .map(display_version)
        .unwrap_or_else(|| "-".to_string());
    (installed, latest)
}

fn status_style(game: &Game, p: &Palette) -> (egui::ImageSource<'static>, Color32) {
    if game.busy || game.finding_link {
        (icons::arrow_sync(), p.text_secondary)
    } else if game.pending_thread_url.is_some() {
        (icons::checkmark_circle(), p.accent_text)
    } else if game.error.is_some() {
        (icons::error_circle(), p.error)
    } else if game.fetch_paused() {
        (icons::info(), p.text_secondary)
    } else if game.update_suspected {
        (icons::warning(), p.warning)
    } else if game.thread_url.is_empty() || game.latest_version.is_none() {
        (icons::info(), p.text_secondary)
    } else if !game.version_confirmed {
        (icons::warning(), p.warning)
    } else if game.has_update() {
        (icons::arrow_circle_up(), p.accent_text)
    } else {
        (icons::checkmark_circle(), p.success)
    }
}

#[cfg(test)]
mod tests {
    use crate::model::test_game as game;
    use crate::theme;

    use super::{RowAction, game_row_height, game_row, updates_table, egui};

    /// The virtualized list pitches rows at `game_row_height` — if a real row's
    /// content ever grows taller than that estimate, rows would paint over each
    /// other. Render actual rows (with an update available, so every button
    /// variant is present) in both layouts and assert they fit.
    #[test]
    fn game_rows_fit_their_virtualized_height() {
        let ctx = theme::test_context(theme::Mode::Dark);

        let mut game = game(1, true, false);
        game.latest_version = Some("v2.0".into());

        for (list_width, wide) in [(900.0, true), (420.0, false)] {
            let mut content_bottom = 0.0;
            let mut row_height = 0.0;
            theme::run_headless(&ctx, theme::Mode::Dark, egui::vec2(1000.0, 800.0), |ui, p| {
                row_height = game_row_height(ui, p, wide);
                let rect =
                    egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(list_width, 400.0));
                ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
                    let mut hover = None;
                    let _ = game_row(
                        ui,
                        p,
                        &game,
                        false,
                        false,
                        false,
                        wide,
                        row_height,
                        list_width,
                        egui::CornerRadius::ZERO,
                        &mut hover,
                    );
                    content_bottom = ui.min_rect().bottom();
                });
            });

            assert!(row_height > 0.0);
            assert!(
                content_bottom <= row_height + 0.5,
                "wide={wide}: row content bottom {content_bottom} exceeds allocated {row_height}"
            );
        }
    }

    /// Regression: clicking a row's buttons must fire the button, not be
    /// swallowed by the row's own click widget. The row interact is
    /// registered before the buttons are drawn (egui hit-tests in reverse
    /// addition order); registered after them it stole every press and
    /// both "Check" and "Game page" in the main list were dead, while
    /// the updates table (which allocates its row response first) worked.
    /// Simulates real press/release input at the row body and across the
    /// button block, on a fresh context per point.
    #[test]
    fn row_buttons_receive_their_clicks_and_body_selects() {
        let mut game = game(1, true, false);
        game.latest_version = Some("v2.0".into()); // update -> Game page shown

        let click_at = |pos: egui::Pos2| -> RowAction {
            let ctx = theme::test_context(theme::Mode::Dark);
            let p = crate::theme::palette(theme::Mode::Dark, crate::theme::f95_red());
            let mut action = RowAction::Nothing;
            let mut row_height = 0.0f32;
            let mut time = 0.0f64;
            let mut frame = |events: Vec<egui::Event>| {
                time += 0.016;
                let input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1000.0, 800.0),
                    )),
                    events,
                    time: Some(time),
                    predicted_dt: 0.016,
                    ..Default::default()
                };
                let mut output = ctx.run_ui(input, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        if row_height == 0.0 {
                            row_height = game_row_height(ui, &p, true);
                        }
                        let rect = egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(900.0, 400.0),
                        );
                        ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
                            let mut hover = None;
                            action = game_row(
                                ui,
                                &p,
                                &game,
                                false,
                                false,
                                false,
                                true,
                                row_height,
                                900.0,
                                egui::CornerRadius::ZERO,
                                &mut hover,
                            );
                        });
                    });
                });
                output.textures_delta.clear();
            };
            frame(vec![]); // warm-up: steady-state layout/ids
            frame(vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: Default::default(),
                },
            ]);
            frame(vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: Default::default(),
            }]);
            action
        };

        // Row body selects.
        assert_eq!(
            click_at(egui::pos2(60.0, 30.0)),
            RowAction::Select,
            "press/release on the row body must select"
        );

        // Somewhere in the button block (lower right of the wide row) both
        // buttons must be reachable, and no button-area click may degrade
        // into a select.
        let mut saw_check = false;
        let mut saw_page = false;
        for x in [660.0, 710.0, 760.0, 810.0, 855.0] {
            for y in [58.0, 72.0, 86.0] {
                match click_at(egui::pos2(x, y)) {
                    RowAction::Check => saw_check = true,
                    RowAction::OpenPage => saw_page = true,
                    _other => {}
                }
            }
        }
        assert!(saw_page, "Game page button never fired in the main row");
        assert!(saw_check, "Check button never fired in the main row");
    }

    /// The updates table renders (header + a row with an update available and
    /// its Game page button) without panicking.
    #[test]
    fn updates_table_renders() {
        let ctx = theme::test_context(theme::Mode::Dark);

        let mut game = game(1, true, false);
        game.latest_version = Some("v2.0".into());

        let output =
            theme::run_headless(&ctx, theme::Mode::Dark, egui::vec2(900.0, 600.0), |ui, p| {
                let mut collapsed = false;
                let (select, open) = updates_table(ui, p, &[&game], None, &mut collapsed, true);
                assert_eq!((select, open), (None, None));
                assert!(!collapsed);
            });
        assert!(!output.shapes.is_empty());

        // Narrow width: rows stack (name over versions line) instead of
        // the side-by-side columns colliding outside the card.
        let narrow = theme::run_headless(&ctx, theme::Mode::Dark, egui::vec2(420.0, 600.0), |ui, p| {
            let mut collapsed = false;
            let _ = updates_table(ui, p, &[&game], None, &mut collapsed, true);
        });
        assert!(!narrow.shapes.is_empty());
    }
}

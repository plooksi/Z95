use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontId, ImageSource, Response, Sense, Stroke, StrokeKind,
    Ui,
};

use crate::icons;
use crate::theme::{Palette, FONT_BODY};

/// Height shared by buttons, inputs and icon buttons, so controls line up.
/// Defined in `theme` (which sets egui's interact size from it too) and
/// re-exported here, where the controls are drawn.
pub use crate::theme::CONTROL_HEIGHT;

/// Corner rounding shared by buttons (and the other cards built here) and
/// the game list's outer frame, so their corners match.
pub const RADIUS: CornerRadius = CornerRadius::same(4);

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Info,
    Success,
    Warning,
    Error,
}

/// Shortens `text` with "..." so it fits within `max_width` points, measured with `font`.
pub fn fit_text(ui: &Ui, text: &str, font: &FontId, color: Color32, max_width: f32) -> String {
    let measure = |s: &str| {
        ui.painter()
            .layout_no_wrap(s.to_owned(), font.clone(), color)
            .size()
            .x
    };
    if measure(text) <= max_width {
        return text.to_owned();
    }

    // Binary search for the longest prefix that still fits with the ellipsis.
    let chars: Vec<char> = text.chars().collect();
    let (mut lo, mut hi) = (0usize, chars.len());
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        let candidate: String = chars[..mid].iter().collect::<String>() + "...";
        if measure(&candidate) <= max_width {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    chars[..lo].iter().collect::<String>() + "..."
}

/// A single-line label that never runs past `width`. If the text is shortened, the full text
/// appears on hover.
pub fn fitted_label(
    ui: &mut Ui,
    text: &str,
    font: FontId,
    color: Color32,
    width: f32,
    strong: bool,
) -> Response {
    let shown = fit_text(ui, text, &font, color, width);
    let truncated = shown != text;
    let mut rich = egui::RichText::new(shown).font(font).color(color);
    if strong {
        rich = rich.strong();
    }
    let response = ui.label(rich);
    if truncated {
        response.on_hover_text(text)
    } else {
        response
    }
}

fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let lerp = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgb(lerp(a.r(), b.r()), lerp(a.g(), b.g()), lerp(a.b(), b.b()))
}

/// A button painted for this app, with proper inactive/hovered/pressed/disabled/focused
/// states. (egui's own `Button::fill` paints one flat colour for every state, which is
/// why primary buttons used to look dead.) `primary` uses the accent fill with white
/// text; otherwise it is a bordered surface button like f95zone.to's.
pub fn button(
    ui: &mut Ui,
    p: &Palette,
    icon: ImageSource<'static>,
    label: &str,
    primary: bool,
    enabled: bool,
) -> Response {
    ui.add_enabled(
        enabled,
        StyledButton {
            palette: p,
            icon: Some(icon),
            label,
            primary,
            spinner: false,
        },
    )
}

/// Text-only button (no icon), otherwise identical to [`button`].
pub fn button_text(
    ui: &mut Ui,
    p: &Palette,
    label: &str,
    primary: bool,
    enabled: bool,
) -> Response {
    ui.add_enabled(
        enabled,
        StyledButton {
            palette: p,
            icon: None,
            label,
            primary,
            spinner: false,
        },
    )
}

/// How long a two-step confirmation stays armed before disarming.
const CONFIRM_WINDOW: std::time::Duration = std::time::Duration::from_secs(5);

/// State of one two-step confirmation, kept in egui temp memory keyed by
/// label: `Some(instant)` while armed (first click done, second confirms).
fn confirm_armed(ui: &Ui, key: &str) -> bool {
    let id = ui.make_persistent_id(("z95-confirm", key));
    ui.memory(|memory| memory.data.get_temp::<std::time::Instant>(id))
        .is_some_and(|armed_at| armed_at.elapsed() < CONFIRM_WINDOW)
}

fn set_confirm_armed(ui: &Ui, key: &str, armed: bool) {
    let id = ui.make_persistent_id(("z95-confirm", key));
    let value = if armed {
        std::time::Instant::now()
    } else {
        // Disarm: an old timestamp reads as expired on the next check.
        std::time::Instant::now()
            .checked_sub(CONFIRM_WINDOW * 2)
            .unwrap_or_else(std::time::Instant::now)
    };
    ui.memory_mut(|memory| memory.data.insert_temp(id, value));
    if armed {
        ui.ctx().request_repaint_after(CONFIRM_WINDOW);
    }
}

/// A destructive-action button requiring two clicks: the first arms it
/// (label switches to `confirm_label` for a few seconds), the second —
/// within `CONFIRM_WINDOW` — fires and returns true. One misclick next
/// to the real control can no longer destroy state.
pub fn confirm_button_text(
    ui: &mut Ui,
    p: &Palette,
    label: &str,
    confirm_label: &str,
    primary: bool,
    enabled: bool,
) -> bool {
    let armed = confirm_armed(ui, label);
    let shown = if armed { confirm_label } else { label };
    if button_text(ui, p, shown, primary, enabled).clicked() {
        set_confirm_armed(ui, label, !armed);
        return armed;
    }
    false
}

/// Icon variant of [`confirm_button_text`] (same two-click rule).
pub fn confirm_button(
    ui: &mut Ui,
    p: &Palette,
    icon: ImageSource<'static>,
    label: &str,
    confirm_label: &str,
    primary: bool,
    enabled: bool,
) -> bool {
    let armed = confirm_armed(ui, label);
    let shown = if armed { confirm_label } else { label };
    if button(ui, p, icon, shown, primary, enabled).clicked() {
        set_confirm_armed(ui, label, !armed);
        return armed;
    }
    false
}

/// Icon-button variant of the two-click confirmation, keyed per instance
/// (`key`, e.g. the folder being unwatched) so arming one row cannot arm
/// another. Returns true on the confirming click.
pub fn confirm_icon_button(
    ui: &mut Ui,
    p: &Palette,
    icon: ImageSource<'static>,
    tooltip: &str,
    confirm_tooltip: &str,
    key: &str,
) -> bool {
    let armed = confirm_armed(ui, key);
    let shown_tooltip = if armed { confirm_tooltip } else { tooltip };
    if icon_button(ui, p, icon, shown_tooltip).clicked() {
        set_confirm_armed(ui, key, !armed);
        return armed;
    }
    false
}

/// A primary button in its busy state: disabled, with a rotating spinner in
/// the icon slot instead of an icon. For the one action that runs in the
/// background (checking games), so the loading state lives on the button
/// itself rather than in a status line elsewhere.
pub fn button_spinner(ui: &mut Ui, p: &Palette, label: &str) -> Response {
    ui.add_enabled(
        false,
        StyledButton {
            palette: p,
            icon: None,
            label,
            primary: true,
            spinner: true,
        },
    )
}

struct StyledButton<'a> {
    palette: &'a Palette,
    icon: Option<ImageSource<'static>>,
    label: &'a str,
    primary: bool,
    spinner: bool,
}

impl egui::Widget for StyledButton<'_> {
    fn ui(self, ui: &mut Ui) -> Response {
        let p = self.palette;
        let enabled = ui.is_enabled();
        let font = FONT_BODY;

        let text_width = if self.label.is_empty() {
            0.0
        } else {
            ui.painter()
                .layout_no_wrap(self.label.to_owned(), font.clone(), p.text)
                .size()
                .x
        };
        let has_icon_slot = self.icon.is_some() || self.spinner;
        let icon_w = if has_icon_slot { 16.0 } else { 0.0 };
        let gap = if has_icon_slot && !self.label.is_empty() {
            8.0
        } else {
            0.0
        };
        let pad_x = 14.0;
        let size = egui::vec2(
            pad_x * 2.0 + icon_w + gap + text_width,
            CONTROL_HEIGHT,
        );

        let (rect, response) = allocate_control(ui, size, enabled);
        let hovered = response.hovered();
        let pressed = response.is_pointer_button_down_on();

        let (fill, border, tint): (Color32, Stroke, Color32) = if self.spinner && self.primary {
            // Busy, not faded: the action is running, just not clickable.
            (p.accent_fill, Stroke::new(1.0_f32, p.accent_fill_press), p.on_accent)
        } else if self.primary {
            // The text colour is chosen by contrast against the fill (see
            // theme::best_text_color): white on a dark/saturated accent, black on
            // a pale one — never the theme text colour, which is black in light
            // mode and unreadable on a saturated accent fill. Disabled fades it
            // towards the (itself faded) fill.
            let (fill, on_fill) = if !enabled {
                let fill = mix(p.accent_fill, p.layer, 0.45);
                (fill, mix(p.on_accent, fill, 0.45))
            } else if pressed {
                (p.accent_fill_press, p.on_accent)
            } else if hovered {
                (p.accent_fill_hover, p.on_accent)
            } else {
                (p.accent_fill, p.on_accent)
            };
            (fill, Stroke::new(1.0_f32, p.accent_fill_press), on_fill)
        } else if !enabled {
            (
                mix(p.control, p.layer, 0.5),
                Stroke::new(1.0_f32, p.stroke),
                p.text_secondary,
            )
        } else if pressed {
            (
                p.control_press,
                Stroke::new(1.5_f32, p.focus_stroke),
                p.text,
            )
        } else if hovered {
            (
                p.control_hover,
                Stroke::new(1.0_f32, p.stroke_strong),
                p.text,
            )
        } else {
            (
                p.control,
                Stroke::new(1.0_f32, p.stroke),
                p.text,
            )
        };

        let painter = ui.painter();
        paint_box(painter, &rect, RADIUS, fill, border);

        let mut x = rect.left() + pad_x;
        if self.spinner {
            // Rotating arc in the icon slot; repainting while it is shown
            // is what animates it (the arc starts where the clock says).
            let center = egui::pos2(x + 8.0, rect.center().y);
            let start = (ui.ctx().input(|i| i.time) * 8.0) as f32;
            let points: Vec<egui::Pos2> = (0..=24)
                .map(|i| {
                    let angle = start + (i as f32 / 24.0) * 4.2;
                    center + egui::vec2(angle.cos() * 6.0, angle.sin() * 6.0)
                })
                .collect();
            painter.add(egui::epaint::PathShape::line(points, Stroke::new(1.8_f32, tint)));
            ui.ctx().request_repaint();
            x += icon_w + gap;
        } else if let Some(icon) = self.icon {
            let icon_rect =
                egui::Rect::from_center_size(egui::pos2(x + 8.0, rect.center().y), egui::vec2(16.0, 16.0));
            icons::image(icon, tint).paint_at(ui, icon_rect);
            x += icon_w + gap;
        }
        if !self.label.is_empty() {
            painter.text(
                egui::pos2(x, rect.center().y),
                Align2::LEFT_CENTER,
                self.label,
                font,
                tint,
            );
        }

        finish_control(ui, &rect, p, enabled, &response);
        // Accessibility: name the control for AccessKit (the custom
        // painting above creates no node on its own).
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Button, enabled, self.label)
        });
        response
    }
}

/// Square, borderless icon button: transparent at rest, surface fill on hover.
/// The tooltip doubles as the accessible name (icon-only controls would
/// otherwise be unnamed stops for assistive technology).
pub fn icon_button(ui: &mut Ui, p: &Palette, icon: ImageSource<'static>, tooltip: &str) -> Response {
    ui.add(StyledIconButton {
        palette: p,
        icon,
        label: tooltip,
    })
    .on_hover_text(tooltip)
}

struct StyledIconButton<'a> {
    palette: &'a Palette,
    icon: ImageSource<'static>,
    label: &'a str,
}

impl egui::Widget for StyledIconButton<'_> {
    fn ui(self, ui: &mut Ui) -> Response {
        let p = self.palette;
        let enabled = ui.is_enabled();
        let (rect, response) =
            allocate_control(ui, egui::vec2(CONTROL_HEIGHT, CONTROL_HEIGHT), enabled);

        let (fill, tint) = if !enabled {
            (Color32::TRANSPARENT, p.text_secondary)
        } else if response.is_pointer_button_down_on() {
            (p.control_press, p.text)
        } else if response.hovered() {
            (p.surface_hover, p.text)
        } else {
            (Color32::TRANSPARENT, p.text_secondary)
        };

        let painter = ui.painter();
        if fill != Color32::TRANSPARENT {
            painter.rect_filled(rect, RADIUS, fill);
        }
        icons::image(self.icon, tint).paint_at(ui, rect.shrink(8.0));
        finish_control(ui, &rect, p, enabled, &response);
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Button, enabled, self.label)
        });
        response
    }
}

/// A checkbox that actually looks checked: accent-filled box with a white tick when
/// on, bordered input-coloured box when off, accent border on hover/focus. (egui's
/// default checkbox style never paints the accent colour, checked or not.)
pub fn checkbox(ui: &mut Ui, p: &Palette, checked: &mut bool, enabled: bool) -> Response {
    ui.add_enabled(
        enabled,
        StyledCheckbox {
            palette: p,
            checked,
        },
    )
}

struct StyledCheckbox<'a> {
    palette: &'a Palette,
    checked: &'a mut bool,
}

impl egui::Widget for StyledCheckbox<'_> {
    fn ui(self, ui: &mut Ui) -> Response {
        let p = self.palette;
        let enabled = ui.is_enabled();
        let (rect, mut response) = allocate_control(ui, egui::vec2(22.0, 22.0), enabled);

        if enabled && response.clicked() {
            *self.checked = !*self.checked;
            response.mark_changed();
        }

        let hovered = response.hovered() && enabled;
        let (fill, border) = if *self.checked {
            (
                // A checked box is accent-filled even when the row is disabled.
                if enabled {
                    p.accent_fill
                } else {
                    mix(p.accent_fill, p.layer, 0.45)
                },
                Stroke::new(1.0_f32, p.accent_fill_press),
            )
        } else if hovered || response.has_focus() {
            (p.input, Stroke::new(1.5_f32, p.accent))
        } else {
            (p.input, Stroke::new(1.0_f32, p.stroke_strong))
        };

        let painter = ui.painter();
        paint_box(painter, &rect, CornerRadius::same(3), fill, border);

        if *self.checked {
            // Tick colour follows the same contrast choice as button text.
            let tick_color = if enabled {
                p.on_accent
            } else {
                mix(p.on_accent, fill, 0.45)
            };
            let tick = Stroke::new(2.0_f32, tick_color);
            let shrink = 5.0;
            let left = rect.left() + shrink;
            let right = rect.right() - shrink;
            let mid_y = rect.center().y + 1.0;
            let bot_y = rect.bottom() - shrink;
            painter.line_segment(
                [
                    egui::pos2(left, mid_y),
                    egui::pos2(left + (right - left) * 0.38, bot_y),
                ],
                tick,
            );
            painter.line_segment(
                [
                    egui::pos2(left + (right - left) * 0.38, bot_y),
                    egui::pos2(right, rect.top() + shrink),
                ],
                tick,
            );
        }

        finish_control(ui, &rect, p, enabled, &response);
        response
    }
}

/// Allocation shared by the custom controls: clickable when enabled,
/// hover-only when not (a disabled control still reports hover/focus for
/// painting its faded state).
fn allocate_control(ui: &mut Ui, size: egui::Vec2, enabled: bool) -> (egui::Rect, Response) {
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    ui.allocate_exact_size(size, sense)
}

/// Filled, inside-stroked box shared by the custom controls' painting.
fn paint_box(
    painter: &egui::Painter,
    rect: &egui::Rect,
    corner_radius: CornerRadius,
    fill: Color32,
    border: Stroke,
) {
    painter.rect_filled(*rect, corner_radius, fill);
    painter.rect_stroke(*rect, corner_radius, border, StrokeKind::Inside);
}

/// Shared control tail: the focus ring, plus the pointing-hand cursor
/// while an enabled control is hovered.
fn finish_control(ui: &Ui, rect: &egui::Rect, p: &Palette, enabled: bool, response: &Response) {
    paint_focus_ring(ui, rect, p, enabled && response.has_focus());
    if enabled && response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
}

fn paint_focus_ring(ui: &Ui, rect: &egui::Rect, p: &Palette, focused: bool) {
    if focused {
        ui.painter().rect_stroke(
            rect.expand(2.0),
            CornerRadius::same(6),
            Stroke::new(1.5_f32, p.focus_stroke),
            StrokeKind::Inside,
        );
    }
}

/// Navigation item: full-width row with an icon and label, in the style of a forum
/// nav list. The selected item has a hover-surface background, accent text and a
/// short accent bar on its left edge. Long labels are shortened to fit.
pub fn nav_item(
    ui: &mut Ui,
    p: &Palette,
    icon: ImageSource<'static>,
    label: &str,
    selected: bool,
    width: f32,
) -> Response {
    let font = FONT_BODY;
    let text_width = (width - 48.0).max(20.0);
    let shown = fit_text(ui, label, &font, p.text, text_width);

    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, 34.0), Sense::click());

    let fill = if selected {
        p.surface_hover
    } else if response.hovered() {
        p.control_hover
    } else {
        Color32::TRANSPARENT
    };

    let painter = ui.painter();
    painter.rect_filled(rect, RADIUS, fill);

    let tint = if selected { p.accent_text } else { p.text_secondary };
    if selected {
        let bar = egui::Rect::from_min_max(
            egui::pos2(rect.left(), rect.top() + 5.0),
            egui::pos2(rect.left() + 3.0, rect.bottom() - 5.0),
        );
        painter.rect_filled(bar, CornerRadius::same(1), p.accent);
    }

    let icon_rect = egui::Rect::from_center_size(
        egui::pos2(rect.left() + 22.0, rect.center().y),
        egui::vec2(16.0, 16.0),
    );
    icons::image(icon, tint).paint_at(ui, icon_rect);

    painter.text(
        egui::pos2(rect.left() + 42.0, rect.center().y),
        Align2::LEFT_CENTER,
        shown,
        font,
        if selected { p.accent_text } else { p.text },
    );
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    // Keyboard focus must be visible here too (the shared controls get
    // theirs from `finish_control`; this row paints its own).
    paint_focus_ring(ui, &rect, p, response.has_focus());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));

    response
}

/// The colour a severity is drawn in (icon, accent bar, toast timer bar).
pub fn severity_color(p: &Palette, severity: Severity) -> Color32 {
    match severity {
        Severity::Info => p.accent_text,
        Severity::Success => p.success,
        Severity::Warning => p.warning,
        Severity::Error => p.error,
    }
}

/// A plain card frame with any fill, stroke, corner radius and inner
/// margin, so sites only state what differs. Square-cornered containers
/// (the game list, updates table) pass `CornerRadius::ZERO` and
/// `Margin::ZERO`; a container nested inside another card (the updates
/// table inside the game list) passes `Stroke::NONE` so it does not draw
/// a second edge right beside the outer card's border.
pub fn card_frame_filled(
    fill: Color32,
    stroke: Stroke,
    corner_radius: CornerRadius,
    inner_margin: egui::Margin,
) -> egui::Frame {
    egui::Frame::NONE
        .fill(fill)
        .stroke(stroke)
        .corner_radius(corner_radius)
        .inner_margin(inner_margin)
}

/// The common card frame: surface fill, 1pt divider stroke, rounded
/// corners, caller's margin.
pub fn card_frame(p: &Palette, inner_margin: egui::Margin) -> egui::Frame {
    card_frame_filled(
        p.surface,
        Stroke::new(1.0_f32, p.divider),
        RADIUS,
        inner_margin,
    )
}

/// Inline message strip. Returns whether it was dismissed and the card's
/// own rect (callers that paint over the card, e.g. the toast's timer bar,
/// must size from this — the containing Ui's rect can be wider than the
/// shrink-wrapped card).
pub fn info_bar(ui: &mut Ui, p: &Palette, severity: Severity, message: &str) -> (bool, egui::Rect) {
    let icon = match severity {
        Severity::Info => icons::info(),
        Severity::Success => icons::checkmark_circle(),
        Severity::Warning => icons::warning(),
        Severity::Error => icons::error_circle(),
    };
    let color = severity_color(p, severity);

    let mut dismissed = false;
    let frame = card_frame(p, egui::Margin::symmetric(12, 8)).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.add(icons::image(icon, color));
                ui.label(message);
                if icon_button(ui, p, icons::dismiss(), "Dismiss").clicked() {
                    dismissed = true;
                }
            });
        });

    let rect = frame.response.rect;
    (dismissed, rect)
}

#[cfg(test)]
mod tests {
    use super::{button, icon_button, checkbox, egui, icons, CONTROL_HEIGHT};
    use crate::theme;

    /// Headless smoke test: the custom button, icon button, checkbox and a text
    /// field all lay out in a frame (and the theme is applied) without panicking.
    #[test]
    fn controls_render_in_a_frame() {
        let ctx = theme::test_context(theme::Mode::Dark);

        let mut checked = true;
        let mut text = "hello".to_string();
        let mut rects = Vec::new();

        theme::run_headless(&ctx, theme::Mode::Dark, egui::vec2(800.0, 600.0), |ui, p| {
            rects.push(button(ui, p, icons::checkmark(), "Save", true, true).rect);
            rects.push(button(ui, p, icons::checkmark(), "Cancel", false, true).rect);
            rects.push(button(ui, p, icons::checkmark(), "Off", false, false).rect);
            rects.push(icon_button(ui, p, icons::dismiss(), "Close").rect);
            rects.push(checkbox(ui, p, &mut checked, true).rect);
            rects.push(ui.add(egui::TextEdit::singleline(&mut text)).rect);
            ui.label("label");
        });

        assert_eq!(rects.len(), 6);
        for rect in &rects {
            assert!(rect.width() > 0.0 && rect.height() > 0.0, "bad rect {rect:?}");
        }
        // In a vertical layout the controls must stack in the order they were
        // added, without overlapping — a custom widget that misreports its size
        // (or allocates nothing) breaks this.
        for pair in rects.windows(2) {
            assert!(
                pair[1].top() >= pair[0].bottom() - 0.5,
                "controls overlap or are out of order: {pair:?}"
            );
        }
        // Buttons and the text field share the standard control height, so they
        // line up when placed side by side in a toolbar.
        for rect in &rects[..3] {
            assert_eq!(rect.height(), CONTROL_HEIGHT);
        }
        assert_eq!(rects[5].height(), CONTROL_HEIGHT);
        assert_eq!(ctx.theme(), egui::Theme::Dark);
    }
}

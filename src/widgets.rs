use eframe::egui::{self, Align2, Color32, FontId, ImageSource, Response, Rounding, Sense, Stroke, Ui};

use crate::icons;
use crate::theme::Palette;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Info,
    Success,
    Warning,
    Error,
}

/// Standard button with an icon. `primary` uses the accent fill.
pub fn button(
    ui: &mut Ui,
    p: &Palette,
    icon: ImageSource<'static>,
    label: &str,
    primary: bool,
    enabled: bool,
) -> Response {
    let tint = if primary { Color32::WHITE } else { p.text };
    let mut button = egui::Button::image_and_text(
        icons::image(icon, tint),
        egui::RichText::new(label).color(tint),
    );
    if primary {
        button = button.fill(p.accent);
    }
    ui.add_enabled(enabled, button)
}

/// Icon-only button, used for close, dismiss and similar actions.
pub fn icon_button(ui: &mut Ui, p: &Palette, icon: ImageSource<'static>, tooltip: &str) -> Response {
    ui.add(
        egui::Button::image(icons::image(icon, p.text_secondary))
            .min_size(egui::vec2(30.0, 28.0)),
    )
    .on_hover_text(tooltip)
}

/// Navigation pane item in the WinUI style: a full-width row with an icon and label. The
/// selected item has a subtle background and a short accent bar on its left edge.
pub fn nav_item(
    ui: &mut Ui,
    p: &Palette,
    icon: ImageSource<'static>,
    label: &str,
    selected: bool,
    width: f32,
) -> Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, 36.0), Sense::click());

    let fill = if selected {
        p.card_hover
    } else if response.hovered() {
        p.card
    } else {
        Color32::TRANSPARENT
    };

    let painter = ui.painter();
    painter.rect_filled(rect, Rounding::same(4.0), fill);

    if selected {
        let bar = egui::Rect::from_center_size(
            egui::pos2(rect.left() + 2.0, rect.center().y),
            egui::vec2(3.0, 16.0),
        );
        painter.rect_filled(bar, Rounding::same(1.5), p.accent);
    }

    let icon_rect = egui::Rect::from_center_size(
        egui::pos2(rect.left() + 22.0, rect.center().y),
        egui::vec2(16.0, 16.0),
    );
    icons::image(icon, if selected { p.text } else { p.text_secondary }).paint_at(ui, icon_rect);

    painter.text(
        egui::pos2(rect.left() + 42.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        FontId::proportional(14.0),
        p.text,
    );

    response
}

/// InfoBar-style message strip. Returns true when the user dismisses it.
pub fn info_bar(ui: &mut Ui, p: &Palette, severity: Severity, message: &str) -> bool {
    let (icon, color) = match severity {
        Severity::Info => (icons::info(), p.accent_text),
        Severity::Success => (icons::check_circle(), p.success),
        Severity::Warning => (icons::warning(), p.warning),
        Severity::Error => (icons::error(), p.error),
    };

    let mut dismissed = false;
    egui::Frame::none()
        .fill(p.card)
        .stroke(Stroke::new(1.0_f32, p.divider))
        .rounding(Rounding::same(8.0))
        .inner_margin(egui::Margin::symmetric(12.0, 8.0))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.add(icons::image(icon, color));
                ui.label(message);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if icon_button(ui, p, icons::dismiss(), "Dismiss").clicked() {
                        dismissed = true;
                    }
                });
            });
        });
    dismissed
}

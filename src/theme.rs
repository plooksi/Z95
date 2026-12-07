use std::fs;
use std::path::PathBuf;

use eframe::egui::{
    self, Color32, FontData, FontDefinitions, FontFamily, FontId, Rounding, Stroke, TextStyle,
    Visuals,
};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Dark,
    Light,
}

/// Colours for one mode. Opaque mode uses the F95zone look: black or white surfaces with
/// red accents. Mica mode keeps the same accents but makes the surfaces translucent.
#[derive(Clone, Copy)]
pub struct Palette {
    /// App background.
    pub layer: Color32,
    /// Cards and list items.
    pub card: Color32,
    pub card_hover: Color32,
    /// Default control fill and text input fill.
    pub control: Color32,
    pub control_hover: Color32,
    pub control_press: Color32,
    /// Control borders.
    pub stroke: Color32,
    pub divider: Color32,
    pub text: Color32,
    pub text_secondary: Color32,
    /// Accent fill for primary buttons and selection (the F95zone red).
    pub accent: Color32,
    /// Accent used for text and icons on the current background.
    pub accent_text: Color32,
    pub success: Color32,
    pub warning: Color32,
    pub error: Color32,
}

fn rgb(r: u8, g: u8, b: u8) -> Color32 {
    Color32::from_rgb(r, g, b)
}

impl Palette {
    /// Palette for the current mode. With Mica on, the layer is transparent and cards are
    /// translucent so the backdrop shows through. With Mica off, every surface is opaque.
    pub fn for_mode(mode: Mode, mica: bool) -> Self {
        let mut p = Self::solid(mode);
        if mica {
            p.layer = Color32::TRANSPARENT;
            let (card, hover, divider) = match mode {
                Mode::Dark => (
                    Color32::from_rgba_unmultiplied(255, 255, 255, 15),
                    Color32::from_rgba_unmultiplied(255, 255, 255, 25),
                    Color32::from_rgba_unmultiplied(255, 255, 255, 20),
                ),
                Mode::Light => (
                    Color32::from_rgba_unmultiplied(255, 255, 255, 178),
                    Color32::from_rgba_unmultiplied(255, 255, 255, 128),
                    Color32::from_rgba_unmultiplied(0, 0, 0, 20),
                ),
            };
            p.card = card;
            p.card_hover = hover;
            p.divider = divider;
        }
        p
    }

    fn solid(mode: Mode) -> Self {
        match mode {
            Mode::Dark => Self {
                layer: rgb(16, 16, 16),
                card: rgb(30, 30, 30),
                card_hover: rgb(40, 40, 40),
                control: rgb(38, 38, 38),
                control_hover: rgb(52, 52, 52),
                control_press: rgb(28, 28, 28),
                stroke: rgb(72, 72, 72),
                divider: rgb(44, 44, 44),
                text: rgb(255, 255, 255),
                text_secondary: rgb(180, 180, 180),
                accent: rgb(173, 68, 68),
                accent_text: rgb(232, 112, 112),
                success: rgb(108, 203, 95),
                warning: rgb(252, 225, 0),
                error: rgb(255, 140, 140),
            },
            Mode::Light => Self {
                layer: rgb(245, 245, 245),
                card: rgb(255, 255, 255),
                card_hover: rgb(242, 242, 242),
                control: rgb(251, 251, 251),
                control_hover: rgb(240, 240, 240),
                control_press: rgb(233, 233, 233),
                stroke: rgb(200, 200, 200),
                divider: rgb(228, 228, 228),
                text: rgb(20, 20, 20),
                text_secondary: rgb(96, 96, 96),
                accent: rgb(173, 68, 68),
                accent_text: rgb(173, 68, 68),
                success: rgb(15, 123, 15),
                warning: rgb(157, 93, 0),
                error: rgb(196, 43, 28),
            },
        }
    }
}

/// Uses Segoe UI Variable (the WinUI 3 typeface) when it is installed.
/// Other systems keep egui's default font.
pub fn install_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    if let Some(bytes) = load_segoe() {
        fonts
            .font_data
            .insert("segoe".to_owned(), FontData::from_owned(bytes));
        if let Some(list) = fonts.families.get_mut(&FontFamily::Proportional) {
            list.insert(0, "segoe".to_owned());
        }
    }
    ctx.set_fonts(fonts);
}

fn load_segoe() -> Option<Vec<u8>> {
    let windir = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".to_owned());
    let dir = PathBuf::from(windir).join("Fonts");
    ["SegoeUIVariable.ttf", "segoeui.ttf"]
        .iter()
        .find_map(|file| fs::read(dir.join(file)).ok())
}

pub fn apply(ctx: &egui::Context, mode: Mode, mica: bool) {
    let solid = Palette::for_mode(mode, false);
    let p = Palette::for_mode(mode, mica);
    let mut v = match mode {
        Mode::Dark => Visuals::dark(),
        Mode::Light => Visuals::light(),
    };

    v.dark_mode = mode == Mode::Dark;
    v.panel_fill = p.layer;
    v.window_fill = solid.card; // popups stay opaque
    v.window_stroke = Stroke::new(1.0_f32, p.divider);
    v.window_rounding = Rounding::same(8.0);
    v.extreme_bg_color = p.control;
    v.faint_bg_color = p.card;
    v.override_text_color = Some(p.text);
    v.hyperlink_color = p.accent_text;
    v.selection.bg_fill = p.accent;
    v.selection.stroke = Stroke::new(1.0_f32, Color32::WHITE);

    let radius = Rounding::same(4.0);
    let text = Stroke::new(1.0_f32, p.text);
    set_widget(&mut v.widgets.noninteractive, p.card, Stroke::new(1.0_f32, p.divider), text, radius);
    set_widget(&mut v.widgets.inactive, p.control, Stroke::new(1.0_f32, p.stroke), text, radius);
    set_widget(&mut v.widgets.hovered, p.control_hover, Stroke::new(1.0_f32, p.stroke), text, radius);
    set_widget(&mut v.widgets.active, p.control_press, Stroke::new(1.0_f32, p.stroke), text, radius);
    set_widget(&mut v.widgets.open, p.control, Stroke::new(1.0_f32, p.stroke), text, radius);

    ctx.set_visuals(v);

    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = egui::vec2(8.0, 8.0);
    style.spacing.button_padding = egui::vec2(12.0, 5.0);
    style.spacing.interact_size.y = 30.0;
    style
        .text_styles
        .insert(TextStyle::Heading, FontId::proportional(20.0));
    style
        .text_styles
        .insert(TextStyle::Body, FontId::proportional(14.0));
    style
        .text_styles
        .insert(TextStyle::Button, FontId::proportional(14.0));
    style
        .text_styles
        .insert(TextStyle::Small, FontId::proportional(12.0));
    ctx.set_style(style);
}

fn set_widget(
    w: &mut egui::style::WidgetVisuals,
    fill: Color32,
    border: Stroke,
    text: Stroke,
    radius: Rounding,
) {
    w.bg_fill = fill;
    w.weak_bg_fill = fill;
    w.bg_stroke = border;
    w.fg_stroke = text;
    w.rounding = radius;
}

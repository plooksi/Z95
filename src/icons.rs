//! Icons are SVG files in assets/icons. They are drawn as white strokes and
//! tinted at runtime, so the same file works in light and dark themes.

use eframe::egui::{self, Color32, ImageSource, Vec2};

pub fn folder() -> ImageSource<'static> {
    egui::include_image!("../assets/icons/folder.svg")
}

pub fn folder_add() -> ImageSource<'static> {
    egui::include_image!("../assets/icons/folder_add.svg")
}

pub fn refresh() -> ImageSource<'static> {
    egui::include_image!("../assets/icons/refresh.svg")
}

pub fn check_all() -> ImageSource<'static> {
    egui::include_image!("../assets/icons/check_all.svg")
}

pub fn check() -> ImageSource<'static> {
    egui::include_image!("../assets/icons/check.svg")
}

pub fn check_circle() -> ImageSource<'static> {
    egui::include_image!("../assets/icons/check_circle.svg")
}

pub fn warning() -> ImageSource<'static> {
    egui::include_image!("../assets/icons/warning.svg")
}

pub fn update() -> ImageSource<'static> {
    egui::include_image!("../assets/icons/update.svg")
}

pub fn info() -> ImageSource<'static> {
    egui::include_image!("../assets/icons/info.svg")
}

pub fn error() -> ImageSource<'static> {
    egui::include_image!("../assets/icons/error.svg")
}

pub fn delete() -> ImageSource<'static> {
    egui::include_image!("../assets/icons/delete.svg")
}

pub fn dismiss() -> ImageSource<'static> {
    egui::include_image!("../assets/icons/dismiss.svg")
}

pub fn settings() -> ImageSource<'static> {
    egui::include_image!("../assets/icons/settings.svg")
}

pub fn external() -> ImageSource<'static> {
    egui::include_image!("../assets/icons/external.svg")
}

/// The Z95 badge: red rounded square with white letters. Used when Mica is off.
pub fn logo_badge() -> ImageSource<'static> {
    egui::include_image!("../assets/branding/z95.svg")
}

/// The Z95 letters only, in red, with no badge. Used when Mica is on.
pub fn logo_text() -> ImageSource<'static> {
    egui::include_image!("../assets/branding/z95-text.svg")
}

/// Window and taskbar icon: 64 x 64 RGBA pixels rendered from the Z95 logo.
pub fn window_icon() -> egui::IconData {
    egui::IconData {
        rgba: include_bytes!("../assets/branding/z95-64.rgba").to_vec(),
        width: 64,
        height: 64,
    }
}

/// A 16 px icon recoloured with `tint`.
pub fn image(source: ImageSource<'static>, tint: Color32) -> egui::Image<'static> {
    egui::Image::new(source)
        .fit_to_exact_size(Vec2::splat(16.0))
        .tint(tint)
}

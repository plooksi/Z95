//! Icons. The shipped UI icons are a 16px white stroke set in assets/icons
//! (tinted at run time). `tools/prepare_icons.py` can regenerate the same
//! file names from Microsoft's Fluent UI System Icons (MIT licence; see
//! assets/icons/LICENSE-fluentui-system-icons.txt) — note that running it
//! replaces the hand-made stroke artwork with Fluent's 24px Regular style,
//! so re-check the visuals after regenerating. The logo files are drawn in
//! full colour.

use eframe::egui::{self, Color32, ImageSource, Vec2};

pub fn folder() -> ImageSource<'static> {
    egui::include_image!("../assets/icons/folder.svg")
}

pub fn folder_add() -> ImageSource<'static> {
    egui::include_image!("../assets/icons/folder_add.svg")
}

/// Bookmark ribbon: the watch-list (tracked-but-not-installed games) in
/// the sidebar.
pub fn bookmark() -> ImageSource<'static> {
    egui::include_image!("../assets/icons/bookmark.svg")
}

pub fn arrow_clockwise() -> ImageSource<'static> {
    egui::include_image!("../assets/icons/arrow_clockwise.svg")
}

pub fn arrow_sync() -> ImageSource<'static> {
    egui::include_image!("../assets/icons/arrow_sync.svg")
}

pub fn checkmark() -> ImageSource<'static> {
    egui::include_image!("../assets/icons/checkmark.svg")
}

pub fn checkmark_circle() -> ImageSource<'static> {
    egui::include_image!("../assets/icons/checkmark_circle.svg")
}

pub fn warning() -> ImageSource<'static> {
    egui::include_image!("../assets/icons/warning.svg")
}

pub fn error_circle() -> ImageSource<'static> {
    egui::include_image!("../assets/icons/error_circle.svg")
}

pub fn info() -> ImageSource<'static> {
    egui::include_image!("../assets/icons/info.svg")
}

pub fn arrow_circle_up() -> ImageSource<'static> {
    egui::include_image!("../assets/icons/arrow_circle_up.svg")
}

pub fn delete() -> ImageSource<'static> {
    egui::include_image!("../assets/icons/delete.svg")
}

pub fn dismiss() -> ImageSource<'static> {
    egui::include_image!("../assets/icons/dismiss.svg")
}

pub fn search() -> ImageSource<'static> {
    egui::include_image!("../assets/icons/search.svg")
}

pub fn settings() -> ImageSource<'static> {
    egui::include_image!("../assets/icons/settings.svg")
}

pub fn open() -> ImageSource<'static> {
    egui::include_image!("../assets/icons/open.svg")
}

/// The Z95 badge, drawn in the custom title bar (top left).
pub fn logo_badge() -> ImageSource<'static> {
    egui::include_image!("../assets/branding/z95.svg")
}

/// Window and taskbar icon: 64 x 64 RGBA pixels rendered from the Z95 badge.
pub fn window_icon() -> egui::IconData {
    let rgba = include_bytes!("../assets/branding/z95-64.rgba");
    debug_assert_eq!(
        rgba.len(),
        64 * 64 * 4,
        "z95-64.rgba must be exactly 64x64 RGBA (regenerate with tools/render_branding.py)"
    );
    egui::IconData {
        rgba: rgba.to_vec(),
        width: 64,
        height: 64,
    }
}

/// Edge length of the small tinted icons drawn by `image`. Shared with the
/// row-height measurer (`ui::library`), whose status-line allowance must
/// match the icon actually painted.
pub const ICON_SIZE: f32 = 16.0;

/// A 16 px icon recoloured with `tint`.
pub fn image(source: ImageSource<'static>, tint: Color32) -> egui::Image<'static> {
    egui::Image::new(source)
        .fit_to_exact_size(Vec2::splat(ICON_SIZE))
        .tint(tint)
}

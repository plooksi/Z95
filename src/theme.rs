use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Stroke, TextStyle,
    Theme, Visuals,
};

/// Height shared by buttons, inputs and icon buttons, so controls line up.
/// Defined here, next to the egui style that adopts it as the interact
/// size, and re-exported by `widgets` (where the controls are drawn).
pub const CONTROL_HEIGHT: f32 = 32.0;

/// Body-text font (14pt proportional), matching `TextStyle::Body` in
/// `apply`. Prefer this over spelling `FontId::proportional(14.0)` at
/// call sites.
pub const FONT_BODY: FontId = FontId::proportional(14.0);

/// Small-text font (12pt proportional), matching `TextStyle::Small` in
/// `apply`. Prefer this over spelling `FontId::proportional(12.0)` at
/// call sites.
pub const FONT_SMALL: FontId = FontId::proportional(12.0);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Dark,
    Light,
}

impl Mode {
    pub fn theme(self) -> Theme {
        match self {
            Mode::Dark => Theme::Dark,
            Mode::Light => Theme::Light,
        }
    }
}

/// Colours for one mode. The dark palette is taken from f95zone.to's own stylesheet
/// (its XenForo dark style): page `#181A1D`, blocks/nav `#242629`, borders `#343638`,
/// text `#EEEEEE`, secondary text `#9398A0`, links/buttons `#EC5555` with the primary
/// button a dark-red gradient (`#BA4545` → `#953737`, approximated here by deriving a
/// solid fill from the accent), inputs `#1D1F22` with a `#E93E3E` focus border. The
/// light palette is the same scheme on white/light-grey surfaces, with the red darkened
/// enough to stay readable on white. Everything is opaque: there is no Mica/translucency.
#[derive(Clone, Copy)]
pub struct Palette {
    /// The uniform app background: title bar, navigation pane, details pane and
    /// the page itself all use this one shade. (The title bar has no separate
    /// colour, and no border under it.)
    pub layer: Color32,
    /// Raised blocks: cards, popups, and alternate game rows.
    pub surface: Color32,
    /// The other alternating row shade: game entries stripe between `surface`
    /// and this, so they differentiate from each other on the uniform background.
    pub surface_alt: Color32,
    /// Hovered/selected block or row.
    pub surface_hover: Color32,
    /// Secondary button fill.
    pub control: Color32,
    pub control_hover: Color32,
    pub control_press: Color32,
    /// Text input fill.
    pub input: Color32,
    /// Control borders, quiet and (on hover) stronger.
    pub stroke: Color32,
    pub stroke_strong: Color32,
    /// Hairlines between blocks and rows.
    pub divider: Color32,
    pub text: Color32,
    pub text_secondary: Color32,
    /// Accent for links, selection and focus borders.
    pub accent: Color32,
    /// Solid fill behind primary buttons (derived from `accent`).
    pub accent_fill: Color32,
    pub accent_fill_hover: Color32,
    pub accent_fill_press: Color32,
    /// Text colour to paint *on* the accent fills, chosen by contrast against
    /// the normal fill (see [`best_text_color`]): white on a dark/saturated
    /// accent, black on a pale one. One choice for all states, so button text
    /// never flips colour on hover when a fill sits near the contrast crossover.
    pub on_accent: Color32,
    /// Accent used for text and icons on the current background.
    /// Contrast-derived (see `accessible_variant`): always ≥4.5:1 against
    /// the mode's surfaces, even for extreme Windows accents (a pale
    /// yellow in light mode used to be ~2:1 as text).
    pub accent_text: Color32,
    /// Accent used for focus rings/borders. Contrast-derived the same
    /// way, at the 3:1 non-text threshold against the mode's surfaces.
    pub focus_stroke: Color32,
    pub success: Color32,
    pub warning: Color32,
    pub error: Color32,
}

fn rgb(r: u8, g: u8, b: u8) -> Color32 {
    Color32::from_rgb(r, g, b)
}

/// Z95's own accent (the f95zone.to link/primary red), used when the Windows accent
/// colour is off or unavailable.
pub fn f95_red() -> Color32 {
    rgb(236, 85, 85)
}

fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let lerp = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    rgb(lerp(a.r(), b.r()), lerp(a.g(), b.g()), lerp(a.b(), b.b()))
}

/// WCAG relative luminance of a colour.
fn relative_luminance(c: Color32) -> f32 {
    let linear = |v: u8| {
        let s = v as f32 / 255.0;
        if s <= 0.04045 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(c.r()) + 0.7152 * linear(c.g()) + 0.0722 * linear(c.b())
}

/// WCAG contrast ratio between two colours (1.0 = identical, 21.0 = black on white).
fn contrast(a: Color32, b: Color32) -> f32 {
    let (x, y) = (
        relative_luminance(a),
        relative_luminance(b),
    );
    let (light, dark) = if x >= y { (x, y) } else { (y, x) };
    (light + 0.05) / (dark + 0.05)
}

/// The text colour, black or white, that contrasts better with `bg`.
/// (Whichever wins is always at least ~4.5:1 — the worst case is the crossover
/// luminance around 0.18, where both are ≈4.6:1.)
pub fn best_text_color(bg: Color32) -> Color32 {
    if contrast(bg, Color32::WHITE) >= contrast(bg, Color32::BLACK) {
        Color32::WHITE
    } else {
        Color32::BLACK
    }
}

/// Moves `fg` toward white (dark mode) or black (light mode), starting at
/// mix `start`, until it reaches `min_contrast` against every background
/// in `bgs` — or reaches the extreme. The extreme always passes against
/// the surfaces it is paired with (white on the dark palette, black on
/// the light one), so the loop terminates with a passing colour for any
/// accent, however extreme.
fn accessible_variant(fg: Color32, bgs: &[Color32], dark: bool, start: f32, min_contrast: f32) -> Color32 {
    let extreme = if dark { Color32::WHITE } else { Color32::BLACK };
    let mut t = start;
    loop {
        let candidate = mix(fg, extreme, t);
        if bgs.iter().all(|bg| contrast(candidate, *bg) >= min_contrast) || t >= 1.0 {
            return candidate;
        }
        t = (t + 0.02).min(1.0);
    }
}

/// Full palette for a mode and accent colour. Primary fills are derived from the
/// accent so an accent-coloured primary button always reads as white-on-colour:
/// a little darker than the accent itself, lighter on hover, darker still pressed
/// (the f95zone.to primary gradient sits between its two stops).
pub fn palette(mode: Mode, accent: Color32) -> Palette {
    let mut p = Palette::for_mode(mode);
    p.accent = accent;
    // Primary button fills are derived from the accent (a little darker, lighter
    // on hover, darker still pressed — the f95zone.to gradient intent). The text
    // colour on each fill is *chosen by contrast*, not assumed white: a saturated
    // or dark accent gets white text, a pale accent (e.g. a light Windows accent
    // in light mode) gets black text, whichever reads better.
    p.accent_fill = mix(accent, Color32::BLACK, 0.28);
    p.accent_fill_hover = mix(accent, Color32::BLACK, 0.12);
    p.accent_fill_press = mix(accent, Color32::BLACK, 0.38);
    p.on_accent = best_text_color(p.accent_fill);
    // Accent used as text needs contrast against the background: lighten it on dark
    // surfaces, darken it on light ones — and keep going until it actually
    // passes (a fixed 22–30% mix left extreme Windows accents at ~2:1).
    let surfaces = [p.layer, p.surface, p.input, p.control];
    p.accent_text = match mode {
        Mode::Dark => accessible_variant(accent, &surfaces, true, 0.30, 4.5),
        Mode::Light => accessible_variant(accent, &surfaces, false, 0.22, 4.5),
    };
    p.focus_stroke = match mode {
        Mode::Dark => accessible_variant(accent, &surfaces, true, 0.0, 3.0),
        Mode::Light => accessible_variant(accent, &surfaces, false, 0.0, 3.0),
    };
    // Hover fills are weakened tints of the accent over the mode's neutral
    // hover greys: recognisably the accent colour, but quiet enough that
    // text on them and the resting palette are unaffected. (Primary-button
    // hover is the full-strength cousin above: `accent_fill_hover`.)
    const HOVER_ACCENT_TINT: f32 = 0.08;
    p.surface_hover = mix(p.surface_hover, accent, HOVER_ACCENT_TINT);
    p.control_hover = mix(p.control_hover, accent, HOVER_ACCENT_TINT);
    p
}

impl Palette {
    /// Palette with the default (F95 red) accent.
    pub fn for_mode(mode: Mode) -> Self {
        match mode {
            Mode::Dark => Self {
                layer: rgb(24, 26, 29),
                surface: rgb(36, 38, 41),
                surface_alt: rgb(31, 33, 37),
                surface_hover: rgb(43, 45, 51),
                control: rgb(36, 38, 41),
                control_hover: rgb(49, 51, 54),
                control_press: rgb(29, 31, 34),
                input: rgb(29, 31, 34),
                stroke: rgb(52, 54, 56),
                stroke_strong: rgb(74, 77, 82),
                divider: rgb(52, 54, 56),
                text: rgb(238, 238, 238),
                text_secondary: rgb(147, 152, 160),
                accent: f95_red(),
                accent_fill: rgb(168, 62, 62),
                accent_fill_hover: rgb(186, 69, 69),
                accent_fill_press: rgb(149, 55, 55),
                // Defaults for the F95 red fills above; `palette()` recomputes these
                // from the actual accent every time.
                on_accent: Color32::WHITE,
                accent_text: rgb(242, 139, 139),
                focus_stroke: f95_red(),
                success: rgb(105, 219, 124),
                warning: rgb(253, 202, 71),
                error: rgb(255, 104, 106),
            },
            Mode::Light => Self {
                layer: rgb(238, 240, 242),
                surface: rgb(255, 255, 255),
                // Light-mode zebra: subtle but visible (adjacent rows must
                // actually differ; ~3–7 RGB levels was effectively invisible).
                surface_alt: rgb(230, 231, 235),
                surface_hover: rgb(225, 229, 233),
                control: rgb(245, 246, 247),
                control_hover: rgb(236, 238, 240),
                control_press: rgb(226, 229, 232),
                input: rgb(255, 255, 255),
                stroke: rgb(201, 205, 210),
                stroke_strong: rgb(154, 161, 168),
                divider: rgb(216, 219, 222),
                text: rgb(36, 38, 41),
                // Darkened from (107,114,128): that was 4.23:1 on `layer` at
                // 12pt text sizes — below the 4.5 AA threshold.
                text_secondary: rgb(94, 101, 112),
                // The red darkened to the f95zone.to primary stop, for contrast on white.
                accent: rgb(186, 69, 69),
                accent_fill: rgb(168, 62, 62),
                accent_fill_hover: rgb(186, 69, 69),
                accent_fill_press: rgb(149, 55, 55),
                // Defaults for the F95 red fills above; `palette()` recomputes these
                // from the actual accent every time.
                on_accent: Color32::WHITE,
                accent_text: rgb(176, 58, 58),
                focus_stroke: rgb(186, 69, 69),
                success: rgb(21, 123, 46),
                warning: rgb(154, 104, 0),
                error: rgb(192, 39, 45),
            },
        }
    }
}

/// Puts Segoe UI (the Windows UI typeface) first, when it is installed. Characters it
/// lacks (Chinese, Korean, symbols, emoji and so on) are supplied by the operating
/// system through eframe's `system_fonts` feature, so folder names in any script
/// display correctly without loading large font files here.
pub fn install_fonts(ctx: &egui::Context) {
    let Some(bytes) = load_segoe() else {
        return; // keep egui's own fonts
    };

    let mut fonts = FontDefinitions::default();
    fonts
        .font_data
        .insert("segoe".to_owned(), Arc::new(FontData::from_owned(bytes)));
    if let Some(list) = fonts.families.get_mut(&FontFamily::Proportional) {
        list.insert(0, "segoe".to_owned());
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

/// Applies the visuals for both modes and selects the active one.
///
/// egui 0.38 keeps a separate style per theme and picks between them from its own
/// theme preference, so both styles are written with their own mode's visuals and
/// the preference is then set to the resolved mode. (Writing one mode's visuals
/// into both styles and leaving egui's preference on "system" is what made light
/// mode and accent recolouring unreliable: egui kept picking the other style, and
/// also tried to sync the native window theme behind the app's back.) Window-theme
/// syncing is switched off because the window frame is custom-drawn — there is no
/// native title bar for egui to theme.
pub fn apply(ctx: &egui::Context, mode: Mode, accent: Color32) {
    ctx.options_mut(|options| options.sync_window_theme = false);

    for theme_mode in [Mode::Dark, Mode::Light] {
        let p = palette(theme_mode, accent);
        let visuals = visuals_for(theme_mode, &p);
        ctx.style_mut_of(theme_mode.theme(), |style| {
            style.visuals = visuals;
            style.spacing.item_spacing = egui::vec2(8.0, 6.0);
            style.spacing.button_padding = egui::vec2(12.0, 6.0);
            style.spacing.interact_size.y = CONTROL_HEIGHT;
            style
                .text_styles
                .insert(TextStyle::Heading, FontId::proportional(20.0));
            style.text_styles.insert(TextStyle::Body, FONT_BODY);
            style
                .text_styles
                .insert(TextStyle::Button, FontId::proportional(14.0));
            style.text_styles.insert(TextStyle::Small, FONT_SMALL);
            style
                .text_styles
                .insert(TextStyle::Monospace, FontId::monospace(13.0));
        });
    }

    ctx.set_theme(mode.theme());
}

/// Test-only headless context: a fresh egui context with the image loaders
/// installed and `mode` applied (accent F95 red), as every render test
/// needs. Pair with `run_headless`.
#[cfg(test)]
pub(crate) fn test_context(mode: Mode) -> egui::Context {
    let ctx = egui::Context::default();
    egui_extras::install_image_loaders(&ctx);
    // Measure with the production font stack (Segoe UI when installed):
    // height/layout assertions made against egui's fallback font were
    // validating margins for a font the shipped app never uses.
    install_fonts(&ctx);
    apply(&ctx, mode, f95_red());
    ctx
}

/// Test-only headless rendering: runs `run` inside a central panel of the
/// given screen `size`, with the palette for `mode`. The output's texture
/// delta is cleared before returning (dropping a `FullOutput` holding live
/// textures is not allowed), so callers just use the returned output.
#[cfg(test)]
pub(crate) fn run_headless<F>(
    ctx: &egui::Context,
    mode: Mode,
    size: egui::Vec2,
    mut run: F,
) -> egui::FullOutput
where
    F: FnMut(&mut egui::Ui, &Palette),
{
    let p = palette(mode, f95_red());
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
        ..Default::default()
    };
    let mut output = ctx.run_ui(input, |ctx| {
        egui::CentralPanel::default()
            .show(ctx, |ui| run(ui, &p));
    });
    output.textures_delta.clear();
    output
}

fn visuals_for(mode: Mode, p: &Palette) -> Visuals {
    let mut v = match mode {
        Mode::Dark => Visuals::dark(),
        Mode::Light => Visuals::light(),
    };

    v.dark_mode = mode == Mode::Dark;
    v.panel_fill = p.layer;
    v.window_fill = p.surface; // popups stay opaque
    v.window_stroke = Stroke::new(1.0_f32, p.stroke);
    v.window_corner_radius = CornerRadius::same(4);
    v.menu_corner_radius = CornerRadius::same(4);
    v.extreme_bg_color = p.input;
    v.text_edit_bg_color = Some(p.input);
    v.faint_bg_color = p.surface;
    v.override_text_color = Some(p.text);
    v.weak_text_color = Some(p.text_secondary);
    v.hyperlink_color = p.accent_text;
    v.warn_fg_color = p.warning;
    v.error_fg_color = p.error;
    v.selection.bg_fill = p.accent_fill;
    // The selection stroke is also the border a focused text field is drawn with
    // (and the foreground of selected menu items), so it must be a visible accent
    // colour at a visible width in both modes — a white stroke is invisible on a
    // light input, which is exactly how text fields used to lose their borders.
    v.selection.stroke = Stroke::new(1.5_f32, p.focus_stroke);

    let radius = CornerRadius::same(4);
    let text = Stroke::new(1.0_f32, p.text);
    // Noninteractive widgets paint separators with their bg_stroke, so dividers
    // get the border colour here.
    set_widget(
        &mut v.widgets.noninteractive,
        Color32::TRANSPARENT,
        Stroke::new(1.0_f32, p.divider),
        text,
        radius,
    );
    set_widget(
        &mut v.widgets.inactive,
        p.control,
        Stroke::new(1.0_f32, p.stroke),
        text,
        radius,
    );
    set_widget(
        &mut v.widgets.hovered,
        p.control_hover,
        Stroke::new(1.0_f32, p.stroke_strong),
        text,
        radius,
    );
    // Pressed/open controls take the (contrast-checked) focus border.
    set_widget(
        &mut v.widgets.active,
        p.control_press,
        Stroke::new(1.5_f32, p.focus_stroke),
        text,
        radius,
    );
    set_widget(
        &mut v.widgets.open,
        p.control_hover,
        Stroke::new(1.5_f32, p.focus_stroke),
        text,
        radius,
    );
    v
}

fn set_widget(
    w: &mut egui::style::WidgetVisuals,
    fill: Color32,
    border: Stroke,
    text: Stroke,
    radius: CornerRadius,
) {
    w.bg_fill = fill;
    w.weak_bg_fill = fill;
    w.bg_stroke = border;
    w.fg_stroke = text;
    w.corner_radius = radius;
    w.expansion = 0.0;
}

#[cfg(test)]
mod tests {
    use super::{
        Mode,
        Palette,
        rgb,
        f95_red,
        relative_luminance,
        contrast,
        palette,
        apply,
        egui,
        Color32,
        Theme,
    };

    /// The pieces of the active style this suite cares about, captured from egui
    /// itself (not recomputed via `palette()`), so changes are compared against
    /// egui's behaviour rather than against the implementation's own tables.
    fn snapshot(ctx: &egui::Context) -> (Color32, Color32, Color32, Color32, Color32) {
        let v = &ctx.global_style().visuals;
        (
            v.panel_fill,
            v.override_text_color.expect("text colour is set"),
            v.text_edit_bg_color(),
            v.selection.stroke.color,
            v.selection.bg_fill,
        )
    }

    #[test]
    fn switching_mode_switches_the_active_style() {
        let ctx = egui::Context::default();

        apply(&ctx, Mode::Light, f95_red());
        assert_eq!(ctx.theme(), Theme::Light);
        assert!(!ctx.global_style().visuals.dark_mode);
        let light = snapshot(&ctx);

        apply(&ctx, Mode::Dark, f95_red());
        assert_eq!(ctx.theme(), Theme::Dark);
        assert!(ctx.global_style().visuals.dark_mode);
        let dark = snapshot(&ctx);

        // The modes really are light and dark (not, say, both following the OS):
        // a light page with dark text, and a dark page with light text.
        assert!(relative_luminance(light.0) > 0.5, "light panel is not light");
        assert!(relative_luminance(dark.0) < 0.05, "dark panel is not dark");
        assert!(relative_luminance(light.1) < relative_luminance(dark.1));
        assert_ne!(light.0, dark.0);

        // The focused-text-field border (the selection stroke) stays visible
        // against the input fill in both modes — it used to be white, i.e.
        // invisible on a light input.
        assert!(contrast(light.3, light.2) >= 3.0, "light focus border invisible");
        assert!(contrast(dark.3, dark.2) >= 3.0, "dark focus border invisible");

        // Switching back restores the original values exactly (no stale style).
        apply(&ctx, Mode::Light, f95_red());
        assert_eq!(ctx.theme(), Theme::Light);
        assert_eq!(snapshot(&ctx), light);
    }

    #[test]
    fn accent_text_colour_is_chosen_by_contrast() {
        // (accent, expected text colour on its derived fill). Saturated/dark
        // accents take white text; pale accents take black. Mode must not matter:
        // the choice follows the fill, in light mode too.
        let cases = [
            (f95_red(), Color32::WHITE),
            (rgb(255, 225, 77), Color32::BLACK), // pale yellow
            (rgb(127, 219, 255), Color32::BLACK), // pale sky blue
            (rgb(10, 10, 120), Color32::WHITE), // near-black blue
        ];
        for (accent, expected) in cases {
            for mode in [Mode::Light, Mode::Dark] {
                let p = palette(mode, accent);
                assert_eq!(p.on_accent, expected, "accent {accent:?} in {mode:?}");
                // And the choice is the right one: at least as readable as the
                // alternative, and passing the 4.5:1 text threshold.
                let other = if expected == Color32::WHITE {
                    Color32::BLACK
                } else {
                    Color32::WHITE
                };
                assert!(contrast(p.on_accent, p.accent_fill) >= contrast(other, p.accent_fill));
                assert!(contrast(p.on_accent, p.accent_fill) >= 4.5);
                // Hover/press fills are variations on the normal fill and share
                // its text colour (so text never flips colour on hover); they
                // stay comfortably readable even if not themselves optimal.
                assert!(contrast(p.on_accent, p.accent_fill_hover) >= 4.0);
                assert!(contrast(p.on_accent, p.accent_fill_press) >= 4.0);
            }
        }
    }

    #[test]
    fn changing_accent_recolours_live() {
        let ctx = egui::Context::default();
        let blue = Color32::from_rgb(30, 100, 220);

        apply(&ctx, Mode::Dark, blue);
        let first = snapshot(&ctx);
        let first_link = ctx.global_style().visuals.hyperlink_color;
        // The focus border is the accent *adjusted for contrast* (see
        // `palette`): it recolours with the accent but need not equal it.
        assert_eq!(first.3, palette(Mode::Dark, blue).focus_stroke);

        apply(&ctx, Mode::Dark, f95_red());
        let second = snapshot(&ctx);
        let second_link = ctx.global_style().visuals.hyperlink_color;
        assert_ne!(second.4, first.4, "selection fill did not recolour");
        assert_ne!(second.3, first.3, "selection stroke did not recolour");
        assert_ne!(second_link, first_link, "links did not recolour");
        // ...but the background must not move when only the accent changes.
        assert_eq!(second.0, first.0);

        // Re-applying the first accent restores the first values exactly.
        apply(&ctx, Mode::Dark, blue);
        assert_eq!(snapshot(&ctx), first);
        assert_eq!(ctx.global_style().visuals.hyperlink_color, first_link);
    }

    #[test]
    fn accent_text_and_focus_stroke_pass_contrast_for_extreme_accents() {
        // The audit's failing corpus: pale yellow in light mode was ~2.16:1
        // as text and ~1.3:1 as a focus stroke; near-black blue in dark
        // mode ~2.62:1. Both derived colours must now pass their thresholds
        // against every surface they are painted on.
        let accents = [
            f95_red(),
            rgb(255, 225, 77),   // pale yellow
            rgb(127, 219, 255),  // pale sky blue
            rgb(10, 10, 120),    // near-black blue
            rgb(240, 240, 240),  // near-white
            rgb(15, 15, 15),     // near-black
        ];
        for accent in accents {
            for mode in [Mode::Light, Mode::Dark] {
                let p = palette(mode, accent);
                for bg in [p.layer, p.surface, p.input, p.control] {
                    assert!(
                        contrast(p.accent_text, bg) >= 4.5,
                        "accent_text {:?} on {bg:?} in {mode:?} for accent {accent:?}",
                        p.accent_text
                    );
                    assert!(
                        contrast(p.focus_stroke, bg) >= 3.0,
                        "focus_stroke {:?} on {bg:?} in {mode:?} for accent {accent:?}",
                        p.focus_stroke
                    );
                }
                // Secondary text passes AA on the page colour in both modes.
                assert!(
                    contrast(p.text_secondary, p.layer) >= 4.5,
                    "text_secondary on layer in {mode:?}"
                );
            }
        }
    }

    #[test]
    fn hover_fills_are_tints_of_the_accent() {
        let blue = Color32::from_rgb(30, 100, 220);
        for mode in [Mode::Light, Mode::Dark] {
            let neutral = Palette::for_mode(mode);
            let red = palette(mode, f95_red());
            let blue_p = palette(mode, blue);

            // Both hover fields move from the neutral base toward the
            // accent, weakly: red raises red over green/blue, blue raises
            // blue over red.
            assert_ne!(red.surface_hover, neutral.surface_hover, "{mode:?}");
            assert_ne!(red.control_hover, neutral.control_hover, "{mode:?}");
            assert_ne!(blue_p.surface_hover, red.surface_hover, "{mode:?}");
            assert_ne!(blue_p.control_hover, red.control_hover, "{mode:?}");
            assert!(red.surface_hover.r() > red.surface_hover.g(), "{mode:?}");
            assert!(red.control_hover.r() > red.control_hover.g(), "{mode:?}");
            assert!(blue_p.surface_hover.b() > blue_p.surface_hover.r(), "{mode:?}");
            assert!(blue_p.control_hover.b() > blue_p.control_hover.r(), "{mode:?}");

            // Resting colours do not move with the accent (only hovers tint).
            assert_eq!(red.surface, neutral.surface, "{mode:?}");
            assert_eq!(red.layer, neutral.layer, "{mode:?}");
            assert_eq!(red.control, neutral.control, "{mode:?}");
        }
    }
}

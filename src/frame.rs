//! Custom window frame: the app is undecorated, so this draws the title bar
//! (app icon + title on the left, caption buttons on the right) and invisible
//! resize grips on the window edges.
//!
//! "Properly" this time means: no native-frame fighting of any kind. Nothing here
//! (or anywhere else) touches native window styles, toggling decorations at run
//! time, or extending a DWM glass frame into the client area — those, on top of a
//! transparent window, are what flickered on maximise before. The window is
//! opaque, decorations are set once at creation, and maximising is a single
//! viewport command. Dragging the bar moves the window, double-clicking it
//! toggles maximise, and the grips at the edges resize it.
//!
//! The caption glyphs are drawn with plain strokes rather than SVG images, so
//! each one is drawn exactly once and stays crisp at any display scale.

use eframe::egui::{
    self, Align2, Color32, CornerRadius, CursorIcon, FontId, Rect, ResizeDirection, Sense,
    StrokeKind, ViewportCommand,
};

use crate::icons;
use crate::theme::Palette;

pub const TITLE_BAR_HEIGHT: f32 = 32.0;
const CAPTION_WIDTH: f32 = 46.0;
const CLOSE_RED: Color32 = Color32::from_rgb(232, 17, 35);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Caption {
    Minimize,
    Maximize,
    Restore,
    Close,
}

/// Draws the title bar contents: badge and title on the left, caption buttons on
/// the right, and a drag area everywhere else.
pub fn title_bar(ui: &mut egui::Ui, p: &Palette) {
    let bar = ui.max_rect();
    let ctx = ui.ctx().clone();
    let maximized = ctx
        .input(|i| i.viewport().maximized.unwrap_or(false));

    // Drawn first, so the caption buttons added afterwards take priority where
    // they overlap. Presses on the logo/title text are painted (not widgets), so
    // they stay part of the drag area.
    let drag = ui.interact(
        bar,
        egui::Id::unique("z95_title_drag"),
        Sense::click_and_drag(),
    );
    if drag.drag_started() {
        ctx.send_viewport_cmd(ViewportCommand::StartDrag);
    }
    if drag.double_clicked() {
        ctx.send_viewport_cmd(ViewportCommand::Maximized(!maximized));
    }

    let painter = ui.painter();
    let icon_rect = Rect::from_center_size(
        egui::pos2(bar.left() + 19.0, bar.center().y),
        egui::vec2(18.0, 18.0),
    );
    egui::Image::new(icons::logo_badge()).paint_at(ui, icon_rect);
    painter.text(
        egui::pos2(bar.left() + 36.0, bar.center().y),
        Align2::LEFT_CENTER,
        "Z95",
        FontId::proportional(14.0),
        p.text,
    );
    // No border under the title bar: it flows straight into the content below.
    // (The header fill is the only separation, and only where the pane under it
    // is a different surface.)

    // Added right to left: Close sits furthest right, as in Windows.
    // Native caption buttons abut each other (and the right/top edges)
    // with no gap, so the app-wide item spacing must not apply here.
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
        ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
        if caption_button(ui, p, Caption::Close, "Close").clicked() {
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
        let (kind, tip) = if maximized {
            (Caption::Restore, "Restore")
        } else {
            (Caption::Maximize, "Maximize")
        };
        if caption_button(ui, p, kind, tip).clicked() {
            ctx.send_viewport_cmd(ViewportCommand::Maximized(!maximized));
        }
        if caption_button(ui, p, Caption::Minimize, "Minimize").clicked() {
            ctx.send_viewport_cmd(ViewportCommand::Minimized(true));
        }
    });
}

fn caption_button(ui: &mut egui::Ui, p: &Palette, kind: Caption, tooltip: &str) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(CAPTION_WIDTH, TITLE_BAR_HEIGHT),
        Sense::click(),
    );

    let close = kind == Caption::Close;
    let (fill, tint) = if close && response.hovered() {
        (CLOSE_RED, Color32::WHITE)
    } else if response.is_pointer_button_down_on() {
        (p.control_press, p.text)
    } else if response.hovered() {
        (p.surface_hover, p.text)
    } else {
        (Color32::TRANSPARENT, p.text_secondary)
    };

    let painter = ui.painter();
    if fill != Color32::TRANSPARENT {
        painter.rect_filled(rect, CornerRadius::ZERO, fill);
    }
    draw_glyph(painter, rect.center(), kind, tint);
    if response.has_focus() {
        painter.rect_stroke(
            rect.expand(1.0),
            CornerRadius::ZERO,
            egui::Stroke::new(1.5, p.focus_stroke),
            egui::StrokeKind::Inside,
        );
    }
    // Unnamed icon-only stop without this: the tooltip text is the name.
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tooltip));

    response.on_hover_text(tooltip)
}

/// One caption glyph, about 10 points across, centred on `c`.
fn draw_glyph(painter: &egui::Painter, c: egui::Pos2, kind: Caption, color: Color32) {
    let stroke = egui::Stroke::new(1.0_f32, color);
    let line = |a: egui::Pos2, b: egui::Pos2| painter.line_segment([a, b], stroke);

    match kind {
        Caption::Minimize => {
            line(egui::pos2(c.x - 5.0, c.y), egui::pos2(c.x + 5.0, c.y));
        }
        Caption::Maximize => {
            painter.rect_stroke(
                Rect::from_center_size(c, egui::vec2(10.0, 10.0)),
                CornerRadius::same(1),
                stroke,
                StrokeKind::Inside,
            );
        }
        Caption::Restore => {
            // Front window, and the visible edges of the one behind it.
            painter.rect_stroke(
                Rect::from_min_size(egui::pos2(c.x - 5.0, c.y - 3.0), egui::vec2(8.0, 8.0)),
                CornerRadius::same(1),
                stroke,
                StrokeKind::Inside,
            );
            line(egui::pos2(c.x - 3.0, c.y - 5.0), egui::pos2(c.x + 5.0, c.y - 5.0));
            line(egui::pos2(c.x + 5.0, c.y - 5.0), egui::pos2(c.x + 5.0, c.y + 3.0));
        }
        Caption::Close => {
            line(egui::pos2(c.x - 5.0, c.y - 5.0), egui::pos2(c.x + 5.0, c.y + 5.0));
            line(egui::pos2(c.x - 5.0, c.y + 5.0), egui::pos2(c.x + 5.0, c.y - 5.0));
        }
    }
}

/// Invisible grips along the window edges. Dragging one resizes the window.
///
/// Call this last, after the panels, so the grips sit on top of everything else,
/// then draw the window border with [`window_border`] underneath them.
pub fn resize_handles(ui: &mut egui::Ui, maximized: bool) {
    if maximized {
        return;
    }

    let ctx = ui.ctx().clone();
    let s = ctx.content_rect();
    const EDGE: f32 = 6.0;
    const CORNER: f32 = 14.0;

    // No north-east grip, and the north grip stops before the caption buttons:
    // grips are added last (topmost), so one in the top-right corner would
    // swallow clicks meant for Close/Maximize. Resizing from that corner is
    // sacrificed for the buttons; the north and east edges still work nearby.
    let grips: [(Rect, ResizeDirection, CursorIcon); 7] = [
        (
            Rect::from_min_max(egui::pos2(s.left() + CORNER, s.top()), egui::pos2(s.right() - CAPTION_WIDTH * 3.0, s.top() + EDGE)),
            ResizeDirection::North,
            CursorIcon::ResizeVertical,
        ),
        (
            Rect::from_min_max(egui::pos2(s.left() + CORNER, s.bottom() - EDGE), egui::pos2(s.right() - CORNER, s.bottom())),
            ResizeDirection::South,
            CursorIcon::ResizeVertical,
        ),
        (
            Rect::from_min_max(egui::pos2(s.left(), s.top() + CORNER), egui::pos2(s.left() + EDGE, s.bottom() - CORNER)),
            ResizeDirection::West,
            CursorIcon::ResizeHorizontal,
        ),
        (
            Rect::from_min_max(egui::pos2(s.right() - EDGE, s.top() + CORNER), egui::pos2(s.right(), s.bottom() - CORNER)),
            ResizeDirection::East,
            CursorIcon::ResizeHorizontal,
        ),
        (
            Rect::from_min_max(s.left_top(), egui::pos2(s.left() + CORNER, s.top() + CORNER)),
            ResizeDirection::NorthWest,
            CursorIcon::ResizeNwSe,
        ),
        (
            Rect::from_min_max(egui::pos2(s.left(), s.bottom() - CORNER), egui::pos2(s.left() + CORNER, s.bottom())),
            ResizeDirection::SouthWest,
            CursorIcon::ResizeNeSw,
        ),
        (
            Rect::from_min_max(egui::pos2(s.right() - CORNER, s.bottom() - CORNER), s.right_bottom()),
            ResizeDirection::SouthEast,
            CursorIcon::ResizeNwSe,
        ),
    ];

    for (index, (rect, direction, cursor)) in grips.into_iter().enumerate() {
        let response = ui.interact(
            rect,
            egui::Id::unique(("z95_resize", index)),
            Sense::drag(),
        );
        if response.hovered() {
            ctx.set_cursor_icon(cursor);
        }
        if response.drag_started() {
            ctx.send_viewport_cmd(ViewportCommand::BeginResize(direction));
        }
    }
}

/// The 1pt frame an undecorated window otherwise lacks, drawn just inside the
/// window edge. Underneath resize grips (it is not interactive). Skipped while
/// maximised, where Windows supplies its own edge.
pub fn window_border(ui: &egui::Ui, p: &Palette, maximized: bool) {
    if maximized {
        return;
    }
    let rect = ui.ctx().content_rect().shrink(0.5);
    ui.painter().rect_stroke(
        rect,
        CornerRadius::ZERO,
        egui::Stroke::new(1.0_f32, p.divider),
        StrokeKind::Inside,
    );
}

#[cfg(test)]
mod tests {
    use super::{title_bar, resize_handles, window_border, egui};
    use crate::theme;

    /// Regression probe: pressing on the title bar and dragging must emit
    /// `ViewportCommand::StartDrag` (that is what moves the undecorated
    /// window). Simulates real pointer input against the same panel
    /// layout `ui::shell` uses.
    #[test]
    fn title_bar_drag_emits_start_drag() {
        let ctx = theme::test_context(theme::Mode::Dark);
        let p = theme::palette(theme::Mode::Dark, theme::f95_red());
        let mut time = 0.0f64;
        let mut saw_start_drag = false;
        let mut frame = |events: Vec<egui::Event>| {
            time += 0.016;
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 600.0),
                )),
                events,
                time: Some(time),
                predicted_dt: 0.016,
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ctx| {
                egui::Panel::top("title_bar")
                    .exact_size(super::TITLE_BAR_HEIGHT)
                    .resizable(false)
                    .show_separator_line(false)
                    .frame(egui::Frame::NONE.fill(p.layer))
                    .show(ctx, |ui| {
                        title_bar(ui, &p);
                    });
                egui::CentralPanel::default().show(ctx, |_| {});
            });
            output.textures_delta.clear();
            for viewport in output.viewport_output.values() {
                let mut commands = &viewport.commands;
                if commands
                    .iter()
                    .any(|cmd| matches!(cmd, egui::ViewportCommand::StartDrag))
                {
                    saw_start_drag = true;
                }
                let _ = &mut commands;
            }
        };
        let press = egui::pos2(200.0, 16.0);
        frame(vec![]); // warm-up
        frame(vec![
            egui::Event::PointerMoved(press),
            egui::Event::PointerButton {
                pos: press,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: Default::default(),
            },
        ]);
        // Drag well past any threshold, over several frames.
        for i in 1..=6 {
            let pos = egui::pos2(200.0 + 20.0 * i as f32, 16.0);
            frame(vec![egui::Event::PointerMoved(pos)]);
        }
        assert!(saw_start_drag, "dragging the title bar never emitted StartDrag");
    }

    /// Same drag, but through the real `ui::shell`: everything the shell
    /// draws after the title bar (panels, toast, border, resize grips)
    /// must leave the title-bar drag reachable.
    #[test]
    fn shell_title_bar_drag_emits_start_drag() {
        // Grab points across the bar: logo, title text, empty middle,
        // and just left of the caption buttons.
        for press in [
            egui::pos2(28.0, 16.0),
            egui::pos2(55.0, 16.0),
            egui::pos2(400.0, 16.0),
            egui::pos2(850.0, 16.0),
        ] {
            let ctx = theme::test_context(theme::Mode::Dark);
            let p = theme::palette(theme::Mode::Dark, theme::f95_red());
            let mut app = crate::app::App::test_app(crate::model::Library::default());
            let mut time = 0.0f64;
            let mut saw_start_drag = false;
            let mut frame = |events: Vec<egui::Event>| {
                time += 0.016;
                let input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1000.0, 700.0),
                    )),
                    events,
                    time: Some(time),
                    predicted_dt: 0.016,
                    ..Default::default()
                };
                let mut output = ctx.run_ui(input, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        crate::ui::shell(&mut app, ui, p);
                    });
                });
                output.textures_delta.clear();
                for viewport in output.viewport_output.values() {
                    if viewport
                        .commands
                        .iter()
                        .any(|cmd| matches!(cmd, egui::ViewportCommand::StartDrag))
                    {
                        saw_start_drag = true;
                    }
                }
            };
            frame(vec![]);
            frame(vec![
                egui::Event::PointerMoved(press),
                egui::Event::PointerButton {
                    pos: press,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: Default::default(),
                },
            ]);
            for i in 1..=6 {
                let pos = egui::pos2(press.x + 20.0 * i as f32, 16.0);
                frame(vec![egui::Event::PointerMoved(pos)]);
            }
            assert!(
                saw_start_drag,
                "dragging the shell's title bar at {press:?} never emitted StartDrag"
            );
        }
    }

    /// Headless smoke test: the title bar (drag area, logo, caption buttons) and
    /// the resize grips lay out in a frame without panicking.
    #[test]
    fn title_bar_and_handles_render() {
        let ctx = theme::test_context(theme::Mode::Light);

        let output =
            theme::run_headless(&ctx, theme::Mode::Light, egui::vec2(800.0, 600.0), |ui, p| {
                title_bar(ui, p);
                window_border(ui, p, false);
                resize_handles(ui, false);
            });
        // The frame actually painted something (glyphs, logo, border), rather
        // than silently laying out nothing.
        assert!(!output.shapes.is_empty());
    }
}

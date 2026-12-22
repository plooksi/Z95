//! Z95: a desktop library for F95Zone games.
//!
//! Module map:
//! - `app` — the `App` state, all non-rendering logic (folder scans, worker
//!   commands, theme/window polling) and the `eframe::App` lifecycle.
//! - `ui` — everything drawn with egui: the shell layout in `ui/mod.rs` and
//!   one submodule per page (`library`, `details`, `onboarding`, `settings`,
//!   `licenses`, `nav`).
//! - `model` — the persisted library (`Game`/`Library`) and folder scanning.
//! - `f95` — F95Zone thread fetching / link search.
//! - `worker` — the background thread that runs those fetches.
//! - `settings`, `theme`, `system`, `frame`, `widgets`, `icons` — persisted
//!   settings, styling, OS integration and small UI primitives.

// GUI subsystem on Windows in every profile: this is a desktop app with
// no console UI, and a console-subsystem exe opens a terminal window
// next to the app (the `not(debug_assertions)` scoping a previous
// change used still left debug-profile exes — e.g. IDE run configs —
// doing exactly that). Errors are surfaced in the UI (toasts, per-game
// error text), so nothing user-facing is lost; `eprintln!` diagnostics
// simply go nowhere on Windows (visible again under a debugger).
#![cfg_attr(windows, windows_subsystem = "windows")]

mod app;
mod f95;
mod frame;
mod icons;
mod licenses;
mod model;
mod settings;
mod system;
mod theme;
mod ui;
mod webview;
#[cfg(all(windows, target_env = "gnu", target_arch = "x86_64"))]
mod webview2_loader;
mod widgets;
mod worker;

use eframe::egui;

use settings::WindowState;

/// Minimum window size, applied both to the restored size (so a saved
/// smaller size doesn't reopen tiny) and as the window's minimum size.
const MIN_WINDOW_W: f32 = 960.0;
const MIN_WINDOW_H: f32 = 560.0;

fn main() -> eframe::Result<()> {
    // One instance per user profile: a second launch would share the
    // same library/settings files and whole-file saves would silently
    // overwrite each other (last writer wins, losing the other's edits).
    // Held for the whole process; released by the OS on exit.
    let Some(_instance_lock) = settings::acquire_single_instance() else {
        eprintln!("z95: another Z95 instance is already running; not starting a second one");
        return Ok(());
    };
    let window = WindowState::load();
    let (saved_w, saved_h) = window.sane_size();
    let mut viewport = egui::ViewportBuilder::default()
        .with_inner_size([saved_w.max(MIN_WINDOW_W), saved_h.max(MIN_WINDOW_H)])
        .with_min_inner_size([MIN_WINDOW_W, MIN_WINDOW_H])
        .with_maximized(window.maximized)
        .with_title("Z95")
        .with_icon(icons::window_icon())
        // Custom title bar (see frame.rs), set once here and never toggled at run time.
        .with_decorations(false)
        // Fully opaque: the redesign is solid f95zone.to colours throughout, no
        // transparent window and no backdrop material behind it.
        .with_transparent(false);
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
        Box::new(|cc| Ok(Box::new(app::App::new(cc)))),
    )
}

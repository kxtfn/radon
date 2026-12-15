//! Radon: a lightweight task manager for Windows.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod apps_ui;
mod details_ui;
mod fmt;
mod glyphs;
mod i18n;
mod icons_ui;
mod logo;
mod net_ui;
mod procs;
mod selcopy;
mod services_kb;
mod services_ui;
mod settings;
mod shot;
mod single;
mod startup_ui;
mod system_ui;
mod theme;
mod widgets;

use std::sync::Arc;

use eframe::egui;

fn main() -> eframe::Result {
    // Windows passes the taskmgr replacement arguments like "C:\Windows\system32\taskmgr.exe /0".
    // They are not needed: we only look at our own flag.
    let elevated_restart = std::env::args().any(|a| a == "--elevated-restart");
    let shot_mode = shot::Shot::enabled();
    let _instance = if shot_mode {
        None
    } else {
        let Some(h) = single::acquire(elevated_restart) else {
            return Ok(());
        };
        Some(h)
    };
    install_panic_log();

    let (settings, warning) = settings::load();
    i18n::set(settings.language);
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(app::TITLE)
            .with_icon(Arc::new(egui::IconData {
                rgba: logo::rasterize(64),
                width: 64,
                height: 64,
            }))
            .with_inner_size([1180.0, 700.0])
            .with_min_inner_size([760.0, 420.0])
            // The design-check snapshot is drawn off screen so it does not get in the way.
            .with_position(if shot_mode { [-4000.0, -4000.0] } else { [80.0, 60.0] }),
        // No vsync: the Intel OpenGL driver busy-waits for the screen refresh and burns
        // ~40 ms of CPU per frame. We cap the frame rate ourselves (see RadonApp::logic).
        glow_options: eframe::egui_glow::GlowConfiguration {
            vsync: false,
            ..Default::default()
        },
        ..Default::default()
    };
    eframe::run_native(
        app::TITLE,
        options,
        Box::new(|cc| Ok(Box::new(app::RadonApp::new(cc, settings, warning)))),
    )
}

/// Panics are written to radon.log next to the exe.
fn install_panic_log() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if let Ok(exe) = std::env::current_exe() {
            let log = exe.with_file_name("radon.log");
            let line = format!(
                "[{}] {info}\n",
                radon_core::util::format_local_time(radon_core::util::now_filetime())
            );
            let _ = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(log)
                .and_then(|mut f| std::io::Write::write_all(&mut f, line.as_bytes()));
        }
        default(info);
    }));
}

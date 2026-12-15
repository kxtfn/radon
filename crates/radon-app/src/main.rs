//! Radon: a lightweight task manager for Windows.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod apps_ui;
mod details_ui;
mod fmt;
mod glcheck;
mod glyphs;
mod i18n;
mod icons_ui;
mod logo;
mod net_ui;
mod procs;
mod renderer;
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

fn main() {
    let start = renderer::Start::from_env();
    renderer::install_panic_log();
    // After a renderer restart, let the parent close and release the single-instance mutex.
    start.wait_for_parent();
    // Windows passes the taskmgr replacement arguments like "C:\Windows\system32\taskmgr.exe /0".
    // They are not needed: we only look at our own flag.
    let elevated_restart = std::env::args().any(|a| a == "--elevated-restart");
    let shot_mode = shot::Shot::enabled();
    let instance = if shot_mode {
        None
    } else {
        let Some(h) = single::acquire(elevated_restart || start.is_restart()) else {
            return;
        };
        Some(h)
    };

    let (settings, warning) = settings::load();
    i18n::set(settings.language);
    let viewport = egui::ViewportBuilder::default()
        .with_title(app::TITLE)
        .with_icon(Arc::new(egui::IconData {
            rgba: logo::rasterize(64),
            width: 64,
            height: 64,
        }))
        .with_inner_size([1180.0, 700.0])
        .with_min_inner_size([760.0, 420.0])
        // The design-check snapshot is drawn off screen so it does not get in the way.
        .with_position(if shot_mode { [-4000.0, -4000.0] } else { [80.0, 60.0] });
    let renderer = start.choose();
    let result =
        if renderer == renderer::Renderer::OpenGl && std::env::var("RADON_TEST_NO_GL").is_ok_and(|v| v != "probe") {
            Err("OpenGL disabled by RADON_TEST_NO_GL".to_string())
        } else {
            eframe::run_native(
                app::TITLE,
                renderer::options(renderer, viewport),
                Box::new(|cc| {
                    renderer::record(cc);
                    Ok(Box::new(app::RadonApp::new(cc, settings, warning)))
                }),
            )
            .map_err(|e| e.to_string())
        };
    if let Err(error) = result {
        let error = format!("{error} (after {} ms)", renderer::since_start());
        renderer::log(&format!("{renderer:?} failed: {error}"));
        // A window system can be created only once per process: try Direct3D in a new one.
        // The single-instance mutex goes first; the new process also waits for this one to exit.
        drop(instance);
        if renderer == renderer::Renderer::OpenGl && renderer::restart_on_direct3d() {
            return;
        }
        renderer::fail(renderer, &error);
        std::process::exit(1);
    }
}

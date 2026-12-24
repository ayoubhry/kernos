//! Application de bureau.
//!
//! Sans argument, ouvre l'interface. Avec des arguments, se comporte comme
//! `vmm-cli` : c'est ainsi que l'interface lance chaque VM dans son processus.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod dialogs;
mod icons;
mod keyboard;
mod library;
mod machine_view;
mod pages;
mod picker;
mod screen;
mod session;
mod terminal;
mod theme;
mod titlebar;
mod widgets;

use std::path::Path;
use std::process::ExitCode;

use anyhow::anyhow;
use eframe::egui::ViewportBuilder;

/// Les VM et les scripts sont rangés dans le dossier du projet, tant que le
/// logiciel n'a pas d'installateur.
const PROJECT_ROOT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");

fn main() -> anyhow::Result<ExitCode> {
    if std::env::args_os().len() > 1 {
        return vmm_cli::run();
    }
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../assets/kernos.png"))
        .map_err(|e| anyhow!("icône illisible : {e}"))?;
    let options = eframe::NativeOptions {
        viewport: ViewportBuilder::default()
            .with_icon(icon)
            .with_inner_size([1200.0, 760.0])
            .with_min_inner_size([980.0, 720.0]),
        ..Default::default()
    };
    let root = std::path::absolute(Path::new(PROJECT_ROOT))?;
    eframe::run_native(
        "Kernos",
        options,
        Box::new(move |cc| {
            titlebar::install(cc);
            Ok(Box::new(app::App::new(&cc.egui_ctx, &root)))
        }),
    )
    .map_err(|e| anyhow!("ouverture de la fenêtre impossible : {e}"))?;
    Ok(ExitCode::SUCCESS)
}

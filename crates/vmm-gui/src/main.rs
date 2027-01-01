//! Application de bureau.
//!
//! Sans argument, ouvre l'interface. Avec des arguments, se comporte comme
//! `vmm-cli` : c'est ainsi que l'interface lance chaque VM dans son processus.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod addons;
mod app;
mod chart;
mod dialogs;
mod icons;
mod journal;
mod keyboard;
mod lab;
mod library;
mod machine_view;
mod monitor;
mod network_view;
mod pages;
mod picker;
mod screen;
mod session;
mod snapshot_view;
mod system;
mod terminal;
mod theme;
mod titlebar;
mod usage_view;
mod widgets;
mod window;

use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context, anyhow};
use eframe::egui::ViewportBuilder;

/// Dossiers des données et des scripts. L'installateur range les scripts à côté du
/// programme ; sans eux, on travaille dans le dossier du projet.
fn folders() -> anyhow::Result<(PathBuf, PathBuf)> {
    let program = std::env::current_exe()?;
    let scripts = program.with_file_name("scripts");
    if scripts.is_dir() {
        let home = std::env::home_dir().context("dossier de l'utilisateur introuvable")?;
        return Ok((home.join("Kernos"), scripts));
    }
    let project = program
        .ancestors()
        .find(|folder| folder.join("scripts").is_dir())
        .context("dossier « scripts » introuvable : réinstallez Kernos")?;
    Ok((project.join("images"), project.join("scripts")))
}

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
    let (data, scripts) = folders()?;
    eframe::run_native(
        "Kernos",
        options,
        Box::new(move |cc| {
            titlebar::install(cc);
            Ok(Box::new(app::App::new(&cc.egui_ctx, &data, &scripts)))
        }),
    )
    .map_err(|e| anyhow!("ouverture de la fenêtre impossible : {e}"))?;
    Ok(ExitCode::SUCCESS)
}

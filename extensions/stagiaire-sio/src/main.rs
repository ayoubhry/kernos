//! Exécutable autonome et en ligne de commande de « Stagiaire SIO — Opération Nordalis ».
//!
//! - Se lance directement depuis un terminal (`stagiaire-sio`, `stagiaire-sio --ticket 13`,
//!   `stagiaire-sio tickets`, `stagiaire-sio export-lab 13`).
//! - Peut être importé comme extension externe dans Kernos via son fichier `addon.toml`.

mod engine;
mod theme;
mod ui;

use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::anyhow;
use clap::{Parser, Subcommand};
use eframe::egui::ViewportBuilder;

use engine::{
    InfraState, SioAddon, TICKETS, detect_kernos_data_dir, inject_ticket_fault, ticket_def,
    write_kernos_lab_file,
};
use ui::SioApp;

#[derive(Parser)]
#[command(
    name = "stagiaire-sio",
    version,
    about = "Stagiaire SIO : Opération Nordalis — RPG 2D Pixel Art BTS SIO SISR & Addon pour Kernos"
)]
struct Cli {
    /// Dossier de données Kernos (transmis automatiquement par Kernos quand l'extension est importée)
    #[arg(long, value_name = "DOSSIER")]
    kernos_data: Option<PathBuf>,

    /// Dossier où enregistrer les sauvegardes du jeu
    #[arg(long, value_name = "DOSSIER")]
    save_dir: Option<PathBuf>,

    /// Ouvrir ou démarrer directement sur cet emplacement de sauvegarde (1, 2 ou 3)
    #[arg(long, value_parser = clap::value_parser!(u8).range(1..=3))]
    slot: Option<u8>,

    /// Charger directement un numéro de ticket précis (1 à 25) au démarrage
    #[arg(long, value_parser = clap::value_parser!(u8).range(1..=25))]
    ticket: Option<u8>,

    /// Prénom du personnage en cas de démarrage rapide depuis le terminal
    #[arg(long, default_value = "Alex")]
    name: String,

    /// Activer le Mode Examen (sans indices du classeur) lors d'un démarrage rapide
    #[arg(long)]
    exam: bool,

    /// Démarrer avec le thème clair (sombre par défaut)
    #[arg(long)]
    light: bool,

    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand)]
enum Commands {
    /// Affiche dans le terminal la liste des 5 chapitres et des 25 tickets BTS SIO SISR
    Tickets,
    /// Exporte la topologie réseau d'un ticket directement dans le Labo réseau de Kernos
    ExportLab {
        /// Numéro du ticket (1 à 25)
        #[arg(value_parser = clap::value_parser!(u8).range(1..=25))]
        ticket: u8,
        /// Fichier .toml de sortie (par défaut dans le dossier labos/ de Kernos)
        #[arg(long)]
        out: Option<PathBuf>,
    },
}

fn resolve_save_dir(cli_save: Option<PathBuf>, kernos_data: Option<&PathBuf>) -> PathBuf {
    if let Some(dir) = cli_save {
        return dir;
    }
    if let Some(kd) = kernos_data {
        return kd.join("stagiaire-sio");
    }
    std::env::home_dir()
        .map(|h| h.join("Kernos").join("stagiaire-sio"))
        .unwrap_or_else(|| PathBuf::from("sauvegardes"))
}

fn main() -> anyhow::Result<ExitCode> {
    let cli = Cli::parse();
    let kernos_data = cli.kernos_data.or_else(detect_kernos_data_dir);

    match cli.command {
        Some(Commands::Tickets) => {
            println!("Stagiaire SIO — Opération Nordalis (25 scénarios BTS SIO SISR)\n");
            let mut current_chapter = None;
            for t in TICKETS {
                if current_chapter != Some(t.chapter) {
                    current_chapter = Some(t.chapter);
                    println!("\n=== {} ===", t.chapter.grade_title());
                }
                println!(
                    "  #{:<2} [ {:<8} ] {} — {}",
                    t.id,
                    t.priority.label(),
                    t.title,
                    t.sheet.title
                );
            }
            return Ok(ExitCode::SUCCESS);
        }
        Some(Commands::ExportLab { ticket, out }) => {
            let mut infra = InfraState::healthy_baseline();
            inject_ticket_fault(ticket, &mut infra, false);
            let def = ticket_def(ticket);
            let target = match out {
                Some(path) => path,
                None => {
                    let kd = kernos_data.ok_or_else(|| {
                        anyhow!(
                            "Dossier Kernos introuvable : précisez --kernos-data <DOSSIER> ou --out <FICHIER.toml>"
                        )
                    })?;
                    kd.join("labos")
                        .join(format!("nordalis-ticket-{ticket}.toml"))
                }
            };
            let label = format!("Nordalis #{ticket} — {}", def.title);
            write_kernos_lab_file(&target, &label, &infra.lab.topology)
                .map_err(|e| anyhow!(e))?;
            println!("Topologie du ticket #{ticket} exportée dans : {}", target.display());
            return Ok(ExitCode::SUCCESS);
        }
        None => {}
    }

    let save_dir = resolve_save_dir(cli.save_dir, kernos_data.as_ref());
    println!("Démarrage de Stagiaire SIO — Opération Nordalis...");
    println!("  Sauvegardes : {}", save_dir.display());
    if let Some(kd) = &kernos_data {
        println!("  Pont Kernos : {}", kd.display());
    }

    let quick_start = if cli.slot.is_some() || cli.ticket.is_some() {
        let slot_idx = usize::from(cli.slot.unwrap_or(1) - 1);
        Some((slot_idx, cli.name, cli.exam, cli.ticket))
    } else {
        None
    };

    let addon = SioAddon::open(save_dir, kernos_data);
    let options = eframe::NativeOptions {
        viewport: ViewportBuilder::default()
            .with_title("Stagiaire SIO — Opération Nordalis")
            .with_inner_size([1220.0, 760.0])
            .with_min_inner_size([960.0, 680.0]),
        ..Default::default()
    };

    let dark_default = !cli.light;
    eframe::run_native(
        "Stagiaire SIO — Opération Nordalis",
        options,
        Box::new(move |cc| {
            Ok(Box::new(SioApp::new(
                &cc.egui_ctx,
                addon,
                dark_default,
                quick_start,
            )))
        }),
    )
    .map_err(|e| anyhow!("ouverture de la fenêtre impossible : {e}"))?;

    Ok(ExitCode::SUCCESS)
}

use eframe::egui;
use kernos_core::VmConfig;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NavSection {
    Accueil,
    Machines,
    Extensions,
    Medias,
    Reseau,
    Cloud,
    Ressources,
}

struct KernosApp {
    section: NavSection,
    search_query: String,
    machines: Vec<VmConfig>,
}

impl Default for KernosApp {
    fn default() -> Self {
        Self {
            section: NavSection::Accueil,
            search_query: String::new(),
            machines: Vec::new(),
        }
    }
}

impl KernosApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        // Thème sombre aligné avec la maquette Kernos
        let mut visuals = egui::Visuals::dark();
        visuals.panel_fill = egui::Color32::from_rgb(10, 14, 22);
        visuals.window_fill = egui::Color32::from_rgb(14, 19, 30);
        visuals.selection.bg_fill = egui::Color32::from_rgb(16, 110, 255);
        cc.egui_ctx.set_visuals(visuals);

        Self::default()
    }
}

impl eframe::App for KernosApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Barre d'outils supérieure
        egui::TopBottomPanel::top("toolbar")
            .exact_height(52.0)
            .show(ctx, |ui| {
                ui.horizontal_centered(|ui| {
                    ui.spacing_mut().item_spacing.x = 12.0;

                    if ui.button("+ Nouvelle machine").clicked() {
                        let idx = self.machines.len() + 1;
                        self.machines
                            .push(VmConfig::new(format!("Machine {idx}"), 2, 2048));
                        self.section = NavSection::Machines;
                    }
                    let _ = ui.button("Ouvrir");

                    ui.add_enabled(!self.machines.is_empty(), egui::Button::new("Démarrer"));

                    ui.separator();
                    let _ = ui.button("Importer");
                    ui.add_enabled(!self.machines.is_empty(), egui::Button::new("Exporter"));

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut self.search_query)
                                .hint_text("Rechercher une machine...")
                                .desired_width(220.0),
                        );
                    });
                });
            });

        // Barre latérale de navigation
        egui::SidePanel::left("sidebar")
            .exact_width(180.0)
            .resizable(false)
            .show(ctx, |ui| {
                ui.add_space(12.0);
                let items = [
                    (NavSection::Accueil, "Accueil"),
                    (NavSection::Machines, "Machines"),
                    (NavSection::Extensions, "Extensions"),
                    (NavSection::Medias, "Médias"),
                    (NavSection::Reseau, "Réseau"),
                    (NavSection::Cloud, "Cloud"),
                    (NavSection::Ressources, "Ressources"),
                ];

                for (section, label) in items {
                    let selected = self.section == section;
                    if ui
                        .selectable_label(selected, egui::RichText::new(label).size(14.0))
                        .clicked()
                    {
                        self.section = section;
                    }
                    ui.add_space(6.0);
                }
            });

        // Zone centrale
        egui::CentralPanel::default().show(ctx, |ui| match self.section {
            NavSection::Accueil => {
                ui.vertical_centered(|ui| {
                    ui.add_space(140.0);
                    ui.label(
                        egui::RichText::new("Kernos")
                            .size(38.0)
                            .strong()
                            .color(egui::Color32::WHITE),
                    );
                    ui.add_space(8.0);
                    ui.label(
                        egui::RichText::new(
                            "Créez une nouvelle machine ou importez-en une pour commencer.",
                        )
                        .size(15.0)
                        .color(egui::Color32::from_rgb(160, 174, 192)),
                    );
                    ui.add_space(24.0);

                    ui.horizontal(|ui| {
                        let available = ui.available_width();
                        ui.add_space((available - 320.0).max(0.0) / 2.0);

                        let create_btn = egui::Button::new(
                            egui::RichText::new("+ Créer une machine")
                                .color(egui::Color32::WHITE)
                                .strong(),
                        )
                        .fill(egui::Color32::from_rgb(16, 110, 255))
                        .min_size(egui::vec2(160.0, 38.0));

                        if ui.add(create_btn).clicked() {
                            let idx = self.machines.len() + 1;
                            self.machines
                                .push(VmConfig::new(format!("Machine {idx}"), 2, 2048));
                            self.section = NavSection::Machines;
                        }

                        let import_btn = egui::Button::new("Importer une machine")
                            .min_size(egui::vec2(160.0, 38.0));
                        let _ = ui.add(import_btn);
                    });
                });
            }
            NavSection::Machines => {
                ui.heading("Machines virtuelles");
                ui.separator();
                if self.machines.is_empty() {
                    ui.label("Aucune machine configurée pour le moment.");
                } else {
                    for vm in &self.machines {
                        ui.group(|ui| {
                            ui.horizontal(|ui| {
                                ui.strong(&vm.name);
                                ui.label(format!("• {} vCPU • {} Mo RAM", vm.vcpus, vm.memory_mb));
                            });
                        });
                    }
                }
            }
            other => {
                ui.heading(format!("{other:?}"));
                ui.separator();
                ui.label("Section en cours de construction.");
            }
        });
    }
}

fn main() -> eframe::Result<()> {
    tracing_subscriber::fmt::init();

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Kernos | Gestionnaire de machines")
            .with_inner_size([1280.0, 720.0]),
        ..Default::default()
    };

    eframe::run_native(
        "Kernos",
        options,
        Box::new(|cc| Ok(Box::new(KernosApp::new(cc)))),
    )
}

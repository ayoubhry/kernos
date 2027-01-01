//! Application graphique autonome « Stagiaire SIO — Opération Nordalis ».

mod panels;
mod pixel_canvas;

use eframe::egui::{
    Align, CentralPanel, Context, Frame, Key, Layout, Margin, Panel, RichText, ScrollArea, Ui,
};

use crate::engine::{Appearance, ClosingForm, InteractTarget, SioAddon, TICKETS, ticket_def};
use crate::theme::{self, card, danger_button, dot, palette, primary_button};
use panels::{EquipmentTab, OverlayDrawer};
use pixel_canvas::{CanvasEvent, paint_player_preview};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScreenMode {
    Title,
    NewCharacter(usize),
    Credits,
    Playing,
}

pub struct SioApp {
    pub addon: SioAddon,
    screen: ScreenMode,
    draft_name: String,
    draft_appearance: Appearance,
    draft_exam_mode: bool,
    eq_tab: EquipmentTab,
    drawer: Option<OverlayDrawer>,
    action_feedback: Option<String>,
    show_touch_pad: bool,
}

impl SioApp {
    pub fn new(
        ctx: &Context,
        mut addon: SioAddon,
        dark_default: bool,
        quick_start: Option<(usize, String, bool, Option<u8>)>,
    ) -> Self {
        theme::install(ctx, dark_default);
        let mut screen = ScreenMode::Title;
        if let Some((slot, name, exam, ticket)) = quick_start {
            if !addon.load_slot(slot) {
                addon.start_new_game(slot, name, Appearance::default(), exam);
            }
            if let Some(tid) = ticket {
                addon.select_ticket(tid);
            }
            screen = ScreenMode::Playing;
        }
        Self {
            addon,
            screen,
            draft_name: "Alex".into(),
            draft_appearance: Appearance::default(),
            draft_exam_mode: false,
            eq_tab: EquipmentTab::Task,
            drawer: None,
            action_feedback: None,
            show_touch_pad: false,
        }
    }

    fn show_title(&mut self, ui: &mut Ui) {
        let colors = palette(ui.ctx());
        CentralPanel::no_frame()
            .frame(
                Frame::NONE
                    .fill(colors.background)
                    .inner_margin(Margin::symmetric(32, 24)),
            )
            .show(ui, |ui| {
                ScrollArea::vertical().show(ui, |ui| {
                    ui.horizontal(|ui| {
                        paint_player_preview(ui, 72.0, self.draft_appearance);
                        ui.add_space(10.0);
                        ui.vertical(|ui| {
                            ui.heading("Stagiaire SIO — Opération Nordalis");
                            ui.label(
                                RichText::new(
                                    "RPG 2D Pixel Art d'apprentissage Systèmes, Réseaux & Cybersécurité (BTS SIO SISR)",
                                )
                                .color(colors.muted),
                            );
                            let kernos_status = match &self.addon.kernos_data {
                                Some(p) => format!("Relié au Labo réseau Kernos ({})", p.display()),
                                None => "Mode autonome (prêt à exporter vers Kernos)".into(),
                            };
                            ui.label(RichText::new(kernos_status).small().color(colors.accent));
                        });
                    });

                    ui.add_space(18.0);
                    ui.label(RichText::new("Emplacements de sauvegarde").font(theme::strong(16.0)));
                    ui.add_space(6.0);

                    let mut start_slot = None;
                    let mut load_slot = None;
                    let mut delete_slot = None;

                    for idx in 0..3 {
                        card(ui, |ui| {
                            ui.horizontal(|ui| {
                                if let Some(save) = &self.addon.slots[idx] {
                                    paint_player_preview(ui, 48.0, save.appearance);
                                    ui.vertical(|ui| {
                                        ui.label(
                                            RichText::new(format!(
                                                "Emplacement {} — {} ({})",
                                                idx + 1,
                                                save.player_name,
                                                save.chapter.grade_title()
                                            ))
                                            .font(theme::strong(15.0)),
                                        );
                                        ui.label(
                                            RichText::new(format!(
                                                "Tickets résolus : {}/{} · Score : {} pts{}",
                                                save.completed_tickets.len(),
                                                TICKETS.len(),
                                                save.total_points(),
                                                if save.exam_mode { " · Mode Examen" } else { "" }
                                            ))
                                            .color(colors.muted),
                                        );
                                    });
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        if ui.add(danger_button(ui.ctx(), "Effacer")).clicked() {
                                            delete_slot = Some(idx);
                                        }
                                        if ui.add(primary_button(ui.ctx(), "Continuer")).clicked() {
                                            load_slot = Some(idx);
                                        }
                                    });
                                } else {
                                    ui.vertical(|ui| {
                                        ui.label(
                                            RichText::new(format!("Emplacement {} — Vide", idx + 1))
                                                .font(theme::strong(15.0)),
                                        );
                                        ui.label(
                                            RichText::new("Commencer une nouvelle carrière chez Nordalis.")
                                                .color(colors.muted),
                                        );
                                    });
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        if ui
                                            .add(primary_button(ui.ctx(), "Nouvelle partie"))
                                            .clicked()
                                        {
                                            start_slot = Some(idx);
                                        }
                                    });
                                }
                            });
                        });
                    }

                    if let Some(slot) = start_slot {
                        self.screen = ScreenMode::NewCharacter(slot);
                    }
                    if let Some(slot) = load_slot
                        && self.addon.load_slot(slot)
                    {
                        self.screen = ScreenMode::Playing;
                    }
                    if let Some(slot) = delete_slot {
                        self.addon.delete_slot(slot);
                    }

                    ui.add_space(14.0);
                    card(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.checkbox(
                                &mut self.show_touch_pad,
                                "Afficher le pavé directionnel tactile à l'écran",
                            );
                            if ui.button("Crédits & Référentiel BTS SIO").clicked() {
                                self.screen = ScreenMode::Credits;
                            }
                        });
                    });
                });
            });
    }

    fn show_character_creation(&mut self, ui: &mut Ui, slot: usize) {
        let colors = palette(ui.ctx());
        CentralPanel::no_frame()
            .frame(
                Frame::NONE
                    .fill(colors.background)
                    .inner_margin(Margin::symmetric(32, 24)),
            )
            .show(ui, |ui| {
                ui.heading("Création de votre profil Stagiaire SIO");
                ui.add_space(14.0);
                card(ui, |ui| {
                    ui.horizontal(|ui| {
                        paint_player_preview(ui, 96.0, self.draft_appearance);
                        ui.add_space(16.0);
                        ui.vertical(|ui| {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new("Prénom :").font(theme::strong(14.5)));
                                ui.text_edit_singleline(&mut self.draft_name);
                            });
                            ui.horizontal(|ui| {
                                ui.label("Teint :");
                                for (i, (label, _)) in Appearance::SKINS.iter().enumerate() {
                                    if ui
                                        .selectable_label(
                                            usize::from(self.draft_appearance.skin) == i,
                                            *label,
                                        )
                                        .clicked()
                                    {
                                        self.draft_appearance.skin = i as u8;
                                    }
                                }
                            });
                            ui.horizontal(|ui| {
                                ui.label("Cheveux :");
                                for (i, (label, _)) in Appearance::HAIRS.iter().enumerate() {
                                    if ui
                                        .selectable_label(
                                            usize::from(self.draft_appearance.hair) == i,
                                            *label,
                                        )
                                        .clicked()
                                    {
                                        self.draft_appearance.hair = i as u8;
                                    }
                                }
                            });
                            ui.horizontal(|ui| {
                                ui.label("Tenue :");
                                for (i, (label, _)) in Appearance::OUTFITS.iter().enumerate() {
                                    if ui
                                        .selectable_label(
                                            usize::from(self.draft_appearance.outfit) == i,
                                            *label,
                                        )
                                        .clicked()
                                    {
                                        self.draft_appearance.outfit = i as u8;
                                    }
                                }
                            });
                            ui.checkbox(
                                &mut self.draft_exam_mode,
                                "Mode Examen (sans indices du classeur)",
                            );
                        });
                    });
                });

                ui.add_space(16.0);
                ui.horizontal(|ui| {
                    if ui
                        .add(primary_button(ui.ctx(), "Rejoindre l'équipe IT de Nordalis"))
                        .clicked()
                    {
                        self.addon.start_new_game(
                            slot,
                            self.draft_name.clone(),
                            self.draft_appearance,
                            self.draft_exam_mode,
                        );
                        self.screen = ScreenMode::Playing;
                    }
                    if ui.button("Retour").clicked() {
                        self.screen = ScreenMode::Title;
                    }
                });
            });
    }

    fn show_credits(&mut self, ui: &mut Ui) {
        let colors = palette(ui.ctx());
        CentralPanel::no_frame()
            .frame(
                Frame::NONE
                    .fill(colors.background)
                    .inner_margin(Margin::symmetric(32, 24)),
            )
            .show(ui, |ui| {
                ui.heading("À propos de Stagiaire SIO — Addon Kernos");
                ui.add_space(10.0);
                card(ui, |ui| {
                    ui.label("• Application autonome en Rust (egui + vmm-lab), lançable depuis un terminal de commande ou importable dans Kernos via son fichier addon.toml.");
                    ui.label("• Couvre les 3 blocs du BTS SIO option SISR à travers 5 chapitres, 24 tickets progressifs et une cellule de crise Rançongiciel + RGPD.");
                });
                ui.add_space(12.0);
                if ui.button("Retour").clicked() {
                    self.screen = ScreenMode::Title;
                }
            });
    }

    fn show_playing(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let colors = palette(&ctx);
        let eval = self.addon.refresh_evaluation();
        let tech_ok = eval.as_ref().is_some_and(|e| e.technical_ok);

        Panel::top("hud-sio")
            .exact_size(48.0)
            .frame(
                Frame::NONE
                    .fill(colors.chrome)
                    .inner_margin(Margin::symmetric(12, 0)),
            )
            .show(ui, |ui| {
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    if let Some(save) = self.addon.current_save() {
                        ui.label(
                            RichText::new(format!(
                                "{} · {} pts",
                                save.chapter.short_grade(),
                                save.total_points()
                            ))
                            .font(theme::strong(14.5))
                            .color(colors.accent),
                        );
                        ui.separator();

                        if let Some(tid) = save.active_ticket {
                            let def = ticket_def(tid);
                            dot(ui, if tech_ok { colors.running } else { colors.paused });
                            ui.label(
                                RichText::new(format!("Ticket #{tid} : {}", def.title))
                                    .font(theme::strong(14.0)),
                            );
                            if tech_ok
                                && ui
                                    .add(primary_button(ui.ctx(), "Clôturer le ticket…"))
                                    .clicked()
                            {
                                self.addon.closing_form = Some(ClosingForm {
                                    ticket_id: tid,
                                    chosen_cause: 0,
                                    chosen_solution: 0,
                                    feedback: None,
                                });
                            }
                        } else {
                            dot(ui, colors.running);
                            ui.label("Chapitre terminé — Allez voir Laurent !");
                        }
                    }

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let toggle = |drawer: &mut Option<OverlayDrawer>, target: OverlayDrawer| {
                            *drawer = if *drawer == Some(target) {
                                None
                            } else {
                                Some(target)
                            };
                        };
                        if ui.button("⚙ Menu").clicked() {
                            toggle(&mut self.drawer, OverlayDrawer::PauseMenu);
                        }
                        if ui
                            .button("⇄ Exporter au Labo Kernos")
                            .on_hover_text(
                                "Enregistre la topologie réseau actuelle de Nordalis dans le dossier labos/ de Kernos",
                            )
                            .clicked()
                        {
                            match self.addon.export_lab_to_kernos() {
                                Ok(path) => {
                                    self.addon.toast = Some(format!(
                                        "Topologie exportée vers Kernos : {}",
                                        path.display()
                                    ));
                                }
                                Err(err) => self.addon.toast = Some(err),
                            }
                        }
                        if ui.button("★ Compétences").clicked() {
                            toggle(&mut self.drawer, OverlayDrawer::Competences);
                        }
                        if ui.button("▤ Classeur").clicked() {
                            toggle(&mut self.drawer, OverlayDrawer::Binder);
                        }
                        if ui.button("🎫 Tickets").clicked() {
                            toggle(&mut self.drawer, OverlayDrawer::Tickets);
                        }
                    });
                });
            });

        if let Some(toast) = self.addon.toast.clone() {
            Panel::top("toast-sio")
                .exact_size(30.0)
                .frame(
                    Frame::NONE
                        .fill(colors.selected)
                        .inner_margin(Margin::symmetric(12, 4)),
                )
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(&toast).small());
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.small_button("×").clicked() {
                                self.addon.toast = None;
                            }
                        });
                    });
                });
        }

        let mut return_to_title = false;
        if self.drawer.is_some() {
            Panel::right("tiroir-sio")
                .exact_size(390.0)
                .resizable(false)
                .frame(
                    Frame::NONE
                        .fill(colors.card)
                        .inner_margin(Margin::symmetric(12, 10)),
                )
                .show(ui, |ui| {
                    panels::show_drawer(ui, &mut self.addon, &mut self.drawer, &mut return_to_title);
                });
        }
        if return_to_title {
            self.screen = ScreenMode::Title;
            return;
        }

        if self.addon.dialogue.is_some() {
            Panel::bottom("dialogue-sio")
                .resizable(false)
                .frame(
                    Frame::NONE
                        .fill(colors.background)
                        .inner_margin(Margin::symmetric(14, 10)),
                )
                .show(ui, |ui| panels::show_dialogue_bar(ui, &mut self.addon));
        } else if let Some(ev) = &eval
            && !ev.checklist.is_empty()
        {
            Panel::bottom("checklist-sio")
                .exact_size(34.0)
                .frame(
                    Frame::NONE
                        .fill(colors.strip)
                        .inner_margin(Margin::symmetric(14, 4)),
                )
                .show(ui, |ui| {
                    ui.horizontal_centered(|ui| {
                        ui.label(RichText::new("État constaté :").font(theme::strong(13.0)));
                        for (label, ok) in &ev.checklist {
                            dot(ui, if *ok { colors.running } else { colors.muted });
                            ui.label(RichText::new(*label).small());
                            ui.add_space(6.0);
                        }
                    });
                });
        }

        let modal_open = self.addon.open_equipment.is_some()
            || self.addon.closing_form.is_some()
            || self.addon.last_summary.is_some()
            || self.addon.active_quiz.is_some()
            || self.addon.dialogue.is_some();

        if !modal_open && !ctx.egui_wants_keyboard_input() {
            let mut dx = 0.0f32;
            let mut dy = 0.0f32;
            ctx.input(|i| {
                if i.key_down(Key::ArrowUp) || i.key_down(Key::Z) || i.key_down(Key::W) {
                    dy -= 1.0;
                }
                if i.key_down(Key::ArrowDown) || i.key_down(Key::S) {
                    dy += 1.0;
                }
                if i.key_down(Key::ArrowLeft) || i.key_down(Key::Q) || i.key_down(Key::A) {
                    dx -= 1.0;
                }
                if i.key_down(Key::ArrowRight) || i.key_down(Key::D) {
                    dx += 1.0;
                }
            });
            if dx != 0.0 || dy != 0.0 {
                let dt = ctx.input(|i| i.stable_dt);
                self.addon.move_player(dx, dy, dt);
                ctx.request_repaint();
            }
            if ctx.input(|i| i.key_pressed(Key::E) || i.key_pressed(Key::Enter)) {
                self.eq_tab = EquipmentTab::Task;
                self.action_feedback = None;
                self.addon.interact_nearest();
            }
            if ctx.input(|i| i.key_pressed(Key::Escape)) && self.drawer.is_some() {
                self.drawer = None;
            }
        }

        CentralPanel::no_frame()
            .frame(Frame::NONE.fill(colors.background))
            .show(ui, |ui| {
                if let Some(ev) = pixel_canvas::show(ui, &self.addon, self.show_touch_pad)
                    && !modal_open
                {
                    match ev {
                        CanvasEvent::ClickedTarget(InteractTarget::Equipment(eq)) => {
                            self.eq_tab = EquipmentTab::Task;
                            self.action_feedback = None;
                            self.addon.interact_equipment(eq);
                        }
                        CanvasEvent::ClickedTarget(InteractTarget::Npc(npc)) => {
                            self.addon.interact_npc(npc);
                        }
                        CanvasEvent::MoveStep(dx, dy) => {
                            let dt = ctx.input(|i| i.stable_dt).max(0.016);
                            self.addon.move_player(dx, dy, dt);
                            ctx.request_repaint();
                        }
                        CanvasEvent::Interact => {
                            self.eq_tab = EquipmentTab::Task;
                            self.action_feedback = None;
                            self.addon.interact_nearest();
                        }
                    }
                }
            });

        if let Some(eq) = self.addon.open_equipment {
            let open_binder = panels::equipment_modal(
                &ctx,
                &mut self.addon,
                eq,
                &mut self.eq_tab,
                &mut self.action_feedback,
            );
            if open_binder {
                self.drawer = Some(OverlayDrawer::Binder);
            }
        }
        panels::closing_modal(&ctx, &mut self.addon);
        panels::summary_modal(&ctx, &mut self.addon);
        panels::quiz_modal(&ctx, &mut self.addon);
    }
}

impl eframe::App for SioApp {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        match self.screen {
            ScreenMode::Title => self.show_title(ui),
            ScreenMode::NewCharacter(slot) => self.show_character_creation(ui, slot),
            ScreenMode::Credits => self.show_credits(ui),
            ScreenMode::Playing => self.show_playing(ui),
        }
    }
}

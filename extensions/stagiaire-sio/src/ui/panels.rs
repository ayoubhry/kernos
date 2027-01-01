//! Fenêtres d'équipement (onglets Tâche & Console), dialogues à portraits,
//! file GLPI, classeur à 3 niveaux, compétences BTS SIO et quiz de grade.

use eframe::egui::{
    self, Align, Color32, ComboBox, FontId, Frame, Id, Key, Label, Layout, Margin, Modal, RichText,
    ScrollArea, Sense, Stroke, TextEdit, TextStyle, Ui, vec2,
};
use vmm_lab::Kind;

use super::pixel_canvas::{paint_player_preview, paint_portrait};
use crate::engine::{
    BtsBloc, DisplaySource, Ending, EquipmentId, HelpUsed, InfraState, LedState, Priority,
    SioAddon, TICKETS, TaskAction, equipment_spot, infra, npc_spot, quiz_for_promotion, ticket_def,
};
use crate::theme::{self, TERMINAL_BG, card, danger_button, dot, palette, primary_button};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EquipmentTab {
    Task,
    Console,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverlayDrawer {
    Tickets,
    Binder,
    Competences,
    PauseMenu,
}

pub fn equipment_modal(
    ctx: &egui::Context,
    addon: &mut SioAddon,
    eq: EquipmentId,
    tab: &mut EquipmentTab,
    action_feedback: &mut Option<String>,
) -> bool {
    let spot = equipment_spot(eq);
    if !spot.has_console && *tab == EquipmentTab::Console {
        *tab = EquipmentTab::Task;
    }

    let mut open_binder_requested = false;
    let mut keep_open = true;

    let frame = Frame::window(&ctx.global_style()).inner_margin(18);
    let modal = Modal::new(Id::unique(("equipement-sio", spot.name)))
        .frame(frame)
        .show(ctx, |ui| {
            let colors = palette(ui.ctx());
            ui.set_width(740.0);

            ui.horizontal(|ui| {
                let led_col = match addon.live_infra.equipment_led(eq) {
                    LedState::Ok => colors.running,
                    LedState::Warn => colors.paused,
                    LedState::Alert => colors.danger,
                };
                dot(ui, led_col);
                ui.label(RichText::new(spot.name).font(theme::strong(18.0)));
                ui.label(
                    RichText::new(format!("— {} ({})", spot.subtitle, spot.room.name()))
                        .color(colors.muted),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.button("Fermer (Échap)").clicked() {
                        keep_open = false;
                    }
                });
            });
            ui.add_space(6.0);

            ui.horizontal(|ui| {
                ui.selectable_value(tab, EquipmentTab::Task, "  Tâche  ");
                if spot.has_console {
                    ui.selectable_value(tab, EquipmentTab::Console, "  Console  ");
                } else {
                    ui.add_enabled_ui(false, |ui| {
                        let _ = ui.button("  Console (aucune)  ");
                    });
                }
            });
            ui.separator();

            if let Some(msg) = action_feedback.as_ref() {
                Frame::NONE
                    .fill(colors.accent.gamma_multiply(0.14))
                    .corner_radius(6)
                    .inner_margin(Margin::symmetric(10, 6))
                    .show(ui, |ui| {
                        ui.label(RichText::new(msg).color(colors.text));
                    });
                ui.add_space(4.0);
            }

            match *tab {
                EquipmentTab::Task => {
                    ScrollArea::vertical()
                        .max_height(410.0)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            if let Some(act) =
                                show_task_tab(ui, addon, eq, &mut open_binder_requested)
                            {
                                *action_feedback = Some(addon.apply_task_action(act));
                            }
                        });
                }
                EquipmentTab::Console => {
                    show_console_tab(ui, addon, eq, action_feedback);
                }
            }
        });

    if modal.should_close() || !keep_open || open_binder_requested {
        addon.open_equipment = None;
        *action_feedback = None;
    }
    open_binder_requested
}

fn show_task_tab(
    ui: &mut Ui,
    addon: &SioAddon,
    eq: EquipmentId,
    open_binder: &mut bool,
) -> Option<TaskAction> {
    let colors = palette(ui.ctx());
    let infra = &addon.live_infra;
    let mut chosen = None;

    match eq {
        EquipmentId::PcAccueil
        | EquipmentId::TonPc
        | EquipmentId::PcJulie
        | EquipmentId::PcMarc
        | EquipmentId::PcReunion => {
            let host = InfraState::workstation_key(eq).unwrap_or("PC");
            let sw_port: u8 = match eq {
                EquipmentId::PcAccueil => 1,
                EquipmentId::TonPc => 2,
                EquipmentId::PcJulie => 3,
                EquipmentId::PcMarc => 4,
                _ => 5,
            };
            if let Some(ws) = infra.workstations.get(host) {
                card(ui, |ui| {
                    ui.label(
                        RichText::new("État physique & système du poste").font(theme::strong(14.5)),
                    );
                    ui.label(format!(
                        "• Câble réseau RJ45 : {}",
                        if ws.cable_plugged {
                            "Branché (porteuse active)"
                        } else {
                            "DÉBRANCHÉ (Média déconnecté)"
                        }
                    ));
                    ui.label(format!(
                        "• Confinement sécurité : {}",
                        if ws.isolated_from_network {
                            "ISOLÉ DU RÉSEAU"
                        } else {
                            "Connecté au LAN"
                        }
                    ));
                    if host == "PC-REUNION" {
                        ui.label(format!("• Affichage écran mural : {}", ws.display_source.label()));
                    }
                    ui.label(format!(
                        "• Service Spouleur : {}{}",
                        if ws.spooler_running { "Démarré" } else { "Arrêté" },
                        if ws.print_queue_stuck {
                            " (1 document corrompu bloque la file !)"
                        } else {
                            ""
                        }
                    ));
                    ui.label(format!(
                        "• Agent GLPI : {}",
                        if ws.glpi_agent_running {
                            "En marche (4 RUNNING)"
                        } else {
                            "ARRÊTÉ"
                        }
                    ));
                    if let Some(u) = &ws.stuck_session_user {
                        ui.label(
                            RichText::new(format!(
                                "• Session arrière-plan bloquée : {u} (tente d'anciens identifiants AD !)"
                            ))
                            .color(colors.paused),
                        );
                    }
                    if let Some(mal) = &ws.malware_process {
                        ui.label(
                            RichText::new(format!(
                                "• ALERTE PROCESSUS : {mal} (PID 4812 — CPU 97%, flux -> 185.220.101.42)"
                            ))
                            .color(colors.danger),
                        );
                    }
                });

                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .button(if ws.cable_plugged {
                            "Débrancher le câble RJ45"
                        } else {
                            "Rebrancher le câble RJ45"
                        })
                        .clicked()
                    {
                        chosen = Some(TaskAction::ToggleCable(host, sw_port));
                    }
                    if ui
                        .button(if ws.isolated_from_network {
                            "Reconnecter au réseau"
                        } else {
                            "Isoler le poste du réseau (Confinement)"
                        })
                        .clicked()
                    {
                        chosen = Some(TaskAction::ToggleIsolate(host));
                    }
                    if ws.stuck_session_user.is_some()
                        && ui.button("Fermer la session bloquée (logoff)").clicked()
                    {
                        chosen = Some(TaskAction::CloseStuckSession(host));
                    }
                    if (ws.print_queue_stuck || !ws.spooler_running)
                        && ui.button("Purger la file & redémarrer le Spouleur").clicked()
                    {
                        chosen = Some(TaskAction::PurgeAndRestartSpooler(host));
                    }
                    if !ws.glpi_agent_running && ui.button("Démarrer l'agent GLPI").clicked() {
                        chosen = Some(TaskAction::StartGlpiAgent(host));
                    }
                    if ui.button("Rafraîchir les GPO (gpupdate /force)").clicked() {
                        chosen = Some(TaskAction::RunGpUpdate(host));
                    }
                });
            }

            if eq == EquipmentId::TonPc {
                ui.add_space(8.0);
                card(ui, |ui| {
                    ui.label(
                        RichText::new("Console Messagerie & Signalements Phishing")
                            .font(theme::strong(14.5)),
                    );
                    if infra.mails.is_empty() {
                        ui.label(
                            RichText::new("Aucun courriel suspect en attente d'analyse.")
                                .color(colors.muted),
                        );
                    }
                    for mail in &infra.mails {
                        ui.label(RichText::new(&mail.subject).font(theme::strong(14.0)));
                        ui.monospace(format!("From (affiché) : {}", mail.from_display));
                        ui.monospace(format!("Return-Path    : {}", mail.return_path));
                        ui.monospace(format!("Authentif.     : {}", mail.spf_dkim));
                        ui.monospace(format!("Lien cible     : {}", mail.link_url));
                        ui.label(&mail.body);
                        if mail.quarantined {
                            ui.label(
                                RichText::new("Statut : EN QUARANTAINE & EXPÉDITEUR BLOQUÉ")
                                    .color(colors.running),
                            );
                        } else if ui
                            .add(primary_button(
                                ui.ctx(),
                                "Mettre en quarantaine & bloquer n0rdalis-sec.ru",
                            ))
                            .clicked()
                        {
                            chosen = Some(TaskAction::QuarantinePhishingMail);
                        }
                    }
                });
            }
        }

        EquipmentId::ImprimanteAccueil | EquipmentId::ImprimanteReseau => {
            card(ui, |ui| {
                ui.label(RichText::new("Diagnostic physique de l'imprimante").font(theme::strong(14.5)));
                ui.label("• Alimentation : Allumée | Papier A4 : 85% | Toner : 64%");
                let stuck = infra
                    .workstations
                    .get("PC-ACCUEIL")
                    .is_some_and(|w| w.print_queue_stuck || !w.spooler_running);
                if stuck {
                    ui.label(
                        RichText::new("• Le blocage se situe dans le service Spouleur de PC-ACCUEIL.")
                            .color(colors.paused),
                    );
                } else {
                    ui.label(RichText::new("• Prête à imprimer.").color(colors.running));
                }
            });
        }

        EquipmentId::BorneWifi => {
            card(ui, |ui| {
                ui.label(RichText::new("Borne Wi-Fi AP-WIFI-01").font(theme::strong(14.5)));
                ui.label("• SSID Collaborateurs : Nordalis-Corp (WPA3-Enterprise)");
                ui.label("• SSID Invités : Nordalis-Guest (Isolé du LAN)");
            });
        }

        EquipmentId::TelephoneIt => {
            card(ui, |ui| {
                ui.label(RichText::new("Combiné IP du Support").font(theme::strong(14.5)));
                ui.label("• Poste 4010 — Règle : ne jamais donner de mot de passe par téléphone.");
            });
        }

        EquipmentId::ClasseurProcedures => {
            card(ui, |ui| {
                ui.label(RichText::new("Classeur de procédures Nordalis & Fiches BTS").font(theme::strong(14.5)));
                if ui
                    .add(primary_button(ui.ctx(), "Ouvrir le Classeur de procédures"))
                    .clicked()
                {
                    *open_binder = true;
                }
            });
        }

        EquipmentId::EcranReunion => {
            let current = infra
                .workstations
                .get("PC-REUNION")
                .map_or(DisplaySource::Hdmi1, |w| w.display_source);
            card(ui, |ui| {
                ui.label(RichText::new("Écran mural 75\" — Salle de réunion").font(theme::strong(14.5)));
                ui.label("• Câble branché au dos : Port HDMI 1 (relié à PC-REUNION)");
                ui.label(format!("• Source active : {}", current.label()));
                ui.horizontal(|ui| {
                    if ui.button("Sélectionner HDMI 1").clicked() {
                        chosen = Some(TaskAction::SwitchDisplaySource(DisplaySource::Hdmi1));
                    }
                    if ui.button("Sélectionner DisplayPort").clicked() {
                        chosen = Some(TaskAction::SwitchDisplaySource(DisplaySource::DisplayPort));
                    }
                });
            });
        }

        EquipmentId::PriseReseauReunion => {
            let plugged = infra
                .workstations
                .get("PC-REUNION")
                .is_none_or(|w| w.cable_plugged);
            card(ui, |ui| {
                ui.label(RichText::new("Prise murale RJ45 #B5").font(theme::strong(14.5)));
                ui.label(format!(
                    "• État : {}",
                    if plugged { "Cordon branché" } else { "DÉBRANCHÉ au sol" }
                ));
                if ui
                    .button(if plugged {
                        "Débrancher le cordon"
                    } else {
                        "Rebrancher le cordon RJ45"
                    })
                    .clicked()
                {
                    chosen = Some(TaskAction::ToggleCable("PC-REUNION", 5));
                }
            });
        }

        EquipmentId::BaieBrassage => {
            card(ui, |ui| {
                ui.label(RichText::new("Panneau de brassage -> SW-COEUR").font(theme::strong(14.5)));
                for p in &infra.patch.ports {
                    ui.horizontal(|ui| {
                        let col = if p.rogue_device.is_some() {
                            colors.danger
                        } else if p.patched {
                            colors.running
                        } else {
                            colors.muted
                        };
                        dot(ui, col);
                        ui.label(format!(
                            "{} -> Fa0/{} [{}]{}",
                            p.label,
                            p.sw_port + 1,
                            if p.patched { "Brassé" } else { "Débrassé" },
                            if p.port_security_8021x { " · 802.1X" } else { "" }
                        ));
                        if let Some(rogue) = &p.rogue_device {
                            ui.label(RichText::new(format!("⚠ {rogue}")).color(colors.danger));
                        }
                    });
                }
                ui.horizontal_wrapped(|ui| {
                    if infra
                        .workstations
                        .get("PC-REUNION")
                        .is_some_and(|w| !w.cable_plugged)
                        && ui.button("Rebrasser B5 (Salle de réunion -> Fa0/6)").clicked()
                    {
                        chosen = Some(TaskAction::ToggleCable("PC-REUNION", 5));
                    }
                    if infra.patch.ports.iter().any(|p| p.rogue_device.is_some())
                        && ui
                            .add(primary_button(
                                ui.ctx(),
                                "Débrancher le boîtier pirate & activer 802.1X sur Fa0/8",
                            ))
                            .clicked()
                    {
                        chosen = Some(TaskAction::RemoveRogueDeviceAndEnable8021x);
                    }
                });
            });
        }

        EquipmentId::Onduleur => {
            card(ui, |ui| {
                ui.label(RichText::new("Onduleur APC Smart-UPS 1500VA").font(theme::strong(14.5)));
                ui.label("• Secteur : 230 V OK — Batterie : 100% (42 min d'autonomie)");
            });
        }

        EquipmentId::SrvAd01 => {
            card(ui, |ui| {
                ui.label(
                    RichText::new("Active Directory, GPO, DNS & DHCP (nordalis.lan)")
                        .font(theme::strong(14.5)),
                );
                for u in &infra.ad.users {
                    ui.horizontal_wrapped(|ui| {
                        let col = if u.login == "adm_support" && u.enabled {
                            colors.danger
                        } else if u.locked || !u.enabled {
                            colors.paused
                        } else {
                            colors.running
                        };
                        dot(ui, col);
                        ui.monospace(format!(
                            "{:<12} ({}) [{}]",
                            u.login,
                            u.ou,
                            u.groups.join(", ")
                        ));
                        if u.locked && ui.small_button("Déverrouiller").clicked() {
                            chosen = Some(TaskAction::UnlockAdUser(u.login.clone()));
                        }
                        if (u.login == "m.dupuis" || u.login == "j.martin")
                            && ui.small_button("Mdp temp + changement forcé").clicked()
                        {
                            chosen = Some(TaskAction::ResetTempPasswordAndForceChange(
                                u.login.clone(),
                            ));
                        }
                    });
                }
                ui.horizontal_wrapped(|ui| {
                    if infra.user("t.bernard").is_none()
                        && ui
                            .button("Créer t.bernard (OU=Commercial, GRP_Commercial)")
                            .clicked()
                    {
                        chosen = Some(TaskAction::CreateNewArrivalThomas);
                    }
                    if infra.ad.dhcp_pool_exhausted
                        && ui.button("Étendre la plage DHCP VLAN 30 saturée").clicked()
                    {
                        chosen = Some(TaskAction::ExpandDhcpScope30);
                    }
                    if infra
                        .ad
                        .gpos
                        .iter()
                        .any(|g| g.name == "GPO_Lecteur_Compta" && g.linked_ous.is_empty())
                        && ui.button("Lier GPO_Lecteur_Compta à OU=Comptabilite").clicked()
                    {
                        chosen = Some(TaskAction::LinkComptaGpo);
                    }
                    if ui.button("Activer MFA & verrouillage anti-force brute").clicked() {
                        chosen = Some(TaskAction::EnableDomainMfaAndLockout);
                    }
                    if infra.user("adm_support").is_some_and(|u| u.enabled)
                        && ui
                            .add(danger_button(ui.ctx(), "Révoquer & désactiver adm_support"))
                            .clicked()
                    {
                        chosen = Some(TaskAction::RevokeRogueAdminSupport);
                    }
                    if infra.user("c.leroy").is_some_and(|u| {
                        u.groups.iter().any(|g| g == "GRP_Admins_Domaine")
                    }) && ui.button("Nettoyer le compte compromis c.leroy").clicked()
                    {
                        chosen = Some(TaskAction::CleanCompromisedCamille);
                    }
                });
            });
            ui.add_space(6.0);
            card(ui, |ui| {
                ui.label(RichText::new("Derniers journaux Sécurité Windows").font(theme::strong(14.0)));
                for ev in infra.ad.events.iter().rev().take(5) {
                    ui.monospace(format!("[{}] ID {} — {}", ev.time, ev.id, ev.message));
                }
            });
        }

        EquipmentId::SrvFichiers => {
            card(ui, |ui| {
                ui.label(RichText::new("Partages SMB & Sécurité NTFS").font(theme::strong(14.5)));
                for s in &infra.shares {
                    ui.label(format!("• Partage : \\\\SRV-FICHIERS\\{} ({})", s.name, s.path));
                    ui.label(format!("• Partage SMB : {}", s.share_groups.join(", ")));
                    ui.label(format!("• Sécurité NTFS : {}", s.ntfs_groups.join(", ")));
                    if s.encrypted_by_ransomware {
                        ui.label(
                            RichText::new("• CRITIQUE : Fichiers chiffrés (.nordlock) ! Restaurez sur SRV-BACKUP.")
                                .color(colors.danger),
                        );
                    } else if let Some(f) = &s.missing_file {
                        ui.label(
                            RichText::new(format!("• Fichier manquant : {f}")).color(colors.paused),
                        );
                    }
                    if !s.ntfs_groups.iter().any(|g| g == "GRP_Compta")
                        && ui
                            .button("Accorder droits NTFS Modification à GRP_Compta")
                            .clicked()
                    {
                        chosen = Some(TaskAction::GrantNtfsComptaGroup);
                    }
                }
            });
        }

        EquipmentId::SrvLinux => {
            card(ui, |ui| {
                ui.label(RichText::new("Serveur Debian (SRV-LINUX)").font(theme::strong(14.5)));
                ui.label(format!(
                    "• Partition /var : {}% occupés{}",
                    infra.linux.var_usage_percent,
                    if infra.linux.huge_log_present {
                        " (/var/log/syslog.1 = 19,4 Go !)"
                    } else {
                        ""
                    }
                ));
                ui.label(format!(
                    "• Service Nginx : {}",
                    if infra.linux.nginx_running {
                        "active (running)"
                    } else {
                        "FAILED (No space left on device)"
                    }
                ));
                if infra.linux.rogue_exfil_daemon {
                    ui.label(
                        RichText::new("• ALERTE SOCKET : syncd (PID 6612) -> 185.220.101.42:443")
                            .color(colors.danger),
                    );
                }
                ui.horizontal_wrapped(|ui| {
                    if (infra.linux.huge_log_present || !infra.linux.nginx_running)
                        && ui.button("Exécuter logrotate & redémarrer Nginx").clicked()
                    {
                        chosen = Some(TaskAction::RotateLogsAndRestartNginx);
                    }
                    if infra.linux.rogue_exfil_daemon
                        && ui
                            .add(danger_button(ui.ctx(), "Tuer syncd (PID 6612)"))
                            .clicked()
                    {
                        chosen = Some(TaskAction::KillLinuxExfilDaemon);
                    }
                });
            });
        }

        EquipmentId::SrvBackup => {
            card(ui, |ui| {
                ui.label(RichText::new("Baie de sauvegarde 3-2-1 (SRV-BACKUP)").font(theme::strong(14.5)));
                for snap in &infra.backup.snapshots {
                    ui.horizontal_wrapped(|ui| {
                        dot(ui, if snap.clean { colors.running } else { colors.danger });
                        ui.monospace(format!(
                            "{} — {} [{}]{}",
                            snap.id,
                            snap.date,
                            snap.target,
                            if snap.immutable_offsite { " · Immuable 3-2-1" } else { "" }
                        ));
                        if ui.small_button(format!("Restaurer {}", snap.id)).clicked() {
                            chosen = Some(TaskAction::RestoreFullVolume(snap.id.clone()));
                        }
                    });
                }
                if infra.shares.iter().any(|s| s.missing_file.is_some())
                    && ui
                        .add(primary_button(
                            ui.ctx(),
                            "Restaurer Bilan_Compta_2026.xlsx (SNAP-J-1-22H00)",
                        ))
                        .clicked()
                {
                    chosen = Some(TaskAction::RestoreDeletedFileJ1);
                }
            });
        }

        EquipmentId::SwCoeur => {
            card(ui, |ui| {
                ui.label(RichText::new("Ports de SW-COEUR (8 ports)").font(theme::strong(14.5)));
                if let Some(dev) = infra.lab.topology.device(infra::DEV_SW_COEUR)
                    && let Kind::Switch(sw) = &dev.kind
                {
                    let labels = [
                        "Trunk RTR-NORDALIS",
                        "PC-ACCUEIL (VLAN 10)",
                        "PC-IT (VLAN 10)",
                        "PC-JULIE (attendu VLAN 20)",
                        "PC-MARC (VLAN 30)",
                        "PC-REUNION (VLAN 10)",
                        "SRV-AD01 (VLAN 40)",
                        "Prise B8 Couloir",
                    ];
                    for (idx, p) in sw.ports.iter().enumerate() {
                        ui.horizontal(|ui| {
                            dot(ui, if p.enabled { colors.running } else { colors.danger });
                            let mode = if p.trunk {
                                "Trunk 802.1Q".into()
                            } else {
                                format!("Access VLAN {}", p.vlan)
                            };
                            ui.monospace(format!(
                                "Fa0/{} {:<26} : {:<10} | {}",
                                idx + 1,
                                labels[idx],
                                if p.enabled { "connected" } else { "disabled" },
                                mode
                            ));
                            if !p.enabled && idx < 7 && ui.small_button("Activer").clicked() {
                                chosen = Some(TaskAction::EnableSwitchPort(idx as u8));
                            }
                            if idx == 3 && p.vlan != 20 && ui.small_button("Mettre en VLAN 20").clicked() {
                                chosen = Some(TaskAction::SetSwitchPortVlan(3, 20));
                            }
                        });
                    }
                }
                if infra.patch.ports.iter().any(|p| p.rogue_device.is_some())
                    && ui.button("Bloquer Fa0/8 (Port-Security / 802.1X)").clicked()
                {
                    chosen = Some(TaskAction::RemoveRogueDeviceAndEnable8021x);
                }
            });
        }

        EquipmentId::RtrNordalis => {
            card(ui, |ui| {
                ui.label(RichText::new("Interfaces de RTR-NORDALIS").font(theme::strong(14.5)));
                if let Some(dev) = infra.lab.topology.device(infra::DEV_RTR_NORDALIS)
                    && let Kind::Router(rtr) = &dev.kind
                {
                    for iface in &rtr.interfaces {
                        ui.horizontal(|ui| {
                            dot(ui, if iface.enabled { colors.running } else { colors.danger });
                            let ip_txt = iface
                                .address
                                .map_or_else(|| "sans IP".into(), |a| a.to_string());
                            ui.monospace(format!(
                                "{:<10} : {:<18} [{}]",
                                iface.name(),
                                ip_txt,
                                if iface.enabled { "UP" } else { "SHUTDOWN" }
                            ));
                            if iface.sub == Some(30)
                                && !iface.enabled
                                && ui.small_button("Réactiver G0/0.30").clicked()
                            {
                                chosen = Some(TaskAction::EnableRouterSubInterface30);
                            }
                        });
                    }
                }
            });
        }

        EquipmentId::FwNordalis => {
            card(ui, |ui| {
                ui.label(RichText::new("Pare-feu périmétrique, DMZ & VPN WireGuard").font(theme::strong(14.5)));
                ui.label(format!(
                    "• Flux HTTPS -> SRV-WEB-DMZ (172.16.50.10:443) : {}",
                    if infra.firewall.dmz_https_open { "AUTORISÉ" } else { "BLOQUÉ" }
                ));
                ui.label(format!(
                    "• VPN WireGuard : Clé = {}, AllowedIPs = {}",
                    if infra.firewall.vpn_peer_key_ok { "Valide" } else { "INVALIDE" },
                    infra.firewall.vpn_allowed_ips
                ));
                ui.label(format!(
                    "• Filtrage IP 185.220.101.42 : {}",
                    if infra.firewall.exfil_ip_blocked { "BLOQUÉE" } else { "Non filtrée" }
                ));
                ui.horizontal_wrapped(|ui| {
                    if !infra.firewall.dmz_https_open
                        && ui.button("Autoriser HTTPS vers SRV-WEB-DMZ").clicked()
                    {
                        chosen = Some(TaskAction::AllowDmzHttps);
                    }
                    if (!infra.firewall.vpn_peer_key_ok
                        || infra.firewall.vpn_allowed_ips != "10.10.0.0/16")
                        && ui.button("Corriger clé & AllowedIPs VPN WireGuard").clicked()
                    {
                        chosen = Some(TaskAction::FixWireGuardVpn);
                    }
                    if !infra.firewall.exfil_ip_blocked
                        && ui
                            .add(danger_button(ui.ctx(), "Bloquer l'IP 185.220.101.42"))
                            .clicked()
                    {
                        chosen = Some(TaskAction::BlockMaliciousExfilIp);
                    }
                });
            });
        }
    }

    chosen
}

fn show_console_tab(
    ui: &mut Ui,
    addon: &mut SioAddon,
    eq: EquipmentId,
    action_feedback: &mut Option<String>,
) {
    let mut ran_command = false;
    Frame::NONE
        .fill(TERMINAL_BG)
        .corner_radius(8)
        .inner_margin(10)
        .show(ui, |ui| {
            ui.set_height(360.0);
            let Some((console, infra)) = addon.console_and_infra(eq) else {
                return;
            };
            let text_col = Color32::from_rgb(0xD5, 0xDB, 0xE1);
            let prompt_col = Color32::from_rgb(0x8F, 0xBE, 0xFF);
            let width = ui.available_width();
            let mut field_id = None;

            ui.spacing_mut().item_spacing = vec2(0.0, 2.0);
            ScrollArea::both()
                .auto_shrink(false)
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    for line in &console.lines {
                        ui.add(Label::new(RichText::new(line).monospace().color(text_col)).extend());
                    }
                    ui.horizontal(|ui| {
                        let prompt = console.prompt(infra);
                        ui.label(RichText::new(prompt).monospace().color(prompt_col));
                        let size = TextStyle::Monospace.resolve(ui.style()).size;
                        let field = TextEdit::singleline(&mut console.input)
                            .id_salt(("sio-cmd", eq))
                            .font(FontId::monospace(size))
                            .text_color(text_col)
                            .frame(Frame::NONE)
                            .margin(Margin::ZERO)
                            .lock_focus(true)
                            .desired_width((width - 140.0).max(120.0));
                        let response = ui.add(field);
                        field_id = Some(response.id);

                        let pressed = |key| ui.input(|i| i.key_pressed(key));
                        if response.has_focus() {
                            if pressed(Key::ArrowUp) {
                                console.recall(true);
                            }
                            if pressed(Key::ArrowDown) {
                                console.recall(false);
                            }
                        }
                        if console.input.contains('\t') {
                            console.input = console.input.replace('\t', "");
                            console.complete(infra);
                        }
                        if response.lost_focus() && pressed(Key::Enter) {
                            console.submit(infra);
                            ran_command = true;
                            response.request_focus();
                        }
                    });
                    let rest = ui.available_size().max(vec2(0.0, 12.0));
                    let (_, blank) = ui.allocate_exact_size(rest, Sense::click());
                    if let Some(id) = field_id.filter(|_| blank.clicked()) {
                        ui.memory_mut(|m| m.request_focus(id));
                    }
                });
        });

    if ran_command {
        if let Some(eval) = addon.refresh_evaluation() {
            if let Some(warn) = eval.nadia_warning {
                *action_feedback = Some(warn);
            } else if eval.technical_ok {
                *action_feedback = Some(
                    "État technique validé ! Cliquez sur « Clôturer le ticket » en haut pour rédiger le compte rendu."
                        .into(),
                );
            }
        }
        addon.autosave();
    }
}

pub fn show_dialogue_bar(ui: &mut Ui, addon: &mut SioAddon) {
    let Some(dlg) = addon.dialogue.clone() else {
        return;
    };
    let colors = palette(ui.ctx());
    Frame::NONE
        .fill(colors.card)
        .stroke(Stroke::new(1.5, colors.accent))
        .corner_radius(10)
        .inner_margin(14)
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                if let Some(npc) = dlg.portrait_npc {
                    let s = npc_spot(npc);
                    paint_portrait(ui, 68.0, s.skin_rgb, s.hair_rgb, s.shirt_rgb);
                } else if let Some(save) = addon.current_save() {
                    paint_player_preview(ui, 68.0, save.appearance);
                }
                ui.add_space(8.0);
                ui.vertical(|ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(&dlg.speaker).font(theme::strong(16.0)));
                        ui.label(RichText::new(format!("· {}", dlg.role)).color(colors.muted));
                    });
                    ui.add_space(3.0);
                    ui.add(
                        Label::new(
                            RichText::new(&dlg.text).size(14.5 * addon.config.text_scale),
                        )
                        .wrap(),
                    );
                    ui.add_space(6.0);
                    if dlg.is_phone_choice {
                        ui.horizontal_wrapped(|ui| {
                            if ui
                                .add(primary_button(
                                    ui.ctx(),
                                    "Refuser : demander un ticket officiel & vérifier l'identité",
                                ))
                                .clicked()
                            {
                                addon.apply_task_action(TaskAction::RefuseMaskedCaller);
                            }
                            if ui
                                .add(danger_button(
                                    ui.ctx(),
                                    "Donner le mot de passe pour ne pas froisser la Direction",
                                ))
                                .clicked()
                            {
                                addon.apply_task_action(TaskAction::GivePasswordToMaskedCaller);
                            }
                        });
                    } else if ui.button("Continuer (Espace / Entrée)").clicked()
                        || ui.input(|i| i.key_pressed(Key::Space) || i.key_pressed(Key::Enter))
                    {
                        addon.dialogue = None;
                    }
                });
            });
        });
}

pub fn show_drawer(
    ui: &mut Ui,
    addon: &mut SioAddon,
    drawer: &mut Option<OverlayDrawer>,
    return_to_title: &mut bool,
) {
    let Some(kind) = *drawer else {
        return;
    };
    let colors = palette(ui.ctx());

    ui.horizontal(|ui| {
        let title = match kind {
            OverlayDrawer::Tickets => "File d'attente GLPI & Rejeu",
            OverlayDrawer::Binder => "Classeur de procédures & Fiches BTS",
            OverlayDrawer::Competences => "Carnet de compétences BTS SIO SISR",
            OverlayDrawer::PauseMenu => "Menu & Sauvegarde",
        };
        ui.label(RichText::new(title).font(theme::strong(16.5)));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui.button("Fermer").clicked() {
                *drawer = None;
            }
        });
    });
    ui.separator();

    ScrollArea::vertical().show(ui, |ui| match kind {
        OverlayDrawer::Tickets => {
            let queue = addon.open_queue();
            let active_id = addon.current_save().and_then(|s| s.active_ticket);
            let completed: Vec<u8> = addon
                .current_save()
                .map(|s| s.completed_tickets.keys().copied().collect())
                .unwrap_or_default();

            ui.label(RichText::new("Tickets ouverts dans votre chapitre").font(theme::strong(14.5)));
            if queue.is_empty() {
                card(ui, |ui| {
                    ui.label(
                        RichText::new(
                            "Tous les tickets de ce chapitre sont résolus ! Allez voir Laurent dans son bureau (en bas à droite).",
                        )
                        .color(colors.running),
                    );
                });
            }
            let mut pick = None;
            for t in queue {
                let is_active = active_id == Some(t.id);
                card(ui, |ui| {
                    ui.horizontal(|ui| {
                        let p_col = match t.priority {
                            Priority::Critique => colors.danger,
                            Priority::Haute => colors.second,
                            Priority::Normale => colors.accent,
                            Priority::Basse => colors.muted,
                        };
                        dot(ui, p_col);
                        ui.label(
                            RichText::new(format!("#{} — {}", t.id, t.title))
                                .font(theme::strong(14.0)),
                        );
                    });
                    ui.label(
                        RichText::new(format!(
                            "Demandeur : {} · Priorité : {} · Délai : {} min",
                            t.requester,
                            t.priority.label(),
                            t.sla_minutes
                        ))
                        .small()
                        .color(colors.muted),
                    );
                    ui.label(t.description);
                    if is_active {
                        ui.label(RichText::new("● Ticket actuellement en cours").color(colors.accent));
                    } else if ui.button("Prendre en charge ce ticket").clicked() {
                        pick = Some(t.id);
                    }
                });
            }

            if !completed.is_empty() {
                ui.add_space(10.0);
                ui.label(RichText::new("Tickets terminés (Rejouables)").font(theme::strong(14.5)));
                for id in completed {
                    let t = ticket_def(id);
                    let score = addon
                        .current_save()
                        .and_then(|s| s.completed_tickets.get(&id))
                        .map_or(0, |s| s.total());
                    card(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(format!("#{id} — {} ({score}/100)", t.title));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui.small_button("Rejouer").clicked() {
                                    pick = Some(id);
                                }
                            });
                        });
                    });
                }
            }

            if let Some(id) = pick {
                addon.select_ticket(id);
            }
        }

        OverlayDrawer::Binder => {
            let exam = addon.current_save().is_some_and(|s| s.exam_mode);
            let active_id = addon.current_save().and_then(|s| s.active_ticket);
            let current_help = addon
                .current_save()
                .map_or(HelpUsed::None, |s| s.help_used_current);

            if exam {
                card(ui, |ui| {
                    ui.label(
                        RichText::new("Mode Examen actif : les indices du classeur sont verrouillés !")
                            .color(colors.paused),
                    );
                });
            } else if let Some(tid) = active_id {
                let t = ticket_def(tid);
                card(ui, |ui| {
                    ui.label(
                        RichText::new(format!("Procédure guidée — Ticket #{tid} : {}", t.title))
                            .font(theme::strong(14.5)),
                    );
                    if current_help >= HelpUsed::Hint {
                        ui.label(RichText::new("1. Indice :").font(theme::strong(13.5)));
                        ui.label(t.binder.hint);
                    } else if ui.button("Dévoiler Niveau 1 — Indice").clicked() {
                        addon.record_help_used(HelpUsed::Hint);
                    }

                    ui.add_space(4.0);
                    if current_help >= HelpUsed::Method {
                        ui.label(RichText::new("2. Méthode SISR :").font(theme::strong(13.5)));
                        ui.label(t.binder.method);
                    } else if ui.button("Dévoiler Niveau 2 — Méthode").clicked() {
                        addon.record_help_used(HelpUsed::Method);
                    }

                    ui.add_space(4.0);
                    if current_help >= HelpUsed::StepByStep {
                        ui.label(RichText::new("3. Pas à pas complet :").font(theme::strong(13.5)));
                        ui.label(t.binder.step_by_step);
                    } else if ui.button("Dévoiler Niveau 3 — Pas à pas").clicked() {
                        addon.record_help_used(HelpUsed::StepByStep);
                    }
                });
            }

            ui.add_space(10.0);
            ui.label(RichText::new("Fiches de cours BTS SIO SISR débloquées").font(theme::strong(14.5)));
            let done_ids: Vec<u8> = addon
                .current_save()
                .map(|s| s.completed_tickets.keys().copied().collect())
                .unwrap_or_default();
            if done_ids.is_empty() {
                ui.label(
                    RichText::new("Clôturez un ticket pour débloquer sa fiche de révision BTS SIO.")
                        .color(colors.muted),
                );
            }
            for id in done_ids {
                let sheet = &ticket_def(id).sheet;
                card(ui, |ui| {
                    ui.label(
                        RichText::new(format!("Fiche #{id} — {}", sheet.title))
                            .font(theme::strong(14.0)),
                    );
                    ui.label(RichText::new(sheet.bloc.code()).small().color(colors.accent));
                    ui.label(sheet.summary);
                    ui.monospace(sheet.key_commands);
                });
            }
        }

        OverlayDrawer::Competences => {
            let Some(save) = addon.current_save() else {
                return;
            };
            card(ui, |ui| {
                ui.label(
                    RichText::new(format!(
                        "{} — Grade : {} · Score : {} pts",
                        save.player_name,
                        save.chapter.short_grade(),
                        save.total_points()
                    ))
                    .font(theme::strong(14.5)),
                );
                ui.label(format!(
                    "Tickets validés : {} / {}",
                    save.completed_tickets.len(),
                    TICKETS.len()
                ));
                if !save.badges.is_empty() {
                    ui.label(format!(
                        "Badges : {}",
                        save.badges.iter().cloned().collect::<Vec<_>>().join(" · ")
                    ));
                }
            });

            for bloc in [
                BtsBloc::Bloc1Support,
                BtsBloc::Bloc2AdminSISR,
                BtsBloc::Bloc3Cybersecurite,
            ] {
                ui.add_space(8.0);
                ui.label(RichText::new(bloc.code()).font(theme::strong(14.0)));
                for t in TICKETS.iter().filter(|t| t.sheet.bloc == bloc) {
                    let ok = save.completed_tickets.contains_key(&t.id);
                    ui.horizontal(|ui| {
                        dot(ui, if ok { colors.running } else { colors.line });
                        ui.label(format!("#{} — {}", t.id, t.sheet.competence));
                    });
                }
            }
        }

        OverlayDrawer::PauseMenu => {
            card(ui, |ui| {
                ui.label(RichText::new("Confort & Réglages").font(theme::strong(14.5)));
                ui.horizontal(|ui| {
                    ui.label("Taille du texte :");
                    for (scale, label) in [(0.9, "Compact"), (1.0, "Normal"), (1.15, "Grand")] {
                        if ui
                            .selectable_label((addon.config.text_scale - scale).abs() < 0.03, label)
                            .clicked()
                        {
                            addon.config.text_scale = scale;
                            addon.save_config();
                        }
                    }
                });
                let is_dark = ui.ctx().theme() == egui::Theme::Dark;
                if ui
                    .button(if is_dark {
                        "Passer en thème clair"
                    } else {
                        "Passer en thème sombre"
                    })
                    .clicked()
                {
                    ui.ctx().set_theme(if is_dark {
                        egui::Theme::Light
                    } else {
                        egui::Theme::Dark
                    });
                }
            });
            ui.add_space(8.0);
            if ui.button("Enregistrer maintenant").clicked() {
                addon.autosave();
                addon.toast = Some("Partie sauvegardée.".into());
            }
            if ui.button("Retourner à l'écran titre").clicked() {
                addon.autosave();
                *drawer = None;
                *return_to_title = true;
            }
        }
    });
}

pub fn closing_modal(ctx: &egui::Context, addon: &mut SioAddon) {
    let Some(mut form) = addon.closing_form.clone() else {
        return;
    };
    let def = ticket_def(form.ticket_id);
    let mut close_window = false;
    let mut submitted = false;

    let frame = Frame::window(&ctx.global_style()).inner_margin(22);
    let modal = Modal::new(Id::unique("cloture-ticket-sio"))
        .frame(frame)
        .show(ctx, |ui| {
            let colors = palette(ui.ctx());
            ui.set_width(560.0);
            ui.label(
                RichText::new(format!("Clôture GLPI — Ticket #{} : {}", def.id, def.title))
                    .font(theme::strong(17.5)),
            );
            ui.add_space(10.0);

            ui.label(RichText::new("1. Cause racine de l'incident :").font(theme::strong(14.5)));
            ComboBox::from_id_salt("cause-cloture")
                .width(520.0)
                .selected_text(def.causes[form.chosen_cause])
                .show_ui(ui, |ui| {
                    for (i, c) in def.causes.iter().enumerate() {
                        ui.selectable_value(&mut form.chosen_cause, i, *c);
                    }
                });

            ui.add_space(8.0);
            ui.label(RichText::new("2. Solution mise en œuvre :").font(theme::strong(14.5)));
            ComboBox::from_id_salt("solution-cloture")
                .width(520.0)
                .selected_text(def.solutions[form.chosen_solution])
                .show_ui(ui, |ui| {
                    for (i, s) in def.solutions.iter().enumerate() {
                        ui.selectable_value(&mut form.chosen_solution, i, *s);
                    }
                });

            if let Some(err) = &form.feedback {
                ui.add_space(8.0);
                ui.label(RichText::new(err).color(colors.danger));
            }

            ui.add_space(14.0);
            ui.horizontal(|ui| {
                if ui
                    .add(primary_button(ui.ctx(), "Valider et clôturer le ticket"))
                    .clicked()
                {
                    submitted = true;
                }
                if ui.button("Annuler").clicked() {
                    close_window = true;
                }
            });
        });

    if close_window || modal.should_close() {
        addon.closing_form = None;
    } else if submitted {
        if let Err(err) =
            addon.submit_closing_report(form.ticket_id, form.chosen_cause, form.chosen_solution)
        {
            form.feedback = Some(err);
            addon.closing_form = Some(form);
        }
    } else {
        addon.closing_form = Some(form);
    }
}

pub fn summary_modal(ctx: &egui::Context, addon: &mut SioAddon) {
    let Some(summary) = addon.last_summary.clone() else {
        return;
    };
    let def = ticket_def(summary.ticket_id);
    let ending = addon.current_save().and_then(|s| s.ending);

    let frame = Frame::window(&ctx.global_style()).inner_margin(22);
    let modal = Modal::new(Id::unique("bilan-ticket-sio"))
        .frame(frame)
        .show(ctx, |ui| {
            let colors = palette(ui.ctx());
            ui.set_width(560.0);
            ui.label(
                RichText::new(format!(
                    "Ticket #{} clôturé — Score : {} / 100",
                    def.id,
                    summary.score.total()
                ))
                .font(theme::strong(18.0))
                .color(colors.running),
            );
            ui.label(format!(
                "Justesse : {}/40 · Sécurité : {}/25 · Méthode : {}/20 · Autonomie : {}/15",
                summary.score.accuracy,
                summary.score.security,
                summary.score.method,
                summary.score.autonomy
            ));
            ui.add_space(10.0);
            card(ui, |ui| {
                ui.label(
                    RichText::new(format!("Nouvelle fiche débloquée : {}", def.sheet.title))
                        .font(theme::strong(15.0)),
                );
                ui.label(RichText::new(def.sheet.bloc.code()).small().color(colors.accent));
                ui.label(def.sheet.summary);
                ui.monospace(def.sheet.key_commands);
            });

            if summary.ticket_id == 25
                && let Some(end) = ending
            {
                ui.add_space(10.0);
                card(ui, |ui| match end {
                    Ending::Mastered => {
                        ui.label(
                            RichText::new("FIN 1 — CRISE MAÎTRISÉE (CDI EXPERT SISR)")
                                .font(theme::strong(16.0))
                                .color(colors.running),
                        );
                        ui.label(
                            "Nordalis a repoussé le rançongiciel sans perte de données, restauré ses sauvegardes immuables et respecté ses obligations RGPD (CNIL 72h).",
                        );
                    }
                    Ending::CompromisedLessons => {
                        ui.label(
                            RichText::new("FIN 2 — REPRISE AVEC FUITE DE DONNÉES")
                                .font(theme::strong(16.0))
                                .color(colors.paused),
                        );
                        ui.label(
                            "Les serveurs ont redémarré, mais des fautes de sécurité commises plus tôt ont permis à l'attaquant d'exfiltrer des archives.",
                        );
                    }
                });
            }

            ui.add_space(12.0);
            if ui.add(primary_button(ui.ctx(), "Continuer")).clicked() {
                addon.last_summary = None;
            }
        });

    if modal.should_close() {
        addon.last_summary = None;
    }
}

pub fn quiz_modal(ctx: &egui::Context, addon: &mut SioAddon) {
    let Some(mut quiz) = addon.active_quiz.clone() else {
        return;
    };
    let questions = quiz_for_promotion(quiz.from_chapter);
    let q = &questions[quiz.index];
    let mut finish_promotion = false;
    let mut cancel = false;

    let frame = Frame::window(&ctx.global_style()).inner_margin(22);
    Modal::new(Id::unique("quiz-promotion-sio"))
        .frame(frame)
        .show(ctx, |ui| {
            let colors = palette(ui.ctx());
            ui.set_width(560.0);
            ui.label(
                RichText::new(format!(
                    "Entretien de passage de grade avec Laurent ({}/{})",
                    quiz.index + 1,
                    questions.len()
                ))
                .font(theme::strong(17.5)),
            );
            ui.add_space(8.0);
            ui.label(RichText::new(q.prompt).font(theme::strong(15.0)));
            ui.add_space(6.0);

            for (i, choice) in q.choices.iter().enumerate() {
                let selected = quiz.selected == Some(i);
                if ui.radio(selected, *choice).clicked() && quiz.feedback.is_none() {
                    quiz.selected = Some(i);
                }
            }

            if let Some((ok, text)) = &quiz.feedback {
                ui.add_space(8.0);
                ui.label(
                    RichText::new(text).color(if *ok { colors.running } else { colors.danger }),
                );
            }

            ui.add_space(12.0);
            ui.horizontal(|ui| {
                if quiz.feedback.is_none() {
                    if ui
                        .add_enabled(
                            quiz.selected.is_some(),
                            primary_button(ui.ctx(), "Valider la réponse"),
                        )
                        .clicked()
                        && let Some(sel) = quiz.selected
                    {
                        if sel == q.correct {
                            quiz.correct_count += 1;
                            quiz.feedback = Some((true, format!("Exact ! {}", q.explanation)));
                        } else {
                            quiz.feedback = Some((
                                false,
                                format!("Pas tout à fait : {}", q.explanation),
                            ));
                        }
                    }
                } else if quiz.index + 1 < questions.len() {
                    if ui
                        .add(primary_button(ui.ctx(), "Question suivante"))
                        .clicked()
                    {
                        quiz.index += 1;
                        quiz.selected = None;
                        quiz.feedback = None;
                    }
                } else if quiz.correct_count >= 2 {
                    if ui
                        .add(primary_button(ui.ctx(), "Valider la promotion !"))
                        .clicked()
                    {
                        finish_promotion = true;
                    }
                } else {
                    if ui.button("Réessayer le mini-quiz").clicked() {
                        quiz.index = 0;
                        quiz.selected = None;
                        quiz.feedback = None;
                        quiz.correct_count = 0;
                    }
                }
                if ui.button("Plus tard").clicked() {
                    cancel = true;
                }
            });
        });

    if cancel {
        addon.active_quiz = None;
    } else if finish_promotion {
        addon.complete_promotion();
    } else {
        addon.active_quiz = Some(quiz);
    }
}

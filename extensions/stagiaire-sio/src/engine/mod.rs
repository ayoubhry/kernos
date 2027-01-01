//! Moteur de jeu « Stagiaire SIO » : gestion des parties, déplacements, PNJ,
//! évaluation par état et export direct vers le dossier `labos/` de Kernos.

pub mod consoles;
pub mod infra;
pub mod tickets;
pub mod world;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use vmm_lab::{Kind, Range, Topology};

pub use consoles::EquipmentConsole;
pub use infra::{DisplaySource, InfraSnapshot, InfraState, LedState};
pub use tickets::{
    BtsBloc, Chapter, Priority, StateEvaluation, TICKETS, TicketDef, evaluate_ticket,
    inject_ticket_fault, quiz_for_promotion, ticket_def, tickets_for_chapter,
};
pub use world::{
    Direction, EQUIPMENTS, EquipmentId, EquipmentSpot, EquipmentSprite, InteractTarget, MAP_HEIGHT,
    MAP_WIDTH, NPCS, NpcId, RoomId, TILE_PX, Tile, WorldMap, equipment_spot, npc_spot,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AddonConfig {
    pub text_scale: f32,
    pub sound_enabled: bool,
    pub active_slot: usize,
}

impl Default for AddonConfig {
    fn default() -> Self {
        Self {
            text_scale: 1.0,
            sound_enabled: true,
            active_slot: 0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Appearance {
    pub skin: u8,
    pub hair: u8,
    pub outfit: u8,
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            skin: 0,
            hair: 0,
            outfit: 0,
        }
    }
}

impl Appearance {
    pub const SKINS: [(&str, [u8; 3]); 4] = [
        ("Clair", [0xF5, 0xCE, 0xB0]),
        ("Hâlé", [0xDF, 0xA8, 0x82]),
        ("Ambré", [0xB9, 0x7D, 0x56]),
        ("Ébène", [0x75, 0x4A, 0x32]),
    ];

    pub const HAIRS: [(&str, [u8; 3]); 4] = [
        ("Brun", [0x2A, 0x1E, 0x17]),
        ("Châtain", [0x7A, 0x49, 0x28]),
        ("Blond", [0xD4, 0xA4, 0x4A]),
        ("Bleu nuit", [0x1D, 0x2F, 0x5E]),
    ];

    pub const OUTFITS: [(&str, [u8; 3]); 4] = [
        ("Bleu Kernos", [0x1E, 0x6B, 0xE6]),
        ("Vert SysAdmin", [0x26, 0x8C, 0x58]),
        ("Pourpre Cyber", [0x6F, 0x3F, 0xB5]),
        ("Ardoise Pro", [0x36, 0x45, 0x59]),
    ];

    pub fn skin_rgb(self) -> [u8; 3] {
        Self::SKINS[usize::from(self.skin) % Self::SKINS.len()].1
    }

    pub fn hair_rgb(self) -> [u8; 3] {
        Self::HAIRS[usize::from(self.hair) % Self::HAIRS.len()].1
    }

    pub fn outfit_rgb(self) -> [u8; 3] {
        Self::OUTFITS[usize::from(self.outfit) % Self::OUTFITS.len()].1
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum HelpUsed {
    None = 0,
    Hint = 1,
    Method = 2,
    StepByStep = 3,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TicketScore {
    pub accuracy: u8,
    pub security: u8,
    pub method: u8,
    pub autonomy: u8,
}

impl TicketScore {
    pub fn total(self) -> u8 {
        self.accuracy + self.security + self.method + self.autonomy
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Ending {
    Mastered,
    CompromisedLessons,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SaveData {
    pub player_name: String,
    pub appearance: Appearance,
    pub chapter: Chapter,
    pub exam_mode: bool,
    pub player_x: f32,
    pub player_y: f32,
    pub facing: Direction,
    pub active_ticket: Option<u8>,
    pub completed_tickets: BTreeMap<u8, TicketScore>,
    pub help_used_current: HelpUsed,
    pub had_security_fault_current: bool,
    pub total_security_faults: u8,
    pub masked_call_gave_password: Option<bool>,
    pub badges: BTreeSet<String>,
    pub ending: Option<Ending>,
    pub infra: InfraSnapshot,
}

impl SaveData {
    pub fn new(player_name: String, appearance: Appearance, exam_mode: bool) -> Self {
        let mut infra = InfraState::healthy_baseline();
        inject_ticket_fault(1, &mut infra, false);
        Self {
            player_name: if player_name.trim().is_empty() {
                "Alex".into()
            } else {
                player_name.trim().to_owned()
            },
            appearance,
            chapter: Chapter::Stagiaire,
            exam_mode,
            player_x: 21.5,
            player_y: 25.0,
            facing: Direction::Up,
            active_ticket: Some(1),
            completed_tickets: BTreeMap::new(),
            help_used_current: HelpUsed::None,
            had_security_fault_current: false,
            total_security_faults: 0,
            masked_call_gave_password: None,
            badges: BTreeSet::new(),
            ending: None,
            infra: infra.to_snapshot(),
        }
    }

    pub fn total_points(&self) -> u32 {
        self.completed_tickets
            .values()
            .map(|s| u32::from(s.total()))
            .sum()
    }
}

#[derive(Debug, Clone)]
pub enum TaskAction {
    ToggleCable(&'static str, u8),
    ToggleIsolate(&'static str),
    SwitchDisplaySource(DisplaySource),
    CloseStuckSession(&'static str),
    PurgeAndRestartSpooler(&'static str),
    StartGlpiAgent(&'static str),
    RunGpUpdate(&'static str),
    QuarantinePhishingMail,
    RefuseMaskedCaller,
    GivePasswordToMaskedCaller,
    UnlockAdUser(String),
    ResetTempPasswordAndForceChange(String),
    CreateNewArrivalThomas,
    EnableDomainMfaAndLockout,
    LinkComptaGpo,
    ExpandDhcpScope30,
    RevokeRogueAdminSupport,
    CleanCompromisedCamille,
    GrantNtfsComptaGroup,
    RotateLogsAndRestartNginx,
    KillLinuxExfilDaemon,
    EnableSwitchPort(u8),
    SetSwitchPortVlan(u8, u16),
    RemoveRogueDeviceAndEnable8021x,
    EnableRouterSubInterface30,
    AllowDmzHttps,
    FixWireGuardVpn,
    BlockMaliciousExfilIp,
    RestoreDeletedFileJ1,
    RestoreFullVolume(String),
}

#[derive(Debug, Clone)]
pub struct DialogueBox {
    pub speaker: String,
    pub role: String,
    pub portrait_npc: Option<NpcId>,
    pub text: String,
    pub is_phone_choice: bool,
}

#[derive(Debug, Clone)]
pub struct ActiveQuiz {
    pub from_chapter: Chapter,
    pub index: usize,
    pub selected: Option<usize>,
    pub feedback: Option<(bool, String)>,
    pub correct_count: usize,
}

#[derive(Debug, Clone)]
pub struct ClosingForm {
    pub ticket_id: u8,
    pub chosen_cause: usize,
    pub chosen_solution: usize,
    pub feedback: Option<String>,
}

#[derive(Debug, Clone)]
pub struct TicketSummary {
    pub ticket_id: u8,
    pub score: TicketScore,
}

/// Format exact d'un fichier `.toml` de Labo réseau Kernos (`labos/*.toml`).
#[derive(Serialize)]
struct KernosStoredLab<'a> {
    name: &'a str,
    topology: &'a Topology,
}

pub struct SioAddon {
    save_dir: PathBuf,
    pub kernos_data: Option<PathBuf>,
    pub config: AddonConfig,
    pub slots: [Option<SaveData>; 3],
    pub map: WorldMap,
    pub live_infra: InfraState,
    pub consoles: BTreeMap<String, EquipmentConsole>,
    pub walk_phase: f32,
    pub dialogue: Option<DialogueBox>,
    pub open_equipment: Option<EquipmentId>,
    pub closing_form: Option<ClosingForm>,
    pub last_summary: Option<TicketSummary>,
    pub active_quiz: Option<ActiveQuiz>,
    pub last_nadia_tip: Option<String>,
    pub toast: Option<String>,
}

impl SioAddon {
    pub fn open(save_dir: PathBuf, kernos_data: Option<PathBuf>) -> Self {
        let config: AddonConfig = fs::read_to_string(save_dir.join("reglages.toml"))
            .ok()
            .and_then(|t| toml::from_str(&t).ok())
            .unwrap_or_default();

        let mut slots: [Option<SaveData>; 3] = [None, None, None];
        for (i, slot) in slots.iter_mut().enumerate() {
            let path = save_dir.join(format!("partie-{}.toml", i + 1));
            if let Ok(text) = fs::read_to_string(path) {
                *slot = toml::from_str(&text).ok();
            }
        }

        let active = config.active_slot.min(2);
        let live_infra = slots[active]
            .as_ref()
            .map_or_else(InfraState::healthy_baseline, |s| {
                InfraState::from_snapshot(s.infra.clone())
            });

        Self {
            save_dir,
            kernos_data,
            config,
            slots,
            map: WorldMap::build(),
            live_infra,
            consoles: BTreeMap::new(),
            walk_phase: 0.0,
            dialogue: None,
            open_equipment: None,
            closing_form: None,
            last_summary: None,
            active_quiz: None,
            last_nadia_tip: None,
            toast: None,
        }
    }

    pub fn save_config(&self) {
        if let Ok(text) = toml::to_string_pretty(&self.config) {
            let _ = fs::create_dir_all(&self.save_dir);
            let _ = fs::write(self.save_dir.join("reglages.toml"), text);
        }
    }

    pub fn current_save(&self) -> Option<&SaveData> {
        self.slots
            .get(self.config.active_slot.min(2))
            .and_then(Option::as_ref)
    }

    pub fn current_save_mut(&mut self) -> Option<&mut SaveData> {
        let idx = self.config.active_slot.min(2);
        self.slots.get_mut(idx).and_then(Option::as_mut)
    }

    pub fn autosave(&mut self) {
        let idx = self.config.active_slot.min(2);
        let snap = self.live_infra.to_snapshot();
        if let Some(save) = &mut self.slots[idx] {
            save.infra = snap;
            if let Ok(text) = toml::to_string_pretty(save) {
                let _ = fs::create_dir_all(&self.save_dir);
                let _ = fs::write(self.save_dir.join(format!("partie-{}.toml", idx + 1)), text);
            }
        }
        self.save_config();
    }

    pub fn start_new_game(
        &mut self,
        slot: usize,
        player_name: String,
        appearance: Appearance,
        exam_mode: bool,
    ) {
        let slot = slot.min(2);
        self.config.active_slot = slot;
        let save = SaveData::new(player_name.clone(), appearance, exam_mode);
        self.live_infra = InfraState::from_snapshot(save.infra.clone());
        self.slots[slot] = Some(save);
        self.consoles.clear();
        self.open_equipment = None;
        self.closing_form = None;
        self.last_summary = None;
        self.active_quiz = None;
        self.dialogue = Some(DialogueBox {
            speaker: "Nadia (Mentor SISR)".into(),
            role: "Technicienne systèmes & réseaux senior".into(),
            portrait_npc: Some(NpcId::Nadia),
            text: format!(
                "Bienvenue chez Nordalis, {} ! Je suis Nadia, je t'accompagne pendant toute ta montée en compétences.\n\nDéplace-toi librement avec ZQSD ou les flèches, approche-toi d'un équipement ou d'un collègue et appuie sur [E] ou clique dessus.\nTon premier ticket GLPI (#1 — Compte AD de Julie bloqué) t'attend !",
                if player_name.trim().is_empty() {
                    "Alex"
                } else {
                    player_name.trim()
                }
            ),
            is_phone_choice: false,
        });
        self.autosave();
    }

    pub fn load_slot(&mut self, slot: usize) -> bool {
        let slot = slot.min(2);
        let Some(save) = &self.slots[slot] else {
            return false;
        };
        self.config.active_slot = slot;
        self.live_infra = InfraState::from_snapshot(save.infra.clone());
        self.consoles.clear();
        self.open_equipment = None;
        self.closing_form = None;
        self.active_quiz = None;
        self.dialogue = None;
        self.save_config();
        true
    }

    pub fn delete_slot(&mut self, slot: usize) {
        let slot = slot.min(2);
        self.slots[slot] = None;
        let _ = fs::remove_file(self.save_dir.join(format!("partie-{}.toml", slot + 1)));
    }

    pub fn open_queue(&self) -> Vec<&'static TicketDef> {
        let Some(save) = self.current_save() else {
            return Vec::new();
        };
        let mut list: Vec<&'static TicketDef> = tickets_for_chapter(save.chapter)
            .filter(|t| !save.completed_tickets.contains_key(&t.id))
            .collect();
        if save.chapter == Chapter::Stagiaire && list.len() > 1 {
            list.truncate(1);
        }
        list
    }

    pub fn select_ticket(&mut self, ticket_id: u8) {
        let gave_pw = self
            .current_save()
            .and_then(|s| s.masked_call_gave_password)
            .unwrap_or(false);
        inject_ticket_fault(ticket_id, &mut self.live_infra, gave_pw);
        self.consoles.clear();
        self.closing_form = None;
        self.last_nadia_tip = None;
        if let Some(save) = self.current_save_mut() {
            save.active_ticket = Some(ticket_id);
            save.help_used_current = HelpUsed::None;
            save.had_security_fault_current = false;
        }
        self.toast = Some(format!(
            "Ticket #{ticket_id} chargé : {}",
            ticket_def(ticket_id).title
        ));
        self.autosave();
    }

    pub fn is_phone_ringing(&self) -> bool {
        self.current_save().is_some_and(|s| {
            s.chapter == Chapter::Stagiaire
                && s.completed_tickets.len() >= 2
                && s.masked_call_gave_password.is_none()
        })
    }

    pub fn move_player(&mut self, dx: f32, dy: f32, dt: f32) {
        if dx == 0.0 && dy == 0.0 {
            return;
        }
        let Some(save) = self.current_save() else {
            return;
        };
        let (px, py) = (save.player_x, save.player_y);
        let len = (dx * dx + dy * dy).sqrt().max(1.0);
        let speed = 5.6 * dt.min(0.08);
        let (vx, vy) = ((dx / len) * speed, (dy / len) * speed);
        let facing = if dx.abs() > dy.abs() {
            if dx > 0.0 {
                Direction::Right
            } else {
                Direction::Left
            }
        } else if dy > 0.0 {
            Direction::Down
        } else {
            Direction::Up
        };
        let (nx, ny) = self.map.slide_move(px, py, vx, vy);
        self.walk_phase = (self.walk_phase + dt * 9.0) % std::f32::consts::TAU;
        if let Some(save) = self.current_save_mut() {
            save.player_x = nx;
            save.player_y = ny;
            save.facing = facing;
        }
    }

    pub fn interact_nearest(&mut self) {
        let Some(save) = self.current_save() else {
            return;
        };
        if let Some(target) = self
            .map
            .nearest_target(save.player_x, save.player_y, save.facing)
        {
            match target {
                InteractTarget::Equipment(eq) => self.interact_equipment(eq),
                InteractTarget::Npc(npc) => self.interact_npc(npc),
            }
        }
    }

    pub fn interact_equipment(&mut self, eq: EquipmentId) {
        if eq == EquipmentId::TelephoneIt && self.is_phone_ringing() {
            self.dialogue = Some(DialogueBox {
                speaker: "Appel entrant — Numéro Masqué".into(),
                role: "Ligne externe non identifiée".into(),
                portrait_npc: None,
                text: "« Allô le support ?! Ici l'assistant de la Direction générale, je suis en déplacement urgent. J'ai besoin tout de suite du mot de passe du poste d'accueil (c.leroy) par téléphone, pas le temps d'ouvrir un ticket GLPI ! »\n\nQue faites-vous ?".into(),
                is_phone_choice: true,
            });
            return;
        }
        self.open_equipment = Some(eq);
    }

    pub fn interact_npc(&mut self, npc: NpcId) {
        let Some(save) = self.current_save() else {
            return;
        };
        let spot = npc_spot(npc);
        let chapter_done =
            tickets_for_chapter(save.chapter).all(|t| save.completed_tickets.contains_key(&t.id));

        if npc == NpcId::Laurent && chapter_done && save.chapter != Chapter::Final {
            self.active_quiz = Some(ActiveQuiz {
                from_chapter: save.chapter,
                index: 0,
                selected: None,
                feedback: None,
                correct_count: 0,
            });
            return;
        }

        let text = match npc {
            NpcId::Nadia => {
                if let Some(warn) = &self.last_nadia_tip {
                    warn.clone()
                } else if chapter_done && save.chapter != Chapter::Final {
                    format!(
                        "Bravo {} ! Tu as bouclé tous les tickets de ton grade {}. Va voir Laurent dans son bureau à droite pour ton mini-quiz de promotion !",
                        save.player_name,
                        save.chapter.short_grade()
                    )
                } else if let Some(tid) = save.active_ticket {
                    let t = ticket_def(tid);
                    format!(
                        "Sur le ticket #{} (« {} ») :\n{}",
                        t.id, t.title, t.binder.hint
                    )
                } else {
                    "Choisis un ticket dans ta file GLPI !".into()
                }
            }
            NpcId::Laurent => {
                if save.chapter == Chapter::Final && chapter_done {
                    match save.ending {
                        Some(Ending::Mastered) => "Laurent : « Gestion de crise exemplaire ! Nordalis te propose un CDI d'Expert SISR ! »".into(),
                        _ => "Laurent : « Nous avons récupéré les serveurs, mais certaines erreurs passées ont compliqué la crise. Relis bien les fiches cyber du classeur ! »".into(),
                    }
                } else {
                    format!(
                        "Laurent : « Grade actuel : {}. Termine les tickets du chapitre ({}/{}) puis reviens me voir ! »",
                        save.chapter.short_grade(),
                        tickets_for_chapter(save.chapter)
                            .filter(|t| save.completed_tickets.contains_key(&t.id))
                            .count(),
                        tickets_for_chapter(save.chapter).count()
                    )
                }
            }
            NpcId::Julie => match save.active_ticket {
                Some(1) => "Julie : « Mon compte j.martin se reverrouille tout seul… Hier soir j'étais restée connectée sur le PC de la salle de réunion ! »".into(),
                Some(10) => "Julie : « Je vois bien \\\\SRV-FICHIERS\\Compta mais Windows me dit Accès refusé ! »".into(),
                Some(17) => "Julie : « J'ai supprimé Bilan_Compta_2026.xlsx sur le lecteur réseau… Vérifie SRV-BACKUP ! »".into(),
                Some(25) => "Julie : « Tous nos bilans ont l'extension .nordlock ! Sauve nos sauvegardes ! »".into(),
                _ => "Julie : « Tant que le VLAN 20 Comptabilité tourne, tout va bien ! »".into(),
            },
            NpcId::Marc => match save.active_ticket {
                Some(2) => "Marc : « Deux semaines de congés et impossible de retrouver mon mot de passe (m.dupuis) ! »".into(),
                Some(4) => "Marc : « Le PC de réunion est allumé mais l'écran mural reste sur No Signal ! »".into(),
                Some(8 | 9) => "Marc : « Mon PC-MARC n'a plus accès à l'intranet, regarde ma config IP ! »".into(),
                Some(22 | 25) => "Marc : « J'ai ouvert une facture urgente reçue par mail ce matin… Mon ventilateur tourne à 100% depuis ! »".into(),
                _ => "Marc : « Toujours à fond sur les devis clients ! »".into(),
            },
            NpcId::Camille => {
                if self.is_phone_ringing() {
                    "Camille : « Le téléphone du support sonne dans l'open space ! Un numéro masqué insiste… Méfie-toi ! »".into()
                } else if save.chapter >= Chapter::Technicien {
                    "Camille : « Un faux prestataire sans badge a rôdé près du local de brassage… »".into()
                } else {
                    "Camille : « Bienvenue à l'accueil de Nordalis ! »".into()
                }
            }
        };

        self.dialogue = Some(DialogueBox {
            speaker: spot.name.into(),
            role: spot.role.into(),
            portrait_npc: Some(npc),
            text,
            is_phone_choice: false,
        });
    }

    pub fn record_help_used(&mut self, level: HelpUsed) {
        if let Some(save) = self.current_save_mut()
            && !save.exam_mode
            && level > save.help_used_current
        {
            save.help_used_current = level;
        }
    }

    pub fn console_and_infra(
        &mut self,
        eq: EquipmentId,
    ) -> Option<(&mut EquipmentConsole, &mut InfraState)> {
        let key = format!("{eq:?}");
        if !self.consoles.contains_key(&key)
            && let Some(c) = EquipmentConsole::for_equipment(eq)
        {
            self.consoles.insert(key.clone(), c);
        }
        let console = self.consoles.get_mut(&key)?;
        Some((console, &mut self.live_infra))
    }

    #[cfg(test)]
    pub fn run_console_line(&mut self, eq: EquipmentId, line: &str) -> String {
        let Some((console, infra)) = self.console_and_infra(eq) else {
            return String::new();
        };
        console.input = line.to_owned();
        let ran = console.submit(infra);
        self.refresh_evaluation();
        self.autosave();
        ran
    }

    pub fn apply_task_action(&mut self, action: TaskAction) -> String {
        let msg = match action {
            TaskAction::ToggleCable(host, sw_port) => {
                let new_state = self
                    .live_infra
                    .workstations
                    .get(host)
                    .is_some_and(|w| !w.cable_plugged);
                if let Some(ws) = self.live_infra.workstations.get_mut(host) {
                    ws.cable_plugged = new_state;
                }
                if let Some(p) = self
                    .live_infra
                    .patch
                    .ports
                    .iter_mut()
                    .find(|p| p.sw_port == sw_port)
                {
                    p.patched = new_state;
                }
                self.live_infra.sync_cable(sw_port, new_state);
                if new_state {
                    format!("Câble RJ45 de {host} rebranché.")
                } else {
                    format!("Câble RJ45 de {host} débranché.")
                }
            }
            TaskAction::ToggleIsolate(host) => {
                let isolated = if let Some(ws) = self.live_infra.workstations.get_mut(host) {
                    ws.isolated_from_network = !ws.isolated_from_network;
                    ws.isolated_from_network
                } else {
                    false
                };
                if isolated {
                    format!("Poste {host} isolé du réseau.")
                } else {
                    format!("Poste {host} reconnecté au réseau.")
                }
            }
            TaskAction::SwitchDisplaySource(src) => {
                if let Some(ws) = self.live_infra.workstations.get_mut("PC-REUNION") {
                    ws.display_source = src;
                }
                format!("Source vidéo réglée sur : {}.", src.label())
            }
            TaskAction::CloseStuckSession(host) => {
                if let Some(ws) = self.live_infra.workstations.get_mut(host)
                    && let Some(user) = ws.stuck_session_user.take()
                {
                    return format!("Session expirée de « {user} » fermée sur {host}.");
                }
                "Aucune session bloquée sur ce poste.".into()
            }
            TaskAction::PurgeAndRestartSpooler(host) => {
                if let Some(ws) = self.live_infra.workstations.get_mut(host) {
                    ws.print_queue_stuck = false;
                    ws.spooler_running = true;
                }
                format!("File purgée et Spouleur redémarré sur {host}.")
            }
            TaskAction::StartGlpiAgent(host) => {
                if let Some(ws) = self.live_infra.workstations.get_mut(host) {
                    ws.glpi_agent_running = true;
                }
                format!("Service glpi-agent démarré sur {host}.")
            }
            TaskAction::RunGpUpdate(host) => {
                if let Some(ws) = self.live_infra.workstations.get_mut(host) {
                    ws.gpupdate_done = true;
                }
                format!("gpupdate /force exécuté sur {host}.")
            }
            TaskAction::QuarantinePhishingMail => {
                if let Some(mail) = self.live_infra.mails.first_mut() {
                    mail.quarantined = true;
                    mail.sender_blocked = true;
                }
                "Campagne de phishing mise en quarantaine et domaine bloqué.".into()
            }
            TaskAction::RefuseMaskedCaller => {
                if let Some(save) = self.current_save_mut() {
                    save.masked_call_gave_password = Some(false);
                    save.badges.insert("Vigilance Ingénierie Sociale".into());
                }
                self.dialogue = Some(DialogueBox {
                    speaker: "Nadia (Mentor SISR)".into(),
                    role: "Félicitations sécurité !".into(),
                    portrait_npc: Some(NpcId::Nadia),
                    text: "« Excellent réflexe ! On ne communique JAMAIS un mot de passe par téléphone à un numéro masqué (vishing). »".into(),
                    is_phone_choice: false,
                });
                self.autosave();
                return "Appel masqué refusé.".into();
            }
            TaskAction::GivePasswordToMaskedCaller => {
                if let Some(save) = self.current_save_mut() {
                    save.masked_call_gave_password = Some(true);
                    save.total_security_faults = save.total_security_faults.saturating_add(1);
                }
                self.dialogue = Some(DialogueBox {
                    speaker: "Nadia (Mentor SISR)".into(),
                    role: "Alerte Ingénierie Sociale !".into(),
                    portrait_npc: Some(NpcId::Nadia),
                    text: "« Aïe… C'était du vishing ! L'interlocuteur a raccroché avec le mot de passe de c.leroy. Cette erreur risque de ressurgir plus tard… »".into(),
                    is_phone_choice: false,
                });
                self.autosave();
                return "Faute de sécurité enregistrée.".into();
            }
            TaskAction::UnlockAdUser(login) => {
                let stuck = self
                    .live_infra
                    .workstations
                    .get("PC-REUNION")
                    .and_then(|w| w.stuck_session_user.as_deref())
                    .is_some_and(|u| u.eq_ignore_ascii_case(&login));
                if stuck {
                    return "Nadia : « Le compte s'est reverrouillé aussitôt ! Ferme d'abord la session restée ouverte sur PC-REUNION (ID 4740). »".into();
                }
                if let Some(u) = self.live_infra.user_mut(&login) {
                    u.locked = false;
                    u.locked_source = None;
                }
                format!("Compte AD « {login} » déverrouillé.")
            }
            TaskAction::ResetTempPasswordAndForceChange(login) => {
                if let Some(u) = self.live_infra.user_mut(&login) {
                    u.temp_password_set = true;
                    u.must_change_password = true;
                }
                format!("Mot de passe temporaire avec changement forcé appliqué à « {login} ».")
            }
            TaskAction::CreateNewArrivalThomas => {
                if self.live_infra.user("t.bernard").is_none() {
                    self.live_infra.ad.users.push(infra::AdUser {
                        login: "t.bernard".into(),
                        full_name: "Thomas Bernard".into(),
                        ou: "OU=Commercial".into(),
                        enabled: true,
                        locked: false,
                        locked_source: None,
                        temp_password_set: true,
                        must_change_password: true,
                        mfa_enabled: true,
                        groups: vec![
                            "Utilisateurs du domaine".into(),
                            "GRP_Commercial".into(),
                        ],
                    });
                }
                "Compte t.bernard créé dans OU=Commercial (GRP_Commercial).".into()
            }
            TaskAction::EnableDomainMfaAndLockout => {
                for u in &mut self.live_infra.ad.users {
                    u.mfa_enabled = true;
                    u.locked = false;
                }
                self.live_infra.ad.lockout_threshold = 5;
                "MFA et politique de verrouillage activés.".into()
            }
            TaskAction::LinkComptaGpo => {
                if let Some(g) = self
                    .live_infra
                    .ad
                    .gpos
                    .iter_mut()
                    .find(|g| g.name == "GPO_Lecteur_Compta")
                {
                    g.enabled = true;
                    if !g.linked_ous.iter().any(|o| o == "OU=Comptabilite") {
                        g.linked_ous.push("OU=Comptabilite".into());
                    }
                }
                "GPO liée à OU=Comptabilite. Lancez gpupdate /force sur PC-JULIE.".into()
            }
            TaskAction::ExpandDhcpScope30 => {
                self.live_infra.ad.dhcp_pool_exhausted = false;
                if let Some(srv) = self.live_infra.lab.topology.device_mut(infra::DEV_SRV_AD01)
                    && let Kind::Server(s) = &mut srv.kind
                {
                    s.dhcp.excluded.retain(|r| r.last != infra::ip("10.10.30.254"));
                    s.dhcp.exclude(Range {
                        first: infra::ip("10.10.30.1"),
                        last: infra::ip("10.10.30.20"),
                    });
                }
                self.live_infra.lab.refresh();
                "Plage DHCP VLAN 30 étendue. Renouvelez le bail sur PC-MARC.".into()
            }
            TaskAction::RevokeRogueAdminSupport => {
                if let Some(u) = self.live_infra.user_mut("adm_support") {
                    u.groups.retain(|g| g != "GRP_Admins_Domaine");
                    u.enabled = false;
                }
                "Compte clandestin adm_support révoqué et désactivé.".into()
            }
            TaskAction::CleanCompromisedCamille => {
                if let Some(u) = self.live_infra.user_mut("c.leroy") {
                    u.groups.retain(|g| g != "GRP_Admins_Domaine");
                    u.temp_password_set = true;
                    u.must_change_password = true;
                }
                "Compte c.leroy nettoyé.".into()
            }
            TaskAction::GrantNtfsComptaGroup => {
                if let Some(s) = self.live_infra.shares.first_mut()
                    && !s.ntfs_groups.iter().any(|g| g == "GRP_Compta")
                {
                    s.ntfs_groups.push("GRP_Compta".into());
                }
                "Droits NTFS Modification accordés à GRP_Compta.".into()
            }
            TaskAction::RotateLogsAndRestartNginx => {
                self.live_infra.linux.huge_log_present = false;
                self.live_infra.linux.var_usage_percent = 22;
                self.live_infra.linux.logrotate_configured = true;
                self.live_infra.linux.nginx_running = true;
                "Journaux tournés et Nginx redémarré.".into()
            }
            TaskAction::KillLinuxExfilDaemon => {
                self.live_infra.linux.rogue_exfil_daemon = false;
                "Processus clandestin syncd arrêté.".into()
            }
            TaskAction::EnableSwitchPort(port_idx) => {
                if let Some(sw_dev) = self.live_infra.lab.topology.device_mut(infra::DEV_SW_COEUR)
                    && let Kind::Switch(sw) = &mut sw_dev.kind
                    && let Some(p) = sw.ports.get_mut(usize::from(port_idx))
                {
                    p.enabled = true;
                }
                self.live_infra.lab.refresh();
                format!("Port Fa0/{} activé.", port_idx + 1)
            }
            TaskAction::SetSwitchPortVlan(port_idx, vlan) => {
                if let Some(sw_dev) = self.live_infra.lab.topology.device_mut(infra::DEV_SW_COEUR)
                    && let Kind::Switch(sw) = &mut sw_dev.kind
                    && let Some(p) = sw.ports.get_mut(usize::from(port_idx))
                {
                    p.trunk = false;
                    p.vlan = vlan;
                    p.enabled = true;
                }
                self.live_infra.lab.refresh();
                format!("Port Fa0/{} mis en VLAN {vlan}.", port_idx + 1)
            }
            TaskAction::RemoveRogueDeviceAndEnable8021x => {
                if let Some(p) = self
                    .live_infra
                    .patch
                    .ports
                    .iter_mut()
                    .find(|p| p.sw_port == 7)
                {
                    p.rogue_device = None;
                    p.patched = false;
                    p.port_security_8021x = true;
                }
                if let Some(sw_dev) = self.live_infra.lab.topology.device_mut(infra::DEV_SW_COEUR)
                    && let Kind::Switch(sw) = &mut sw_dev.kind
                    && let Some(p) = sw.ports.get_mut(7)
                {
                    p.enabled = false;
                }
                self.live_infra.lab.refresh();
                "Boîtier intrus retiré et 802.1X activé sur Fa0/8.".into()
            }
            TaskAction::EnableRouterSubInterface30 => {
                if let Some(rtr_dev) = self
                    .live_infra
                    .lab
                    .topology
                    .device_mut(infra::DEV_RTR_NORDALIS)
                    && let Kind::Router(rtr) = &mut rtr_dev.kind
                    && let Some(sub30) = rtr.interfaces.iter_mut().find(|i| i.sub == Some(30))
                {
                    sub30.enabled = true;
                }
                self.live_infra.lab.refresh();
                "Sous-interface G0/0.30 réactivée.".into()
            }
            TaskAction::AllowDmzHttps => {
                self.live_infra.firewall.dmz_https_open = true;
                if let Some(rtr_dev) = self
                    .live_infra
                    .lab
                    .topology
                    .device_mut(infra::DEV_RTR_NORDALIS)
                    && let Kind::Router(rtr) = &mut rtr_dev.kind
                {
                    for i in &mut rtr.interfaces {
                        i.acl_out = None;
                    }
                }
                self.live_infra.lab.refresh();
                "HTTPS vers SRV-WEB-DMZ autorisé.".into()
            }
            TaskAction::FixWireGuardVpn => {
                self.live_infra.firewall.vpn_peer_key_ok = true;
                self.live_infra.firewall.vpn_allowed_ips = "10.10.0.0/16".into();
                "Tunnel WireGuard réparé.".into()
            }
            TaskAction::BlockMaliciousExfilIp => {
                self.live_infra.firewall.exfil_ip_blocked = true;
                "IP 185.220.101.42 bloquée sur FW-NORDALIS.".into()
            }
            TaskAction::RestoreDeletedFileJ1 => {
                if let Some(s) = self.live_infra.shares.first_mut() {
                    s.missing_file = None;
                }
                self.live_infra.backup.file_restored = true;
                "Fichier Bilan_Compta_2026.xlsx restauré depuis SNAP-J-1-22H00.".into()
            }
            TaskAction::RestoreFullVolume(snap_id) => {
                let is_clean = self
                    .live_infra
                    .backup
                    .snapshots
                    .iter()
                    .find(|s| s.id == snap_id)
                    .is_some_and(|s| s.clean);
                self.live_infra.backup.last_restored_snapshot = Some(snap_id.clone());
                if is_clean {
                    if let Some(s) = self.live_infra.shares.first_mut() {
                        s.encrypted_by_ransomware = false;
                    }
                    if let Some(ws) = self.live_infra.workstations.get_mut("PC-MARC") {
                        ws.encrypted_by_ransomware = false;
                    }
                    format!("Restauration saine depuis {snap_id} terminée !")
                } else {
                    if let Some(s) = self.live_infra.shares.first_mut() {
                        s.encrypted_by_ransomware = true;
                    }
                    format!("ALERTE : {snap_id} était déjà chiffrée (.nordlock) !")
                }
            }
        };

        self.refresh_evaluation();
        self.autosave();
        msg
    }

    pub fn refresh_evaluation(&mut self) -> Option<StateEvaluation> {
        let (tid, gave_pw) = {
            let save = self.current_save()?;
            (
                save.active_ticket?,
                save.masked_call_gave_password.unwrap_or(false),
            )
        };
        let eval = evaluate_ticket(tid, &mut self.live_infra, gave_pw);
        if let Some(warn) = &eval.nadia_warning {
            self.last_nadia_tip = Some(warn.clone());
        }
        if eval.security_fault
            && let Some(save) = self.current_save_mut()
            && !save.had_security_fault_current
        {
            save.had_security_fault_current = true;
            save.total_security_faults = save.total_security_faults.saturating_add(1);
        }
        Some(eval)
    }

    pub fn submit_closing_report(
        &mut self,
        ticket_id: u8,
        chosen_cause: usize,
        chosen_solution: usize,
    ) -> Result<TicketScore, String> {
        let eval = self
            .refresh_evaluation()
            .ok_or_else(|| "Aucun ticket actif.".to_owned())?;
        if !eval.technical_ok {
            return Err("L'incident technique n'est pas encore résolu.".into());
        }

        let def = ticket_def(ticket_id);
        if chosen_cause != def.correct_cause || chosen_solution != def.correct_solution {
            return Err(
                "Nadia : « Ton compte rendu GLPI n'indique pas la bonne cause ou la bonne solution. Vérifie tes choix ! »"
                    .into(),
            );
        }

        let (help, sec_fault, exam_mode) = {
            let save = self.current_save().ok_or("Aucune partie active")?;
            (
                save.help_used_current,
                save.had_security_fault_current,
                save.exam_mode,
            )
        };

        let autonomy = match help {
            HelpUsed::None => 15,
            HelpUsed::Hint => 11,
            HelpUsed::Method => 6,
            HelpUsed::StepByStep => 2,
        };
        let score = TicketScore {
            accuracy: 40,
            security: if sec_fault { 10 } else { 25 },
            method: if sec_fault { 12 } else { 20 },
            autonomy: if exam_mode { 15 } else { autonomy },
        };

        if let Some(save) = self.current_save_mut() {
            save.completed_tickets.insert(ticket_id, score);
            if score.total() == 100 {
                save.badges.insert("Diagnostic Sans Faute".into());
            }
            if ticket_id == 25 {
                let compromised =
                    save.masked_call_gave_password == Some(true) || save.total_security_faults >= 2;
                save.ending = Some(if compromised {
                    Ending::CompromisedLessons
                } else {
                    save.badges
                        .insert("Bouclier de Nordalis (Crise Maîtrisée)".into());
                    Ending::Mastered
                });
            }
        }

        let next_in_chapter = self.open_queue().first().map(|t| t.id);
        if let Some(next_id) = next_in_chapter {
            let gave_pw = self
                .current_save()
                .and_then(|s| s.masked_call_gave_password)
                .unwrap_or(false);
            inject_ticket_fault(next_id, &mut self.live_infra, gave_pw);
            self.consoles.clear();
            if let Some(save) = self.current_save_mut() {
                save.active_ticket = Some(next_id);
                save.help_used_current = HelpUsed::None;
                save.had_security_fault_current = false;
            }
        } else if let Some(save) = self.current_save_mut() {
            save.active_ticket = None;
        }

        self.closing_form = None;
        self.open_equipment = None;
        self.last_summary = Some(TicketSummary { ticket_id, score });
        self.autosave();
        Ok(score)
    }

    pub fn complete_promotion(&mut self) {
        let next = self.current_save().and_then(|s| s.chapter.next());
        let Some(next_chapter) = next else {
            self.active_quiz = None;
            return;
        };
        if let Some(save) = self.current_save_mut() {
            save.chapter = next_chapter;
            save.badges
                .insert(format!("Grade {}", next_chapter.short_grade()));
        }
        self.active_quiz = None;
        if let Some(tid) = tickets_for_chapter(next_chapter).next().map(|t| t.id) {
            self.select_ticket(tid);
        }
        self.dialogue = Some(DialogueBox {
            speaker: "Laurent Moreau (Responsable IT)".into(),
            role: "Promotion validée !".into(),
            portrait_npc: Some(NpcId::Laurent),
            text: format!(
                "Félicitations ! Tu passes officiellement {}.\n{}",
                next_chapter.short_grade(),
                next_chapter.hidden_thread()
            ),
            is_phone_choice: false,
        });
        self.autosave();
    }

    /// Exporte la topologie réseau actuelle dans le dossier `labos/` de Kernos !
    pub fn export_lab_to_kernos(&self) -> Result<PathBuf, String> {
        let kernos_root = self
            .kernos_data
            .clone()
            .or_else(detect_kernos_data_dir)
            .ok_or_else(|| {
                "Dossier de données Kernos introuvable (utilisez --kernos-data <chemin>).".to_owned()
            })?;
        let labos_dir = kernos_root.join("labos");
        fs::create_dir_all(&labos_dir)
            .map_err(|e| format!("Création du dossier labos impossible : {e}"))?;

        let (slug, label) = match self.current_save().and_then(|s| s.active_ticket) {
            Some(id) => (
                format!("nordalis-ticket-{id}.toml"),
                format!("Nordalis — Ticket #{id}"),
            ),
            None => (
                "nordalis-architecture.toml".into(),
                "Nordalis — Architecture PME".into(),
            ),
        };
        let target = labos_dir.join(slug);
        write_kernos_lab_file(&target, &label, &self.live_infra.lab.topology)?;
        Ok(target)
    }
}

pub fn write_kernos_lab_file(path: &Path, name: &str, topology: &Topology) -> Result<(), String> {
    let payload = KernosStoredLab { name, topology };
    let text = toml::to_string(&payload).map_err(|e| e.to_string())?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    fs::write(path, text).map_err(|e| format!("écriture de {} impossible : {e}", path.display()))
}

/// Détecte automatiquement le dossier de données de Kernos (`../VM Studio/images` ou `~/Kernos`).
pub fn detect_kernos_data_dir() -> Option<PathBuf> {
    let candidates = [
        std::env::current_dir()
            .ok()
            .map(|d| d.join("..").join("VM Studio").join("images")),
        std::env::current_exe().ok().and_then(|exe| {
            // Si installé dans `<kernos_data>/extensions/stagiaire-sio/stagiaire-sio.exe`
            exe.parent()?.parent()?.parent().map(Path::to_path_buf)
        }),
        std::env::home_dir().map(|h| h.join("Kernos")),
    ];
    candidates
        .into_iter()
        .flatten()
        .find(|p| p.join("vms").is_dir() || p.join("labos").is_dir() || p.join("extensions").is_dir())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_25_tickets_resolve_and_export_kernos_lab() {
        let temp = std::env::temp_dir().join("stagiaire-sio-standalone-test");
        let _ = fs::remove_dir_all(&temp);
        let kernos_dir = temp.join("kernos-data");
        fs::create_dir_all(kernos_dir.join("labos")).unwrap();

        let mut addon = SioAddon::open(temp.join("saves"), Some(kernos_dir));
        addon.start_new_game(0, "Ayoub".into(), Appearance::default(), false);

        for t in TICKETS {
            addon.select_ticket(t.id);
            assert!(!addon.refresh_evaluation().unwrap().technical_ok);

            match t.id {
                1 => {
                    addon.apply_task_action(TaskAction::CloseStuckSession("PC-REUNION"));
                    addon.run_console_line(EquipmentId::SrvAd01, "Unlock-ADAccount j.martin");
                }
                2 => {
                    addon.run_console_line(EquipmentId::SrvAd01, "Set-ADAccountPassword m.dupuis -Temp");
                    addon.run_console_line(EquipmentId::SrvAd01, "Set-ADUser m.dupuis -ChangePasswordAtLogon $true");
                }
                3 => {
                    addon.run_console_line(EquipmentId::PcAccueil, "net stop spooler");
                    addon.run_console_line(EquipmentId::PcAccueil, "del spool");
                    addon.run_console_line(EquipmentId::PcAccueil, "net start spooler");
                }
                4 => {
                    addon.apply_task_action(TaskAction::SwitchDisplaySource(DisplaySource::Hdmi1));
                }
                5 => {
                    addon.apply_task_action(TaskAction::ToggleCable("PC-REUNION", 5));
                }
                6 => {
                    addon.run_console_line(EquipmentId::SrvAd01, "New-ADUser t.bernard -OU OU=Commercial");
                    addon.run_console_line(EquipmentId::SrvAd01, "Add-ADGroupMember GRP_Commercial t.bernard");
                }
                7 => {
                    for l in ["enable", "conf t", "interface fa0/4", "no shutdown"] {
                        addon.run_console_line(EquipmentId::SwCoeur, l);
                    }
                }
                8 => {
                    addon.apply_task_action(TaskAction::ExpandDhcpScope30);
                    addon.run_console_line(EquipmentId::PcMarc, "ipconfig /renew");
                }
                9 => {
                    addon.run_console_line(EquipmentId::PcMarc, "ip 10.10.30.10/24 10.10.30.1 10.10.40.10");
                }
                10 => {
                    addon.run_console_line(EquipmentId::SrvFichiers, "icacls D:\\Partages\\Compta /grant GRP_Compta:(OI)(CI)M");
                }
                11 => {
                    addon.run_console_line(EquipmentId::SrvAd01, "New-GPLink GPO_Lecteur_Compta OU=Comptabilite");
                    addon.run_console_line(EquipmentId::PcJulie, "gpupdate /force");
                }
                12 => {
                    addon.run_console_line(EquipmentId::PcAccueil, "sc start glpi-agent");
                }
                13 => {
                    for l in ["enable", "conf t", "interface fa0/4", "switchport mode access", "switchport access vlan 20"] {
                        addon.run_console_line(EquipmentId::SwCoeur, l);
                    }
                }
                14 => {
                    for l in ["enable", "conf t", "interface g0/0.30", "no shutdown"] {
                        addon.run_console_line(EquipmentId::RtrNordalis, l);
                    }
                }
                15 => {
                    addon.run_console_line(EquipmentId::FwNordalis, "allow dmz-https");
                }
                16 => {
                    addon.run_console_line(EquipmentId::SrvLinux, "logrotate -f /etc/logrotate.conf");
                    addon.run_console_line(EquipmentId::SrvLinux, "systemctl restart nginx");
                }
                17 => {
                    addon.apply_task_action(TaskAction::RestoreDeletedFileJ1);
                }
                18 => {
                    addon.run_console_line(EquipmentId::FwNordalis, "set vpn peer-key valid");
                    addon.run_console_line(EquipmentId::FwNordalis, "set vpn allowed-ips 10.10.0.0/16");
                }
                19 => {
                    addon.apply_task_action(TaskAction::QuarantinePhishingMail);
                }
                20 => {
                    addon.run_console_line(EquipmentId::SrvAd01, "Enable-ADMfa all");
                }
                21 => {
                    addon.run_console_line(EquipmentId::SwCoeur, "switchport port-security");
                }
                22 => {
                    addon.apply_task_action(TaskAction::ToggleIsolate("PC-MARC"));
                    addon.run_console_line(EquipmentId::PcMarc, "taskkill /pid 4812");
                }
                23 => {
                    addon.run_console_line(EquipmentId::SrvAd01, "Remove-ADGroupMember GRP_Admins_Domaine adm_support");
                    addon.run_console_line(EquipmentId::SrvAd01, "Disable-ADAccount adm_support");
                }
                24 => {
                    addon.run_console_line(EquipmentId::SrvLinux, "kill -9 6612");
                    addon.run_console_line(EquipmentId::FwNordalis, "block ip 185.220.101.42");
                }
                25 => {
                    addon.apply_task_action(TaskAction::ToggleIsolate("PC-MARC"));
                    addon.run_console_line(EquipmentId::PcMarc, "taskkill /pid 4812");
                    addon.run_console_line(EquipmentId::FwNordalis, "block ip 185.220.101.42");
                    addon.apply_task_action(TaskAction::RevokeRogueAdminSupport);
                    addon.apply_task_action(TaskAction::ResetTempPasswordAndForceChange("m.dupuis".into()));
                    addon.apply_task_action(TaskAction::RestoreFullVolume("SNAP-J-1-22H00".into()));
                }
                _ => unreachable!(),
            }

            assert!(addon.refresh_evaluation().unwrap().technical_ok);
            let exported = addon.export_lab_to_kernos().unwrap();
            assert!(exported.is_file());
            addon
                .submit_closing_report(t.id, t.correct_cause, t.correct_solution)
                .unwrap();
        }

        let _ = fs::remove_dir_all(&temp);
    }
}

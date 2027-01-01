//! Infrastructure informatique simulée de la PME Nordalis.
//!
//! La couche réseau repose directement sur [`vmm_lab::Lab`] pour que chaque ticket
//! puisse être exporté et ouvert tel quel dans le **Labo réseau** de Kernos.

use std::collections::BTreeMap;
use std::net::Ipv4Addr;

use serde::{Deserialize, Serialize};
use vmm_lab::{
    Acl, Address, Device, DhcpServer, End, Interface, Kind, Lab, Link, Pc, Pool, Protocol, Range,
    Record, Route, Router, Rule, Server, Subnet, Switch, SwitchPort, Topology, Vlan,
};

use super::world::EquipmentId;

pub const DEV_SW_COEUR: u32 = 1;
pub const DEV_RTR_NORDALIS: u32 = 2;
pub const DEV_PC_ACCUEIL: u32 = 3;
pub const DEV_PC_IT: u32 = 4;
pub const DEV_PC_JULIE: u32 = 5;
pub const DEV_PC_MARC: u32 = 6;
pub const DEV_PC_REUNION: u32 = 7;
pub const DEV_SRV_AD01: u32 = 8;
pub const DEV_SRV_WEB_DMZ: u32 = 9;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DisplaySource {
    Hdmi1,
    DisplayPort,
}

impl DisplaySource {
    pub fn label(self) -> &'static str {
        match self {
            Self::Hdmi1 => "HDMI 1 (connecté au PC)",
            Self::DisplayPort => "DisplayPort (aucun signal)",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdUser {
    pub login: String,
    pub full_name: String,
    pub ou: String,
    pub enabled: bool,
    pub locked: bool,
    pub locked_source: Option<String>,
    pub temp_password_set: bool,
    pub must_change_password: bool,
    pub mfa_enabled: bool,
    pub groups: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GpoEntry {
    pub name: String,
    pub description: String,
    pub linked_ous: Vec<String>,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WinEvent {
    pub id: u32,
    pub time: String,
    pub source: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdState {
    pub domain: String,
    pub users: Vec<AdUser>,
    pub gpos: Vec<GpoEntry>,
    pub events: Vec<WinEvent>,
    pub lockout_threshold: u32,
    pub dhcp_pool_exhausted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmbShare {
    pub name: String,
    pub path: String,
    pub share_groups: Vec<String>,
    pub ntfs_groups: Vec<String>,
    pub encrypted_by_ransomware: bool,
    pub missing_file: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SuspiciousMail {
    pub id: u32,
    pub subject: String,
    pub from_display: String,
    pub return_path: String,
    pub spf_dkim: String,
    pub link_url: String,
    pub body: String,
    pub quarantined: bool,
    pub sender_blocked: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkstationState {
    pub hostname: String,
    pub cable_plugged: bool,
    pub isolated_from_network: bool,
    pub display_source: DisplaySource,
    pub spooler_running: bool,
    pub print_queue_stuck: bool,
    pub glpi_agent_running: bool,
    pub gpupdate_done: bool,
    pub stuck_session_user: Option<String>,
    pub malware_process: Option<String>,
    pub encrypted_by_ransomware: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinuxState {
    pub hostname: String,
    pub var_usage_percent: u8,
    pub huge_log_present: bool,
    pub logrotate_configured: bool,
    pub nginx_running: bool,
    pub rsyslog_running: bool,
    pub intranet_permissions_ok: bool,
    pub rogue_exfil_daemon: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FirewallRule {
    pub id: u32,
    pub action: String,
    pub src: String,
    pub dst: String,
    pub proto_port: String,
    pub comment: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FirewallState {
    pub dmz_https_open: bool,
    pub exfil_ip_blocked: bool,
    pub vpn_peer_key_ok: bool,
    pub vpn_allowed_ips: String,
    pub rules: Vec<FirewallRule>,
    pub logs: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupSnapshot {
    pub id: String,
    pub date: String,
    pub target: String,
    pub clean: bool,
    pub immutable_offsite: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupState {
    pub snapshots: Vec<BackupSnapshot>,
    pub last_restored_snapshot: Option<String>,
    pub file_restored: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PatchPort {
    pub label: String,
    pub sw_port: u8,
    pub patched: bool,
    pub rogue_device: Option<String>,
    pub port_security_8021x: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PatchPanelState {
    pub ports: Vec<PatchPort>,
    pub ups_on_battery: bool,
    pub wifi_guest_isolated: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InfraSnapshot {
    pub topology: Topology,
    pub ad: AdState,
    pub shares: Vec<SmbShare>,
    pub mails: Vec<SuspiciousMail>,
    pub workstations: BTreeMap<String, WorkstationState>,
    pub linux: LinuxState,
    pub firewall: FirewallState,
    pub backup: BackupState,
    pub patch: PatchPanelState,
}

pub struct InfraState {
    pub lab: Lab,
    pub ad: AdState,
    pub shares: Vec<SmbShare>,
    pub mails: Vec<SuspiciousMail>,
    pub workstations: BTreeMap<String, WorkstationState>,
    pub linux: LinuxState,
    pub firewall: FirewallState,
    pub backup: BackupState,
    pub patch: PatchPanelState,
}

impl Clone for InfraState {
    fn clone(&self) -> Self {
        Self::from_snapshot(self.to_snapshot())
    }
}

impl Default for InfraState {
    fn default() -> Self {
        Self::healthy_baseline()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LedState {
    Ok,
    Warn,
    Alert,
}

impl InfraState {
    pub fn healthy_baseline() -> Self {
        let topology = build_healthy_topology();
        let lab = Lab::new(topology);

        let users = vec![
            AdUser {
                login: "j.martin".into(),
                full_name: "Julie Martin".into(),
                ou: "OU=Comptabilite".into(),
                enabled: true,
                locked: false,
                locked_source: None,
                temp_password_set: false,
                must_change_password: false,
                mfa_enabled: true,
                groups: vec!["Utilisateurs du domaine".into(), "GRP_Compta".into()],
            },
            AdUser {
                login: "m.dupuis".into(),
                full_name: "Marc Dupuis".into(),
                ou: "OU=Commercial".into(),
                enabled: true,
                locked: false,
                locked_source: None,
                temp_password_set: false,
                must_change_password: false,
                mfa_enabled: false,
                groups: vec![
                    "Utilisateurs du domaine".into(),
                    "GRP_Commercial".into(),
                    "GRP_VPN".into(),
                ],
            },
            AdUser {
                login: "c.leroy".into(),
                full_name: "Camille Leroy".into(),
                ou: "OU=Accueil".into(),
                enabled: true,
                locked: false,
                locked_source: None,
                temp_password_set: false,
                must_change_password: false,
                mfa_enabled: true,
                groups: vec!["Utilisateurs du domaine".into(), "GRP_Accueil".into()],
            },
            AdUser {
                login: "n.benali".into(),
                full_name: "Nadia Benali".into(),
                ou: "OU=Informatique".into(),
                enabled: true,
                locked: false,
                locked_source: None,
                temp_password_set: false,
                must_change_password: false,
                mfa_enabled: true,
                groups: vec![
                    "Utilisateurs du domaine".into(),
                    "GRP_Admins_Domaine".into(),
                ],
            },
            AdUser {
                login: "l.moreau".into(),
                full_name: "Laurent Moreau".into(),
                ou: "OU=Informatique".into(),
                enabled: true,
                locked: false,
                locked_source: None,
                temp_password_set: false,
                must_change_password: false,
                mfa_enabled: true,
                groups: vec![
                    "Utilisateurs du domaine".into(),
                    "GRP_Admins_Domaine".into(),
                ],
            },
        ];

        let gpos = vec![
            GpoEntry {
                name: "GPO_Lecteur_Compta".into(),
                description: "Monte le lecteur K: sur \\\\SRV-FICHIERS\\Compta".into(),
                linked_ous: vec!["OU=Comptabilite".into()],
                enabled: true,
            },
            GpoEntry {
                name: "GPO_Securite_Postes".into(),
                description: "Verrouillage session 10 min & pare-feu Windows actif".into(),
                linked_ous: vec![
                    "OU=Comptabilite".into(),
                    "OU=Commercial".into(),
                    "OU=Accueil".into(),
                ],
                enabled: true,
            },
        ];

        let ad = AdState {
            domain: "nordalis.lan".into(),
            users,
            gpos,
            events: vec![WinEvent {
                id: 4624,
                time: "08:30:12".into(),
                source: "SRV-AD01".into(),
                message: "Ouverture de session normale : n.benali depuis PC-IT-NADIA".into(),
            }],
            lockout_threshold: 5,
            dhcp_pool_exhausted: false,
        };

        let shares = vec![SmbShare {
            name: "Compta".into(),
            path: "D:\\Partages\\Compta".into(),
            share_groups: vec!["GRP_Compta".into(), "GRP_Admins_Domaine".into()],
            ntfs_groups: vec!["GRP_Compta".into(), "GRP_Admins_Domaine".into()],
            encrypted_by_ransomware: false,
            missing_file: None,
        }];

        let mut workstations = BTreeMap::new();
        for host in [
            "PC-ACCUEIL",
            "PC-IT-STAGIAIRE",
            "PC-JULIE",
            "PC-MARC",
            "PC-REUNION",
        ] {
            workstations.insert(
                host.into(),
                WorkstationState {
                    hostname: host.into(),
                    cable_plugged: true,
                    isolated_from_network: false,
                    display_source: DisplaySource::Hdmi1,
                    spooler_running: true,
                    print_queue_stuck: false,
                    glpi_agent_running: true,
                    gpupdate_done: true,
                    stuck_session_user: None,
                    malware_process: None,
                    encrypted_by_ransomware: false,
                },
            );
        }

        let linux = LinuxState {
            hostname: "srv-linux".into(),
            var_usage_percent: 34,
            huge_log_present: false,
            logrotate_configured: true,
            nginx_running: true,
            rsyslog_running: true,
            intranet_permissions_ok: true,
            rogue_exfil_daemon: false,
        };

        let firewall = FirewallState {
            dmz_https_open: true,
            exfil_ip_blocked: false,
            vpn_peer_key_ok: true,
            vpn_allowed_ips: "10.10.0.0/16".into(),
            rules: vec![
                FirewallRule {
                    id: 10,
                    action: "ALLOW".into(),
                    src: "LAN (10.10.0.0/16)".into(),
                    dst: "SRV-WEB-DMZ (172.16.50.10)".into(),
                    proto_port: "TCP 80,443".into(),
                    comment: "Accès portail client DMZ".into(),
                },
                FirewallRule {
                    id: 20,
                    action: "ALLOW".into(),
                    src: "WAN".into(),
                    dst: "SRV-WEB-DMZ (172.16.50.10)".into(),
                    proto_port: "TCP 443".into(),
                    comment: "HTTPS public vers DMZ".into(),
                },
                FirewallRule {
                    id: 99,
                    action: "DENY".into(),
                    src: "DMZ (172.16.50.0/24)".into(),
                    dst: "LAN (10.10.0.0/16)".into(),
                    proto_port: "ANY".into(),
                    comment: "Isolation stricte DMZ -> LAN".into(),
                },
            ],
            logs: vec![
                "08:42:01 [ALLOW] 10.10.20.10 -> 10.10.40.10:445 (SMB)".into(),
                "08:45:19 [ALLOW] 10.10.30.10 -> 172.16.50.10:443 (HTTPS)".into(),
            ],
        };

        let backup = BackupState {
            snapshots: vec![
                BackupSnapshot {
                    id: "SNAP-J-1-22H00".into(),
                    date: "Hier 22:00".into(),
                    target: "SRV-FICHIERS (D:\\Partages)".into(),
                    clean: true,
                    immutable_offsite: true,
                },
                BackupSnapshot {
                    id: "SNAP-J-2-22H00".into(),
                    date: "Avant-hier 22:00".into(),
                    target: "SRV-AD01 & SRV-LINUX".into(),
                    clean: true,
                    immutable_offsite: true,
                },
            ],
            last_restored_snapshot: None,
            file_restored: true,
        };

        let patch = PatchPanelState {
            ports: vec![
                PatchPort {
                    label: "B1 — Accueil (PC-ACCUEIL)".into(),
                    sw_port: 1,
                    patched: true,
                    rogue_device: None,
                    port_security_8021x: true,
                },
                PatchPort {
                    label: "B2 — Open space (PC-IT-STAGIAIRE)".into(),
                    sw_port: 2,
                    patched: true,
                    rogue_device: None,
                    port_security_8021x: true,
                },
                PatchPort {
                    label: "B3 — Comptabilité (PC-JULIE)".into(),
                    sw_port: 3,
                    patched: true,
                    rogue_device: None,
                    port_security_8021x: true,
                },
                PatchPort {
                    label: "B4 — Commercial (PC-MARC)".into(),
                    sw_port: 4,
                    patched: true,
                    rogue_device: None,
                    port_security_8021x: true,
                },
                PatchPort {
                    label: "B5 — Salle réunion (PC-REUNION)".into(),
                    sw_port: 5,
                    patched: true,
                    rogue_device: None,
                    port_security_8021x: false,
                },
                PatchPort {
                    label: "B8 — Prise couloir / Local".into(),
                    sw_port: 7,
                    patched: false,
                    rogue_device: None,
                    port_security_8021x: false,
                },
            ],
            ups_on_battery: false,
            wifi_guest_isolated: true,
        };

        Self {
            lab,
            ad,
            shares,
            mails: Vec::new(),
            workstations,
            linux,
            firewall,
            backup,
            patch,
        }
    }

    pub fn to_snapshot(&self) -> InfraSnapshot {
        InfraSnapshot {
            topology: self.lab.topology.clone(),
            ad: self.ad.clone(),
            shares: self.shares.clone(),
            mails: self.mails.clone(),
            workstations: self.workstations.clone(),
            linux: self.linux.clone(),
            firewall: self.firewall.clone(),
            backup: self.backup.clone(),
            patch: self.patch.clone(),
        }
    }

    pub fn from_snapshot(snap: InfraSnapshot) -> Self {
        Self {
            lab: Lab::new(snap.topology),
            ad: snap.ad,
            shares: snap.shares,
            mails: snap.mails,
            workstations: snap.workstations,
            linux: snap.linux,
            firewall: snap.firewall,
            backup: snap.backup,
            patch: snap.patch,
        }
    }

    pub fn workstation_key(eq: EquipmentId) -> Option<&'static str> {
        match eq {
            EquipmentId::PcAccueil => Some("PC-ACCUEIL"),
            EquipmentId::TonPc => Some("PC-IT-STAGIAIRE"),
            EquipmentId::PcJulie => Some("PC-JULIE"),
            EquipmentId::PcMarc => Some("PC-MARC"),
            EquipmentId::PcReunion => Some("PC-REUNION"),
            _ => None,
        }
    }

    pub fn equipment_led(&self, eq: EquipmentId) -> LedState {
        match eq {
            EquipmentId::PcAccueil
            | EquipmentId::TonPc
            | EquipmentId::PcJulie
            | EquipmentId::PcMarc
            | EquipmentId::PcReunion => {
                let Some(key) = Self::workstation_key(eq) else {
                    return LedState::Ok;
                };
                let Some(ws) = self.workstations.get(key) else {
                    return LedState::Ok;
                };
                if ws.encrypted_by_ransomware || ws.malware_process.is_some() {
                    LedState::Alert
                } else if !ws.cable_plugged
                    || ws.isolated_from_network
                    || ws.display_source != DisplaySource::Hdmi1
                    || !ws.glpi_agent_running
                    || ws.stuck_session_user.is_some()
                {
                    LedState::Warn
                } else {
                    LedState::Ok
                }
            }
            EquipmentId::ImprimanteAccueil | EquipmentId::ImprimanteReseau => {
                let stuck = self
                    .workstations
                    .values()
                    .any(|w| !w.spooler_running || w.print_queue_stuck);
                if stuck { LedState::Warn } else { LedState::Ok }
            }
            EquipmentId::EcranReunion => {
                let src = self
                    .workstations
                    .get("PC-REUNION")
                    .map_or(DisplaySource::Hdmi1, |w| w.display_source);
                if src == DisplaySource::Hdmi1 {
                    LedState::Ok
                } else {
                    LedState::Warn
                }
            }
            EquipmentId::PriseReseauReunion => {
                let plugged = self
                    .workstations
                    .get("PC-REUNION")
                    .is_none_or(|w| w.cable_plugged);
                if plugged { LedState::Ok } else { LedState::Alert }
            }
            EquipmentId::BaieBrassage => {
                if self.patch.ports.iter().any(|p| p.rogue_device.is_some()) {
                    LedState::Alert
                } else if self.patch.ports.iter().take(5).any(|p| !p.patched) {
                    LedState::Warn
                } else {
                    LedState::Ok
                }
            }
            EquipmentId::SrvAd01 => {
                let rogue_admin = self.ad.users.iter().any(|u| {
                    u.enabled
                        && u.login == "adm_support"
                        && u.groups.iter().any(|g| g == "GRP_Admins_Domaine")
                });
                if rogue_admin {
                    LedState::Alert
                } else if self.ad.users.iter().any(|u| u.locked) || self.ad.dhcp_pool_exhausted {
                    LedState::Warn
                } else {
                    LedState::Ok
                }
            }
            EquipmentId::SrvFichiers => {
                if self.shares.iter().any(|s| s.encrypted_by_ransomware) {
                    LedState::Alert
                } else if self.shares.iter().any(|s| s.missing_file.is_some()) {
                    LedState::Warn
                } else {
                    LedState::Ok
                }
            }
            EquipmentId::SrvLinux => {
                if !self.linux.nginx_running || self.linux.rogue_exfil_daemon {
                    LedState::Alert
                } else if self.linux.var_usage_percent >= 90 || !self.linux.intranet_permissions_ok
                {
                    LedState::Warn
                } else {
                    LedState::Ok
                }
            }
            EquipmentId::SwCoeur => {
                if let Some(dev) = self.lab.topology.device(DEV_SW_COEUR)
                    && let Kind::Switch(sw) = &dev.kind
                    && sw.ports.iter().take(7).any(|p| !p.enabled)
                {
                    return LedState::Warn;
                }
                LedState::Ok
            }
            EquipmentId::RtrNordalis => {
                if let Some(dev) = self.lab.topology.device(DEV_RTR_NORDALIS)
                    && let Kind::Router(rtr) = &dev.kind
                    && (!rtr.interfaces[0].enabled || !rtr.interfaces[1].enabled)
                {
                    return LedState::Alert;
                }
                LedState::Ok
            }
            EquipmentId::FwNordalis => {
                if !self.firewall.dmz_https_open || !self.firewall.vpn_peer_key_ok {
                    LedState::Warn
                } else {
                    LedState::Ok
                }
            }
            _ => LedState::Ok,
        }
    }

    pub fn user(&self, login: &str) -> Option<&AdUser> {
        self.ad
            .users
            .iter()
            .find(|u| u.login.eq_ignore_ascii_case(login))
    }

    pub fn user_mut(&mut self, login: &str) -> Option<&mut AdUser> {
        self.ad
            .users
            .iter_mut()
            .find(|u| u.login.eq_ignore_ascii_case(login))
    }

    pub fn sync_cable(&mut self, sw_port: u8, plugged: bool) {
        let end = End {
            device: DEV_SW_COEUR,
            port: sw_port,
        };
        let peer_dev = match sw_port {
            1 => Some(DEV_PC_ACCUEIL),
            2 => Some(DEV_PC_IT),
            3 => Some(DEV_PC_JULIE),
            4 => Some(DEV_PC_MARC),
            5 => Some(DEV_PC_REUNION),
            6 => Some(DEV_SRV_AD01),
            _ => None,
        };
        if !plugged {
            self.lab.topology.links.retain(|l| l.a != end && l.b != end);
        } else if let Some(dev) = peer_dev
            && self.lab.topology.link_at(end).is_none()
        {
            self.lab.topology.links.push(Link {
                a: end,
                b: End {
                    device: dev,
                    port: 0,
                },
            });
        }
        self.lab.refresh();
    }

    pub fn can_ping(&mut self, from_dev: u32, target: Ipv4Addr) -> bool {
        let echo = self.lab.ping(from_dev, target);
        matches!(echo.outcome, vmm_lab::Outcome::Reply { .. })
    }
}

pub(crate) fn addr(s: &str) -> Address {
    s.parse().expect("adresse valide")
}

pub(crate) fn ip(s: &str) -> Ipv4Addr {
    s.parse().expect("IPv4 valide")
}

pub(crate) fn sub(s: &str) -> Subnet {
    s.parse().expect("sous-réseau valide")
}

pub fn build_healthy_topology() -> Topology {
    let vlans = vec![
        Vlan {
            id: 1,
            name: "default".into(),
        },
        Vlan {
            id: 10,
            name: "SUPPORT_ACCUEIL".into(),
        },
        Vlan {
            id: 20,
            name: "COMPTABILITE".into(),
        },
        Vlan {
            id: 30,
            name: "COMMERCIAL".into(),
        },
        Vlan {
            id: 40,
            name: "SERVEURS".into(),
        },
    ];

    let port = |vlan: u16, trunk: bool| SwitchPort {
        enabled: true,
        trunk,
        vlan,
        allowed: None,
    };

    let sw = Switch {
        ports: vec![
            port(1, true),
            port(10, false),
            port(10, false),
            port(20, false),
            port(30, false),
            port(10, false),
            port(40, false),
            SwitchPort {
                enabled: false,
                trunk: false,
                vlan: 1,
                allowed: None,
            },
        ],
        vlans,
    };

    let mut interfaces = vec![
        Interface {
            port: 0,
            enabled: true,
            ..Default::default()
        },
        Interface {
            port: 1,
            address: Some(addr("172.16.50.1/24")),
            enabled: true,
            ..Default::default()
        },
        Interface {
            port: 2,
            address: Some(addr("203.0.113.2/30")),
            enabled: true,
            ..Default::default()
        },
        Interface {
            port: 3,
            enabled: false,
            ..Default::default()
        },
    ];
    for (sub_id, gateway) in [
        (10, "10.10.10.1/24"),
        (20, "10.10.20.1/24"),
        (30, "10.10.30.1/24"),
        (40, "10.10.40.1/24"),
    ] {
        interfaces.push(Interface {
            port: 0,
            sub: Some(sub_id),
            vlan: Some(sub_id),
            address: Some(addr(gateway)),
            enabled: true,
            helper: if sub_id != 40 {
                Some(ip("10.10.40.10"))
            } else {
                None
            },
            acl_in: None,
            acl_out: None,
        });
    }

    let mut dmz_acl = Acl::new("DMZ_OUT", true);
    let _ = dmz_acl.add(Rule {
        permit: true,
        protocol: Some(Protocol::Ip),
        from: Subnet::ANY,
        from_port: None,
        to: Subnet::ANY,
        to_port: None,
        detail: None,
    });

    let rtr = Router {
        interfaces,
        routes: vec![Route {
            to: sub("0.0.0.0/0"),
            via: ip("203.0.113.1"),
        }],
        dhcp: DhcpServer::default(),
        acls: vec![dmz_acl],
    };

    let srv_ad = Server {
        card: Pc {
            auto: false,
            address: Some(addr("10.10.40.10/24")),
            gateway: Some(ip("10.10.40.1")),
            dns: Some(ip("10.10.40.10")),
        },
        page: Some("Intranet AD Nordalis — Services annuaire opérationnels.".into()),
        names: vec![
            Record {
                name: "srv-ad01.nordalis.lan".into(),
                ip: ip("10.10.40.10"),
            },
            Record {
                name: "intranet.nordalis.lan".into(),
                ip: ip("10.10.40.10"),
            },
            Record {
                name: "portail.nordalis.fr".into(),
                ip: ip("172.16.50.10"),
            },
        ],
        dhcp: DhcpServer {
            pools: vec![
                Pool {
                    name: "VLAN10_SUPPORT".into(),
                    network: Some(sub("10.10.10.0/24")),
                    gateway: Some(ip("10.10.10.1")),
                    dns: Some(ip("10.10.40.10")),
                },
                Pool {
                    name: "VLAN20_COMPTA".into(),
                    network: Some(sub("10.10.20.0/24")),
                    gateway: Some(ip("10.10.20.1")),
                    dns: Some(ip("10.10.40.10")),
                },
                Pool {
                    name: "VLAN30_COMMERCIAL".into(),
                    network: Some(sub("10.10.30.0/24")),
                    gateway: Some(ip("10.10.30.1")),
                    dns: Some(ip("10.10.40.10")),
                },
            ],
            excluded: vec![
                Range {
                    first: ip("10.10.10.1"),
                    last: ip("10.10.10.20"),
                },
                Range {
                    first: ip("10.10.20.1"),
                    last: ip("10.10.20.20"),
                },
                Range {
                    first: ip("10.10.30.1"),
                    last: ip("10.10.30.20"),
                },
            ],
        },
    };

    let srv_web = Server {
        card: Pc {
            auto: false,
            address: Some(addr("172.16.50.10/24")),
            gateway: Some(ip("172.16.50.1")),
            dns: Some(ip("10.10.40.10")),
        },
        page: Some("Bienvenue sur le portail client Nordalis (DMZ HTTPS).".into()),
        names: Vec::new(),
        dhcp: DhcpServer::default(),
    };

    let static_pc = |address_str: &str, gw: &str| {
        Kind::Pc(Pc {
            auto: false,
            address: Some(addr(address_str)),
            gateway: Some(ip(gw)),
            dns: Some(ip("10.10.40.10")),
        })
    };

    let devices = vec![
        Device {
            id: DEV_SW_COEUR,
            name: "SW-COEUR".into(),
            x: 0.0,
            y: 0.0,
            kind: Kind::Switch(sw),
        },
        Device {
            id: DEV_RTR_NORDALIS,
            name: "RTR-NORDALIS".into(),
            x: 0.0,
            y: -180.0,
            kind: Kind::Router(rtr),
        },
        Device {
            id: DEV_PC_ACCUEIL,
            name: "PC-ACCUEIL".into(),
            x: -260.0,
            y: 120.0,
            kind: static_pc("10.10.10.11/24", "10.10.10.1"),
        },
        Device {
            id: DEV_PC_IT,
            name: "PC-IT".into(),
            x: -130.0,
            y: 160.0,
            kind: static_pc("10.10.10.10/24", "10.10.10.1"),
        },
        Device {
            id: DEV_PC_JULIE,
            name: "PC-JULIE".into(),
            x: 0.0,
            y: 170.0,
            kind: static_pc("10.10.20.10/24", "10.10.20.1"),
        },
        Device {
            id: DEV_PC_MARC,
            name: "PC-MARC".into(),
            x: 130.0,
            y: 160.0,
            kind: static_pc("10.10.30.10/24", "10.10.30.1"),
        },
        Device {
            id: DEV_PC_REUNION,
            name: "PC-REUNION".into(),
            x: 260.0,
            y: 120.0,
            kind: static_pc("10.10.10.15/24", "10.10.10.1"),
        },
        Device {
            id: DEV_SRV_AD01,
            name: "SRV-AD01".into(),
            x: -220.0,
            y: -80.0,
            kind: Kind::Server(srv_ad),
        },
        Device {
            id: DEV_SRV_WEB_DMZ,
            name: "SRV-WEB-DMZ".into(),
            x: 230.0,
            y: -180.0,
            kind: Kind::Server(srv_web),
        },
    ];

    let links = vec![
        Link {
            a: End {
                device: DEV_SW_COEUR,
                port: 0,
            },
            b: End {
                device: DEV_RTR_NORDALIS,
                port: 0,
            },
        },
        Link {
            a: End {
                device: DEV_RTR_NORDALIS,
                port: 1,
            },
            b: End {
                device: DEV_SRV_WEB_DMZ,
                port: 0,
            },
        },
        Link {
            a: End {
                device: DEV_SW_COEUR,
                port: 1,
            },
            b: End {
                device: DEV_PC_ACCUEIL,
                port: 0,
            },
        },
        Link {
            a: End {
                device: DEV_SW_COEUR,
                port: 2,
            },
            b: End {
                device: DEV_PC_IT,
                port: 0,
            },
        },
        Link {
            a: End {
                device: DEV_SW_COEUR,
                port: 3,
            },
            b: End {
                device: DEV_PC_JULIE,
                port: 0,
            },
        },
        Link {
            a: End {
                device: DEV_SW_COEUR,
                port: 4,
            },
            b: End {
                device: DEV_PC_MARC,
                port: 0,
            },
        },
        Link {
            a: End {
                device: DEV_SW_COEUR,
                port: 5,
            },
            b: End {
                device: DEV_PC_REUNION,
                port: 0,
            },
        },
        Link {
            a: End {
                device: DEV_SW_COEUR,
                port: 6,
            },
            b: End {
                device: DEV_SRV_AD01,
                port: 0,
            },
        },
    ];

    Topology { devices, links }
}

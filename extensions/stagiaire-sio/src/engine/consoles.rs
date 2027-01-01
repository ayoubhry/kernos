//! Consoles simulées des équipements de Nordalis :
//! Windows CMD, PowerShell Active Directory / SMB, Shell Linux, Cisco IOS
//! (propulsé par [`vmm_lab::Session`]) et console Pare-feu.

use std::fmt::Write as _;

use vmm_lab::{Kind, Range, Session};

use super::infra::{
    AdUser, DEV_PC_ACCUEIL, DEV_PC_IT, DEV_PC_JULIE, DEV_PC_MARC, DEV_PC_REUNION,
    DEV_RTR_NORDALIS, DEV_SRV_AD01, DEV_SW_COEUR, FirewallRule, InfraState, ip,
};
use super::world::EquipmentId;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConsoleKind {
    WindowsCmd(&'static str, u32),
    PowerShellAd,
    PowerShellFiles,
    LinuxBash,
    CiscoIos(u32),
    FirewallCli,
}

pub struct EquipmentConsole {
    pub kind: ConsoleKind,
    pub lines: Vec<String>,
    pub input: String,
    pub history: Vec<String>,
    pub recalled: usize,
    lab_session: Option<Session>,
    linux_cwd: String,
}

impl EquipmentConsole {
    pub fn for_equipment(eq: EquipmentId) -> Option<Self> {
        let kind = match eq {
            EquipmentId::PcAccueil => ConsoleKind::WindowsCmd("PC-ACCUEIL", DEV_PC_ACCUEIL),
            EquipmentId::TonPc => ConsoleKind::WindowsCmd("PC-IT-STAGIAIRE", DEV_PC_IT),
            EquipmentId::PcJulie => ConsoleKind::WindowsCmd("PC-JULIE", DEV_PC_JULIE),
            EquipmentId::PcMarc => ConsoleKind::WindowsCmd("PC-MARC", DEV_PC_MARC),
            EquipmentId::PcReunion => ConsoleKind::WindowsCmd("PC-REUNION", DEV_PC_REUNION),
            EquipmentId::SrvAd01 => ConsoleKind::PowerShellAd,
            EquipmentId::SrvFichiers => ConsoleKind::PowerShellFiles,
            EquipmentId::SrvLinux => ConsoleKind::LinuxBash,
            EquipmentId::SwCoeur => ConsoleKind::CiscoIos(DEV_SW_COEUR),
            EquipmentId::RtrNordalis => ConsoleKind::CiscoIos(DEV_RTR_NORDALIS),
            EquipmentId::FwNordalis => ConsoleKind::FirewallCli,
            _ => return None,
        };

        let lab_session = match kind {
            ConsoleKind::WindowsCmd(_, dev) | ConsoleKind::CiscoIos(dev) => {
                Some(Session::new(dev))
            }
            _ => None,
        };

        let banner = match kind {
            ConsoleKind::WindowsCmd(host, _) => format!(
                "Microsoft Windows [Version 10.0.22631] — {host}\nTapez « help » ou « ? » pour voir les commandes, Tab pour compléter."
            ),
            ConsoleKind::PowerShellAd => {
                "Windows PowerShell — SRV-AD01.nordalis.lan (Module ActiveDirectory & DHCP chargés)\nTapez « help » ou « ? » pour lister les cmdlets, Tab pour compléter.".into()
            }
            ConsoleKind::PowerShellFiles => {
                "Windows PowerShell — SRV-FICHIERS.nordalis.lan (Partages SMB & NTFS)\nTapez « help » ou « ? » pour voir les commandes.".into()
            }
            ConsoleKind::LinuxBash => {
                "Debian GNU/Linux 12 (bookworm) — srv-linux.nordalis.lan\nTapez « help » pour voir les commandes disponibles, Tab pour compléter.".into()
            }
            ConsoleKind::CiscoIos(_) => {
                "Console série IOS — Tapez « ? » pour les commandes du mode en cours, Tab pour compléter.".into()
            }
            ConsoleKind::FirewallCli => {
                "NordalisOS Firewall & WireGuard Appliance v4.2\nTapez « help » ou « show config » pour inspecter le pare-feu.".into()
            }
        };

        Some(Self {
            kind,
            lines: banner.lines().map(str::to_owned).collect(),
            input: String::new(),
            history: Vec::new(),
            recalled: 0,
            lab_session,
            linux_cwd: "/var/log".into(),
        })
    }

    pub fn prompt(&self, infra: &InfraState) -> String {
        match self.kind {
            ConsoleKind::WindowsCmd(host, _) => format!("C:\\Users\\Support@{host}> "),
            ConsoleKind::PowerShellAd => "PS C:\\Users\\Administrateur@SRV-AD01> ".into(),
            ConsoleKind::PowerShellFiles => "PS D:\\Partages@SRV-FICHIERS> ".into(),
            ConsoleKind::LinuxBash => format!("admin@srv-linux:{}$ ", self.linux_cwd),
            ConsoleKind::CiscoIos(_) => self
                .lab_session
                .as_ref()
                .map_or_else(|| "IOS> ".into(), |s| format!("{} ", s.prompt(&infra.lab))),
            ConsoleKind::FirewallCli => "fw-nordalis# ".into(),
        }
    }

    pub fn recall(&mut self, back: bool) {
        self.recalled = match back {
            true => self.recalled.saturating_sub(1),
            false => (self.recalled + 1).min(self.history.len()),
        };
        self.input = self.history.get(self.recalled).cloned().unwrap_or_default();
    }

    pub fn complete(&mut self, infra: &InfraState) {
        let trimmed = self.input.trim_start();
        if trimmed.is_empty() {
            return;
        }
        if let ConsoleKind::CiscoIos(_) = self.kind
            && let Some(session) = &self.lab_session
            && let Some(done) = session.complete(&infra.lab, trimmed)
        {
            self.input = done;
            return;
        }
        let candidates: &[&str] = match self.kind {
            ConsoleKind::WindowsCmd(_, _) => &[
                "ipconfig",
                "ipconfig /all",
                "ipconfig /renew",
                "ping ",
                "nslookup ",
                "tracert ",
                "netstat -ano",
                "gpupdate /force",
                "gpresult /r",
                "net user",
                "net start spooler",
                "net stop spooler",
                "net start glpi-agent",
                "sc query glpi-agent",
                "sc start glpi-agent",
                "tasklist",
                "taskkill /pid ",
                "logoff",
                "ip dhcp",
                "ip ",
                "help",
                "cls",
            ],
            ConsoleKind::PowerShellAd => &[
                "Get-ADUser ",
                "Get-ADUser -Filter *",
                "Unlock-ADAccount ",
                "Set-ADAccountPassword ",
                "Set-ADUser ",
                "New-ADUser ",
                "Disable-ADAccount ",
                "Get-ADGroupMember ",
                "Add-ADGroupMember ",
                "Remove-ADGroupMember ",
                "Get-WinEvent ",
                "Get-GPO",
                "New-GPLink ",
                "Get-DhcpServerv4Scope",
                "Set-DhcpServerv4Scope -ExpandPool",
                "Enable-ADMfa ",
                "help",
                "clear",
            ],
            ConsoleKind::PowerShellFiles => &[
                "Get-SmbShare",
                "Grant-SmbShareAccess ",
                "icacls ",
                "dir",
                "help",
                "clear",
            ],
            ConsoleKind::LinuxBash => &[
                "ls -lh",
                "cd ",
                "cat ",
                "grep ",
                "df -h",
                "du -sh /var/log/*",
                "rm /var/log/syslog.1",
                "logrotate -f /etc/logrotate.conf",
                "chmod 755 /var/www/intranet",
                "chown -R www-data:www-data /var/www/intranet",
                "systemctl status nginx",
                "systemctl restart nginx",
                "systemctl stop syncd",
                "journalctl -u nginx",
                "ip a",
                "ss -tunap",
                "kill -9 6612",
                "help",
                "clear",
            ],
            ConsoleKind::CiscoIos(_) => &[
                "enable",
                "configure terminal",
                "show vlan brief",
                "show interfaces status",
                "show interfaces trunk",
                "show ip interface brief",
                "show ip route",
                "show access-lists",
                "switchport port-security",
                "dot1x port-control auto",
            ],
            ConsoleKind::FirewallCli => &[
                "show config",
                "show rules",
                "show vpn",
                "show logs",
                "allow dmz-https",
                "block ip 185.220.101.42",
                "set vpn allowed-ips 10.10.0.0/16",
                "set vpn peer-key valid",
                "help",
                "clear",
            ],
        };

        let lower = trimmed.to_lowercase();
        let matches: Vec<&str> = candidates
            .iter()
            .copied()
            .filter(|c| c.to_lowercase().starts_with(&lower))
            .collect();
        if matches.len() == 1 {
            self.input = matches[0].to_owned();
        } else if matches.len() > 1 {
            let first = matches[0];
            let mut end = trimmed.len();
            while end < first.len() {
                let next = first
                    .char_indices()
                    .nth(first[..end].chars().count() + 1)
                    .map_or(first.len(), |(i, _)| i);
                let prefix = first[..next].to_lowercase();
                if matches.iter().all(|m| m.to_lowercase().starts_with(&prefix)) {
                    end = next;
                } else {
                    break;
                }
            }
            if end > trimmed.len() {
                self.input = first[..end].to_owned();
            }
        }
    }

    pub fn submit(&mut self, infra: &mut InfraState) -> String {
        let line = std::mem::take(&mut self.input);
        let prompt = self.prompt(infra);
        self.lines.push(format!("{prompt}{line}"));
        let trimmed = line.trim();
        if !trimmed.is_empty() && self.history.last().map(String::as_str) != Some(trimmed) {
            self.history.push(trimmed.to_owned());
        }
        self.recalled = self.history.len();
        if trimmed.is_empty() {
            return String::new();
        }
        if matches!(trimmed.to_lowercase().as_str(), "cls" | "clear") {
            self.lines.clear();
            return trimmed.to_owned();
        }

        let output = match self.kind {
            ConsoleKind::WindowsCmd(host, dev) => self.run_windows(infra, host, dev, trimmed),
            ConsoleKind::PowerShellAd => self.run_powershell_ad(infra, trimmed),
            ConsoleKind::PowerShellFiles => self.run_powershell_files(infra, trimmed),
            ConsoleKind::LinuxBash => self.run_linux(infra, trimmed),
            ConsoleKind::CiscoIos(dev) => self.run_cisco(infra, dev, trimmed),
            ConsoleKind::FirewallCli => self.run_firewall(infra, trimmed),
        };

        for l in output.lines() {
            self.lines.push(l.to_owned());
        }
        if self.lines.len() > 1500 {
            let drain = self.lines.len() - 1500;
            self.lines.drain(..drain);
        }
        trimmed.to_owned()
    }

    fn run_windows(&mut self, infra: &mut InfraState, host: &str, dev: u32, cmd: &str) -> String {
        let parts: Vec<&str> = cmd.split_whitespace().collect();
        let verb = parts[0].to_lowercase();
        let cable_ok = infra
            .workstations
            .get(host)
            .is_none_or(|w| w.cable_plugged && !w.isolated_from_network);

        match verb.as_str() {
            "help" | "?" => [
                "Commandes Windows disponibles :",
                "  ipconfig [/all | /renew]   Afficher ou renouveler la configuration IP",
                "  ip <adr/24> [gw] [dns]     Configurer l'adresse IP, passerelle et DNS",
                "  ip dhcp                    Passer la carte réseau en DHCP",
                "  ping <hôte|IP>             Tester la connectivité ICMP",
                "  nslookup <nom>             Tester la résolution DNS",
                "  tracert <hôte|IP>          Tracer la route réseau",
                "  netstat -ano               Afficher les connexions et processus actifs",
                "  gpupdate /force            Forcer l'application des stratégies de groupe (GPO)",
                "  gpresult /r                Afficher les GPO appliquées au poste",
                "  net user                   Lister les comptes locaux / sessions",
                "  logoff                     Fermer les sessions utilisateurs bloquées en arrière-plan",
                "  net stop|start spooler     Arrêter ou démarrer le spouleur d'impression",
                "  del spool                  Vider les travaux bloqués dans la file du spouleur",
                "  sc query|start glpi-agent  Vérifier ou démarrer l'agent d'inventaire GLPI",
                "  tasklist                   Lister les processus en cours",
                "  taskkill /pid <PID>        Terminer un processus suspect",
                "  cls                        Effacer l'écran",
            ]
            .join("\n"),

            "ipconfig" if !cable_ok => {
                "Configuration IP de Windows\n\nCarte Ethernet Ethernet0 :\n   Statut du média . . . . . . . . . : Média déconnecté".into()
            }
            "ipconfig" if parts.get(1).is_some_and(|p| p.eq_ignore_ascii_case("/renew")) => {
                if infra.ad.dhcp_pool_exhausted {
                    return "Erreur lors du renouvellement de l'interface Ethernet0 : aucun serveur DHCP n'a pu attribuer de bail (étendue épuisée).\nAdresse APIPA conservée : 169.254.48.19".into();
                }
                self.lab_session
                    .as_mut()
                    .map_or_else(String::new, |s| s.run(&mut infra.lab, cmd).text)
            }
            "ipconfig" | "ping" | "tracert" | "nslookup" | "arp" | "curl" | "ip" => {
                if !cable_ok && verb != "ip" {
                    return "Échec de la transmission : câble réseau débranché ou carte isolée.".into();
                }
                if let Some(session) = &mut self.lab_session {
                    let out = session.run(&mut infra.lab, cmd).text;
                    if verb == "ipconfig"
                        && infra.ad.dhcp_pool_exhausted
                        && infra
                            .lab
                            .topology
                            .device(dev)
                            .and_then(|d| d.kind.card())
                            .is_some_and(|c| c.auto)
                    {
                        return "Carte Ethernet Ethernet0 :\n   Autoconfiguration IPv4 (APIPA) : 169.254.48.19\n   Masque : 255.255.0.0\n   Passerelle par défaut : (aucune — échec DHCP)".into();
                    }
                    out
                } else {
                    String::new()
                }
            }
            "netstat" => {
                let mut out = String::from(
                    "Connexions actives\n  Proto  Adresse locale         Adresse distante       État            PID\n  TCP    0.0.0.0:135            0.0.0.0:0              LISTENING       912\n  TCP    10.10.x.x:49812        10.10.40.10:445        ESTABLISHED     4\n",
                );
                if let Some(ws) = infra.workstations.get(host)
                    && ws.malware_process.is_some()
                {
                    let _ = writeln!(
                        out,
                        "  TCP    10.10.30.10:51442      185.220.101.42:8443    ESTABLISHED     4812"
                    );
                }
                out
            }
            "tasklist" => {
                let mut out = String::from(
                    "Nom de l'image                 PID Nom de la session   Utilisation mémoire\n========================= ======== =================== ===================\nSystem                           4 Services                         148 Ko\nexplorer.exe                  2416 Console                       84 220 Ko\nspoolsv.exe                   1720 Services                      19 400 Ko\n",
                );
                if let Some(ws) = infra.workstations.get(host) {
                    if ws.glpi_agent_running {
                        let _ = writeln!(
                            out,
                            "glpi-agent.exe                3104 Services                      32 100 Ko"
                        );
                    }
                    if let Some(mal) = &ws.malware_process {
                        let _ = writeln!(
                            out,
                            "{mal:<25}     4812 Console                      612 900 Ko  [CPU 97%]"
                        );
                    }
                }
                out
            }
            "taskkill" => {
                let pid = parts.last().copied().unwrap_or("");
                if pid == "4812" || pid.eq_ignore_ascii_case("facture_urgente.exe") {
                    if let Some(ws) = infra.workstations.get_mut(host) {
                        if !ws.isolated_from_network && ws.cable_plugged {
                            return "ATTENTION : Le processus malveillant (PID 4812) se relance depuis le réseau ! Isolez d'abord le poste du réseau avant de nettoyer.".into();
                        }
                        if ws.malware_process.take().is_some() {
                            return "Opération réussie : le processus de PID 4812 (facture_urgente.exe) a été arrêté et mis en quarantaine.".into();
                        }
                    }
                    "Erreur : le processus 4812 est introuvable.".into()
                } else {
                    "Syntaxe : taskkill /pid 4812".into()
                }
            }
            "gpresult" => {
                let linked = infra
                    .ad
                    .gpos
                    .iter()
                    .find(|g| g.name == "GPO_Lecteur_Compta")
                    .is_some_and(|g| {
                        g.enabled && g.linked_ous.iter().any(|ou| ou == "OU=Comptabilite")
                    });
                let applied = infra
                    .workstations
                    .get(host)
                    .is_some_and(|w| w.gpupdate_done)
                    && linked;
                let mut out = format!(
                    "Résultat RSoP pour {host} (Domaine : nordalis.lan)\n---------------------------------------------------\nObjets Stratégie de groupe appliqués :\n  - GPO_Securite_Postes\n"
                );
                if host == "PC-JULIE" {
                    if applied {
                        let _ = writeln!(out, "  - GPO_Lecteur_Compta (Lecteur K: monté)");
                    } else if !linked {
                        let _ = writeln!(
                            out,
                            "  [!] GPO_Lecteur_Compta : NON LIÉE à OU=Comptabilite sur SRV-AD01"
                        );
                    } else {
                        let _ = writeln!(
                            out,
                            "  [!] GPO_Lecteur_Compta : En attente de rafraîchissement (gpupdate /force)"
                        );
                    }
                }
                out
            }
            "gpupdate" => {
                if let Some(ws) = infra.workstations.get_mut(host) {
                    ws.gpupdate_done = true;
                }
                "Mise à jour de la stratégie...\nLa mise à jour de la stratégie d'ordinateur et d'utilisateur s'est terminée sans erreur.".into()
            }
            "net" => {
                let sub_cmd = parts.get(1).map(|s| s.to_lowercase()).unwrap_or_default();
                let target = parts.get(2).map(|s| s.to_lowercase()).unwrap_or_default();
                match (sub_cmd.as_str(), target.as_str()) {
                    ("user", _) => {
                        let stuck = infra
                            .workstations
                            .get(host)
                            .and_then(|w| w.stuck_session_user.as_deref());
                        match stuck {
                            Some(u) => format!(
                                "Comptes & sessions sur {host} :\n  Administrateur   Support\n  [!] Session déconnectée active : {u} (utilisez « logoff »)"
                            ),
                            None => format!(
                                "Comptes sur {host} :\n  Administrateur   Support\nAucune session bloquée en arrière-plan."
                            ),
                        }
                    }
                    ("stop", "spooler") => {
                        if let Some(ws) = infra.workstations.get_mut(host) {
                            ws.spooler_running = false;
                        }
                        "Le service Spouleur d'impression a été arrêté.".into()
                    }
                    ("start", "spooler") => {
                        if let Some(ws) = infra.workstations.get_mut(host) {
                            ws.spooler_running = true;
                            if ws.print_queue_stuck {
                                return "Le service Spouleur a démarré, mais un document corrompu bloque toujours la file (videz-la avec « del spool »).".into();
                            }
                        }
                        "Le service Spouleur d'impression a démarré avec succès.".into()
                    }
                    ("start", "glpi-agent") => {
                        if let Some(ws) = infra.workstations.get_mut(host) {
                            ws.glpi_agent_running = true;
                        }
                        "Le service GLPI Agent a démarré et remonté l'inventaire.".into()
                    }
                    _ => "Syntaxe : net user | net stop spooler | net start spooler | net start glpi-agent".into(),
                }
            }
            "del" => {
                if let Some(ws) = infra.workstations.get_mut(host) {
                    ws.print_queue_stuck = false;
                    return "Fichiers .SPL/.SHD supprimés de C:\\Windows\\System32\\spool\\PRINTERS.".into();
                }
                "Aucun fichier à supprimer.".into()
            }
            "sc" => {
                let sub_cmd = parts.get(1).map(|s| s.to_lowercase()).unwrap_or_default();
                match sub_cmd.as_str() {
                    "query" => {
                        let running = infra
                            .workstations
                            .get(host)
                            .is_some_and(|w| w.glpi_agent_running);
                        format!(
                            "SERVICE_NAME: glpi-agent\n        STATE              : {}",
                            if running { "4  RUNNING" } else { "1  STOPPED" }
                        )
                    }
                    "start" => {
                        if let Some(ws) = infra.workstations.get_mut(host) {
                            ws.glpi_agent_running = true;
                        }
                        "SERVICE_NAME: glpi-agent\n        STATE              : 4  RUNNING (Inventaire envoyé à GLPI)".into()
                    }
                    _ => "Syntaxe : sc query glpi-agent | sc start glpi-agent".into(),
                }
            }
            "logoff" => {
                if let Some(ws) = infra.workstations.get_mut(host)
                    && let Some(u) = ws.stuck_session_user.take()
                {
                    return format!("Session arrière-plan de « {u} » fermée proprement sur {host}.");
                }
                "Aucune session arrière-plan bloquée sur ce poste.".into()
            }
            _ => format!(
                "« {} » n'est pas reconnu en tant que commande interne. Tapez « help ».",
                parts[0]
            ),
        }
    }

    fn run_powershell_ad(&mut self, infra: &mut InfraState, cmd: &str) -> String {
        let parts: Vec<&str> = cmd.split_whitespace().collect();
        let verb = parts[0].to_lowercase();

        match verb.as_str() {
            "help" | "?" => [
                "Cmdlets PowerShell Active Directory & Services (SRV-AD01) :",
                "  Get-ADUser <login | -Filter *>                  Inspecter un ou tous les comptes AD",
                "  Unlock-ADAccount <login>                        Déverrouiller un compte bloqué",
                "  Set-ADAccountPassword <login> -Temp             Définir un mot de passe temporaire",
                "  Set-ADUser <login> -ChangePasswordAtLogon $true Forcer le changement à la connexion",
                "  New-ADUser <login> -OU <OU=...>                 Créer un compte utilisateur dans une UO",
                "  Disable-ADAccount <login>                       Désactiver un compte compromis",
                "  Get-ADGroupMember <groupe>                      Lister les membres d'un groupe AD",
                "  Add-ADGroupMember <groupe> <login>              Ajouter un compte à un groupe",
                "  Remove-ADGroupMember <groupe> <login>           Retirer un compte d'un groupe",
                "  Enable-ADMfa <login>                            Activer le MFA et durcir le verrouillage",
                "  Get-WinEvent [-Id 4740|4625|4728|4624]          Consulter le journal Sécurité Windows",
                "  Get-GPO                                         Afficher les GPO et leurs liaisons",
                "  New-GPLink GPO_Lecteur_Compta OU=Comptabilite   Lier une GPO à une UO",
                "  Get-DhcpServerv4Scope                           Inspecter les étendues DHCP",
                "  Set-DhcpServerv4Scope -ExpandPool               Étendre la plage DHCP saturée",
            ]
            .join("\n"),

            "get-aduser" => {
                let arg = parts.get(1).copied().unwrap_or("-Filter");
                if arg.eq_ignore_ascii_case("-Filter") || arg == "*" {
                    let mut out = String::from(
                        "SamAccountName   Enabled  LockedOut  MFA    OU                  Groupes\n--------------   -------  ---------  ---    --                  -------\n",
                    );
                    for u in &infra.ad.users {
                        let _ = writeln!(
                            out,
                            "{:<16} {:<8} {:<10} {:<6} {:<19} {}",
                            u.login,
                            u.enabled,
                            u.locked,
                            u.mfa_enabled,
                            u.ou,
                            u.groups.join(", ")
                        );
                    }
                    out
                } else {
                    let login = clean_arg(arg);
                    match infra.user(login) {
                        Some(u) => format!(
                            "DistinguishedName     : CN={}, {}, DC=nordalis, DC=lan\nSamAccountName        : {}\nEnabled               : {}\nLockedOut             : {}{}\nChangePasswordAtLogon : {}\nMFA                   : {}\nMemberOf              : {}",
                            u.full_name,
                            u.ou,
                            u.login,
                            u.enabled,
                            u.locked,
                            u.locked_source
                                .as_deref()
                                .map_or(String::new(), |s| format!(" (Source : {s})")),
                            u.must_change_password,
                            u.mfa_enabled,
                            u.groups.join(", ")
                        ),
                        None => format!(
                            "Get-ADUser : Impossible de trouver un objet avec l'identité « {login} »."
                        ),
                    }
                }
            }
            "unlock-adaccount" => {
                let Some(raw) = parts.get(1) else {
                    return "Syntaxe : Unlock-ADAccount <login>".into();
                };
                let login = clean_arg(raw);
                let still_stuck_reunion = infra
                    .workstations
                    .get("PC-REUNION")
                    .and_then(|w| w.stuck_session_user.as_deref())
                    .is_some_and(|u| u.eq_ignore_ascii_case(login));
                let Some(user) = infra.user_mut(login) else {
                    return format!("Unlock-ADAccount : Compte « {login} » introuvable.");
                };
                if still_stuck_reunion {
                    user.locked = true;
                    return format!(
                        "AVERTISSEMENT : Le compte « {login} » s'est REVERROUILLÉ aussitôt ! (Journal 4740 : session bloquée sur PC-REUNION)."
                    );
                }
                user.locked = false;
                user.locked_source = None;
                format!("Compte Active Directory « {login} » déverrouillé avec succès.")
            }
            "set-adaccountpassword" => {
                let Some(raw) = parts.get(1) else {
                    return "Syntaxe : Set-ADAccountPassword <login> -Temp".into();
                };
                let login = clean_arg(raw);
                let Some(user) = infra.user_mut(login) else {
                    return format!("Set-ADAccountPassword : Compte « {login} » introuvable.");
                };
                user.temp_password_set = true;
                format!(
                    "Mot de passe temporaire attribué à « {login} ». Pensez à imposer son changement (Set-ADUser {login} -ChangePasswordAtLogon $true)."
                )
            }
            "set-aduser" => {
                let Some(raw) = parts.get(1) else {
                    return "Syntaxe : Set-ADUser <login> -ChangePasswordAtLogon $true".into();
                };
                let login = clean_arg(raw);
                let lower = cmd.to_lowercase();
                let Some(user) = infra.user_mut(login) else {
                    return format!("Set-ADUser : Compte « {login} » introuvable.");
                };
                if lower.contains("changepasswordatlogon") {
                    user.must_change_password = !lower.contains("$false");
                    return format!(
                        "Propriété ChangePasswordAtLogon = {} appliquée sur « {login} ».",
                        user.must_change_password
                    );
                }
                "Option appliquée.".into()
            }
            "new-aduser" => {
                let Some(raw) = parts.get(1) else {
                    return "Syntaxe : New-ADUser t.bernard -OU OU=Commercial".into();
                };
                let login = clean_arg(raw).to_lowercase();
                if infra.user(&login).is_some() {
                    return format!("New-ADUser : Le compte « {login} » existe déjà.");
                }
                let ou = parts
                    .iter()
                    .position(|p| p.eq_ignore_ascii_case("-OU") || p.eq_ignore_ascii_case("-Path"))
                    .and_then(|i| parts.get(i + 1))
                    .copied()
                    .unwrap_or("OU=Commercial");
                let normalized_ou = if ou.to_uppercase().starts_with("OU=") {
                    ou.to_owned()
                } else {
                    format!("OU={ou}")
                };
                infra.ad.users.push(AdUser {
                    login: login.clone(),
                    full_name: "Thomas Bernard".into(),
                    ou: normalized_ou.clone(),
                    enabled: true,
                    locked: false,
                    locked_source: None,
                    temp_password_set: true,
                    must_change_password: true,
                    mfa_enabled: true,
                    groups: vec!["Utilisateurs du domaine".into()],
                });
                format!(
                    "Compte « {login} » créé dans {normalized_ou}. Ajoutez-le à son groupe métier (moindre privilège)."
                )
            }
            "disable-adaccount" => {
                let Some(raw) = parts.get(1) else {
                    return "Syntaxe : Disable-ADAccount <login>".into();
                };
                let login = clean_arg(raw);
                if login.eq_ignore_ascii_case("n.benali") || login.eq_ignore_ascii_case("l.moreau")
                {
                    return "Refusé : ne désactivez pas les administrateurs légitimes de Nordalis !".into();
                }
                let Some(user) = infra.user_mut(login) else {
                    return format!("Disable-ADAccount : Compte « {login} » introuvable.");
                };
                user.enabled = false;
                format!("Compte « {login} » désactivé.")
            }
            "get-adgroupmember" => {
                let Some(raw) = parts.get(1) else {
                    return "Groupes disponibles : GRP_Compta, GRP_Commercial, GRP_Accueil, GRP_VPN, GRP_Admins_Domaine".into();
                };
                let group = clean_arg(raw);
                let members: Vec<_> = infra
                    .ad
                    .users
                    .iter()
                    .filter(|u| u.groups.iter().any(|g| g.eq_ignore_ascii_case(group)))
                    .map(|u| format!("  - {} ({}, actif={})", u.login, u.full_name, u.enabled))
                    .collect();
                if members.is_empty() {
                    format!("Aucun membre dans « {group} ».")
                } else {
                    format!("Membres de {group} :\n{}", members.join("\n"))
                }
            }
            "add-adgroupmember" => {
                let (Some(g_raw), Some(u_raw)) = (parts.get(1), parts.get(2)) else {
                    return "Syntaxe : Add-ADGroupMember <groupe> <login>".into();
                };
                let (group, login) = (clean_arg(g_raw), clean_arg(u_raw));
                let Some(user) = infra.user_mut(login) else {
                    return format!("Utilisateur « {login} » introuvable.");
                };
                if !user.groups.iter().any(|g| g.eq_ignore_ascii_case(group)) {
                    user.groups.push(group.to_owned());
                }
                format!("« {login} » ajouté au groupe « {group} ».")
            }
            "remove-adgroupmember" => {
                let (Some(g_raw), Some(u_raw)) = (parts.get(1), parts.get(2)) else {
                    return "Syntaxe : Remove-ADGroupMember <groupe> <login>".into();
                };
                let (group, login) = (clean_arg(g_raw), clean_arg(u_raw));
                if group.eq_ignore_ascii_case("GRP_Admins_Domaine")
                    && (login.eq_ignore_ascii_case("n.benali")
                        || login.eq_ignore_ascii_case("l.moreau"))
                {
                    return "Refusé : Nadia et Laurent sont les administrateurs légitimes.".into();
                }
                let Some(user) = infra.user_mut(login) else {
                    return format!("Utilisateur « {login} » introuvable.");
                };
                user.groups.retain(|g| !g.eq_ignore_ascii_case(group));
                format!("« {login} » retiré du groupe « {group} ».")
            }
            "enable-admfa" => {
                let login = parts.get(1).map(|s| clean_arg(s)).unwrap_or("all");
                for u in &mut infra.ad.users {
                    if login.eq_ignore_ascii_case("all") || u.login.eq_ignore_ascii_case(login) {
                        u.mfa_enabled = true;
                        u.locked = false;
                    }
                }
                infra.ad.lockout_threshold = 5;
                "MFA activé et politique de verrouillage anti-force brute appliquée (seuil : 5 essais).".into()
            }
            "get-winevent" => {
                let filter_id = parts.iter().find_map(|p| p.parse::<u32>().ok());
                let mut out = String::from(
                    "TimeCreated  Id    Source       Message\n-----------  --    ------       -------\n",
                );
                for ev in &infra.ad.events {
                    if filter_id.is_none_or(|id| id == ev.id) {
                        let _ = writeln!(
                            out,
                            "{:<12} {:<5} {:<12} {}",
                            ev.time, ev.id, ev.source, ev.message
                        );
                    }
                }
                out
            }
            "get-gpo" => {
                let mut out = String::from(
                    "Nom GPO               Actif  UO liées\n-------               -----  --------\n",
                );
                for g in &infra.ad.gpos {
                    let _ = writeln!(
                        out,
                        "{:<21} {:<6} {}",
                        g.name,
                        g.enabled,
                        if g.linked_ous.is_empty() {
                            "(aucune liaison)".into()
                        } else {
                            g.linked_ous.join(", ")
                        }
                    );
                }
                out
            }
            "new-gplink" => {
                let gpo_name = parts.get(1).copied().unwrap_or("GPO_Lecteur_Compta");
                let ou_name = parts.get(2).copied().unwrap_or("OU=Comptabilite");
                if let Some(g) = infra
                    .ad
                    .gpos
                    .iter_mut()
                    .find(|g| g.name.eq_ignore_ascii_case(gpo_name))
                {
                    g.enabled = true;
                    if !g.linked_ous.iter().any(|o| o.eq_ignore_ascii_case(ou_name)) {
                        g.linked_ous.push(ou_name.to_owned());
                    }
                    return format!(
                        "Liaison GPO « {} » -> « {ou_name} » créée. Exécutez « gpupdate /force » sur le poste concerné.",
                        g.name
                    );
                }
                format!("GPO « {gpo_name} » introuvable.")
            }
            "get-dhcpserverv4scope" => {
                let status = if infra.ad.dhcp_pool_exhausted {
                    "SATURÉE (100% utilisés)"
                } else {
                    "Saine (22% utilisés)"
                };
                format!(
                    "ScopeId         Name               State   Occupation\n-------         ----               -----   ----------\n10.10.10.0      VLAN10_SUPPORT     Active  Saine\n10.10.20.0      VLAN20_COMPTA      Active  Saine\n10.10.30.0      VLAN30_COMMERCIAL  Active  {status}"
                )
            }
            "set-dhcpserverv4scope" => {
                infra.ad.dhcp_pool_exhausted = false;
                if let Some(srv) = infra.lab.topology.device_mut(DEV_SRV_AD01)
                    && let Kind::Server(s) = &mut srv.kind
                {
                    s.dhcp.excluded.retain(|r| r.last != ip("10.10.30.254"));
                    s.dhcp.exclude(Range {
                        first: ip("10.10.30.1"),
                        last: ip("10.10.30.20"),
                    });
                }
                infra.lab.refresh();
                "Étendue DHCP VLAN30_COMMERCIAL étendue. Renouvelez le bail client (ipconfig /renew).".into()
            }
            _ => format!(
                "{} : Applet de commande inconnue. Tapez « help ».",
                parts[0]
            ),
        }
    }

    fn run_powershell_files(&mut self, infra: &mut InfraState, cmd: &str) -> String {
        let parts: Vec<&str> = cmd.split_whitespace().collect();
        let verb = parts[0].to_lowercase();
        match verb.as_str() {
            "help" | "?" => [
                "Commandes Serveur de fichiers (SRV-FICHIERS) :",
                "  Get-SmbShare                                           Lister les partages SMB et NTFS",
                "  Grant-SmbShareAccess Compta GRP_Compta                 Autoriser un groupe sur SMB",
                "  icacls D:\\Partages\\Compta                              Afficher les ACL NTFS",
                "  icacls D:\\Partages\\Compta /grant GRP_Compta:(OI)(CI)M  Accorder les droits NTFS",
                "  dir                                                    Lister les fichiers",
            ]
            .join("\n"),
            "get-smbshare" => {
                let mut out = String::new();
                for s in &infra.shares {
                    let _ = writeln!(
                        out,
                        "Partage : \\\\SRV-FICHIERS\\{}\n  Chemin       : {}\n  Droits SMB   : {}\n  Droits NTFS  : {}",
                        s.name,
                        s.path,
                        s.share_groups.join(", "),
                        s.ntfs_groups.join(", "),
                    );
                }
                out
            }
            "grant-smbshareaccess" => {
                let group = parts.get(2).copied().unwrap_or("GRP_Compta");
                if let Some(s) = infra.shares.first_mut()
                    && !s.share_groups.iter().any(|g| g.eq_ignore_ascii_case(group))
                {
                    s.share_groups.push(group.to_owned());
                }
                format!("Autorisation SMB accordée à « {group} ».")
            }
            "icacls" => {
                if cmd.to_lowercase().contains("/grant") {
                    if let Some(s) = infra.shares.first_mut()
                        && !s.ntfs_groups.iter().any(|g| g == "GRP_Compta")
                    {
                        s.ntfs_groups.push("GRP_Compta".into());
                    }
                    "D:\\Partages\\Compta : 1 fichier correctement traité (GRP_Compta : Modification NTFS).".into()
                } else if let Some(s) = infra.shares.first() {
                    format!("D:\\Partages\\Compta — NTFS : {}", s.ntfs_groups.join(", "))
                } else {
                    String::new()
                }
            }
            "dir" | "ls" => {
                let Some(s) = infra.shares.first() else {
                    return String::new();
                };
                if s.encrypted_by_ransomware {
                    "Répertoire de D:\\Partages\\Compta\n  Bilan_Compta_2026.xlsx.nordlock\n  LISEZ_MOI_RANCON.txt".into()
                } else if s.missing_file.is_some() {
                    "Répertoire de D:\\Partages\\Compta\n  Factures_Q4.pdf\n  [Absent : Bilan_Compta_2026.xlsx]".into()
                } else {
                    "Répertoire de D:\\Partages\\Compta\n  Bilan_Compta_2026.xlsx   (428 Ko)\n  Factures_Q4.pdf          (1 120 Ko)".into()
                }
            }
            _ => format!("Commande inconnue « {} ». Tapez « help ».", parts[0]),
        }
    }

    fn run_linux(&mut self, infra: &mut InfraState, cmd: &str) -> String {
        let parts: Vec<&str> = cmd.split_whitespace().collect();
        let verb = parts[0];
        match verb {
            "help" | "?" => [
                "Commandes GNU/Linux disponibles (srv-linux) :",
                "  df -h                                  Espace disque des partitions",
                "  du -sh /var/log/*                      Taille des journaux",
                "  ls [-lh] [chemin] | cd | pwd           Navigation et permissions",
                "  cat <fichier> | grep <motif> <fichier> Lecture des logs",
                "  rm /var/log/syslog.1                   Supprimer le log géant",
                "  logrotate -f /etc/logrotate.conf       Forcer la rotation des journaux",
                "  chmod | chown                          Permissions /var/www/intranet",
                "  systemctl status|restart|stop <srv>    Gérer nginx ou syncd",
                "  journalctl -u nginx                    Lire les journaux Nginx",
                "  ip a | ss -tunap                       Interfaces et sockets actifs",
                "  kill -9 <PID>                          Terminer un processus suspect",
            ]
            .join("\n"),
            "pwd" => self.linux_cwd.clone(),
            "cd" => {
                self.linux_cwd = parts.get(1).copied().unwrap_or("/var/log").to_owned();
                String::new()
            }
            "df" => format!(
                "Sys. de fichiers Taille Utilisé Dispo Uti% Monté sur\n/dev/vda1           12G    3,1G  8,9G  26% /\n/dev/vda2           20G   {:>4}G {:>4}G {:>3}% /var",
                (20 * u16::from(infra.linux.var_usage_percent)) / 100,
                20 - (20 * u16::from(infra.linux.var_usage_percent)) / 100,
                infra.linux.var_usage_percent
            ),
            "du" => {
                if infra.linux.huge_log_present {
                    "28M\t/var/log/auth.log\n19,4G\t/var/log/syslog.1\n12M\t/var/log/nginx".into()
                } else {
                    "28M\t/var/log/auth.log\n4,0M\t/var/log/syslog.1.gz\n12M\t/var/log/nginx"
                        .into()
                }
            }
            "ls" => {
                if infra.linux.huge_log_present {
                    "-rw-r----- 1 syslog adm  28M auth.log\n-rw-r----- 1 syslog adm 19G syslog.1".into()
                } else {
                    "-rw-r----- 1 syslog adm  28M auth.log\n-rw-r----- 1 syslog adm 4,0M syslog.1.gz".into()
                }
            }
            "cat" | "grep" => {
                "Dec 30 02:16:44 srv-linux syncd[6612]: Outbound TLS stream -> 185.220.101.42:443 (482 MB sent)".into()
            }
            "rm" | "truncate" => {
                if cmd.contains("syslog.1") {
                    infra.linux.huge_log_present = false;
                    infra.linux.var_usage_percent = 24;
                    "Fichier /var/log/syslog.1 nettoyé.".into()
                } else {
                    "rm: précisez /var/log/syslog.1".into()
                }
            }
            "logrotate" => {
                infra.linux.huge_log_present = false;
                infra.linux.var_usage_percent = 22;
                infra.linux.logrotate_configured = true;
                "Rotation et compression des journaux effectuées.".into()
            }
            "chmod" | "chown" => {
                infra.linux.intranet_permissions_ok = true;
                "Permissions mises à jour sur /var/www/intranet.".into()
            }
            "systemctl" => {
                let action = parts.get(1).copied().unwrap_or("status");
                let svc = parts.get(2).copied().unwrap_or("nginx");
                match (action, svc) {
                    ("status", "nginx") => {
                        if infra.linux.nginx_running {
                            "● nginx.service - active (running)".into()
                        } else {
                            "× nginx.service - failed (No space left on device)".into()
                        }
                    }
                    ("restart" | "start", "nginx") => {
                        if infra.linux.var_usage_percent >= 99 {
                            return "Job for nginx.service failed: No space left on device (/var plein à 100%).".into();
                        }
                        infra.linux.nginx_running = true;
                        "nginx.service redémarré avec succès.".into()
                    }
                    ("stop" | "disable", "syncd") => {
                        infra.linux.rogue_exfil_daemon = false;
                        "Service clandestin syncd arrêté.".into()
                    }
                    _ => format!("systemctl {action} {svc} : exécuté."),
                }
            }
            "journalctl" => {
                if infra.linux.var_usage_percent >= 99 {
                    "nginx[1120]: [emerg] write() \"/var/log/nginx/access.log\" failed (28: No space left on device)".into()
                } else {
                    "systemd[1]: Started A high performance web server.".into()
                }
            }
            "ip" => "2: eth0: inet 10.10.40.20/24".into(),
            "ss" => {
                let mut out = String::from(
                    "Netid  State   Local Address:Port     Peer Address:Port        Process\ntcp    LISTEN  0.0.0.0:80             0.0.0.0:*                users:((\"nginx\",pid=1420))\n",
                );
                if infra.linux.rogue_exfil_daemon {
                    let _ = writeln!(
                        out,
                        "tcp    ESTAB   10.10.40.20:48922      185.220.101.42:443       users:((\"syncd\",pid=6612))  [EXFILTRATION]"
                    );
                }
                out
            }
            "kill" => {
                if cmd.contains("6612") {
                    infra.linux.rogue_exfil_daemon = false;
                    "Processus 6612 (/tmp/.syncd) terminé.".into()
                } else {
                    "Syntaxe : kill -9 6612".into()
                }
            }
            _ => format!("bash: {verb} : commande introuvable (tapez « help »)"),
        }
    }

    fn run_cisco(&mut self, infra: &mut InfraState, dev: u32, cmd: &str) -> String {
        let lower = cmd.trim().to_lowercase();
        if dev == DEV_SW_COEUR
            && (lower.starts_with("switchport port-security")
                || lower.starts_with("dot1x port-control"))
        {
            if let Some(p) = infra.patch.ports.iter_mut().find(|p| p.sw_port == 7) {
                p.port_security_8021x = true;
                p.rogue_device = None;
            }
            if let Some(sw_dev) = infra.lab.topology.device_mut(DEV_SW_COEUR)
                && let Kind::Switch(sw) = &mut sw_dev.kind
                && let Some(port8) = sw.ports.get_mut(7)
            {
                port8.enabled = false;
            }
            infra.lab.refresh();
            return "Sécurité des ports / 802.1X activée : port non authentifié bloqué.".into();
        }

        let Some(session) = &mut self.lab_session else {
            return String::new();
        };
        let out = session.run(&mut infra.lab, cmd);
        if dev == DEV_SW_COEUR
            && let Some(sw_dev) = infra.lab.topology.device(DEV_SW_COEUR)
            && let Kind::Switch(sw) = &sw_dev.kind
            && sw.ports.get(7).is_some_and(|p| !p.enabled)
            && let Some(p) = infra.patch.ports.iter_mut().find(|p| p.sw_port == 7)
        {
            p.rogue_device = None;
        }
        out.text
    }

    fn run_firewall(&mut self, infra: &mut InfraState, cmd: &str) -> String {
        let lower = cmd.to_lowercase();
        if lower == "help" || lower == "?" {
            return [
                "Commandes Pare-feu & VPN (FW-NORDALIS) :",
                "  show config | show rules                Politique de filtrage et DMZ",
                "  show vpn                                Configuration WireGuard",
                "  show logs                               Journaux de flux",
                "  allow dmz-https                         Autoriser TCP 443 vers SRV-WEB-DMZ",
                "  block ip 185.220.101.42                 Bloquer l'IP distante malveillante",
                "  set vpn allowed-ips 10.10.0.0/16        Corriger le sous-réseau VPN",
                "  set vpn peer-key valid                  Valider la clé publique WireGuard",
            ]
            .join("\n");
        }
        if lower == "show config" || lower == "show rules" {
            let mut out = String::from("Règles de filtrage FW-NORDALIS :\n");
            for r in &infra.firewall.rules {
                let _ = writeln!(
                    out,
                    "  #{:<3} {:<5} {:<20} -> {:<25} [{}]",
                    r.id, r.action, r.src, r.dst, r.proto_port
                );
            }
            let _ = writeln!(
                out,
                "Flux HTTPS -> DMZ : {} | Blocage 185.220.101.42 : {}",
                if infra.firewall.dmz_https_open { "AUTORISÉ" } else { "BLOQUÉ" },
                if infra.firewall.exfil_ip_blocked { "ACTIF" } else { "Aucun" }
            );
            return out;
        }
        if lower == "show vpn" {
            return format!(
                "Interface WireGuard wg0\n  Pair : m.dupuis-laptop | Clé : {} | AllowedIPs : {}",
                if infra.firewall.vpn_peer_key_ok { "Valide" } else { "INVALIDE" },
                infra.firewall.vpn_allowed_ips
            );
        }
        if lower == "show logs" {
            return infra.firewall.logs.join("\n");
        }
        if lower == "allow dmz-https" {
            infra.firewall.dmz_https_open = true;
            if let Some(rtr_dev) = infra.lab.topology.device_mut(DEV_RTR_NORDALIS)
                && let Kind::Router(rtr) = &mut rtr_dev.kind
            {
                for iface in &mut rtr.interfaces {
                    iface.acl_out = None;
                    iface.acl_in = None;
                }
            }
            infra.lab.refresh();
            return "Règle ajoutée : ALLOW WAN/LAN -> 172.16.50.10 TCP 443.".into();
        }
        if lower.starts_with("block ip") {
            infra.firewall.exfil_ip_blocked = true;
            infra.firewall.rules.insert(
                0,
                FirewallRule {
                    id: 1,
                    action: "DENY".into(),
                    src: "ANY".into(),
                    dst: "185.220.101.42".into(),
                    proto_port: "ANY".into(),
                    comment: "Blocage C2 / Exfiltration".into(),
                },
            );
            return "IP 185.220.101.42 bloquée sur FW-NORDALIS.".into();
        }
        if lower.starts_with("set vpn allowed-ips") {
            let cidr = cmd.split_whitespace().last().unwrap_or("10.10.0.0/16");
            infra.firewall.vpn_allowed_ips = cidr.to_owned();
            return format!("WireGuard AllowedIPs mis à jour : {cidr}");
        }
        if lower.starts_with("set vpn peer-key") {
            infra.firewall.vpn_peer_key_ok = true;
            return "Clé publique WireGuard validée.".into();
        }
        "Commande inconnue. Tapez « help ».".into()
    }
}

fn clean_arg(raw: &str) -> &str {
    raw.trim_matches(|c| c == '"' || c == '\'')
}

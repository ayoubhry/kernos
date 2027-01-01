//! Les 5 chapitres, les 24 tickets progressifs, le scénario final de crise
//! (rançongiciel + RGPD), le classeur de procédures à 3 niveaux, les fiches de
//! cours BTS SIO SISR et les mini-quiz de passage de grade.

use serde::{Deserialize, Serialize};
use vmm_lab::{Acl, Kind, Protocol, Range, Rule, Subnet};

use super::infra::{
    AdUser, BackupSnapshot, DEV_PC_JULIE, DEV_PC_MARC, DEV_PC_REUNION, DEV_RTR_NORDALIS,
    DEV_SRV_AD01, DEV_SRV_WEB_DMZ, DEV_SW_COEUR, DisplaySource, InfraState, SuspiciousMail,
    WinEvent, addr, ip, sub,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Chapter {
    Stagiaire = 1,
    Technicien = 2,
    Administrateur = 3,
    Expert = 4,
    Final = 5,
}

impl Chapter {
    pub fn grade_title(self) -> &'static str {
        match self {
            Self::Stagiaire => "Chapitre 1 — Stagiaire SIO",
            Self::Technicien => "Chapitre 2 — Technicien Support & Réseau",
            Self::Administrateur => "Chapitre 3 — Administrateur Systèmes & Réseaux",
            Self::Expert => "Chapitre 4 — Expert Cybersécurité SISR",
            Self::Final => "Chapitre 5 — Cellule de Crise (Rançongiciel)",
        }
    }

    pub fn short_grade(self) -> &'static str {
        match self {
            Self::Stagiaire => "Stagiaire",
            Self::Technicien => "Technicien",
            Self::Administrateur => "Administrateur",
            Self::Expert => "Expert SISR",
            Self::Final => "Référent Crise",
        }
    }

    pub fn hidden_thread(self) -> &'static str {
        match self {
            Self::Stagiaire => "Arrivée chez Nordalis, premiers appels… et un appel masqué suspect.",
            Self::Technicien => "Autonomie sur le parc… pendant qu'un boîtier inconnu sonde le réseau.",
            Self::Administrateur => "Serveurs, VLAN et DMZ… des connexions nocturnes apparaissent dans les journaux.",
            Self::Expert => "L'attaque se précise : phishing ciblé, force brute, élévation de privilèges et exfiltration.",
            Self::Final => "Alerte rouge : un rançongiciel chiffre le serveur de fichiers. Contenir, restaurer, déclarer.",
        }
    }

    pub fn next(self) -> Option<Self> {
        match self {
            Self::Stagiaire => Some(Self::Technicien),
            Self::Technicien => Some(Self::Administrateur),
            Self::Administrateur => Some(Self::Expert),
            Self::Expert => Some(Self::Final),
            Self::Final => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Priority {
    Basse,
    Normale,
    Haute,
    Critique,
}

impl Priority {
    pub fn label(self) -> &'static str {
        match self {
            Self::Basse => "Basse",
            Self::Normale => "Normale",
            Self::Haute => "Haute",
            Self::Critique => "CRITIQUE",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum BtsBloc {
    Bloc1Support,
    Bloc2AdminSISR,
    Bloc3Cybersecurite,
}

impl BtsBloc {
    pub fn code(self) -> &'static str {
        match self {
            Self::Bloc1Support => "Bloc 1 — Support et mise à disposition de services",
            Self::Bloc2AdminSISR => "Bloc 2 — Administration des systèmes et des réseaux (SISR)",
            Self::Bloc3Cybersecurite => "Bloc 3 — Cybersécurité des services informatiques",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct BinderHelp {
    pub hint: &'static str,
    pub method: &'static str,
    pub step_by_step: &'static str,
}

#[derive(Debug, Clone, Copy)]
pub struct CourseSheet {
    pub title: &'static str,
    pub bloc: BtsBloc,
    pub competence: &'static str,
    pub summary: &'static str,
    pub key_commands: &'static str,
}

#[derive(Debug, Clone, Copy)]
pub struct TicketDef {
    pub id: u8,
    pub chapter: Chapter,
    pub title: &'static str,
    pub requester: &'static str,
    pub priority: Priority,
    pub sla_minutes: u16,
    pub description: &'static str,
    pub binder: BinderHelp,
    pub causes: [&'static str; 3],
    pub correct_cause: usize,
    pub solutions: [&'static str; 3],
    pub correct_solution: usize,
    pub sheet: CourseSheet,
}

#[derive(Debug, Clone)]
pub struct StateEvaluation {
    pub technical_ok: bool,
    pub checklist: Vec<(&'static str, bool)>,
    pub nadia_warning: Option<String>,
    pub security_fault: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct QuizQuestion {
    pub prompt: &'static str,
    pub choices: [&'static str; 3],
    pub correct: usize,
    pub explanation: &'static str,
}

pub const TICKETS: &[TicketDef] = &[
    TicketDef {
        id: 1,
        chapter: Chapter::Stagiaire,
        title: "Compte AD bloqué à répétition",
        requester: "Julie Martin (Comptabilité)",
        priority: Priority::Haute,
        sla_minutes: 30,
        description: "Bonjour, mon compte Windows « j.martin » se verrouille toutes les deux minutes alors que je tape le bon mot de passe ! Hier soir j'étais en salle de réunion avant de changer mon mot de passe.",
        binder: BinderHelp {
            hint: "Un compte AD qui se reverrouille tout seul a souvent une ancienne session restée ouverte sur un autre PC. Consultez les journaux de SRV-AD01.",
            method: "1. Sur SRV-AD01, cherchez l'événement 4740 (verrouillage de compte) pour identifier le poste source.\n2. Allez sur ce poste fermer la session bloquée.\n3. Déverrouillez ensuite j.martin sur SRV-AD01.",
            step_by_step: "1. Salle serveur -> SRV-AD01 (Console) : `Get-WinEvent 4740` (source : PC-REUNION).\n2. Salle de réunion -> PC-REUNION : onglet Tâche « Fermer la session bloquée » ou Console `logoff`.\n3. Salle serveur -> SRV-AD01 : `Unlock-ADAccount j.martin` (ou bouton dans Tâche).",
        },
        causes: [
            "Une ancienne session restée ouverte sur PC-REUNION rejouait l'ancien mot de passe",
            "Le câble réseau du poste de Julie était débranché",
            "Le serveur DNS principal ne résolvait plus le domaine",
        ],
        correct_cause: 0,
        solutions: [
            "Identifier la source via l'ID 4740, fermer la session sur PC-REUNION puis déverrouiller j.martin",
            "Supprimer et recréer le compte Active Directory de Julie",
            "Ajouter Julie au groupe Administrateurs du domaine",
        ],
        correct_solution: 0,
        sheet: CourseSheet {
            title: "Verrouillage Active Directory & Événement 4740",
            bloc: BtsBloc::Bloc1Support,
            competence: "Gérer les identités et diagnostiquer un incident d'authentification AD",
            summary: "Dans Active Directory, l'événement de sécurité ID 4740 sur le contrôleur de domaine indique quel poste client (« Caller Computer Name ») a provoqué le verrouillage. Déverrouiller sans fermer la session fautive ne résout pas la cause racine.",
            key_commands: "Get-WinEvent 4740 | Get-ADUser j.martin | Unlock-ADAccount j.martin | logoff",
        },
    },
    TicketDef {
        id: 2,
        chapter: Chapter::Stagiaire,
        title: "Mot de passe oublié au retour de congés",
        requester: "Marc Dupuis (Commercial)",
        priority: Priority::Normale,
        sla_minutes: 45,
        description: "Salut ! Je rentre de deux semaines de congés, impossible de me souvenir de mon mot de passe Windows (« m.dupuis »). Peux-tu me dépanner rapidement ? Je suis à mon bureau.",
        binder: BinderHelp {
            hint: "Vérifiez toujours l'identité du demandeur, attribuez un mot de passe temporaire et forcez son changement dès la première ouverture de session.",
            method: "Sur SRV-AD01 :\n1. Réinitialisez le mot de passe de `m.dupuis` avec un mot de passe temporaire.\n2. Activez `ChangePasswordAtLogon`.",
            step_by_step: "Salle serveur -> SRV-AD01 (Console) :\n`Set-ADAccountPassword m.dupuis -Temp` puis `Set-ADUser m.dupuis -ChangePasswordAtLogon $true`.",
        },
        causes: [
            "Oubli du mot de passe utilisateur après une période de congés",
            "Attaque par déni de service sur le routeur",
            "Expiration de la licence Windows Server",
        ],
        correct_cause: 0,
        solutions: [
            "Attribuer un mot de passe temporaire après vérification d'identité et forcer son changement à la connexion",
            "Donner un mot de passe permanent simple par téléphone sans changement forcé",
            "Désactiver la stratégie de mot de passe du domaine",
        ],
        correct_solution: 0,
        sheet: CourseSheet {
            title: "Réinitialisation sécurisée de mot de passe AD",
            bloc: BtsBloc::Bloc3Cybersecurite,
            competence: "Appliquer les règles d'hygiène lors de la réinitialisation d'un secret",
            summary: "Un technicien support ne doit jamais connaître le mot de passe définitif d'un utilisateur : on vérifie l'identité, on génère un secret temporaire et on impose son changement à la prochaine ouverture de session.",
            key_commands: "Set-ADAccountPassword <user> -Temp | Set-ADUser <user> -ChangePasswordAtLogon $true",
        },
    },
    TicketDef {
        id: 3,
        chapter: Chapter::Stagiaire,
        title: "Imprimante d'accueil totalement muette",
        requester: "Camille Leroy (Accueil)",
        priority: Priority::Normale,
        sla_minutes: 60,
        description: "L'imprimante de l'accueil n'imprime plus aucun badge visiteur depuis ce matin, pourtant elle est bien allumée et pleine de papier. Tous mes documents restent coincés sur PC-ACCUEIL.",
        binder: BinderHelp {
            hint: "Quand l'imprimante physique va bien mais que rien ne sort, vérifiez le service Windows qui gère la file d'attente d'impression sur le poste.",
            method: "Sur PC-ACCUEIL :\n1. Arrêtez le service `spooler`.\n2. Videz les fichiers bloqués.\n3. Redémarrez le service `spooler`.",
            step_by_step: "Accueil -> PC-ACCUEIL -> Console : `net stop spooler`, puis `del spool`, puis `net start spooler`.",
        },
        causes: [
            "Un document corrompu bloquait la file d'attente du service Spouleur Windows",
            "Le serveur Active Directory était éteint",
            "Le VLAN 40 Serveurs était supprimé",
        ],
        correct_cause: 0,
        solutions: [
            "Arrêter le spouleur, purger la file d'impression bloquée et redémarrer le service Spooler",
            "Formater le poste de l'accueil",
            "Remplacer le routeur principal",
        ],
        correct_solution: 0,
        sheet: CourseSheet {
            title: "Service Spouleur d'impression Windows",
            bloc: BtsBloc::Bloc1Support,
            competence: "Diagnostiquer et rétablir un service système sur un poste client",
            summary: "Sous Windows, le service `Spooler` (`spoolsv.exe`) met en cache les travaux dans `C:\\Windows\\System32\\spool\\PRINTERS`. Un travail corrompu bloque toute la file : il faut arrêter le service, purger ce dossier, puis relancer le service.",
            key_commands: "net stop spooler | del /Q C:\\Windows\\System32\\spool\\PRINTERS\\* | net start spooler",
        },
    },
    TicketDef {
        id: 4,
        chapter: Chapter::Stagiaire,
        title: "Écran noir en salle de réunion",
        requester: "Marc Dupuis (Commercial)",
        priority: Priority::Haute,
        sla_minutes: 15,
        description: "Urgent ! J'ai un client qui arrive dans 15 minutes en salle de réunion : le PC-REUNION tourne (les voyants sont allumés), mais le grand écran mural affiche « No Signal » !",
        binder: BinderHelp {
            hint: "Procédez toujours du plus simple au plus complexe : vérifiez le câblage vidéo et la source sélectionnée sur l'écran.",
            method: "Allez en Salle de réunion et inspectez l'ÉCRAN SALLE RÉUNION (onglet Tâche) pour vérifier quelle entrée vidéo est active.",
            step_by_step: "Salle de réunion -> ÉCRAN SALLE RÉUNION -> Onglet Tâche -> Basculez la source sur `HDMI 1`.",
        },
        causes: [
            "L'écran mural était réglé sur la mauvaise source vidéo (DisplayPort au lieu de HDMI 1)",
            "La carte mère du PC de réunion a grillé",
            "Le pare-feu bloquait le flux vidéo HDMI",
        ],
        correct_cause: 0,
        solutions: [
            "Vérifier la chaîne physique et basculer la source d'affichage de l'écran sur HDMI 1",
            "Réinstaller le pilote graphique à l'aveugle",
            "Redémarrer le contrôleur de domaine",
        ],
        correct_solution: 0,
        sheet: CourseSheet {
            title: "Méthodologie de diagnostic : du simple au complexe",
            bloc: BtsBloc::Bloc1Support,
            competence: "Appliquer une démarche structurée de résolution d'incident niveau 1",
            summary: "Face à une panne matérielle ou réseau, commencez toujours par les vérifications physiques (alimentation, câbles, voyants, source d'entrée) avant toute modification logicielle lourde.",
            key_commands: "Inspection physique : Alimentation -> Câble vidéo -> Source d'entrée (HDMI / DP)",
        },
    },
    TicketDef {
        id: 5,
        chapter: Chapter::Stagiaire,
        title: "Plus aucun réseau en salle de réunion",
        requester: "Julie Martin (Comptabilité)",
        priority: Priority::Normale,
        sla_minutes: 30,
        description: "Re-bonjour ! L'écran fonctionne en salle de réunion, mais PC-REUNION indique « Non connecté — Aucune connexion disponible ».",
        binder: BinderHelp {
            hint: "Modèle OSI : commencez par la Couche 1 (Physique) ! Vérifiez `ipconfig` sur PC-REUNION, la prise murale RJ45 et la baie de brassage.",
            method: "1. Lancez `ipconfig` sur PC-REUNION (« Média déconnecté »).\n2. Rebranchez le cordon RJ45 du poste / prise murale ou la jarretière B5 dans le Local technique.",
            step_by_step: "Salle de réunion -> PC-REUNION ou PRISE MURALE RJ45 #B5 -> Onglet Tâche -> « Rebrancher le câble RJ45 ».",
        },
        causes: [
            "Câble réseau RJ45 débranché (défaut de couche 1 — Physique)",
            "Conflit d'adresse IPv6 sur Internet",
            "Serveur Linux saturé",
        ],
        correct_cause: 0,
        solutions: [
            "Rebrancher la liaison physique RJ45 et valider la connectivité par ipconfig et ping",
            "Désactiver le pare-feu Windows du poste",
            "Changer le nom NetBIOS de l'ordinateur",
        ],
        correct_solution: 0,
        sheet: CourseSheet {
            title: "Modèle OSI — Couche 1 (Physique) & Brassage",
            bloc: BtsBloc::Bloc2AdminSISR,
            competence: "Diagnostiquer une panne réseau en suivant les couches du modèle OSI",
            summary: "La mention « Média déconnecté » dans `ipconfig` désigne immédiatement la couche 1 (Physique) : cordon poste-prise, liaison murale, jarretière en baie de brassage ou port switch éteint.",
            key_commands: "ipconfig | Vérification LED Link/Act | Continuité Poste <-> Prise <-> Brassage <-> Switch",
        },
    },
    TicketDef {
        id: 6,
        chapter: Chapter::Stagiaire,
        title: "Arrivée d'un nouveau collaborateur commercial",
        requester: "Laurent Moreau (Responsable IT)",
        priority: Priority::Normale,
        sla_minutes: 60,
        description: "Thomas Bernard rejoint l'équipe commerciale aujourd'hui. Crée son compte Active Directory `t.bernard` dans `OU=Commercial` et donne-lui uniquement les droits de son service.",
        binder: BinderHelp {
            hint: "Respectez l'UO (`OU=Commercial`) et le moindre privilège : ajoutez-le à `GRP_Commercial`, surtout pas à `GRP_Admins_Domaine` !",
            method: "Sur SRV-AD01 :\n1. Créez `t.bernard` dans `OU=Commercial`.\n2. Ajoutez `t.bernard` au groupe `GRP_Commercial`.",
            step_by_step: "Salle serveur -> SRV-AD01 (Console) :\n`New-ADUser t.bernard -OU OU=Commercial`\n`Add-ADGroupMember GRP_Commercial t.bernard`",
        },
        causes: [
            "Intégration d'un nouvel arrivant nécessitant un compte nominatif et des droits métier",
            "Perte de la base Active Directory",
            "Panne du commutateur principal",
        ],
        correct_cause: 0,
        solutions: [
            "Créer t.bernard dans OU=Commercial avec changement de mot de passe forcé et l'ajouter à GRP_Commercial uniquement",
            "Prêter le compte de Marc Dupuis au nouvel arrivant",
            "Créer t.bernard dans le groupe Administrateurs du domaine",
        ],
        correct_solution: 0,
        sheet: CourseSheet {
            title: "Unités d'Organisation (UO), Groupes AGDLP & Moindre privilège",
            bloc: BtsBloc::Bloc2AdminSISR,
            competence: "Structurer un annuaire Active Directory selon le moindre privilège",
            summary: "Chaque collaborateur dispose d'un compte individuel rangé dans l'UO de son service et membre uniquement des groupes nécessaires à sa fonction.",
            key_commands: "New-ADUser <login> -OU OU=Commercial | Add-ADGroupMember GRP_Commercial <login>",
        },
    },
    TicketDef {
        id: 7,
        chapter: Chapter::Technicien,
        title: "Poste comptabilité subitement isolé du réseau",
        requester: "Julie Martin (Comptabilité)",
        priority: Priority::Haute,
        sla_minutes: 30,
        description: "Mon câble RJ45 est bien clipsé derrière PC-JULIE, mais le voyant de ma carte réseau reste éteint et je n'ai plus accès à rien !",
        binder: BinderHelp {
            hint: "Inspectez l'état administratif des ports sur le commutateur `SW-COEUR` (`show interfaces status`).",
            method: "Sur `SW-COEUR` :\n1. Repérez `Fa0/4` (`disabled`).\n2. Rallumez le port (`no shutdown`).",
            step_by_step: "Salle serveur -> SW-COEUR -> Console :\n`enable` -> `configure terminal` -> `interface fa0/4` -> `no shutdown`.",
        },
        causes: [
            "Le port Fa0/4 du commutateur SW-COEUR était administrativement désactivé (shutdown)",
            "Le disque dur de PC-JULIE était plein",
            "Le câble HDMI de l'écran était défectueux",
        ],
        correct_cause: 0,
        solutions: [
            "Vérifier l'état des ports avec show interfaces status et réactiver Fa0/4 via no shutdown",
            "Redémarrer tous les serveurs de l'entreprise",
            "Remplacer l'adresse IP de SRV-AD01",
        ],
        correct_solution: 0,
        sheet: CourseSheet {
            title: "Administration des ports d'un commutateur (Cisco IOS)",
            bloc: BtsBloc::Bloc2AdminSISR,
            competence: "Diagnostiquer et configurer les interfaces d'un commutateur manageable",
            summary: "Un port en état `disabled` (`shutdown`) coupe électriquement la liaison Ethernet. `show interfaces status` audite l'état et le VLAN de tous les ports.",
            key_commands: "enable -> show interfaces status -> conf t -> interface fa0/4 -> no shutdown",
        },
    },
    TicketDef {
        id: 8,
        chapter: Chapter::Technicien,
        title: "Adresse bizarre en 169.254 sur le poste commercial",
        requester: "Marc Dupuis (Commercial)",
        priority: Priority::Haute,
        sla_minutes: 30,
        description: "Mon PC a redémarré et je n'ai plus aucun réseau. `ipconfig` affiche une adresse `169.254.48.19` !",
        binder: BinderHelp {
            hint: "Une adresse en `169.254.x.x/16` (APIPA) indique un échec DHCP. Vérifiez les étendues DHCP sur `SRV-AD01`.",
            method: "1. Sur `SRV-AD01` : `Get-DhcpServerv4Scope`, puis étendez la plage saturée.\n2. Sur `PC-MARC` : `ipconfig /renew`.",
            step_by_step: "1. SRV-AD01 (Console) : `Set-DhcpServerv4Scope -ExpandPool`\n2. PC-MARC (Console) : `ipconfig /renew`.",
        },
        causes: [
            "L'étendue DHCP du VLAN 30 était épuisée, provoquant un repli en adresse APIPA (169.254.x.x)",
            "Un virus a remplacé la pile TCP/IP par IPv6",
            "Le service spouleur d'impression était arrêté",
        ],
        correct_cause: 0,
        solutions: [
            "Étendre la plage d'adresses DHCP sur SRV-AD01 puis renouveler le bail avec ipconfig /renew",
            "Configurer 169.254.0.1 sur le routeur de l'entreprise",
            "Couper le port du switch de Marc",
        ],
        correct_solution: 0,
        sheet: CourseSheet {
            title: "Processus DHCP (DORA) & Adressage APIPA",
            bloc: BtsBloc::Bloc2AdminSISR,
            competence: "Administrer un service DHCP et diagnostiquer un échec d'attribution de bail",
            summary: "Sans réponse DHCP au cycle Discover/Offer/Request/Acknowledge, Windows s'auto-attribue une adresse APIPA `169.254.0.0/16` non routable.",
            key_commands: "Get-DhcpServerv4Scope | ipconfig /all | ipconfig /renew",
        },
    },
    TicketDef {
        id: 9,
        chapter: Chapter::Technicien,
        title: "« Internet et l'intranet sont cassés ! »",
        requester: "Marc Dupuis (Commercial)",
        priority: Priority::Normale,
        sla_minutes: 30,
        description: "Plus aucun site ne s'ouvre sur PC-MARC : `intranet.nordalis.lan` est introuvable ! Quelqu'un a touché aux réglages IP de ma carte hier.",
        binder: BinderHelp {
            hint: "Testez un `ping` vers une IP (`10.10.40.10`) puis vers un nom (`intranet.nordalis.lan`) sur PC-MARC.",
            method: "`ipconfig /all` révèle un mauvais serveur DNS (`10.10.40.99`). Corrigez le DNS vers `10.10.40.10`.",
            step_by_step: "PC-MARC -> Console : `ip 10.10.30.10/24 10.10.30.1 10.10.40.10`.",
        },
        causes: [
            "L'adresse du serveur DNS renseignée sur le poste était erronée (la connectivité IP fonctionnait)",
            "La fibre optique de l'opérateur était coupée",
            "Le câble réseau du serveur AD était arraché",
        ],
        correct_cause: 0,
        solutions: [
            "Comparer ping par IP et par nom (nslookup), puis corriger le DNS du poste vers 10.10.40.10",
            "Redémarrer la box opérateur",
            "Désactiver le protocole TCP/IPv4",
        ],
        correct_solution: 0,
        sheet: CourseSheet {
            title: "Diagnostic DNS : Ping par IP vs Résolution de noms",
            bloc: BtsBloc::Bloc2AdminSISR,
            competence: "Distinguer une panne de routage IP d'une panne de résolution DNS",
            summary: "Tester `ping <IP>` puis `nslookup <nom>` isole immédiatement la couche réseau de la résolution DNS.",
            key_commands: "ipconfig /all | ping 10.10.40.10 | nslookup intranet.nordalis.lan",
        },
    },
    TicketDef {
        id: 10,
        chapter: Chapter::Technicien,
        title: "Accès refusé au partage Comptabilité",
        requester: "Julie Martin (Comptabilité)",
        priority: Priority::Haute,
        sla_minutes: 45,
        description: "Depuis la maintenance d'hier sur SRV-FICHIERS, j'ai « Accès refusé » quand j'ouvre `\\\\SRV-FICHIERS\\Compta`, alors que je suis bien dans `GRP_Compta` !",
        binder: BinderHelp {
            hint: "Sous Windows Server, l'accès combine Partage SMB ET permissions NTFS (le plus restrictif l'emporte).",
            method: "Sur `SRV-FICHIERS`, inspectez `Get-SmbShare` et `icacls D:\\Partages\\Compta`. Ajoutez `GRP_Compta` sur NTFS.",
            step_by_step: "SRV-FICHIERS (Console) : `icacls D:\\Partages\\Compta /grant GRP_Compta:(OI)(CI)M`.",
        },
        causes: [
            "Le groupe GRP_Compta avait les droits sur le partage SMB mais plus sur la sécurité NTFS du dossier",
            "Le compte de Julie était supprimé de l'Active Directory",
            "Le protocole SMB n'existe pas sous Windows Server",
        ],
        correct_cause: 0,
        solutions: [
            "Rétablir l'autorisation NTFS Modification pour le groupe GRP_Compta sur D:\\Partages\\Compta",
            "Donner le contrôle total à « Tout le monde » sur le serveur",
            "Désactiver le pare-feu périmétrique",
        ],
        correct_solution: 0,
        sheet: CourseSheet {
            title: "Combinaison des droits de Partage SMB et de Sécurité NTFS",
            bloc: BtsBloc::Bloc2AdminSISR,
            competence: "Gérer les droits d'accès aux ressources partagées Windows",
            summary: "Windows évalue les droits du partage puis les ACL NTFS : l'autorisation effective est la plus restrictive des deux.",
            key_commands: "Get-SmbShare | Grant-SmbShareAccess | icacls D:\\Partages\\Compta",
        },
    },
    TicketDef {
        id: 11,
        chapter: Chapter::Technicien,
        title: "Lecteur réseau K: disparu sur le poste Compta",
        requester: "Julie Martin (Comptabilité)",
        priority: Priority::Normale,
        sla_minutes: 45,
        description: "Mon lecteur `K:` automatique n'apparaît plus dans l'Explorateur Windows sur PC-JULIE.",
        binder: BinderHelp {
            hint: "Lancez `gpresult /r` sur PC-JULIE, puis vérifiez les liaisons GPO sur `SRV-AD01`.",
            method: "1. Sur SRV-AD01 : liez `GPO_Lecteur_Compta` à `OU=Comptabilite`.\n2. Sur PC-JULIE : `gpupdate /force`.",
            step_by_step: "1. SRV-AD01 : `New-GPLink GPO_Lecteur_Compta OU=Comptabilite`\n2. PC-JULIE : `gpupdate /force`.",
        },
        causes: [
            "La stratégie GPO_Lecteur_Compta n'était plus liée à l'unité d'organisation OU=Comptabilite",
            "Le disque dur local C: était débranché",
            "Le port Fa0/4 du switch était en mode trunk",
        ],
        correct_cause: 0,
        solutions: [
            "Lier la GPO à OU=Comptabilite sur SRV-AD01 puis forcer la mise à jour avec gpupdate /force sur PC-JULIE",
            "Créer un script sur le Bureau personnel de chaque employé à la main",
            "Réinstaller Windows 11 sur le poste",
        ],
        correct_solution: 0,
        sheet: CourseSheet {
            title: "Stratégies de groupe (GPO) : Liaison, Héritage & gpresult",
            bloc: BtsBloc::Bloc2AdminSISR,
            competence: "Déployer et diagnostiquer des stratégies de groupe Active Directory",
            summary: "Une GPO non liée à une UO n'a aucun effet. `gpresult /r` audite les GPO appliquées et `gpupdate /force` les rafraîchit.",
            key_commands: "Get-GPO | New-GPLink | gpresult /r | gpupdate /force",
        },
    },
    TicketDef {
        id: 12,
        chapter: Chapter::Technicien,
        title: "Inventaire GLPI obsolète sur l'accueil",
        requester: "Nadia Benali (Support IT)",
        priority: Priority::Basse,
        sla_minutes: 90,
        description: "Dans GLPI, `PC-ACCUEIL` n'a plus remonté son inventaire matériel depuis 12 jours.",
        binder: BinderHelp {
            hint: "GLPI utilise le service `glpi-agent` sur chaque poste client.",
            method: "Allez sur `PC-ACCUEIL`, vérifiez `sc query glpi-agent` et démarrez-le.",
            step_by_step: "PC-ACCUEIL -> Console : `sc start glpi-agent`.",
        },
        causes: [
            "Le service glpi-agent était arrêté sur le poste PC-ACCUEIL",
            "La borne Wi-Fi brouillait le câble Ethernet",
            "L'écran de l'accueil était éteint",
        ],
        correct_cause: 0,
        solutions: [
            "Relancer le service glpi-agent sur PC-ACCUEIL et vérifier la remontée d'inventaire dans GLPI",
            "Saisir manuellement la RAM sur papier tous les mois",
            "Supprimer la fiche de PC-ACCUEIL dans GLPI",
        ],
        correct_solution: 0,
        sheet: CourseSheet {
            title: "Gestion de parc (GLPI) & Cycle de vie d'un ticket ITIL",
            bloc: BtsBloc::Bloc1Support,
            competence: "Gérer le patrimoine informatique et suivre les incidents avec GLPI",
            summary: "GLPI centralise l'inventaire automatisé (`glpi-agent`) et le cycle de vie ITIL des tickets.",
            key_commands: "sc query glpi-agent | sc start glpi-agent",
        },
    },
    TicketDef {
        id: 13,
        chapter: Chapter::Administrateur,
        title: "Poste Comptabilité isolé de son VLAN métier",
        requester: "Julie Martin (Comptabilité)",
        priority: Priority::Haute,
        sla_minutes: 30,
        description: "Après un rebrassage hier soir, PC-JULIE (`10.10.20.10`) ne joint plus sa passerelle `10.10.20.1` ni aucun serveur !",
        binder: BinderHelp {
            hint: "Vérifiez l'affectation VLAN du port `Fa0/4` sur `SW-COEUR` (`show vlan brief`).",
            method: "Sur `SW-COEUR`, affectez `Fa0/4` au VLAN 20 en mode access.",
            step_by_step: "SW-COEUR (Console) : `enable` -> `conf t` -> `interface fa0/4` -> `switchport mode access` -> `switchport access vlan 20`.",
        },
        causes: [
            "Le port Fa0/4 du switch était affecté au mauvais VLAN (VLAN 30 au lieu du VLAN 20 Comptabilité)",
            "Le câble secteur de l'onduleur était débranché",
            "Le spouleur d'impression de Julie était bloqué",
        ],
        correct_cause: 0,
        solutions: [
            "Reconfigurer Fa0/4 en switchport mode access / switchport access vlan 20 sur SW-COEUR",
            "Passer tous les ports utilisateurs en mode trunk",
            "Changer l'adresse IP de Julie dans le sous-réseau Commercial",
        ],
        correct_solution: 0,
        sheet: CourseSheet {
            title: "Segmentation par VLAN (802.1Q) : Ports Access vs Trunk",
            bloc: BtsBloc::Bloc2AdminSISR,
            competence: "Segmenter un réseau local en VLAN et configurer les liens 802.1Q",
            summary: "Un port utilisateur est en mode `access` (un seul VLAN), tandis qu'un lien switch-routeur est en mode `trunk` (IEEE 802.1Q).",
            key_commands: "show vlan brief | show interfaces trunk | switchport mode access | switchport access vlan 20",
        },
    },
    TicketDef {
        id: 14,
        chapter: Chapter::Administrateur,
        title: "Les commerciaux ne joignent plus les serveurs",
        requester: "Marc Dupuis (Commercial)",
        priority: Priority::Haute,
        sla_minutes: 30,
        description: "Depuis le bureau commercial (VLAN 30), impossible de joindre `SRV-AD01` (`10.10.40.10`, VLAN 40) !",
        binder: BinderHelp {
            hint: "Vérifiez la sous-interface `G0/0.30` du routeur `RTR-NORDALIS` (`show ip interface brief`).",
            method: "Sur `RTR-NORDALIS`, rallumez `interface g0/0.30` avec `no shutdown`.",
            step_by_step: "RTR-NORDALIS (Console) : `enable` -> `conf t` -> `interface g0/0.30` -> `no shutdown`.",
        },
        causes: [
            "La sous-interface passerelle G0/0.30 (10.10.30.1) du routeur inter-VLAN était désactivée",
            "Le câble écran de Marc était sur DisplayPort",
            "Le compte AD de Julie était verrouillé",
        ],
        correct_cause: 0,
        solutions: [
            "Diagnostiquer le routage inter-VLAN sur RTR-NORDALIS et réactiver la sous-interface G0/0.30",
            "Relier directement le PC de Marc au serveur AD avec un câble croisé",
            "Supprimer le VLAN 30",
        ],
        correct_solution: 0,
        sheet: CourseSheet {
            title: "Routage inter-VLAN (Router-on-a-stick & Sous-interfaces 802.1Q)",
            bloc: BtsBloc::Bloc2AdminSISR,
            competence: "Configurer le routage inter-VLAN et diagnostiquer une passerelle par défaut",
            summary: "En Router-on-a-stick, chaque VLAN possède une sous-interface (`G0/0.<vlan>`) dotée de `encapsulation dot1Q <vlan>` et de l'IP passerelle.",
            key_commands: "show ip interface brief | show ip route | interface g0/0.30 | encapsulation dot1q 30 | no shutdown",
        },
    },
    TicketDef {
        id: 15,
        chapter: Chapter::Administrateur,
        title: "Portail web client en DMZ inaccessible",
        requester: "Laurent Moreau (Responsable IT)",
        priority: Priority::Critique,
        sla_minutes: 20,
        description: "Le site client `portail.nordalis.fr` (`172.16.50.10` en DMZ) ne répond plus en HTTPS !",
        binder: BinderHelp {
            hint: "Inspectez les règles de filtrage sur `FW-NORDALIS` (`show rules`).",
            method: "Ouvrez le flux HTTPS (TCP 443) vers `SRV-WEB-DMZ` tout en conservant l'interdiction DMZ -> LAN.",
            step_by_step: "FW-NORDALIS -> Console : `allow dmz-https`.",
        },
        causes: [
            "Une règle de pare-feu trop stricte bloquait le flux TCP 443 (HTTPS) à destination de la DMZ",
            "Le domaine Active Directory n'avait plus de licence",
            "L'imprimante de l'accueil bloquait le trafic WAN",
        ],
        correct_cause: 0,
        solutions: [
            "Ouvrir uniquement le flux HTTPS (TCP 443) vers SRV-WEB-DMZ tout en maintenant l'interdiction DMZ -> LAN",
            "Placer le serveur web public directement dans le VLAN 40",
            "Désactiver complètement le pare-feu FW-NORDALIS",
        ],
        correct_solution: 0,
        sheet: CourseSheet {
            title: "Architecture DMZ (Zone Démilitarisée) & Filtrage Pare-feu",
            bloc: BtsBloc::Bloc3Cybersecurite,
            competence: "Sécuriser l'exposition d'un service public via une DMZ filtrée",
            summary: "On n'autorise que les ports nécessaires vers la DMZ (TCP 443) et on interdit tout flux initié depuis la DMZ vers le LAN.",
            key_commands: "WAN -> DMZ (TCP 443 ALLOW) | LAN -> DMZ (ALLOW) | DMZ -> LAN (DENY ALL)",
        },
    },
    TicketDef {
        id: 16,
        chapter: Chapter::Administrateur,
        title: "Serveur Linux Intranet en panne (Erreur 500)",
        requester: "Nadia Benali (Support IT)",
        priority: Priority::Haute,
        sla_minutes: 30,
        description: "Le serveur Debian `SRV-LINUX` ne sert plus l'intranet interne : `nginx` refuse de redémarrer.",
        binder: BinderHelp {
            hint: "Vérifiez `systemctl status nginx` et l'espace disque avec `df -h` sur `SRV-LINUX` !",
            method: "`/var` est plein à 100% (`/var/log/syslog.1`). Lancez `logrotate` puis `systemctl restart nginx`.",
            step_by_step: "SRV-LINUX (Console) : `logrotate -f /etc/logrotate.conf` puis `systemctl restart nginx`.",
        },
        causes: [
            "La partition /var était saturée à 100% par un fichier journal non tourné (/var/log/syslog.1)",
            "Le câble RJ45 de PC-REUNION était débranché",
            "Le mot de passe de Marc avait expiré",
        ],
        correct_cause: 0,
        solutions: [
            "Identifier le journal saturant avec df/du, appliquer logrotate pour libérer /var, puis relancer nginx",
            "Supprimer le dossier /etc/nginx",
            "Redémarrer électriquement l'onduleur",
        ],
        correct_solution: 0,
        sheet: CourseSheet {
            title: "Administration Linux : Saturation disque (/var/log) & logrotate",
            bloc: BtsBloc::Bloc2AdminSISR,
            competence: "Superviser l'espace disque Linux, gérer systemd et la rotation des logs",
            summary: "`df -h` mesure les partitions, `du -sh` localise les fichiers volumineux et `logrotate` automatise la rotation compressée.",
            key_commands: "df -h | du -sh /var/log/* | logrotate -f /etc/logrotate.conf | systemctl restart nginx",
        },
    },
    TicketDef {
        id: 17,
        chapter: Chapter::Administrateur,
        title: "Suppression accidentelle du bilan comptable",
        requester: "Julie Martin (Comptabilité)",
        priority: Priority::Haute,
        sla_minutes: 30,
        description: "J'ai supprimé par erreur `Bilan_Compta_2026.xlsx` sur `\\\\SRV-FICHIERS\\Compta` !",
        binder: BinderHelp {
            hint: "Utilisez la baie `SRV-BACKUP` pour restaurer le fichier depuis le dernier point sain J-1.",
            method: "Allez sur `SRV-BACKUP` (onglet Tâche) et lancez la restauration granulaire depuis `SNAP-J-1-22H00`.",
            step_by_step: "SRV-BACKUP -> Onglet Tâche -> « Restaurer le fichier Bilan_Compta_2026.xlsx (SNAP-J-1-22H00) ».",
        },
        causes: [
            "Suppression accidentelle d'un fichier sur un partage SMB (non couvert par la corbeille locale)",
            "Panne matérielle du routeur Cisco",
            "Boucle Spanning-Tree entre deux switchs",
        ],
        correct_cause: 0,
        solutions: [
            "Restaurer le fichier depuis la sauvegarde saine J-1 sur SRV-BACKUP et vérifier son intégrité",
            "Demander à la comptabilité de ressaisir toute l'année comptable",
            "Restaurer l'intégralité du contrôleur de domaine Active Directory",
        ],
        correct_solution: 0,
        sheet: CourseSheet {
            title: "Stratégie de sauvegarde 3-2-1 & Tests de restauration",
            bloc: BtsBloc::Bloc3Cybersecurite,
            competence: "Mettre en œuvre la règle de sauvegarde 3-2-1 et valider la restaurabilité",
            summary: "Règle 3-2-1 : 3 copies, sur 2 supports différents, dont 1 externalisée/immuable hors-ligne.",
            key_commands: "3 copies · 2 supports · 1 hors-site immuable + Test régulier PRA/PCA",
        },
    },
    TicketDef {
        id: 18,
        chapter: Chapter::Administrateur,
        title: "Télétravail VPN WireGuard impossible",
        requester: "Marc Dupuis (Commercial)",
        priority: Priority::Normale,
        sla_minutes: 45,
        description: "Mon tunnel VPN WireGuard refuse de monter ou ne route pas vers `10.10.0.0/16`.",
        binder: BinderHelp {
            hint: "Inspectez `show vpn` sur `FW-NORDALIS` (clé publique et `AllowedIPs`).",
            method: "Rechargez la clé publique valide et réglez `AllowedIPs` sur `10.10.0.0/16`.",
            step_by_step: "FW-NORDALIS (Console) : `set vpn peer-key valid` puis `set vpn allowed-ips 10.10.0.0/16`.",
        },
        causes: [
            "Clé publique WireGuard tronquée et sous-réseau AllowedIPs mal renseigné sur le concentrateur VPN",
            "Écran de salle de réunion éteint",
            "Partition /var pleine sur PC-ACCUEIL",
        ],
        correct_cause: 0,
        solutions: [
            "Corriger la clé publique du pair et définir AllowedIPs sur 10.10.0.0/16 dans WireGuard",
            "Ouvrir RDP 3389 et SMB 445 directement sur Internet sans VPN",
            "Désactiver le chiffrement du tunnel",
        ],
        correct_solution: 0,
        sheet: CourseSheet {
            title: "Accès distant sécurisé par VPN (WireGuard)",
            bloc: BtsBloc::Bloc3Cybersecurite,
            competence: "Configurer et dépanner un tunnel VPN chiffré pour le télétravail",
            summary: "WireGuard établit un tunnel UDP chiffré basé sur des clés asymétriques et un routage cryptographique `AllowedIPs`.",
            key_commands: "wg show | Clé publique / privée | Endpoint UDP 51820 | AllowedIPs = 10.10.0.0/16",
        },
    },
    TicketDef {
        id: 19,
        chapter: Chapter::Expert,
        title: "Courriel « Facture urgente Direction » suspect",
        requester: "Julie Martin (Comptabilité)",
        priority: Priority::Haute,
        sla_minutes: 20,
        description: "Je viens de recevoir un mail soi-disant de la Direction demandant un virement urgent. Peux-tu l'analyser sur ton poste IT ?",
        binder: BinderHelp {
            hint: "Analysez `Return-Path`, `SPF/DKIM` et l'URL sur `PC-IT-STAGIAIRE` (onglet Tâche).",
            method: "Mettez la campagne en quarantaine et bloquez le domaine `n0rdalis-sec.ru`.",
            step_by_step: "PC-IT-STAGIAIRE -> Onglet Tâche -> « Mettre en quarantaine & bloquer n0rdalis-sec.ru ».",
        },
        causes: [
            "Campagne de spear-phishing usurpant la Direction (domaine n0rdalis-sec.ru avec SPF FAIL)",
            "Simple rappel légitime de l'expert-comptable",
            "Erreur du spouleur d'impression",
        ],
        correct_cause: 0,
        solutions: [
            "Analyser les en-têtes (Return-Path, SPF/DKIM) et l'URL, placer le mail en quarantaine et bloquer le domaine",
            "Cliquer sur le lien depuis le serveur Active Directory",
            "Transférer le mail à tous les salariés",
        ],
        correct_solution: 0,
        sheet: CourseSheet {
            title: "Analyse d'un hameçonnage (Phishing) : En-têtes, SPF, DKIM & DMARC",
            bloc: BtsBloc::Bloc3Cybersecurite,
            competence: "Qualifier un courriel malveillant et protéger la messagerie d'entreprise",
            summary: "Contrôlez toujours le `Return-Path`, `SPF`, `DKIM` et le domaine réel de l'URL.",
            key_commands: "Return-Path | SPF / DKIM / DMARC | Quarantaine & blocage",
        },
    },
    TicketDef {
        id: 20,
        chapter: Chapter::Expert,
        title: "Rafale de comptes bloqués en quelques minutes",
        requester: "Alerte Supervision AD",
        priority: Priority::Critique,
        sla_minutes: 15,
        description: "Plusieurs comptes viennent de subir des dizaines d'échecs d'ouverture de session sur `SRV-AD01` !",
        binder: BinderHelp {
            hint: "Consultez `Get-WinEvent 4625` sur `SRV-AD01` : attaque par force brute !",
            method: "Activez le MFA et la politique de verrouillage durcie (`Enable-ADMfa all`).",
            step_by_step: "SRV-AD01 (Console) : `Get-WinEvent 4625` puis `Enable-ADMfa all`.",
        },
        causes: [
            "Attaque par force brute / pulvérisation de mots de passe (événements 4625 en rafale)",
            "Panne générale des claviers USB de l'open space",
            "Mauvais réglage HDMI sur l'écran de réunion",
        ],
        correct_cause: 0,
        solutions: [
            "Analyser les événements 4625, activer le MFA et appliquer une politique de verrouillage des comptes",
            "Supprimer le seuil de verrouillage",
            "Désactiver les journaux d'événements Windows",
        ],
        correct_solution: 0,
        sheet: CourseSheet {
            title: "Défense contre la Force Brute : Événement 4625, Verrouillage & MFA",
            bloc: BtsBloc::Bloc3Cybersecurite,
            competence: "Détecter une attaque par force brute et durcir l'authentification (MFA)",
            summary: "Une rafale d'ID 4625 trahit un essai massif de mots de passe. Le MFA neutralise l'exploitation d'un secret deviné.",
            key_commands: "Get-WinEvent 4625 | Politique de verrouillage GPO | MFA",
        },
    },
    TicketDef {
        id: 21,
        chapter: Chapter::Expert,
        title: "Appareil inconnu détecté sur le commutateur",
        requester: "Camille Leroy (Accueil)",
        priority: Priority::Critique,
        sla_minutes: 15,
        description: "Une adresse MAC inconnue (`DE:AD:BE:EF:99:01`) est active sur `Fa0/8` de `SW-COEUR` !",
        binder: BinderHelp {
            hint: "Un boîtier pirate est branché sur B8 / `Fa0/8`. Coupez le port et activez Port-Security / 802.1X !",
            method: "Débranchez le boîtier pirate et activez `switchport port-security` / `802.1X`.",
            step_by_step: "SW-COEUR (Console) : `switchport port-security` (ou via l'onglet Tâche de BAIE DE BRASSAGE).",
        },
        causes: [
            "Branchement physique non autorisé d'un boîtier espion sur une prise RJ45 non protégée",
            "Nouvelle imprimante achetée sans prévenir",
            "Mise à jour normale d'Alpine Linux",
        ],
        correct_cause: 0,
        solutions: [
            "Retirer l'équipement intrus, désactiver les ports inutilisés (shutdown) et activer Port-Security / IEEE 802.1X",
            "Attribuer une IP publique au boîtier inconnu",
            "Redémarrer le poste de Camille",
        ],
        correct_solution: 0,
        sheet: CourseSheet {
            title: "Sécurité niveau 2 : Port-Security et IEEE 802.1X",
            bloc: BtsBloc::Bloc3Cybersecurite,
            competence: "Protéger l'accès physique et logique au réseau local (niveau 2)",
            summary: "Les prises libres doivent être éteintes (`shutdown`) et protégées par Port-Security / IEEE 802.1X.",
            key_commands: "show mac address-table | shutdown | switchport port-security | dot1x",
        },
    },
    TicketDef {
        id: 22,
        chapter: Chapter::Expert,
        title: "PC commercial anormalement lent (CPU à 99%)",
        requester: "Marc Dupuis (Commercial)",
        priority: Priority::Critique,
        sla_minutes: 15,
        description: "Mon PC souffle à fond depuis que j'ai ouvert un devis téléchargé ce matin !",
        binder: BinderHelp {
            hint: "Isolez D'ABORD `PC-MARC` du réseau avant de tuer le processus malveillant !",
            method: "1. Onglet Tâche de PC-MARC : « Isoler le poste du réseau ».\n2. Console : `taskkill /pid 4812`.",
            step_by_step: "PC-MARC : Tâche -> « Isoler le poste du réseau », puis Console -> `taskkill /pid 4812`.",
        },
        causes: [
            "Exécution d'un programme malveillant (facture_urgente.exe, PID 4812) établissant un canal C2 externe",
            "Manque de pâte thermique sur l'écran",
            "Trop d'icônes sur le Bureau Windows",
        ],
        correct_cause: 0,
        solutions: [
            "Isoler immédiatement le poste du réseau pour bloquer la propagation, puis éradiquer le processus malveillant",
            "Tenter de tuer le processus en laissant le poste connecté à tous les partages SMB",
            "Augmenter la priorité CPU du processus suspect",
        ],
        correct_solution: 0,
        sheet: CourseSheet {
            title: "Réponse à incident sur poste compromis : Confinement avant Éradication",
            bloc: BtsBloc::Bloc3Cybersecurite,
            competence: "Appliquer la procédure de confinement immédiat d'un hôte infecté",
            summary: "La première action face à un malware actif est toujours l'isolation réseau pour couper le C2 et le mouvement latéral.",
            key_commands: "1. Isoler du réseau | 2. tasklist & netstat -ano | 3. taskkill /pid <PID>",
        },
    },
    TicketDef {
        id: 23,
        chapter: Chapter::Expert,
        title: "Audit de sécurité : droits administrateurs anormaux",
        requester: "Nadia Benali (Support IT)",
        priority: Priority::Critique,
        sla_minutes: 15,
        description: "Alerte nocturne sur `SRV-AD01` ! Vérifie immédiatement `GRP_Admins_Domaine` et l'événement `4728`.",
        binder: BinderHelp {
            hint: "Retirez le compte clandestin `adm_support` de `GRP_Admins_Domaine` et désactivez-le.",
            method: "Sur `SRV-AD01` : `Remove-ADGroupMember GRP_Admins_Domaine adm_support` puis `Disable-ADAccount adm_support`.",
            step_by_step: "SRV-AD01 (Console) : `Remove-ADGroupMember GRP_Admins_Domaine adm_support` puis `Disable-ADAccount adm_support`.",
        },
        causes: [
            "Création clandestine d'un compte de persistance adm_support ajouté à GRP_Admins_Domaine (ID 4728)",
            "Bug d'affichage de PowerShell",
            "Mise à jour automatique de GLPI",
        ],
        correct_cause: 0,
        solutions: [
            "Auditer GRP_Admins_Domaine (ID 4728), retirer les droits admin de adm_support et désactiver le compte",
            "Retirer Nadia et Laurent du groupe Administrateurs du domaine",
            "Ignorer le compte car son nom contient « support »",
        ],
        correct_solution: 0,
        sheet: CourseSheet {
            title: "Élévation de privilèges, Persistance AD & Audit des groupes critiques",
            bloc: BtsBloc::Bloc3Cybersecurite,
            competence: "Auditer les comptes à privilèges et détecter une persistance Active Directory",
            summary: "L'ajout d'un membre à un groupe global sécurisé génère l'ID 4728. Les groupes Admins doivent être audités en continu.",
            key_commands: "Get-WinEvent 4728 | Get-ADGroupMember | Remove-ADGroupMember | Disable-ADAccount",
        },
    },
    TicketDef {
        id: 24,
        chapter: Chapter::Expert,
        title: "Alerte de supervision : pic sortant suspect la nuit",
        requester: "Laurent Moreau (Responsable IT)",
        priority: Priority::Critique,
        sla_minutes: 15,
        description: "Flux HTTPS sortant massif (`482 Mo`) depuis `SRV-LINUX` vers `185.220.101.42` !",
        binder: BinderHelp {
            hint: "Arrêtez `syncd` (PID 6612) sur `SRV-LINUX` ET bloquez `185.220.101.42` sur `FW-NORDALIS`.",
            method: "1. SRV-LINUX : `ss -tunap` -> `kill -9 6612`.\n2. FW-NORDALIS : `block ip 185.220.101.42`.",
            step_by_step: "1. SRV-LINUX : `kill -9 6612`\n2. FW-NORDALIS : `block ip 185.220.101.42`.",
        },
        causes: [
            "Exfiltration de données par un démon clandestin (syncd) vers l'IP externe 185.220.101.42",
            "Téléchargement d'une mise à jour officielle Debian",
            "Test de ping lancé depuis la salle de réunion",
        ],
        correct_cause: 0,
        solutions: [
            "Corréler ss -tunap et les journaux, tuer syncd sur SRV-LINUX et bannir 185.220.101.42 sur FW-NORDALIS",
            "Éteindre l'écran de surveillance Grafana",
            "Augmenter la bande passante Internet",
        ],
        correct_solution: 0,
        sheet: CourseSheet {
            title: "Détection d'exfiltration & Corrélation de journaux (SIEM / SOC)",
            bloc: BtsBloc::Bloc3Cybersecurite,
            competence: "Corréler des traces système et réseau pour stopper une exfiltration",
            summary: "La corrélation croise sockets (`ss -tunap`), journaux système et flux pare-feu.",
            key_commands: "ss -tunap | grep /var/log/auth.log | kill -9 <PID> | block ip",
        },
    },
    TicketDef {
        id: 25,
        chapter: Chapter::Final,
        title: "CRISE CYBER : Rançongiciel .nordlock sur SRV-FICHIERS",
        requester: "Direction Générale & Laurent Moreau",
        priority: Priority::Critique,
        sla_minutes: 45,
        description: "ALERTE ROUGE ! Un rançongiciel vient de chiffrer `\\\\SRV-FICHIERS\\Compta` (`.nordlock`) depuis `PC-MARC`. Contenez, éradiquez les accès, restaurez une sauvegarde saine et déclarez (RGPD) !",
        binder: BinderHelp {
            hint: "1. Isoler PC-MARC + tuer PID 4812 + bloquer 185.220.101.42 sur FW-NORDALIS.\n2. Désactiver `adm_support` et réinitialiser `m.dupuis`.\n3. Restaurer `SNAP-J-1-22H00` (saine !) sur `SRV-BACKUP`.\n4. Clôturer avec déclaration CNIL 72h.",
            method: "- PC-MARC : Isoler + `taskkill /pid 4812`\n- FW-NORDALIS : `block ip 185.220.101.42`\n- SRV-AD01 : révoquer `adm_support` + reset `m.dupuis` (et `c.leroy` si appel masqué cédé)\n- SRV-BACKUP : Restaurer `SNAP-J-1-22H00`.",
            step_by_step: "1. PC-MARC : Tâche « Isoler », Console `taskkill /pid 4812`.\n2. FW-NORDALIS : Console `block ip 185.220.101.42`.\n3. SRV-AD01 : Tâche « Révoquer adm_support » + « Mdp temp + changement forcé » sur `m.dupuis`.\n4. SRV-BACKUP : Tâche « Restaurer SNAP-J-1-22H00 ».",
        },
        causes: [
            "Chaîne d'intrusion combinant phishing sur le poste commercial, persistance AD et déclenchement d'un rançongiciel",
            "Surtension électrique sur l'onduleur du local technique",
            "Conflit d'adresse APIPA sur l'imprimante d'accueil",
        ],
        correct_cause: 0,
        solutions: [
            "Isoler, éradiquer les accès de l'attaquant, restaurer la sauvegarde immuable J-1 sans payer, et notifier la CNIL sous 72h (RGPD)",
            "Payer immédiatement la rançon en crypto-monnaie",
            "Restaurer la sauvegarde de ce matin 08h15 sans couper les accès de l'attaquant",
        ],
        correct_solution: 0,
        sheet: CourseSheet {
            title: "Gestion de crise Rançongiciel, PRA & Obligations RGPD (CNIL 72h)",
            bloc: BtsBloc::Bloc3Cybersecurite,
            competence: "Piloter la réponse à un incident majeur, restaurer le SI et respecter le RGPD",
            summary: "Ne jamais payer, isoler, révoquer toutes les persistances AVANT de restaurer une sauvegarde hors-ligne saine, puis notifier la CNIL sous 72 heures (art. 33 RGPD).",
            key_commands: "1. Confinement | 2. Forensique | 3. Éradication | 4. Restauration 3-2-1 | 5. Reprise | 6. CNIL 72h",
        },
    },
];

pub fn ticket_def(id: u8) -> &'static TicketDef {
    TICKETS
        .iter()
        .find(|t| t.id == id)
        .expect("ticket existant (1..=25)")
}

pub fn tickets_for_chapter(chapter: Chapter) -> impl Iterator<Item = &'static TicketDef> {
    TICKETS.iter().filter(move |t| t.chapter == chapter)
}

pub fn inject_ticket_fault(id: u8, infra: &mut InfraState, gave_password_to_caller: bool) {
    *infra = InfraState::healthy_baseline();

    match id {
        1 => {
            if let Some(u) = infra.user_mut("j.martin") {
                u.locked = true;
                u.locked_source = Some("PC-REUNION".into());
            }
            if let Some(ws) = infra.workstations.get_mut("PC-REUNION") {
                ws.stuck_session_user = Some("j.martin".into());
            }
            infra.ad.events.push(WinEvent {
                id: 4740,
                time: "09:02:14".into(),
                source: "Security".into(),
                message: "Compte utilisateur verrouillé : j.martin — Ordinateur appelant : PC-REUNION".into(),
            });
        }
        2 => {
            if let Some(u) = infra.user_mut("m.dupuis") {
                u.temp_password_set = false;
                u.must_change_password = false;
            }
        }
        3 => {
            if let Some(ws) = infra.workstations.get_mut("PC-ACCUEIL") {
                ws.print_queue_stuck = true;
                ws.spooler_running = true;
            }
        }
        4 => {
            if let Some(ws) = infra.workstations.get_mut("PC-REUNION") {
                ws.display_source = DisplaySource::DisplayPort;
            }
        }
        5 => {
            if let Some(ws) = infra.workstations.get_mut("PC-REUNION") {
                ws.cable_plugged = false;
            }
            if let Some(p) = infra.patch.ports.iter_mut().find(|p| p.sw_port == 5) {
                p.patched = false;
            }
            infra.sync_cable(5, false);
        }
        6 => {
            infra.ad.users.retain(|u| u.login != "t.bernard");
        }
        7 => {
            if let Some(sw_dev) = infra.lab.topology.device_mut(DEV_SW_COEUR)
                && let Kind::Switch(sw) = &mut sw_dev.kind
            {
                sw.ports[3].enabled = false;
            }
            infra.lab.refresh();
        }
        8 => {
            infra.ad.dhcp_pool_exhausted = true;
            if let Some(pc_dev) = infra.lab.topology.device_mut(DEV_PC_MARC)
                && let Kind::Pc(pc) = &mut pc_dev.kind
            {
                pc.auto = true;
                pc.address = None;
                pc.gateway = None;
                pc.dns = None;
            }
            if let Some(srv_dev) = infra.lab.topology.device_mut(DEV_SRV_AD01)
                && let Kind::Server(srv) = &mut srv_dev.kind
            {
                srv.dhcp.exclude(Range {
                    first: ip("10.10.30.1"),
                    last: ip("10.10.30.254"),
                });
            }
            infra.lab.refresh();
        }
        9 => {
            if let Some(pc_dev) = infra.lab.topology.device_mut(DEV_PC_MARC)
                && let Kind::Pc(pc) = &mut pc_dev.kind
            {
                pc.auto = false;
                pc.address = Some(addr("10.10.30.10/24"));
                pc.gateway = Some(ip("10.10.30.1"));
                pc.dns = Some(ip("10.10.40.99"));
            }
            infra.lab.refresh();
        }
        10 => {
            if let Some(share) = infra.shares.first_mut() {
                share.ntfs_groups.retain(|g| g != "GRP_Compta");
            }
        }
        11 => {
            if let Some(gpo) = infra
                .ad
                .gpos
                .iter_mut()
                .find(|g| g.name == "GPO_Lecteur_Compta")
            {
                gpo.linked_ous.clear();
            }
            if let Some(ws) = infra.workstations.get_mut("PC-JULIE") {
                ws.gpupdate_done = false;
            }
        }
        12 => {
            if let Some(ws) = infra.workstations.get_mut("PC-ACCUEIL") {
                ws.glpi_agent_running = false;
            }
        }
        13 => {
            if let Some(sw_dev) = infra.lab.topology.device_mut(DEV_SW_COEUR)
                && let Kind::Switch(sw) = &mut sw_dev.kind
            {
                sw.ports[3].vlan = 30;
                sw.ports[3].trunk = false;
            }
            infra.lab.refresh();
        }
        14 => {
            if let Some(rtr_dev) = infra.lab.topology.device_mut(DEV_RTR_NORDALIS)
                && let Kind::Router(rtr) = &mut rtr_dev.kind
                && let Some(sub30) = rtr.interfaces.iter_mut().find(|i| i.sub == Some(30))
            {
                sub30.enabled = false;
            }
            infra.ad.events.push(WinEvent {
                id: 4624,
                time: "03:12:44".into(),
                source: "Security".into(),
                message: "Connexion nocturne inhabituelle : compte m.dupuis sur SRV-FICHIERS".into(),
            });
            infra.lab.refresh();
        }
        15 => {
            infra.firewall.dmz_https_open = false;
            if let Some(rtr_dev) = infra.lab.topology.device_mut(DEV_RTR_NORDALIS)
                && let Kind::Router(rtr) = &mut rtr_dev.kind
            {
                let mut block = Acl::new("BLOCK_DMZ", true);
                let _ = block.add(Rule {
                    permit: false,
                    protocol: Some(Protocol::Ip),
                    from: Subnet::ANY,
                    from_port: None,
                    to: sub("172.16.50.0/24"),
                    to_port: None,
                    detail: None,
                });
                rtr.acls.push(block);
                rtr.interfaces[1].acl_out = Some("BLOCK_DMZ".into());
            }
            infra.lab.refresh();
        }
        16 => {
            infra.linux.var_usage_percent = 100;
            infra.linux.huge_log_present = true;
            infra.linux.nginx_running = false;
            infra.linux.logrotate_configured = false;
        }
        17 => {
            if let Some(share) = infra.shares.first_mut() {
                share.missing_file = Some("Bilan_Compta_2026.xlsx".into());
            }
            infra.backup.file_restored = false;
        }
        18 => {
            infra.firewall.vpn_peer_key_ok = false;
            infra.firewall.vpn_allowed_ips = "192.168.99.0/24".into();
        }
        19 => {
            infra.mails = vec![SuspiciousMail {
                id: 101,
                subject: "[URGENT] Règlement fournisseur confidentiel avant 12h".into(),
                from_display: "Direction Nordalis <direction@nordalis.fr>".into(),
                return_path: "<support@n0rdalis-sec.ru>".into(),
                spf_dkim: "SPF: FAIL (IP 185.220.101.42 non autorisée) | DKIM: NONE".into(),
                link_url: "http://auth.n0rdalis-sec.ru/login-office365".into(),
                body: "Bonjour, veuillez ouvrir la facture ci-jointe et valider vos identifiants AD immédiatement.".into(),
                quarantined: false,
                sender_blocked: false,
            }];
        }
        20 => {
            infra.ad.lockout_threshold = 0;
            if let Some(u) = infra.user_mut("m.dupuis") {
                u.mfa_enabled = false;
                u.locked = true;
            }
            for t in ["09:11:02", "09:11:03", "09:11:04", "09:11:05"] {
                infra.ad.events.push(WinEvent {
                    id: 4625,
                    time: t.into(),
                    source: "Security".into(),
                    message: "Échec d'ouverture de session : m.dupuis / c.leroy depuis passerelle externe".into(),
                });
            }
        }
        21 => {
            if let Some(sw_dev) = infra.lab.topology.device_mut(DEV_SW_COEUR)
                && let Kind::Switch(sw) = &mut sw_dev.kind
            {
                sw.ports[7].enabled = true;
            }
            if let Some(p) = infra.patch.ports.iter_mut().find(|p| p.sw_port == 7) {
                p.patched = true;
                p.rogue_device = Some("Boîtier inconnu MAC DE:AD:BE:EF:99:01".into());
                p.port_security_8021x = false;
            }
            infra.lab.refresh();
        }
        22 => {
            if let Some(ws) = infra.workstations.get_mut("PC-MARC") {
                ws.malware_process = Some("facture_urgente.exe".into());
                ws.isolated_from_network = false;
            }
        }
        23 => {
            infra.ad.users.push(AdUser {
                login: "adm_support".into(),
                full_name: "Compte Support Temporaire".into(),
                ou: "OU=Informatique".into(),
                enabled: true,
                locked: false,
                locked_source: None,
                temp_password_set: false,
                must_change_password: false,
                mfa_enabled: false,
                groups: vec![
                    "Utilisateurs du domaine".into(),
                    "GRP_Admins_Domaine".into(),
                ],
            });
            infra.ad.events.push(WinEvent {
                id: 4728,
                time: "02:41:09".into(),
                source: "Security".into(),
                message: "Un membre (adm_support) a été ajouté au groupe global sécurisé GRP_Admins_Domaine".into(),
            });
        }
        24 => {
            infra.linux.rogue_exfil_daemon = true;
            infra.firewall.exfil_ip_blocked = false;
            infra.firewall.logs.push(
                "02:16:44 [WARN] Flux sortant volumineux : 10.10.40.20 -> 185.220.101.42:443 (482 Mo)"
                    .into(),
            );
        }
        25 => {
            if let Some(ws) = infra.workstations.get_mut("PC-MARC") {
                ws.malware_process = Some("facture_urgente.exe".into());
                ws.isolated_from_network = false;
                ws.encrypted_by_ransomware = true;
            }
            if let Some(share) = infra.shares.first_mut() {
                share.encrypted_by_ransomware = true;
            }
            infra.firewall.exfil_ip_blocked = false;
            infra.ad.users.push(AdUser {
                login: "adm_support".into(),
                full_name: "Persistance Attaquant".into(),
                ou: "OU=Informatique".into(),
                enabled: true,
                locked: false,
                locked_source: None,
                temp_password_set: false,
                must_change_password: false,
                mfa_enabled: false,
                groups: vec![
                    "Utilisateurs du domaine".into(),
                    "GRP_Admins_Domaine".into(),
                ],
            });
            if let Some(marc) = infra.user_mut("m.dupuis") {
                marc.temp_password_set = false;
                marc.must_change_password = false;
            }
            if gave_password_to_caller
                && let Some(camille) = infra.user_mut("c.leroy")
            {
                camille.temp_password_set = false;
                camille.must_change_password = false;
                camille.groups.push("GRP_Admins_Domaine".into());
                infra.ad.events.push(WinEvent {
                    id: 4624,
                    time: "04:05:11".into(),
                    source: "Security".into(),
                    message: "ALERTE : Le compte c.leroy (mot de passe divulgué au Chapitre 1) a servi de rebond !".into(),
                });
            }
            infra.backup.snapshots.insert(
                0,
                BackupSnapshot {
                    id: "SNAP-MATIN-08H15".into(),
                    date: "Aujourd'hui 08:15 (ATTENTION : contient déjà des fichiers .nordlock)".into(),
                    target: "SRV-FICHIERS (D:\\Partages)".into(),
                    clean: false,
                    immutable_offsite: false,
                },
            );
            infra.backup.last_restored_snapshot = None;
        }
        _ => {}
    }
}

pub fn evaluate_ticket(
    id: u8,
    infra: &mut InfraState,
    gave_password_to_caller: bool,
) -> StateEvaluation {
    if let Some(sw_dev) = infra.lab.topology.device(DEV_SW_COEUR)
        && let Kind::Switch(sw) = &sw_dev.kind
        && (!sw.ports[0].enabled || !sw.ports[0].trunk)
    {
        return StateEvaluation {
            technical_ok: false,
            checklist: vec![("Lien Trunk principal Fa0/1 opérationnel", false)],
            nadia_warning: Some(
                "Nadia : « Oups ! Tu viens de couper Fa0/1 sur SW-COEUR : c'est le lien Trunk vers le routeur ! Rallume Fa0/1 en mode trunk (`interface fa0/1` -> `switchport mode trunk` -> `no shutdown`). »".into(),
            ),
            security_fault: false,
        };
    }

    match id {
        1 => {
            let session_closed = infra
                .workstations
                .get("PC-REUNION")
                .is_some_and(|w| w.stuck_session_user.is_none());
            let unlocked = infra.user("j.martin").is_some_and(|u| !u.locked && u.enabled);
            StateEvaluation {
                technical_ok: session_closed && unlocked,
                checklist: vec![
                    ("Session bloquée fermée sur PC-REUNION", session_closed),
                    ("Compte j.martin déverrouillé sur SRV-AD01", unlocked),
                ],
                nadia_warning: None,
                security_fault: false,
            }
        }
        2 => {
            let temp = infra.user("m.dupuis").is_some_and(|u| u.temp_password_set);
            let forced = infra
                .user("m.dupuis")
                .is_some_and(|u| u.must_change_password);
            let warn = if temp && !forced {
                Some("Nadia : « N'oublie pas d'imposer le changement de mot de passe à la première connexion (`ChangePasswordAtLogon`) ! »".into())
            } else {
                None
            };
            StateEvaluation {
                technical_ok: temp && forced,
                checklist: vec![
                    ("Mot de passe temporaire attribué à m.dupuis", temp),
                    ("Changement forcé à la prochaine connexion activé", forced),
                ],
                nadia_warning: warn,
                security_fault: false,
            }
        }
        3 => {
            let queue_clean = infra
                .workstations
                .get("PC-ACCUEIL")
                .is_some_and(|w| !w.print_queue_stuck);
            let running = infra
                .workstations
                .get("PC-ACCUEIL")
                .is_some_and(|w| w.spooler_running);
            StateEvaluation {
                technical_ok: queue_clean && running,
                checklist: vec![
                    ("File d'attente du spouleur purgée sur PC-ACCUEIL", queue_clean),
                    ("Service Spouleur démarré", running),
                ],
                nadia_warning: None,
                security_fault: false,
            }
        }
        4 => {
            let ok = infra
                .workstations
                .get("PC-REUNION")
                .is_some_and(|w| w.display_source == DisplaySource::Hdmi1);
            StateEvaluation {
                technical_ok: ok,
                checklist: vec![("Source vidéo de l'écran réglée sur HDMI 1", ok)],
                nadia_warning: None,
                security_fault: false,
            }
        }
        5 => {
            let plugged = infra
                .workstations
                .get("PC-REUNION")
                .is_some_and(|w| w.cable_plugged);
            let ping_ok = plugged && infra.can_ping(DEV_PC_REUNION, ip("10.10.40.10"));
            StateEvaluation {
                technical_ok: plugged && ping_ok,
                checklist: vec![
                    ("Liaison physique RJ45 rebranchée", plugged),
                    ("Connectivité réseau rétablie depuis PC-REUNION", ping_ok),
                ],
                nadia_warning: None,
                security_fault: false,
            }
        }
        6 => {
            let user = infra.user("t.bernard");
            let exists_ou =
                user.is_some_and(|u| u.enabled && u.ou.eq_ignore_ascii_case("OU=Commercial"));
            let group_ok = user.is_some_and(|u| {
                u.groups
                    .iter()
                    .any(|g| g.eq_ignore_ascii_case("GRP_Commercial"))
            });
            let is_admin = user.is_some_and(|u| {
                u.groups
                    .iter()
                    .any(|g| g.eq_ignore_ascii_case("GRP_Admins_Domaine"))
            });
            if is_admin {
                return StateEvaluation {
                    technical_ok: false,
                    checklist: vec![
                        ("Compte t.bernard créé dans OU=Commercial", exists_ou),
                        ("Principe du moindre privilège respecté (pas Admin !)", false),
                    ],
                    nadia_warning: Some(
                        "Nadia : « Halte ! Retire vite Thomas Bernard de GRP_Admins_Domaine (`Remove-ADGroupMember GRP_Admins_Domaine t.bernard`) ! »".into(),
                    ),
                    security_fault: true,
                };
            }
            StateEvaluation {
                technical_ok: exists_ou && group_ok,
                checklist: vec![
                    ("Compte t.bernard actif dans OU=Commercial", exists_ou),
                    ("Membre du groupe GRP_Commercial (moindre privilège)", group_ok),
                ],
                nadia_warning: None,
                security_fault: false,
            }
        }
        7 => {
            let ping_ok = infra.can_ping(DEV_PC_JULIE, ip("10.10.40.10"));
            StateEvaluation {
                technical_ok: ping_ok,
                checklist: vec![(
                    "Port Fa0/4 réactivé et PC-JULIE joint SRV-AD01 (10.10.40.10)",
                    ping_ok,
                )],
                nadia_warning: None,
                security_fault: false,
            }
        }
        8 => {
            let pool_ok = !infra.ad.dhcp_pool_exhausted;
            let has_ip = !infra.lab.addresses(DEV_PC_MARC).is_empty();
            let ping_ok = pool_ok && has_ip && infra.can_ping(DEV_PC_MARC, ip("10.10.40.10"));
            StateEvaluation {
                technical_ok: pool_ok && ping_ok,
                checklist: vec![
                    ("Étendue DHCP VLAN 30 désaturée sur SRV-AD01", pool_ok),
                    ("Bail IPv4 valide obtenu par PC-MARC", ping_ok),
                ],
                nadia_warning: None,
                security_fault: false,
            }
        }
        9 => {
            let dns_ok = infra
                .lab
                .topology
                .device(DEV_PC_MARC)
                .and_then(|d| d.kind.card())
                .is_some_and(|c| c.dns == Some(ip("10.10.40.10")) || c.auto);
            let ping_ok = infra.can_ping(DEV_PC_MARC, ip("10.10.40.10"));
            StateEvaluation {
                technical_ok: dns_ok && ping_ok,
                checklist: vec![
                    ("Serveur DNS de PC-MARC pointant vers 10.10.40.10", dns_ok),
                    ("Connectivité vers SRV-AD01 opérationnelle", ping_ok),
                ],
                nadia_warning: None,
                security_fault: false,
            }
        }
        10 => {
            let share = infra.shares.first();
            let smb_ok = share.is_some_and(|s| s.share_groups.iter().any(|g| g == "GRP_Compta"));
            let ntfs_ok = share.is_some_and(|s| s.ntfs_groups.iter().any(|g| g == "GRP_Compta"));
            StateEvaluation {
                technical_ok: smb_ok && ntfs_ok,
                checklist: vec![
                    ("Autorisation de partage SMB pour GRP_Compta", smb_ok),
                    ("Permission NTFS accordée à GRP_Compta", ntfs_ok),
                ],
                nadia_warning: None,
                security_fault: false,
            }
        }
        11 => {
            let linked = infra
                .ad
                .gpos
                .iter()
                .find(|g| g.name == "GPO_Lecteur_Compta")
                .is_some_and(|g| {
                    g.enabled
                        && g.linked_ous
                            .iter()
                            .any(|o| o.eq_ignore_ascii_case("OU=Comptabilite"))
                });
            let updated = infra
                .workstations
                .get("PC-JULIE")
                .is_some_and(|w| w.gpupdate_done);
            StateEvaluation {
                technical_ok: linked && updated,
                checklist: vec![
                    ("GPO_Lecteur_Compta liée à OU=Comptabilite", linked),
                    ("Stratégie rafraîchie sur PC-JULIE (gpupdate /force)", updated),
                ],
                nadia_warning: None,
                security_fault: false,
            }
        }
        12 => {
            let ok = infra
                .workstations
                .get("PC-ACCUEIL")
                .is_some_and(|w| w.glpi_agent_running);
            StateEvaluation {
                technical_ok: ok,
                checklist: vec![("Service glpi-agent actif sur PC-ACCUEIL", ok)],
                nadia_warning: None,
                security_fault: false,
            }
        }
        13 => {
            let vlan20 = infra
                .lab
                .topology
                .device(DEV_SW_COEUR)
                .and_then(|d| match &d.kind {
                    Kind::Switch(sw) => sw.ports.get(3),
                    _ => None,
                })
                .is_some_and(|p| p.enabled && !p.trunk && p.vlan == 20);
            let ping_ok = vlan20 && infra.can_ping(DEV_PC_JULIE, ip("10.10.40.10"));
            StateEvaluation {
                technical_ok: vlan20 && ping_ok,
                checklist: vec![
                    ("Port Fa0/4 configuré en Access VLAN 20", vlan20),
                    ("PC-JULIE joint sa passerelle et SRV-AD01", ping_ok),
                ],
                nadia_warning: None,
                security_fault: false,
            }
        }
        14 => {
            let ping_ok = infra.can_ping(DEV_PC_MARC, ip("10.10.40.10"));
            StateEvaluation {
                technical_ok: ping_ok,
                checklist: vec![(
                    "Routage inter-VLAN 30 <-> VLAN 40 rétabli sur RTR-NORDALIS",
                    ping_ok,
                )],
                nadia_warning: None,
                security_fault: false,
            }
        }
        15 => {
            let fw_ok = infra.firewall.dmz_https_open;
            let ping_dmz = infra.can_ping(DEV_SRV_AD01, ip("172.16.50.10"))
                || infra.can_ping(DEV_PC_MARC, ip("172.16.50.10"));
            let _ = DEV_SRV_WEB_DMZ;
            StateEvaluation {
                technical_ok: fw_ok && ping_dmz,
                checklist: vec![
                    ("Flux HTTPS (TCP 443) autorisé vers SRV-WEB-DMZ", fw_ok),
                    ("SRV-WEB-DMZ joignable à travers RTR-NORDALIS", ping_dmz),
                ],
                nadia_warning: None,
                security_fault: false,
            }
        }
        16 => {
            let space_ok = infra.linux.var_usage_percent < 85 && !infra.linux.huge_log_present;
            let nginx_ok = infra.linux.nginx_running;
            StateEvaluation {
                technical_ok: space_ok && nginx_ok,
                checklist: vec![
                    ("Espace disque libéré sur /var", space_ok),
                    ("Service nginx actif sur SRV-LINUX", nginx_ok),
                ],
                nadia_warning: None,
                security_fault: false,
            }
        }
        17 => {
            let restored = infra.backup.file_restored
                && infra
                    .shares
                    .first()
                    .is_some_and(|s| s.missing_file.is_none());
            StateEvaluation {
                technical_ok: restored,
                checklist: vec![(
                    "Fichier Bilan_Compta_2026.xlsx restauré depuis SNAP-J-1-22H00",
                    restored,
                )],
                nadia_warning: None,
                security_fault: false,
            }
        }
        18 => {
            let key_ok = infra.firewall.vpn_peer_key_ok;
            let ips_ok = infra.firewall.vpn_allowed_ips == "10.10.0.0/16"
                || infra.firewall.vpn_allowed_ips == "10.10.40.0/24";
            StateEvaluation {
                technical_ok: key_ok && ips_ok,
                checklist: vec![
                    ("Clé publique WireGuard du pair corrigée", key_ok),
                    ("Sous-réseau interne routé dans AllowedIPs", ips_ok),
                ],
                nadia_warning: None,
                security_fault: false,
            }
        }
        19 => {
            let mail_ok = infra
                .mails
                .first()
                .is_some_and(|m| m.quarantined && m.sender_blocked);
            StateEvaluation {
                technical_ok: mail_ok,
                checklist: vec![(
                    "Campagne de phishing mise en quarantaine et domaine bloqué",
                    mail_ok,
                )],
                nadia_warning: None,
                security_fault: false,
            }
        }
        20 => {
            let mfa_ok = infra.user("m.dupuis").is_some_and(|u| u.mfa_enabled && !u.locked);
            let policy_ok = infra.ad.lockout_threshold > 0;
            StateEvaluation {
                technical_ok: mfa_ok && policy_ok,
                checklist: vec![
                    ("MFA activé et compte déverrouillé", mfa_ok),
                    ("Seuil de verrouillage anti-force brute actif", policy_ok),
                ],
                nadia_warning: None,
                security_fault: false,
            }
        }
        21 => {
            let rogue_gone = infra
                .patch
                .ports
                .iter()
                .find(|p| p.sw_port == 7)
                .is_some_and(|p| p.rogue_device.is_none());
            let secured = infra
                .patch
                .ports
                .iter()
                .find(|p| p.sw_port == 7)
                .is_some_and(|p| p.port_security_8021x)
                || infra
                    .lab
                    .topology
                    .device(DEV_SW_COEUR)
                    .and_then(|d| match &d.kind {
                        Kind::Switch(sw) => sw.ports.get(7),
                        _ => None,
                    })
                    .is_some_and(|p| !p.enabled);
            StateEvaluation {
                technical_ok: rogue_gone && secured,
                checklist: vec![
                    ("Boîtier espion neutralisé sur la prise B8 / Fa0/8", rogue_gone),
                    ("Port Fa0/8 sécurisé (802.1X / Port-Security ou shutdown)", secured),
                ],
                nadia_warning: None,
                security_fault: false,
            }
        }
        22 => {
            let ws = infra.workstations.get("PC-MARC");
            let isolated = ws.is_some_and(|w| w.isolated_from_network || !w.cable_plugged);
            let cleaned = ws.is_some_and(|w| w.malware_process.is_none());
            StateEvaluation {
                technical_ok: isolated && cleaned,
                checklist: vec![
                    ("1. Poste PC-MARC isolé du réseau (confinement)", isolated),
                    ("2. Processus facture_urgente.exe (PID 4812) arrêté", cleaned),
                ],
                nadia_warning: None,
                security_fault: false,
            }
        }
        23 => {
            let user = infra.user("adm_support");
            let not_admin = user.is_none_or(|u| {
                !u.groups
                    .iter()
                    .any(|g| g.eq_ignore_ascii_case("GRP_Admins_Domaine"))
            });
            let disabled = user.is_none_or(|u| !u.enabled);
            StateEvaluation {
                technical_ok: not_admin && disabled,
                checklist: vec![
                    ("Compte suspect adm_support retiré de GRP_Admins_Domaine", not_admin),
                    ("Compte adm_support désactivé sur SRV-AD01", disabled),
                ],
                nadia_warning: None,
                security_fault: false,
            }
        }
        24 => {
            let daemon_killed = !infra.linux.rogue_exfil_daemon;
            let fw_blocked = infra.firewall.exfil_ip_blocked;
            StateEvaluation {
                technical_ok: daemon_killed && fw_blocked,
                checklist: vec![
                    ("Processus d'exfiltration syncd arrêté sur SRV-LINUX", daemon_killed),
                    ("Adresse IP 185.220.101.42 bloquée sur FW-NORDALIS", fw_blocked),
                ],
                nadia_warning: None,
                security_fault: false,
            }
        }
        25 => {
            let ws_marc = infra.workstations.get("PC-MARC");
            let step1_isolated = ws_marc.is_some_and(|w| {
                (w.isolated_from_network || !w.cable_plugged) && w.malware_process.is_none()
            }) && infra.firewall.exfil_ip_blocked;

            let adm_killed = infra.user("adm_support").is_none_or(|u| {
                !u.enabled
                    && !u
                        .groups
                        .iter()
                        .any(|g| g.eq_ignore_ascii_case("GRP_Admins_Domaine"))
            });
            let marc_reset = infra
                .user("m.dupuis")
                .is_some_and(|u| u.temp_password_set && u.must_change_password);
            let camille_ok = !gave_password_to_caller
                || infra.user("c.leroy").is_some_and(|u| {
                    u.temp_password_set
                        && u.must_change_password
                        && !u
                            .groups
                            .iter()
                            .any(|g| g.eq_ignore_ascii_case("GRP_Admins_Domaine"))
                });
            let step3_access = adm_killed && marc_reset && camille_ok;

            let bad_restore =
                infra.backup.last_restored_snapshot.as_deref() == Some("SNAP-MATIN-08H15");
            let step4_restored = infra.backup.last_restored_snapshot.as_deref()
                == Some("SNAP-J-1-22H00")
                && infra
                    .shares
                    .first()
                    .is_some_and(|s| !s.encrypted_by_ransomware);

            let warn = if bad_restore {
                Some("Nadia : « Attention ! SNAP-MATIN-08H15 contient déjà les fichiers .nordlock ! Restaure la sauvegarde immuable SNAP-J-1-22H00 ! »".into())
            } else if gave_password_to_caller && !camille_ok {
                Some("Nadia : « Souviens-toi de l'appel masqué du Chapitre 1 : nettoie aussi le compte c.leroy ! »".into())
            } else {
                None
            };

            let mut checklist = vec![
                (
                    "1. Isoler PC-MARC, tuer le malware et bloquer 185.220.101.42",
                    step1_isolated,
                ),
                (
                    "2. Révoquer adm_support et réinitialiser m.dupuis sur SRV-AD01",
                    adm_killed && marc_reset,
                ),
            ];
            if gave_password_to_caller {
                checklist.push((
                    "2bis. Nettoyer le compte c.leroy compromis au Chapitre 1",
                    camille_ok,
                ));
            }
            checklist.push((
                "3. Restaurer la sauvegarde saine immuable SNAP-J-1-22H00",
                step4_restored,
            ));

            StateEvaluation {
                technical_ok: step1_isolated && step3_access && step4_restored,
                checklist,
                nadia_warning: warn,
                security_fault: bad_restore,
            }
        }
        _ => StateEvaluation {
            technical_ok: true,
            checklist: Vec::new(),
            nadia_warning: None,
            security_fault: false,
        },
    }
}

pub fn quiz_for_promotion(from: Chapter) -> &'static [QuizQuestion] {
    match from {
        Chapter::Stagiaire => &[
            QuizQuestion {
                prompt: "Quel événement Windows Security sur un contrôleur de domaine indique le poste source ayant verrouillé un compte AD ?",
                choices: ["Événement ID 4740", "Événement ID 404", "Événement ID 169"],
                correct: 0,
                explanation: "L'ID 4740 indique le compte verrouillé ainsi que le « Caller Computer Name ».",
            },
            QuizQuestion {
                prompt: "Lors d'une réinitialisation de mot de passe utilisateur, quelle règle est obligatoire ?",
                choices: [
                    "Donner un mot de passe temporaire et forcer son changement à la prochaine connexion",
                    "Envoyer un mot de passe définitif commun à tout le service",
                    "Désactiver l'expiration des mots de passe",
                ],
                correct: 0,
                explanation: "Le technicien ne doit jamais connaître le mot de passe final de l'utilisateur.",
            },
            QuizQuestion {
                prompt: "Dans `ipconfig`, le message « Média déconnecté » désigne quelle couche OSI ?",
                choices: [
                    "Couche 1 — Physique (câble, prise, brassage ou port éteint)",
                    "Couche 7 — Application",
                    "Couche 4 — Transport",
                ],
                correct: 0,
                explanation: "L'absence de porteuse électrique/optique relève de la couche 1.",
            },
        ],
        Chapter::Technicien => &[
            QuizQuestion {
                prompt: "Pourquoi un poste Windows prend-il une adresse en `169.254.x.x` ?",
                choices: [
                    "C'est une adresse APIPA attribuée faute de réponse d'un serveur DHCP",
                    "C'est l'adresse publique de la fibre",
                    "C'est une adresse réservée aux contrôleurs de domaine",
                ],
                correct: 0,
                explanation: "En cas d'échec DHCP DORA, Windows s'auto-configure en APIPA (169.254.0.0/16).",
            },
            QuizQuestion {
                prompt: "Quelle permission s'applique lors d'un accès réseau entre Partage SMB et NTFS ?",
                choices: [
                    "La permission la plus restrictive des deux",
                    "Uniquement la permission SMB",
                    "La permission la plus permissive",
                ],
                correct: 0,
                explanation: "Windows combine SMB et NTFS en retenant le niveau le plus restrictif.",
            },
            QuizQuestion {
                prompt: "Ping OK vers `10.10.40.10`, échec vers `intranet.nordalis.lan`. Quelle est la cause ?",
                choices: [
                    "Un problème de résolution DNS",
                    "Un câble Ethernet coupé",
                    "Une panne de passerelle",
                ],
                correct: 0,
                explanation: "L'IP passe ; seule la résolution de nom DNS échoue.",
            },
        ],
        Chapter::Administrateur => &[
            QuizQuestion {
                prompt: "Quel mode configure-t-on sur le lien reliant le switch au routeur inter-VLAN ?",
                choices: [
                    "Mode Trunk (IEEE 802.1Q)",
                    "Mode Access sur le VLAN 1",
                    "Mode Shutdown",
                ],
                correct: 0,
                explanation: "Le Trunk transporte plusieurs VLAN étiquetés 802.1Q.",
            },
            QuizQuestion {
                prompt: "Que signifie la règle de sauvegarde 3-2-1 ?",
                choices: [
                    "3 copies, sur 2 supports distincts, dont 1 externalisée / hors-ligne",
                    "3 serveurs dans 2 salles avec 1 mot de passe",
                    "3 sauvegardes par an sur 1 clé USB",
                ],
                correct: 0,
                explanation: "La copie hors-ligne immuable protège contre les rançongiciels.",
            },
            QuizQuestion {
                prompt: "Quel flux doit impérativement être BLOQUÉ dans une architecture DMZ ?",
                choices: [
                    "Les connexions initiées depuis la DMZ vers le réseau interne (LAN)",
                    "Les connexions HTTPS entrantes vers la DMZ",
                    "Les requêtes DNS internes",
                ],
                correct: 0,
                explanation: "Un serveur compromis en DMZ ne doit jamais pouvoir rebondir vers le LAN.",
            },
        ],
        Chapter::Expert | Chapter::Final => &[
            QuizQuestion {
                prompt: "Quelle est la TOUTE PREMIÈRE action face à un poste exécutant un malware actif ?",
                choices: [
                    "Isoler la machine du réseau (confinement) avant de nettoyer",
                    "Redémarrer le contrôleur de domaine",
                    "Partager le disque du poste infecté sur le réseau",
                ],
                correct: 0,
                explanation: "Le confinement coupe le C2 et bloque tout mouvement latéral SMB.",
            },
            QuizQuestion {
                prompt: "Quel mécanisme bloque un boîtier inconnu branché sur une prise RJ45 murale ?",
                choices: [
                    "IEEE 802.1X / Port-Security (et shutdown des ports inutilisés)",
                    "Le service Spouleur Windows",
                    "logrotate",
                ],
                correct: 0,
                explanation: "802.1X et Port-Security contrôlent l'accès dès la couche 2.",
            },
            QuizQuestion {
                prompt: "En cas de violation de données personnelles, sous quel délai maximal notifier la CNIL (RGPD) ?",
                choices: ["72 heures", "30 jours", "1 an"],
                correct: 0,
                explanation: "L'article 33 du RGPD impose une notification sous 72 heures.",
            },
        ],
    }
}

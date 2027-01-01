//! Carte 2D en tuiles de 16 × 16 des locaux de Nordalis, déplacements libres
//! dans les 4 directions, équipements interactifs et personnages (PNJ).

use serde::{Deserialize, Serialize};

pub const MAP_WIDTH: usize = 46;
pub const MAP_HEIGHT: usize = 30;
pub const TILE_PX: f32 = 16.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Direction {
    Down,
    Up,
    Left,
    Right,
}

impl Direction {
    pub fn vector(self) -> (f32, f32) {
        match self {
            Self::Down => (0.0, 1.0),
            Self::Up => (0.0, -1.0),
            Self::Left => (-1.0, 0.0),
            Self::Right => (1.0, 0.0),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum RoomId {
    Accueil,
    OpenSpace,
    ComptaCommercial,
    SalleReunion,
    BureauResponsable,
    LocalTechnique,
    SalleServeur,
    Couloir,
}

impl RoomId {
    pub fn name(self) -> &'static str {
        match self {
            Self::Accueil => "Accueil",
            Self::OpenSpace => "Open space IT",
            Self::ComptaCommercial => "Comptabilité & Commercial",
            Self::SalleReunion => "Salle de réunion",
            Self::BureauResponsable => "Bureau du responsable IT",
            Self::LocalTechnique => "Local technique & Brassage",
            Self::SalleServeur => "Salle serveur",
            Self::Couloir => "Couloir central",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tile {
    Void,
    FloorOffice,
    FloorCorridor,
    FloorTech,
    FloorServer,
    FloorCarpet,
    Wall,
    WallGlass,
    Door,
    Desk,
    Chair,
    Plant,
    RackDeco,
}

impl Tile {
    pub fn is_solid(self) -> bool {
        matches!(
            self,
            Self::Void | Self::Wall | Self::WallGlass | Self::Desk | Self::Plant | Self::RackDeco
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EquipmentId {
    BorneWifi,
    ImprimanteAccueil,
    PcAccueil,
    TonPc,
    TelephoneIt,
    ClasseurProcedures,
    PcJulie,
    PcMarc,
    ImprimanteReseau,
    PcReunion,
    EcranReunion,
    PriseReseauReunion,
    BaieBrassage,
    Onduleur,
    SrvAd01,
    SrvFichiers,
    SrvLinux,
    SrvBackup,
    SwCoeur,
    RtrNordalis,
    FwNordalis,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EquipmentSprite {
    Workstation,
    PlayerDesk,
    Phone,
    Binder,
    Printer,
    WifiAp,
    ScreenWall,
    WallJack,
    PatchPanel,
    Ups,
    ServerAd,
    ServerFiles,
    ServerLinux,
    ServerBackup,
    SwitchRack,
    RouterRack,
    FirewallRack,
}

#[derive(Debug, Clone, Copy)]
pub struct EquipmentSpot {
    pub id: EquipmentId,
    pub name: &'static str,
    pub subtitle: &'static str,
    pub room: RoomId,
    pub tile_x: usize,
    pub tile_y: usize,
    pub sprite: EquipmentSprite,
    pub has_console: bool,
}

pub const EQUIPMENTS: &[EquipmentSpot] = &[
    EquipmentSpot {
        id: EquipmentId::PcAccueil,
        name: "PC-ACCUEIL",
        subtitle: "Poste de Camille (Accueil)",
        room: RoomId::Accueil,
        tile_x: 6,
        tile_y: 23,
        sprite: EquipmentSprite::Workstation,
        has_console: true,
    },
    EquipmentSpot {
        id: EquipmentId::ImprimanteAccueil,
        name: "IMP-ACCUEIL",
        subtitle: "Imprimante laser d'accueil",
        room: RoomId::Accueil,
        tile_x: 10,
        tile_y: 21,
        sprite: EquipmentSprite::Printer,
        has_console: false,
    },
    EquipmentSpot {
        id: EquipmentId::BorneWifi,
        name: "AP-WIFI-01",
        subtitle: "Borne Wi-Fi visiteurs / collaborateurs",
        room: RoomId::Accueil,
        tile_x: 3,
        tile_y: 20,
        sprite: EquipmentSprite::WifiAp,
        has_console: false,
    },
    EquipmentSpot {
        id: EquipmentId::TonPc,
        name: "PC-IT-STAGIAIRE",
        subtitle: "Ton poste (GLPI, Messagerie, Fiches)",
        room: RoomId::OpenSpace,
        tile_x: 20,
        tile_y: 23,
        sprite: EquipmentSprite::PlayerDesk,
        has_console: true,
    },
    EquipmentSpot {
        id: EquipmentId::TelephoneIt,
        name: "TÉLÉPHONE SUPPORT",
        subtitle: "Ligne directe du support informatique",
        room: RoomId::OpenSpace,
        tile_x: 22,
        tile_y: 23,
        sprite: EquipmentSprite::Phone,
        has_console: false,
    },
    EquipmentSpot {
        id: EquipmentId::ClasseurProcedures,
        name: "CLASSEUR SISR",
        subtitle: "Procédures internes Nordalis & Fiches BTS",
        room: RoomId::OpenSpace,
        tile_x: 25,
        tile_y: 20,
        sprite: EquipmentSprite::Binder,
        has_console: false,
    },
    EquipmentSpot {
        id: EquipmentId::PcJulie,
        name: "PC-JULIE",
        subtitle: "Poste Comptabilité (VLAN 20)",
        room: RoomId::ComptaCommercial,
        tile_x: 5,
        tile_y: 5,
        sprite: EquipmentSprite::Workstation,
        has_console: true,
    },
    EquipmentSpot {
        id: EquipmentId::PcMarc,
        name: "PC-MARC",
        subtitle: "Poste Commercial (VLAN 30)",
        room: RoomId::ComptaCommercial,
        tile_x: 12,
        tile_y: 5,
        sprite: EquipmentSprite::Workstation,
        has_console: true,
    },
    EquipmentSpot {
        id: EquipmentId::ImprimanteReseau,
        name: "IMP-COMPTA-01",
        subtitle: "Imprimante multifonction réseau",
        room: RoomId::ComptaCommercial,
        tile_x: 9,
        tile_y: 3,
        sprite: EquipmentSprite::Printer,
        has_console: false,
    },
    EquipmentSpot {
        id: EquipmentId::EcranReunion,
        name: "ÉCRAN SALLE RÉUNION",
        subtitle: "Écran mural HDMI / DisplayPort",
        room: RoomId::SalleReunion,
        tile_x: 23,
        tile_y: 2,
        sprite: EquipmentSprite::ScreenWall,
        has_console: false,
    },
    EquipmentSpot {
        id: EquipmentId::PcReunion,
        name: "PC-REUNION",
        subtitle: "Poste partagé de présentation",
        room: RoomId::SalleReunion,
        tile_x: 23,
        tile_y: 6,
        sprite: EquipmentSprite::Workstation,
        has_console: true,
    },
    EquipmentSpot {
        id: EquipmentId::PriseReseauReunion,
        name: "PRISE MURALE RJ45 #B5",
        subtitle: "Liaison vers baie de brassage",
        room: RoomId::SalleReunion,
        tile_x: 26,
        tile_y: 3,
        sprite: EquipmentSprite::WallJack,
        has_console: false,
    },
    EquipmentSpot {
        id: EquipmentId::BaieBrassage,
        name: "BAIE DE BRASSAGE",
        subtitle: "Panneau RJ45 & jarretières vers SW-COEUR",
        room: RoomId::LocalTechnique,
        tile_x: 32,
        tile_y: 4,
        sprite: EquipmentSprite::PatchPanel,
        has_console: false,
    },
    EquipmentSpot {
        id: EquipmentId::Onduleur,
        name: "ONDULEUR APC-1500",
        subtitle: "Alimentation secourue salle technique",
        room: RoomId::LocalTechnique,
        tile_x: 33,
        tile_y: 9,
        sprite: EquipmentSprite::Ups,
        has_console: false,
    },
    EquipmentSpot {
        id: EquipmentId::SrvAd01,
        name: "SRV-AD01",
        subtitle: "Contrôleur de domaine Windows Server (AD, DNS, DHCP, GPO)",
        room: RoomId::SalleServeur,
        tile_x: 38,
        tile_y: 3,
        sprite: EquipmentSprite::ServerAd,
        has_console: true,
    },
    EquipmentSpot {
        id: EquipmentId::SrvFichiers,
        name: "SRV-FICHIERS",
        subtitle: "Serveur de fichiers SMB / Droits NTFS",
        room: RoomId::SalleServeur,
        tile_x: 40,
        tile_y: 3,
        sprite: EquipmentSprite::ServerFiles,
        has_console: true,
    },
    EquipmentSpot {
        id: EquipmentId::SrvLinux,
        name: "SRV-LINUX",
        subtitle: "Serveur Debian (Intranet Nginx, Journaux, Supervision)",
        room: RoomId::SalleServeur,
        tile_x: 42,
        tile_y: 3,
        sprite: EquipmentSprite::ServerLinux,
        has_console: true,
    },
    EquipmentSpot {
        id: EquipmentId::SrvBackup,
        name: "SRV-BACKUP",
        subtitle: "Baie de sauvegarde 3-2-1 & Restauration",
        room: RoomId::SalleServeur,
        tile_x: 43,
        tile_y: 6,
        sprite: EquipmentSprite::ServerBackup,
        has_console: false,
    },
    EquipmentSpot {
        id: EquipmentId::SwCoeur,
        name: "SW-COEUR",
        subtitle: "Commutateur manageable 8 ports (VLAN, Trunk, 802.1X)",
        room: RoomId::SalleServeur,
        tile_x: 38,
        tile_y: 9,
        sprite: EquipmentSprite::SwitchRack,
        has_console: true,
    },
    EquipmentSpot {
        id: EquipmentId::RtrNordalis,
        name: "RTR-NORDALIS",
        subtitle: "Routeur inter-VLAN & passerelle WAN/DMZ",
        room: RoomId::SalleServeur,
        tile_x: 40,
        tile_y: 9,
        sprite: EquipmentSprite::RouterRack,
        has_console: true,
    },
    EquipmentSpot {
        id: EquipmentId::FwNordalis,
        name: "FW-NORDALIS",
        subtitle: "Pare-feu périmétrique, DMZ & concentrateur VPN WireGuard",
        room: RoomId::SalleServeur,
        tile_x: 42,
        tile_y: 9,
        sprite: EquipmentSprite::FirewallRack,
        has_console: true,
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum NpcId {
    Nadia,
    Laurent,
    Julie,
    Marc,
    Camille,
}

#[derive(Debug, Clone, Copy)]
pub struct NpcSpot {
    pub id: NpcId,
    pub name: &'static str,
    pub role: &'static str,
    pub room: RoomId,
    pub x: f32,
    pub y: f32,
    pub facing: Direction,
    pub hair_rgb: [u8; 3],
    pub shirt_rgb: [u8; 3],
    pub skin_rgb: [u8; 3],
}

pub const NPCS: &[NpcSpot] = &[
    NpcSpot {
        id: NpcId::Nadia,
        name: "Nadia",
        role: "Technicienne systèmes & réseaux senior (Mentor)",
        room: RoomId::OpenSpace,
        x: 26.5,
        y: 23.5,
        facing: Direction::Left,
        hair_rgb: [0x24, 0x1C, 0x2E],
        shirt_rgb: [0x2B, 0x7A, 0xE8],
        skin_rgb: [0xDF, 0xA8, 0x82],
    },
    NpcSpot {
        id: NpcId::Laurent,
        name: "Laurent",
        role: "Responsable informatique (DSI Nordalis)",
        room: RoomId::BureauResponsable,
        x: 38.5,
        y: 23.5,
        facing: Direction::Up,
        hair_rgb: [0x5A, 0x5E, 0x6B],
        shirt_rgb: [0x2E, 0x3B, 0x55],
        skin_rgb: [0xF0, 0xC4, 0xA0],
    },
    NpcSpot {
        id: NpcId::Julie,
        name: "Julie",
        role: "Responsable comptabilité",
        room: RoomId::ComptaCommercial,
        x: 5.5,
        y: 7.2,
        facing: Direction::Up,
        hair_rgb: [0x8C, 0x4A, 0x27],
        shirt_rgb: [0x38, 0x9E, 0x6C],
        skin_rgb: [0xF4, 0xCC, 0xAE],
    },
    NpcSpot {
        id: NpcId::Marc,
        name: "Marc",
        role: "Commercial grand compte",
        room: RoomId::ComptaCommercial,
        x: 12.5,
        y: 7.2,
        facing: Direction::Up,
        hair_rgb: [0x3B, 0x2B, 0x1E],
        shirt_rgb: [0xD9, 0x5B, 0x38],
        skin_rgb: [0xEB, 0xBA, 0x96],
    },
    NpcSpot {
        id: NpcId::Camille,
        name: "Camille",
        role: "Chargée d'accueil & services généraux",
        room: RoomId::Accueil,
        x: 6.5,
        y: 25.0,
        facing: Direction::Up,
        hair_rgb: [0xC9, 0x94, 0x42],
        shirt_rgb: [0x7C, 0x4D, 0xB8],
        skin_rgb: [0xF3, 0xC8, 0xAA],
    },
];

#[derive(Debug, Clone)]
pub enum InteractTarget {
    Equipment(EquipmentId),
    Npc(NpcId),
}

#[derive(Clone)]
pub struct WorldMap {
    tiles: [[Tile; MAP_WIDTH]; MAP_HEIGHT],
}

impl Default for WorldMap {
    fn default() -> Self {
        Self::build()
    }
}

impl WorldMap {
    pub fn build() -> Self {
        let mut tiles = [[Tile::Void; MAP_WIDTH]; MAP_HEIGHT];

        fill(&mut tiles, 1..=44, 13..=17, Tile::FloorCorridor);
        border(&mut tiles, 1..=44, 1..=28, Tile::Wall);

        // 1. Comptabilité & Commercial
        fill(&mut tiles, 2..=16, 2..=11, Tile::FloorOffice);
        hline(&mut tiles, 2..=16, 12, Tile::WallGlass);
        vline(&mut tiles, 17, 2..=12, Tile::Wall);
        tiles[12][8] = Tile::Door;
        tiles[12][9] = Tile::Door;

        // 2. Salle de réunion
        fill(&mut tiles, 18..=28, 2..=11, Tile::FloorCarpet);
        hline(&mut tiles, 18..=28, 12, Tile::WallGlass);
        vline(&mut tiles, 29, 2..=12, Tile::Wall);
        tiles[12][23] = Tile::Door;

        // 3. Local technique
        fill(&mut tiles, 30..=35, 2..=11, Tile::FloorTech);
        hline(&mut tiles, 30..=35, 12, Tile::Wall);
        vline(&mut tiles, 36, 2..=12, Tile::Wall);
        tiles[12][32] = Tile::Door;

        // 4. Salle serveur
        fill(&mut tiles, 37..=43, 2..=11, Tile::FloorServer);
        hline(&mut tiles, 37..=43, 12, Tile::Wall);
        tiles[12][40] = Tile::Door;
        tiles[7][36] = Tile::Door;

        // 5. Accueil
        fill(&mut tiles, 2..=13, 19..=27, Tile::FloorOffice);
        hline(&mut tiles, 2..=13, 18, Tile::WallGlass);
        vline(&mut tiles, 14, 18..=27, Tile::Wall);
        tiles[18][7] = Tile::Door;
        tiles[18][8] = Tile::Door;
        tiles[28][7] = Tile::Door;
        tiles[28][8] = Tile::Door;

        // 6. Open space IT
        fill(&mut tiles, 15..=30, 19..=27, Tile::FloorOffice);
        hline(&mut tiles, 15..=30, 18, Tile::WallGlass);
        vline(&mut tiles, 31, 18..=27, Tile::Wall);
        tiles[18][21] = Tile::Door;
        tiles[18][22] = Tile::Door;

        // 7. Bureau du responsable IT
        fill(&mut tiles, 32..=43, 19..=27, Tile::FloorCarpet);
        hline(&mut tiles, 32..=43, 18, Tile::WallGlass);
        tiles[18][37] = Tile::Door;

        fill(&mut tiles, 21..=25, 6..=8, Tile::Desk);
        fill(&mut tiles, 37..=40, 22..=22, Tile::Desk);
        tiles[23][38] = Tile::Chair;
        fill(&mut tiles, 4..=6, 5..=5, Tile::Desk);
        fill(&mut tiles, 11..=13, 5..=5, Tile::Desk);
        fill(&mut tiles, 5..=8, 23..=23, Tile::Desk);
        fill(&mut tiles, 19..=22, 23..=23, Tile::Desk);
        fill(&mut tiles, 26..=28, 23..=23, Tile::Desk);
        tiles[24][20] = Tile::Chair;
        for (px, py) in [(2, 26), (12, 26), (15, 14), (29, 14), (33, 26), (42, 26)] {
            tiles[py][px] = Tile::Plant;
        }

        for eq in EQUIPMENTS {
            if !matches!(
                eq.sprite,
                EquipmentSprite::ScreenWall | EquipmentSprite::WallJack | EquipmentSprite::WifiAp
            ) {
                if matches!(
                    eq.sprite,
                    EquipmentSprite::ServerAd
                        | EquipmentSprite::ServerFiles
                        | EquipmentSprite::ServerLinux
                        | EquipmentSprite::ServerBackup
                        | EquipmentSprite::SwitchRack
                        | EquipmentSprite::RouterRack
                        | EquipmentSprite::FirewallRack
                        | EquipmentSprite::PatchPanel
                        | EquipmentSprite::Ups
                ) {
                    tiles[eq.tile_y][eq.tile_x] = Tile::RackDeco;
                } else {
                    tiles[eq.tile_y][eq.tile_x] = Tile::Desk;
                }
            }
        }

        Self { tiles }
    }

    pub fn tile(&self, x: usize, y: usize) -> Tile {
        self.tiles
            .get(y)
            .and_then(|row| row.get(x))
            .copied()
            .unwrap_or(Tile::Void)
    }

    pub fn room_at(&self, x: f32, y: f32) -> RoomId {
        let (tx, ty) = (x as usize, y as usize);
        if (2..=16).contains(&tx) && (2..=12).contains(&ty) {
            RoomId::ComptaCommercial
        } else if (18..=28).contains(&tx) && (2..=12).contains(&ty) {
            RoomId::SalleReunion
        } else if (30..=35).contains(&tx) && (2..=12).contains(&ty) {
            RoomId::LocalTechnique
        } else if (37..=43).contains(&tx) && (2..=12).contains(&ty) {
            RoomId::SalleServeur
        } else if (2..=13).contains(&tx) && (18..=28).contains(&ty) {
            RoomId::Accueil
        } else if (15..=30).contains(&tx) && (18..=28).contains(&ty) {
            RoomId::OpenSpace
        } else if (32..=43).contains(&tx) && (18..=28).contains(&ty) {
            RoomId::BureauResponsable
        } else {
            RoomId::Couloir
        }
    }

    pub fn can_stand(&self, cx: f32, cy: f32) -> bool {
        let half = 0.30;
        for (sx, sy) in [
            (cx - half, cy - half),
            (cx + half, cy - half),
            (cx - half, cy + half),
            (cx + half, cy + half),
        ] {
            if sx < 0.0 || sy < 0.0 {
                return false;
            }
            let (tx, ty) = (sx as usize, sy as usize);
            if tx >= MAP_WIDTH || ty >= MAP_HEIGHT || self.tile(tx, ty).is_solid() {
                return false;
            }
        }
        for npc in NPCS {
            let dx = cx - npc.x;
            let dy = cy - npc.y;
            if dx * dx + dy * dy < 0.42 * 0.42 {
                return false;
            }
        }
        true
    }

    pub fn slide_move(&self, x: f32, y: f32, dx: f32, dy: f32) -> (f32, f32) {
        let mut nx = x;
        let mut ny = y;
        if dx != 0.0 && self.can_stand(nx + dx, ny) {
            nx += dx;
        }
        if dy != 0.0 && self.can_stand(nx, ny + dy) {
            ny += dy;
        }
        (nx, ny)
    }

    pub fn nearest_target(&self, x: f32, y: f32, facing: Direction) -> Option<InteractTarget> {
        let (fx, fy) = facing.vector();
        let look_x = x + fx * 0.85;
        let look_y = y + fy * 0.85;
        let mut best: Option<(f32, InteractTarget)> = None;

        for eq in EQUIPMENTS {
            let ex = eq.tile_x as f32 + 0.5;
            let ey = eq.tile_y as f32 + 0.5;
            let dist_look = ((look_x - ex).powi(2) + (look_y - ey).powi(2)).sqrt();
            let dist_body = ((x - ex).powi(2) + (y - ey).powi(2)).sqrt();
            let score = dist_look.min(dist_body + 0.25);
            if dist_body <= 1.85 && best.as_ref().is_none_or(|(b, _)| score < *b) {
                best = Some((score, InteractTarget::Equipment(eq.id)));
            }
        }

        for npc in NPCS {
            let dist_look = ((look_x - npc.x).powi(2) + (look_y - npc.y).powi(2)).sqrt();
            let dist_body = ((x - npc.x).powi(2) + (y - npc.y).powi(2)).sqrt();
            let score = dist_look.min(dist_body + 0.20);
            if dist_body <= 1.75 && best.as_ref().is_none_or(|(b, _)| score < *b) {
                best = Some((score, InteractTarget::Npc(npc.id)));
            }
        }

        best.map(|(_, target)| target)
    }
}

pub fn equipment_spot(id: EquipmentId) -> &'static EquipmentSpot {
    EQUIPMENTS
        .iter()
        .find(|e| e.id == id)
        .expect("équipement déclaré")
}

pub fn npc_spot(id: NpcId) -> &'static NpcSpot {
    NPCS.iter().find(|n| n.id == id).expect("PNJ déclaré")
}

fn fill(
    tiles: &mut [[Tile; MAP_WIDTH]; MAP_HEIGHT],
    xs: std::ops::RangeInclusive<usize>,
    ys: std::ops::RangeInclusive<usize>,
    tile: Tile,
) {
    for y in ys {
        for x in xs.clone() {
            tiles[y][x] = tile;
        }
    }
}

fn hline(
    tiles: &mut [[Tile; MAP_WIDTH]; MAP_HEIGHT],
    xs: std::ops::RangeInclusive<usize>,
    y: usize,
    tile: Tile,
) {
    for x in xs {
        tiles[y][x] = tile;
    }
}

fn vline(
    tiles: &mut [[Tile; MAP_WIDTH]; MAP_HEIGHT],
    x: usize,
    ys: std::ops::RangeInclusive<usize>,
    tile: Tile,
) {
    for y in ys {
        tiles[y][x] = tile;
    }
}

fn border(
    tiles: &mut [[Tile; MAP_WIDTH]; MAP_HEIGHT],
    xs: std::ops::RangeInclusive<usize>,
    ys: std::ops::RangeInclusive<usize>,
    tile: Tile,
) {
    let (x0, x1) = (*xs.start(), *xs.end());
    let (y0, y1) = (*ys.start(), *ys.end());
    hline(tiles, x0..=x1, y0, tile);
    hline(tiles, x0..=x1, y1, tile);
    vline(tiles, x0, y0..=y1, tile);
    vline(tiles, x1, y0..=y1, tile);
}

//! Rendu 2D pixel-art (tuiles de 16 × 16, personnages animés dans 4 directions,
//! équipements avec voyants LED temps réel et ambiance de crise) sur un canevas `egui`.

use eframe::egui::{
    Align2, Color32, CursorIcon, FontId, Painter, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2,
    pos2, vec2,
};

use crate::engine::{
    Appearance, Chapter, Direction, EQUIPMENTS, EquipmentId, EquipmentSpot, EquipmentSprite,
    InteractTarget, LedState, MAP_HEIGHT, MAP_WIDTH, NPCS, NpcId, RoomId, SioAddon, TILE_PX, Tile,
    equipment_spot, npc_spot,
};

const SCALE: f32 = 3.0;

pub enum CanvasEvent {
    ClickedTarget(InteractTarget),
    MoveStep(f32, f32),
    Interact,
}

pub fn show(ui: &mut Ui, addon: &SioAddon, show_touch_pad: bool) -> Option<CanvasEvent> {
    let rect = ui.available_rect_before_wrap();
    let response = ui.allocate_rect(rect, Sense::click());
    let painter = ui.painter_at(rect);

    let Some(save) = addon.current_save() else {
        return None;
    };

    let crisis = save.chapter == Chapter::Final && save.active_ticket == Some(25);
    let time = ui.input(|i| i.time as f32);
    let blink = ((time * 4.0).sin() > 0.0) as u8;

    let bg = if crisis {
        Color32::from_rgb(0x18, 0x0B, 0x10)
    } else {
        Color32::from_rgb(0x0D, 0x11, 0x1A)
    };
    painter.rect_filled(rect, 0.0, bg);

    let tile_screen = TILE_PX * SCALE;
    let cam_x = rect.center().x - save.player_x * tile_screen;
    let cam_y = rect.center().y - save.player_y * tile_screen;
    let origin = pos2(cam_x.round(), cam_y.round());

    let min_tx = ((rect.left() - origin.x) / tile_screen).floor().max(0.0) as usize;
    let min_ty = ((rect.top() - origin.y) / tile_screen).floor().max(0.0) as usize;
    let max_tx = (((rect.right() - origin.x) / tile_screen).ceil() as usize + 1).min(MAP_WIDTH);
    let max_ty = (((rect.bottom() - origin.y) / tile_screen).ceil() as usize + 1).min(MAP_HEIGHT);

    for ty in min_ty..max_ty {
        for tx in min_tx..max_tx {
            let tile = addon.map.tile(tx, ty);
            if tile == Tile::Void {
                continue;
            }
            let top_left = origin + vec2(tx as f32 * tile_screen, ty as f32 * tile_screen);
            paint_tile(&painter, top_left, tx, ty, tile);
        }
    }

    for (label, tx, ty) in [
        ("COMPTABILITÉ & COMMERCIAL", 9.0, 9.5),
        ("SALLE DE RÉUNION", 23.5, 10.2),
        ("LOCAL BRASSAGE", 32.8, 10.8),
        ("SALLE SERVEUR", 40.5, 6.5),
        ("ACCUEIL", 7.5, 26.5),
        ("OPEN SPACE IT", 23.0, 26.5),
        ("BUREAU RESPONSABLE", 38.0, 26.5),
    ] {
        let pos = origin + vec2(tx * tile_screen, ty * tile_screen);
        if rect.expand(120.0).contains(pos) {
            painter.text(
                pos,
                Align2::CENTER_CENTER,
                label,
                FontId::proportional(11.5),
                Color32::from_rgba_unmultiplied(220, 230, 248, 105),
            );
        }
    }

    let nearest = addon
        .map
        .nearest_target(save.player_x, save.player_y, save.facing);

    let mut hovered_target: Option<InteractTarget> = None;
    let pointer = response.hover_pos();

    for eq in EQUIPMENTS {
        let top_left =
            origin + vec2(eq.tile_x as f32 * tile_screen, eq.tile_y as f32 * tile_screen);
        let eq_rect = Rect::from_min_size(top_left, Vec2::splat(tile_screen));
        if !rect.expand(tile_screen).intersects(eq_rect) {
            continue;
        }
        let led = addon.live_infra.equipment_led(eq.id);
        let phone_ring = eq.id == EquipmentId::TelephoneIt && addon.is_phone_ringing();
        paint_equipment(&painter, top_left, eq, led, blink == 1, phone_ring);

        let is_near = matches!(&nearest, Some(InteractTarget::Equipment(id)) if *id == eq.id);
        if is_near {
            painter.rect_stroke(
                eq_rect.expand(2.0),
                3.0,
                Stroke::new(2.0, Color32::from_rgb(0x6B, 0xB2, 0xFF)),
                StrokeKind::Outside,
            );
        }
        if pointer.is_some_and(|p| eq_rect.expand(4.0).contains(p)) {
            hovered_target = Some(InteractTarget::Equipment(eq.id));
        }
    }

    struct Actor {
        y: f32,
        x: f32,
        facing: Direction,
        phase: f32,
        hair: [u8; 3],
        shirt: [u8; 3],
        skin: [u8; 3],
        label: Option<(&'static str, Color32)>,
        npc_id: Option<NpcId>,
    }

    let mut actors = Vec::with_capacity(NPCS.len() + 1);
    for npc in NPCS {
        let badge_color = match npc.id {
            NpcId::Nadia => Color32::from_rgb(0x6C, 0xB4, 0xFF),
            NpcId::Laurent => Color32::from_rgb(0xF5, 0xC4, 0x51),
            _ => Color32::from_rgb(0xD8, 0xE2, 0xF3),
        };
        actors.push(Actor {
            y: npc.y,
            x: npc.x,
            facing: npc.facing,
            phase: 0.0,
            hair: npc.hair_rgb,
            shirt: npc.shirt_rgb,
            skin: npc.skin_rgb,
            label: Some((npc.name, badge_color)),
            npc_id: Some(npc.id),
        });
    }
    actors.push(Actor {
        y: save.player_y,
        x: save.player_x,
        facing: save.facing,
        phase: addon.walk_phase,
        hair: save.appearance.hair_rgb(),
        shirt: save.appearance.outfit_rgb(),
        skin: save.appearance.skin_rgb(),
        label: None,
        npc_id: None,
    });
    actors.sort_by(|a, b| a.y.total_cmp(&b.y));

    for actor in actors {
        let top_left = origin
            + vec2(
                (actor.x - 0.5) * tile_screen,
                (actor.y - 0.65) * tile_screen,
            );
        let char_rect = Rect::from_min_size(top_left, Vec2::splat(tile_screen));
        paint_character(
            &painter,
            top_left,
            actor.facing,
            actor.phase,
            actor.skin,
            actor.hair,
            actor.shirt,
        );
        if let Some((name, col)) = actor.label {
            let tag_pos = pos2(char_rect.center().x, char_rect.top() - 6.0);
            painter.text(
                tag_pos,
                Align2::CENTER_BOTTOM,
                name,
                FontId::proportional(12.0),
                col,
            );
        }
        if let Some(nid) = actor.npc_id {
            if matches!(&nearest, Some(InteractTarget::Npc(id)) if *id == nid) {
                painter.rect_stroke(
                    char_rect.expand(2.0),
                    4.0,
                    Stroke::new(2.0, Color32::from_rgb(0x6F, 0xE3, 0x9E)),
                    StrokeKind::Outside,
                );
            }
            if pointer.is_some_and(|p| char_rect.expand(4.0).contains(p)) {
                hovered_target = Some(InteractTarget::Npc(nid));
            }
        }
    }

    if crisis {
        let alpha = (20.0 + 18.0 * (time * 2.6).sin().abs()) as u8;
        painter.rect_filled(
            rect,
            0.0,
            Color32::from_rgba_unmultiplied(210, 30, 45, alpha),
        );
    }

    let room: RoomId = addon.map.room_at(save.player_x, save.player_y);
    let badge_rect = Rect::from_min_size(rect.min + vec2(12.0, 12.0), vec2(235.0, 30.0));
    painter.rect_filled(
        badge_rect,
        6.0,
        Color32::from_rgba_unmultiplied(12, 16, 26, 215),
    );
    painter.rect_stroke(
        badge_rect,
        6.0,
        Stroke::new(1.0, Color32::from_rgb(0x2F, 0x3E, 0x5C)),
        StrokeKind::Inside,
    );
    painter.text(
        badge_rect.center(),
        Align2::CENTER_CENTER,
        format!("Lieu : {}", room.name()),
        FontId::proportional(13.0),
        Color32::from_rgb(0xE6, 0xEE, 0xFA),
    );

    if addon.is_phone_ringing() {
        let ring_rect = Rect::from_min_size(
            pos2(badge_rect.right() + 10.0, badge_rect.top()),
            vec2(315.0, 30.0),
        );
        painter.rect_filled(ring_rect, 6.0, Color32::from_rgb(0x8C, 0x43, 0x12));
        painter.text(
            ring_rect.center(),
            Align2::CENTER_CENTER,
            "☎ DRING ! Le téléphone de l'Open space sonne !",
            FontId::proportional(13.0),
            Color32::WHITE,
        );
    }

    if let Some(target) = &nearest {
        let label = match target {
            InteractTarget::Equipment(id) => {
                let spot = equipment_spot(*id);
                format!("[E] ou [Entrée] — Inspecter {} ({})", spot.name, spot.subtitle)
            }
            InteractTarget::Npc(id) => {
                let spot = npc_spot(*id);
                format!(
                    "[E] ou [Entrée] — Parler à {} ({} · {})",
                    spot.name,
                    spot.role,
                    spot.room.name()
                )
            }
        };
        let pill_w = (label.chars().count() as f32 * 7.2 + 32.0).min(rect.width() - 24.0);
        let pill = Rect::from_center_size(
            pos2(rect.center().x, rect.bottom() - 26.0),
            vec2(pill_w, 32.0),
        );
        painter.rect_filled(
            pill,
            8.0,
            Color32::from_rgba_unmultiplied(15, 23, 38, 232),
        );
        painter.rect_stroke(
            pill,
            8.0,
            Stroke::new(1.5, Color32::from_rgb(0x4C, 0x97, 0xFF)),
            StrokeKind::Inside,
        );
        painter.text(
            pill.center(),
            Align2::CENTER_CENTER,
            label,
            FontId::proportional(13.5),
            Color32::WHITE,
        );
    }

    let mut event = None;
    if hovered_target.is_some() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    if response.clicked()
        && let Some(target) = hovered_target
    {
        let close_enough = match &target {
            InteractTarget::Equipment(id) => {
                let s = equipment_spot(*id);
                let dx = save.player_x - (s.tile_x as f32 + 0.5);
                let dy = save.player_y - (s.tile_y as f32 + 0.5);
                (dx * dx + dy * dy).sqrt() <= 3.5
            }
            InteractTarget::Npc(id) => {
                let s = npc_spot(*id);
                let dx = save.player_x - s.x;
                let dy = save.player_y - s.y;
                (dx * dx + dy * dy).sqrt() <= 3.5
            }
        };
        if close_enough {
            event = Some(CanvasEvent::ClickedTarget(target));
        }
    }

    if show_touch_pad
        && let Some(pad_ev) = draw_touch_pad(ui, rect)
    {
        event = Some(pad_ev);
    }

    ui.ctx()
        .request_repaint_after(std::time::Duration::from_millis(220));

    event
}

pub fn paint_portrait(ui: &mut Ui, size: f32, skin: [u8; 3], hair: [u8; 3], shirt: [u8; 3]) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 8.0, Color32::from_rgb(0x16, 0x20, 0x33));
    painter.rect_stroke(
        rect,
        8.0,
        Stroke::new(1.0, Color32::from_rgb(0x32, 0x45, 0x6B)),
        StrokeKind::Inside,
    );
    let unit = (size - 12.0) / 16.0;
    let top_left = rect.min + vec2(6.0, 6.0);
    paint_character_scaled(
        &painter,
        top_left,
        unit,
        Direction::Down,
        0.0,
        skin,
        hair,
        shirt,
    );
}

pub fn paint_player_preview(ui: &mut Ui, size: f32, app: Appearance) {
    paint_portrait(ui, size, app.skin_rgb(), app.hair_rgb(), app.outfit_rgb());
}

fn px(painter: &Painter, origin: Pos2, unit: f32, x: u8, y: u8, w: u8, h: u8, color: Color32) {
    let r = Rect::from_min_size(
        origin + vec2(f32::from(x) * unit, f32::from(y) * unit),
        vec2(f32::from(w) * unit, f32::from(h) * unit),
    );
    painter.rect_filled(r, 0.0, color);
}

fn paint_tile(painter: &Painter, o: Pos2, tx: usize, ty: usize, tile: Tile) {
    let u = SCALE;
    let checker = (tx + ty) % 2 == 0;
    match tile {
        Tile::Void => {}
        Tile::FloorOffice => {
            let base = if checker {
                Color32::from_rgb(0x3B, 0x33, 0x2C)
            } else {
                Color32::from_rgb(0x36, 0x2F, 0x28)
            };
            px(painter, o, u, 0, 0, 16, 16, base);
            px(painter, o, u, 0, 7, 16, 1, Color32::from_rgb(0x2E, 0x27, 0x21));
            px(painter, o, u, 0, 15, 16, 1, Color32::from_rgb(0x2E, 0x27, 0x21));
        }
        Tile::FloorCorridor => {
            let base = if checker {
                Color32::from_rgb(0x2B, 0x32, 0x40)
            } else {
                Color32::from_rgb(0x26, 0x2D, 0x3A)
            };
            px(painter, o, u, 0, 0, 16, 16, base);
            px(painter, o, u, 15, 0, 1, 16, Color32::from_rgb(0x20, 0x26, 0x31));
        }
        Tile::FloorCarpet => {
            let base = if checker {
                Color32::from_rgb(0x25, 0x36, 0x52)
            } else {
                Color32::from_rgb(0x22, 0x32, 0x4C)
            };
            px(painter, o, u, 0, 0, 16, 16, base);
        }
        Tile::FloorTech => {
            let base = if checker {
                Color32::from_rgb(0x30, 0x34, 0x3A)
            } else {
                Color32::from_rgb(0x2C, 0x30, 0x36)
            };
            px(painter, o, u, 0, 0, 16, 16, base);
            px(painter, o, u, 3, 3, 2, 2, Color32::from_rgb(0x3C, 0x41, 0x49));
        }
        Tile::FloorServer => {
            px(painter, o, u, 0, 0, 16, 16, Color32::from_rgb(0x18, 0x24, 0x36));
            px(painter, o, u, 0, 0, 16, 1, Color32::from_rgb(0x22, 0x36, 0x50));
            px(painter, o, u, 0, 0, 1, 16, Color32::from_rgb(0x22, 0x36, 0x50));
            px(painter, o, u, 7, 7, 2, 2, Color32::from_rgb(0x25, 0x45, 0x69));
        }
        Tile::Door => {
            px(painter, o, u, 0, 0, 16, 16, Color32::from_rgb(0x46, 0x50, 0x63));
            px(painter, o, u, 2, 6, 12, 4, Color32::from_rgb(0x63, 0x72, 0x8C));
        }
        Tile::Wall => {
            px(painter, o, u, 0, 0, 16, 4, Color32::from_rgb(0x63, 0x70, 0x89));
            px(painter, o, u, 0, 4, 16, 10, Color32::from_rgb(0x45, 0x4F, 0x63));
            px(painter, o, u, 0, 14, 16, 2, Color32::from_rgb(0x28, 0x2F, 0x3D));
        }
        Tile::WallGlass => {
            px(painter, o, u, 0, 0, 16, 3, Color32::from_rgb(0x5B, 0x68, 0x80));
            px(painter, o, u, 0, 3, 16, 10, Color32::from_rgb(0x4F, 0x8E, 0xB8));
            px(painter, o, u, 3, 5, 4, 2, Color32::from_rgb(0x98, 0xD2, 0xF5));
            px(painter, o, u, 0, 13, 16, 3, Color32::from_rgb(0x31, 0x39, 0x49));
        }
        Tile::Desk => {
            px(painter, o, u, 0, 0, 16, 16, Color32::from_rgb(0x35, 0x2E, 0x28));
            px(painter, o, u, 1, 2, 14, 10, Color32::from_rgb(0x7D, 0x56, 0x38));
            px(painter, o, u, 1, 12, 14, 3, Color32::from_rgb(0x54, 0x38, 0x23));
        }
        Tile::Chair => {
            px(painter, o, u, 0, 0, 16, 16, Color32::from_rgb(0x35, 0x2E, 0x28));
            px(painter, o, u, 4, 4, 8, 8, Color32::from_rgb(0x28, 0x4B, 0x7A));
            px(painter, o, u, 5, 11, 6, 2, Color32::from_rgb(0x1B, 0x22, 0x2E));
        }
        Tile::Plant => {
            px(painter, o, u, 0, 0, 16, 16, Color32::from_rgb(0x2B, 0x32, 0x40));
            px(painter, o, u, 5, 10, 6, 5, Color32::from_rgb(0x9E, 0x58, 0x34));
            px(painter, o, u, 3, 3, 10, 8, Color32::from_rgb(0x2E, 0x8B, 0x4E));
            px(painter, o, u, 5, 2, 6, 4, Color32::from_rgb(0x4E, 0xB8, 0x6E));
        }
        Tile::RackDeco => {
            px(painter, o, u, 0, 0, 16, 16, Color32::from_rgb(0x18, 0x24, 0x36));
        }
    }
}

fn paint_equipment(
    painter: &Painter,
    o: Pos2,
    eq: &EquipmentSpot,
    led: LedState,
    blink_on: bool,
    phone_ring: bool,
) {
    let u = SCALE;
    let led_color = match led {
        LedState::Ok => Color32::from_rgb(0x49, 0xD6, 0x6E),
        LedState::Warn => Color32::from_rgb(0xF5, 0xB2, 0x36),
        LedState::Alert => {
            if blink_on {
                Color32::from_rgb(0xFF, 0x42, 0x42)
            } else {
                Color32::from_rgb(0x7A, 0x18, 0x18)
            }
        }
    };

    match eq.sprite {
        EquipmentSprite::Workstation | EquipmentSprite::PlayerDesk => {
            let screen_col = match led {
                LedState::Alert => Color32::from_rgb(0x8F, 0x1D, 0x28),
                LedState::Warn => Color32::from_rgb(0x29, 0x3D, 0x57),
                LedState::Ok => Color32::from_rgb(0x3B, 0x88, 0xE8),
            };
            px(painter, o, u, 3, 1, 10, 7, Color32::from_rgb(0x1D, 0x22, 0x2D));
            px(painter, o, u, 4, 2, 8, 5, screen_col);
            px(painter, o, u, 7, 8, 2, 2, Color32::from_rgb(0x88, 0x94, 0xA6));
            px(painter, o, u, 4, 10, 8, 2, Color32::from_rgb(0xC6, 0xCF, 0xDC));
            px(painter, o, u, 11, 7, 1, 1, led_color);
        }
        EquipmentSprite::Phone => {
            let body = if phone_ring && blink_on {
                Color32::from_rgb(0xF5, 0x8E, 0x26)
            } else {
                Color32::from_rgb(0x25, 0x2C, 0x3B)
            };
            px(painter, o, u, 4, 4, 8, 7, body);
            px(painter, o, u, 3, 3, 3, 8, Color32::from_rgb(0x16, 0x1A, 0x24));
            px(painter, o, u, 7, 6, 4, 3, Color32::from_rgb(0x8D, 0xC2, 0xFF));
            if phone_ring {
                px(painter, o, u, 2, 1, 2, 2, Color32::from_rgb(0xFF, 0xD2, 0x4C));
                px(painter, o, u, 12, 1, 2, 2, Color32::from_rgb(0xFF, 0xD2, 0x4C));
            }
        }
        EquipmentSprite::Binder => {
            px(painter, o, u, 3, 2, 10, 11, Color32::from_rgb(0x1F, 0x6F, 0xEB));
            px(painter, o, u, 5, 3, 7, 9, Color32::from_rgb(0xEA, 0xF1, 0xFC));
            px(painter, o, u, 6, 5, 5, 1, Color32::from_rgb(0x1F, 0x6F, 0xEB));
            px(painter, o, u, 6, 7, 5, 1, Color32::from_rgb(0x1F, 0x6F, 0xEB));
        }
        EquipmentSprite::Printer => {
            px(painter, o, u, 2, 4, 12, 8, Color32::from_rgb(0xD8, 0xDF, 0xEB));
            px(painter, o, u, 4, 2, 8, 3, Color32::from_rgb(0xFF, 0xFF, 0xFF));
            px(painter, o, u, 4, 8, 8, 3, Color32::from_rgb(0x3B, 0x44, 0x54));
            px(painter, o, u, 12, 5, 2, 2, led_color);
        }
        EquipmentSprite::WifiAp => {
            px(painter, o, u, 4, 4, 8, 8, Color32::from_rgb(0xEE, 0xF3, 0xFB));
            px(painter, o, u, 7, 7, 2, 2, led_color);
        }
        EquipmentSprite::ScreenWall => {
            let screen_col = if led == LedState::Ok {
                Color32::from_rgb(0x2E, 0x7E, 0xE6)
            } else {
                Color32::from_rgb(0x0B, 0x0E, 0x14)
            };
            px(painter, o, u, 1, 3, 14, 9, Color32::from_rgb(0x15, 0x19, 0x22));
            px(painter, o, u, 2, 4, 12, 7, screen_col);
            px(painter, o, u, 13, 11, 1, 1, led_color);
        }
        EquipmentSprite::WallJack => {
            px(painter, o, u, 5, 5, 6, 6, Color32::from_rgb(0xE2, 0xE8, 0xF4));
            px(painter, o, u, 7, 7, 2, 2, led_color);
        }
        EquipmentSprite::PatchPanel | EquipmentSprite::SwitchRack => {
            px(painter, o, u, 1, 2, 14, 12, Color32::from_rgb(0x1F, 0x27, 0x36));
            px(painter, o, u, 2, 4, 12, 4, Color32::from_rgb(0x31, 0x3E, 0x54));
            for i in 0..5 {
                px(painter, o, u, 3 + i * 2, 5, 1, 2, led_color);
            }
            px(painter, o, u, 2, 10, 12, 2, Color32::from_rgb(0x3C, 0x82, 0xE6));
        }
        EquipmentSprite::RouterRack => {
            px(painter, o, u, 1, 2, 14, 12, Color32::from_rgb(0x1C, 0x2A, 0x3E));
            px(painter, o, u, 3, 5, 10, 6, Color32::from_rgb(0x2B, 0x46, 0x6B));
            px(painter, o, u, 4, 7, 2, 2, led_color);
            px(painter, o, u, 10, 7, 2, 2, Color32::from_rgb(0x4C, 0x97, 0xFF));
        }
        EquipmentSprite::FirewallRack => {
            px(painter, o, u, 1, 2, 14, 12, Color32::from_rgb(0x38, 0x1C, 0x24));
            px(painter, o, u, 2, 4, 12, 8, Color32::from_rgb(0x8C, 0x35, 0x2B));
            px(painter, o, u, 4, 7, 2, 2, led_color);
            px(painter, o, u, 8, 7, 5, 2, Color32::from_rgb(0xF4, 0xA2, 0x59));
        }
        EquipmentSprite::Ups => {
            px(painter, o, u, 3, 2, 10, 13, Color32::from_rgb(0x1E, 0x22, 0x2A));
            px(painter, o, u, 5, 4, 6, 3, Color32::from_rgb(0x39, 0xA8, 0x6B));
            px(painter, o, u, 7, 10, 2, 2, led_color);
        }
        EquipmentSprite::ServerAd
        | EquipmentSprite::ServerFiles
        | EquipmentSprite::ServerLinux
        | EquipmentSprite::ServerBackup => {
            let accent = match eq.sprite {
                EquipmentSprite::ServerAd => Color32::from_rgb(0x2D, 0x7D, 0xE8),
                EquipmentSprite::ServerFiles => Color32::from_rgb(0x38, 0xA3, 0x7F),
                EquipmentSprite::ServerLinux => Color32::from_rgb(0xE0, 0x82, 0x2B),
                _ => Color32::from_rgb(0x7E, 0x57, 0xC2),
            };
            px(painter, o, u, 2, 1, 12, 14, Color32::from_rgb(0x1A, 0x21, 0x2E));
            px(painter, o, u, 3, 2, 10, 2, accent);
            for slot_y in [5, 8, 11] {
                px(painter, o, u, 3, slot_y, 10, 2, Color32::from_rgb(0x2B, 0x35, 0x47));
                px(painter, o, u, 11, slot_y, 1, 1, led_color);
            }
        }
    }
}

fn paint_character(
    painter: &Painter,
    o: Pos2,
    facing: Direction,
    phase: f32,
    skin: [u8; 3],
    hair: [u8; 3],
    shirt: [u8; 3],
) {
    paint_character_scaled(painter, o, SCALE, facing, phase, skin, hair, shirt);
}

#[allow(clippy::too_many_arguments)]
fn paint_character_scaled(
    painter: &Painter,
    o: Pos2,
    u: f32,
    facing: Direction,
    phase: f32,
    skin: [u8; 3],
    hair: [u8; 3],
    shirt: [u8; 3],
) {
    let skin_c = Color32::from_rgb(skin[0], skin[1], skin[2]);
    let hair_c = Color32::from_rgb(hair[0], hair[1], hair[2]);
    let shirt_c = Color32::from_rgb(shirt[0], shirt[1], shirt[2]);
    let pants_c = Color32::from_rgb(0x22, 0x2B, 0x3D);
    let eye_c = Color32::from_rgb(0x14, 0x18, 0x22);

    px(
        painter,
        o,
        u,
        4,
        14,
        8,
        2,
        Color32::from_rgba_unmultiplied(0, 0, 0, 95),
    );

    let step = if phase == 0.0 {
        0i8
    } else if phase.sin() > 0.35 {
        1
    } else if phase.sin() < -0.35 {
        -1
    } else {
        0
    };
    let left_y = (12i8 + step).clamp(11, 13) as u8;
    let right_y = (12i8 - step).clamp(11, 13) as u8;
    px(painter, o, u, 5, left_y, 2, 3, pants_c);
    px(painter, o, u, 9, right_y, 2, 3, pants_c);

    px(painter, o, u, 4, 7, 8, 5, shirt_c);
    px(painter, o, u, 3, 8, 1, 3, skin_c);
    px(painter, o, u, 12, 8, 1, 3, skin_c);

    px(painter, o, u, 4, 2, 8, 5, skin_c);
    px(painter, o, u, 4, 1, 8, 2, hair_c);
    match facing {
        Direction::Down => {
            px(painter, o, u, 5, 4, 1, 2, eye_c);
            px(painter, o, u, 10, 4, 1, 2, eye_c);
        }
        Direction::Up => {
            px(painter, o, u, 4, 2, 8, 5, hair_c);
        }
        Direction::Left => {
            px(painter, o, u, 7, 2, 5, 4, hair_c);
            px(painter, o, u, 5, 4, 1, 2, eye_c);
        }
        Direction::Right => {
            px(painter, o, u, 4, 2, 5, 4, hair_c);
            px(painter, o, u, 10, 4, 1, 2, eye_c);
        }
    }
}

fn draw_touch_pad(ui: &mut Ui, rect: Rect) -> Option<CanvasEvent> {
    let mut out = None;
    let base = pos2(rect.right() - 134.0, rect.bottom() - 134.0);
    let btn = |ui: &mut Ui, at: Pos2, label: &str| -> bool {
        let r = Rect::from_min_size(at, vec2(36.0, 36.0));
        let resp = ui.allocate_rect(r, Sense::click_and_drag());
        let fill = if resp.is_pointer_button_down_on() {
            Color32::from_rgb(0x2E, 0x6F, 0xD8)
        } else {
            Color32::from_rgba_unmultiplied(20, 28, 44, 210)
        };
        ui.painter().rect_filled(r, 6.0, fill);
        ui.painter().text(
            r.center(),
            Align2::CENTER_CENTER,
            label,
            FontId::proportional(15.0),
            Color32::WHITE,
        );
        resp.is_pointer_button_down_on() || resp.clicked()
    };

    if btn(ui, base + vec2(40.0, 0.0), "▲") {
        out = Some(CanvasEvent::MoveStep(0.0, -1.0));
    }
    if btn(ui, base + vec2(0.0, 40.0), "◀") {
        out = Some(CanvasEvent::MoveStep(-1.0, 0.0));
    }
    if btn(ui, base + vec2(80.0, 40.0), "▶") {
        out = Some(CanvasEvent::MoveStep(1.0, 0.0));
    }
    if btn(ui, base + vec2(40.0, 80.0), "▼") {
        out = Some(CanvasEvent::MoveStep(0.0, 1.0));
    }
    let act_rect = Rect::from_min_size(base + vec2(40.0, 40.0), vec2(36.0, 36.0));
    let act_resp = ui.allocate_rect(act_rect, Sense::click());
    ui.painter()
        .rect_filled(act_rect, 6.0, Color32::from_rgb(0x23, 0x88, 0x52));
    ui.painter().text(
        act_rect.center(),
        Align2::CENTER_CENTER,
        "E",
        FontId::proportional(14.5),
        Color32::WHITE,
    );
    if act_resp.clicked() {
        out = Some(CanvasEvent::Interact);
    }
    out
}

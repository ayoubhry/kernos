//! Plan du labo : appareils, câbles et trames en mouvement.

use std::collections::HashSet;

use eframe::egui::{
    self, Align2, Color32, CursorIcon, FontId, Frame, Id, Margin, Pos2, Rect, RichText, Sense,
    Stroke, StrokeKind, Ui, Vec2, pos2, vec2,
};
use vmm_lab::{Cargo, Device, End, Kind, Lab, Link, Topology};

use super::{LabPage, Report, Selected, Tool, icon};
use crate::theme::{self, Palette, palette};

const DEVICE_SIZE: Vec2 = vec2(62.0, 50.0);
/// Distance du centre d'un appareil au nom de son port.
const LABEL_DISTANCE: f32 = 58.0;
/// Écart entre deux câbles des mêmes appareils.
const PARALLEL_GAP: f32 = 16.0;
const GRID: f32 = 26.0;

pub fn show(ui: &mut Ui, page: &mut LabPage) {
    let colors = palette(ui.ctx());
    let rect = ui.available_rect_before_wrap();
    let background = ui.allocate_rect(rect, Sense::click_and_drag());
    ui.set_clip_rect(rect.intersect(ui.clip_rect()));

    let topology = &page.lab.topology;
    // Depuis le coin : le plan ne bouge pas quand la console s'ouvre dessous.
    let mut offset = *page
        .offset
        .get_or_insert_with(|| rect.size() / 2.0 + center(topology));
    if std::mem::take(&mut page.reveal)
        && let Selected::Device(id) = page.selected
        && let Some(device) = topology.device(id)
    {
        offset += hidden_part(rect, position(device, rect.min + offset));
        page.offset = Some(offset);
    }
    let origin = rect.min + offset;
    grid(ui, rect, origin, &colors);

    let blocked = topology.blocked_ports();
    for link in &topology.links {
        let selected = page.selected == Selected::Link(*link);
        let up = topology.is_up(link) && [link.a, link.b].iter().all(|end| is_on(&page.lab, end));
        draw_link(
            ui,
            topology,
            link,
            origin,
            (selected, up),
            &blocked,
            &colors,
        );
    }
    let pointer = ui.ctx().pointer_latest_pos().filter(|p| rect.contains(*p));
    if let (Tool::Cable(Some(id)), Some(pointer)) = (page.tool, pointer)
        && let Some(device) = topology.device(id)
    {
        let stroke = Stroke::new(2.0, colors.accent);
        ui.painter()
            .line_segment([position(device, origin), pointer], stroke);
    }

    let mut clicked = None;
    let mut moved = None;
    for device in &topology.devices {
        let center = position(device, origin);
        let area = Rect::from_center_size(center, DEVICE_SIZE);
        let id = Id::unique(("appareil", device.id));
        let response = ui.interact(area, id, Sense::click_and_drag());
        response.widget_info(|| {
            let selected = page.selected == Selected::Device(device.id);
            egui::WidgetInfo::selected(egui::Role::Button, true, selected, &device.name)
        });
        if response.clicked() || response.drag_started() && page.tool == Tool::Select {
            clicked = Some(device.id);
        }
        if response.dragged() && page.tool == Tool::Select {
            moved = Some((device.id, response.drag_delta()));
        }
        let chosen = page.selected == Selected::Device(device.id)
            || matches!(page.tool, Tool::Cable(Some(id)) | Tool::Ping(Some(id)) if id == device.id);
        let note = note(&page.lab, device);
        draw_device(
            ui,
            device,
            area,
            (chosen, response.hovered()),
            note,
            &colors,
        );
        response.on_hover_cursor(match page.tool {
            Tool::Select => CursorIcon::PointingHand,
            _ => CursorIcon::Crosshair,
        });
    }
    if topology.devices.is_empty() {
        let text = "Choisissez PC, Serveur, VM, Switch ou Routeur, puis cliquez ici.";
        let font = FontId::proportional(15.0);
        ui.painter().text(
            rect.center(),
            Align2::CENTER_CENTER,
            text,
            font,
            colors.muted,
        );
    }
    draw_frames(ui, page, origin, &colors);

    if let Some((id, delta)) = moved
        && let Some(device) = page.lab.topology.device_mut(id)
    {
        device.x += delta.x;
        device.y += delta.y;
    }
    if background.dragged() {
        page.offset = Some(offset + background.drag_delta());
    }
    if let Some(id) = clicked {
        click_device(ui, page, id);
    } else if let Some(at) = background
        .interact_pointer_pos()
        .filter(|_| background.clicked())
    {
        click_background(page, at, origin);
    }
    if page.tool != Tool::Select && background.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::Crosshair);
    }
    overlay(ui, page, rect, &colors);
}

/// Met le milieu du labo au milieu du plan.
fn center(topology: &Topology) -> Vec2 {
    let mut bounds = Rect::NOTHING;
    for device in &topology.devices {
        bounds.extend_with(pos2(device.x, device.y));
    }
    match bounds.is_finite() {
        true => -bounds.center().to_vec2(),
        false => Vec2::ZERO,
    }
}

/// Déplacement qui ramène dans le plan un appareil centré ici.
fn hidden_part(rect: Rect, center: Pos2) -> Vec2 {
    let room = Rect::from_min_max(
        rect.min + DEVICE_SIZE / 2.0 + Vec2::splat(12.0),
        rect.max - DEVICE_SIZE / 2.0 - vec2(12.0, 44.0),
    );
    room.clamp(center) - center
}

fn position(device: &Device, origin: Pos2) -> Pos2 {
    origin + vec2(device.x, device.y)
}

fn grid(ui: &Ui, rect: Rect, origin: Pos2, colors: &Palette) {
    let first = |origin: f32, edge: f32| edge + (origin - edge).rem_euclid(GRID);
    let mut y = first(origin.y, rect.top());
    while y < rect.bottom() {
        let mut x = first(origin.x, rect.left());
        while x < rect.right() {
            ui.painter().circle_filled(pos2(x, y), 1.0, colors.line);
            x += GRID;
        }
        y += GRID;
    }
}

/// Bouts d'un câble sur le plan, écarté de ceux qui relient les mêmes appareils.
fn ends(topology: &Topology, link: &Link, origin: Pos2) -> Option<[Pos2; 2]> {
    let a = position(topology.device(link.a.device)?, origin);
    let b = position(topology.device(link.b.device)?, origin);
    let same = |l: &&Link| l.touches(link.a.device) && l.touches(link.b.device);
    let twins: Vec<_> = topology.links.iter().filter(same).collect();
    let place = twins.iter().position(|l| *l == link).unwrap_or(0);
    let shift = (place as f32 - (twins.len() - 1) as f32 / 2.0) * PARALLEL_GAP;
    // Même sens pour tous, quel que soit celui du câble.
    let along = if link.a.device < link.b.device {
        b - a
    } else {
        a - b
    };
    let shift = along.normalized().rot90() * shift;
    Some([a + shift, b + shift])
}

fn draw_link(
    ui: &Ui,
    topology: &Topology,
    link: &Link,
    origin: Pos2,
    (selected, up): (bool, bool),
    blocked: &HashSet<End>,
    colors: &Palette,
) {
    let Some([a, b]) = ends(topology, link, origin) else {
        return;
    };
    let stroke = match selected {
        true => Stroke::new(3.0, colors.accent),
        false => Stroke::new(2.0, colors.muted.gamma_multiply(0.7)),
    };
    ui.painter().line_segment([a, b], stroke);
    let length = a.distance(b);
    if length < 2.0 * LABEL_DISTANCE {
        return;
    }
    for (end, from, to) in [(link.a, a, b), (link.b, b, a)] {
        let Some(device) = topology.device(end.device) else {
            continue;
        };
        let color = match (up, blocked.contains(&end)) {
            (false, _) => colors.danger,
            (true, true) => colors.second,
            (true, false) => colors.running,
        };
        let direction = (to - from).normalized();
        // Sous un appareil, il y a d'abord son nom.
        let start = from + direction * (direction.y.max(0.0) * 24.0);
        ui.painter()
            .circle_filled(start + direction * (LABEL_DISTANCE - 16.0), 4.0, color);
        if length > 3.4 * LABEL_DISTANCE {
            let text = device.kind.port_name(end.port);
            if text.contains('/') {
                let galley =
                    ui.painter()
                        .layout_no_wrap(text, FontId::proportional(11.5), colors.muted);
                let at = start + direction * (LABEL_DISTANCE + 8.0);
                let area = Rect::from_center_size(at, galley.size() + vec2(6.0, 0.0));
                ui.painter().rect_filled(area, 3.0, colors.background);
                ui.painter()
                    .galley(area.min + vec2(3.0, 0.0), galley, colors.muted);
            }
        }
    }
}

/// Faux pour une VM éteinte, ou pas encore choisie.
pub fn is_on(lab: &Lab, end: &End) -> bool {
    match lab.topology.device(end.device).map(|device| &device.kind) {
        Some(Kind::Vm(vm)) => vm.card.is_some_and(|card| lab.vm_address(card).is_some()),
        _ => true,
    }
}

/// Ce qui s'écrit sous le nom d'un appareil.
fn note(lab: &Lab, device: &Device) -> Option<String> {
    if let Kind::Vm(vm) = &device.kind {
        let Some(card) = vm.card else {
            return Some("à choisir".into());
        };
        return Some(match lab.vm_address(card) {
            None => "éteinte".into(),
            Some(None) => "en marche".into(),
            Some(Some(address)) => address.to_string(),
        });
    }
    match lab.addresses(device.id)[..] {
        [address] => Some(address.to_string()),
        [] if !lab.addresses6(device.id).is_empty() => {
            let address = lab.addresses6(device.id).first()?.ip();
            Some(address.to_string())
        }
        [] if device.kind.card().is_some_and(|card| card.auto) => Some("sans adresse".into()),
        _ => None,
    }
}

fn draw_device(
    ui: &Ui,
    device: &Device,
    area: Rect,
    (chosen, hovered): (bool, bool),
    note: Option<String>,
    colors: &Palette,
) {
    let painter = ui.painter();
    let (fill, stroke) = match chosen {
        true => (colors.selected, Stroke::new(2.0, colors.accent)),
        false if hovered => (colors.hover, Stroke::new(1.0, colors.accent)),
        false => (colors.card, Stroke::new(1.0, colors.line)),
    };
    // Cache la fin des câbles, même sous un fond transparent.
    painter.rect(area, 9.0, fill, stroke, StrokeKind::Inside);
    let tint = match device.kind {
        Kind::Vm(_) => colors.accent,
        _ => colors.text,
    };
    icon(&device.kind).paint(ui, area, 30.0, tint);
    let write = |y: f32, text: &str, font: FontId, color: Color32| {
        let galley = painter.layout_no_wrap(text.to_owned(), font, color);
        let at = pos2(area.center().x - galley.size().x / 2.0, y);
        let back = Rect::from_min_size(at, galley.size()).expand2(vec2(3.0, 0.0));
        painter.rect_filled(back, 3.0, colors.background.gamma_multiply(0.85));
        painter.galley(at, galley, color);
        back.bottom()
    };
    let below = write(
        area.bottom() + 3.0,
        &device.name,
        theme::strong(13.0),
        colors.text,
    );
    if let Some(note) = note {
        write(below, &note, FontId::proportional(11.5), colors.muted);
    }
}

fn cargo_color(cargo: Cargo, colors: &Palette) -> Color32 {
    match cargo {
        Cargo::Arp => colors.second,
        Cargo::Request => colors.accent,
        Cargo::Reply => colors.running,
        Cargo::Error => colors.danger,
    }
}

fn draw_frames(ui: &Ui, page: &mut LabPage, origin: Pos2, colors: &Palette) {
    let Some(animation) = &page.animation else {
        return;
    };
    let steps = animation.hops.iter().map(|hop| hop.step + 1).max();
    let steps = steps.unwrap_or(0) as f64;
    let pace = (6.0 / steps.max(1.0)).clamp(0.12, 0.45);
    let progress = (ui.input(|i| i.time) - animation.start) / pace;
    if progress >= steps {
        page.animation = None;
        return;
    }
    let topology = &page.lab.topology;
    for hop in animation
        .hops
        .iter()
        .filter(|h| h.step == progress as usize)
    {
        let Some(link) = topology.link_at(hop.from) else {
            continue;
        };
        let Some([a, b]) = ends(topology, link, origin) else {
            continue;
        };
        let (from, to) = if link.a == hop.from { (a, b) } else { (b, a) };
        let at = from.lerp(to, progress.fract() as f32);
        let color = cargo_color(hop.cargo, colors);
        let envelope = Rect::from_center_size(at, vec2(20.0, 14.0));
        let line = Stroke::new(1.5, colors.background);
        let painter = ui.painter();
        painter.rect(envelope, 3.0, color, line, StrokeKind::Outside);
        painter.line_segment([envelope.left_top(), envelope.center()], line);
        painter.line_segment([envelope.right_top(), envelope.center()], line);
    }
    ui.ctx().request_repaint();
}

fn click_device(ui: &Ui, page: &mut LabPage, id: u32) {
    match page.tool {
        Tool::Select | Tool::Place(_) => {
            page.tool = Tool::Select;
            page.selected = Selected::Device(id);
            page.reveal = true;
        }
        Tool::Cable(None) => page.tool = Tool::Cable(Some(id)),
        Tool::Cable(Some(first)) => {
            page.tool = Tool::Cable(None);
            if first == id {
                return;
            }
            if let Err(reason) = page.lab.topology.connect(first, id) {
                page.report = Some(Report::failure("Câble impossible", reason));
            }
        }
        Tool::Ping(None) => {
            page.report = None;
            page.pinging = None;
            page.tool = Tool::Ping(Some(id));
        }
        Tool::Ping(Some(first)) => {
            page.tool = Tool::Ping(None);
            if first != id {
                page.ping(ui.ctx(), first, id);
            }
        }
    }
}

fn click_background(page: &mut LabPage, at: Pos2, origin: Pos2) {
    match page.tool {
        Tool::Place(new) => {
            let place = at - origin;
            let id = page.lab.topology.add(new.kind(), place.x, place.y);
            page.tool = Tool::Select;
            page.selected = Selected::Device(id);
            page.reveal = true;
        }
        Tool::Cable(_) => page.tool = Tool::Cable(None),
        Tool::Ping(_) => page.tool = Tool::Ping(None),
        Tool::Select => {
            let topology = &page.lab.topology;
            let distance = |link: &Link| {
                let [a, b] = ends(topology, link, origin)?;
                let along = ((at - a).dot(b - a) / (b - a).length_sq().max(1.0)).clamp(0.0, 1.0);
                Some(at.distance(a + (b - a) * along))
            };
            let near = topology
                .links
                .iter()
                .filter_map(|link| Some((distance(link)?, link)))
                .filter(|(distance, _)| *distance < 8.0)
                .min_by(|a, b| a.0.total_cmp(&b.0));
            page.selected = match near {
                Some((_, link)) => Selected::Link(*link),
                None => Selected::Nothing,
            };
        }
    }
}

/// Résultat du dernier ping ou, sans lui, conseil de l'outil choisi.
fn overlay(ui: &mut Ui, page: &mut LabPage, rect: Rect, colors: &Palette) {
    let hint = match page.tool {
        Tool::Select => None,
        Tool::Place(_) => Some("Cliquez là où poser l'appareil."),
        Tool::Cable(None) => Some("Câble : cliquez sur le premier appareil. Échap pour finir."),
        Tool::Cable(Some(_)) => Some("Câble : cliquez sur le second appareil."),
        Tool::Ping(None) => Some("Ping : cliquez sur l'appareil de départ. Échap pour finir."),
        Tool::Ping(Some(_)) => Some("Ping : cliquez sur l'appareil à joindre."),
    };
    let place = |ui: &mut Ui, stroke, content: &mut dyn FnMut(&mut Ui)| {
        let builder = egui::UiBuilder::new().max_rect(rect.shrink(12.0));
        ui.scope_builder(builder, |ui| {
            Frame::NONE
                .fill(colors.background)
                .stroke(stroke)
                .corner_radius(8)
                .inner_margin(Margin::symmetric(12, 7))
                .show(ui, |ui| ui.vertical(|ui| content(ui)));
        });
    };
    if let Some(hint) = hint.filter(|_| page.report.is_none()) {
        place(ui, Stroke::new(1.0, colors.accent), &mut |ui| {
            ui.label(hint);
        });
    }
    let mut closed = false;
    if let Some(report) = &page.report {
        let color = match report.success {
            Some(true) => colors.running,
            Some(false) => colors.danger,
            None => colors.accent,
        };
        place(ui, Stroke::new(1.5, color), &mut |ui| {
            ui.horizontal(|ui| {
                let title = RichText::new(&report.title).font(theme::strong(14.5));
                ui.label(title.color(color));
                closed = ui.add(egui::Button::new("Fermer").frame(false)).clicked();
            });
            for reason in &report.reasons {
                ui.add(egui::Label::new(reason).wrap());
            }
        });
    }
    if closed {
        page.report = None;
        page.pinging = None;
    }
}

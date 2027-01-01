//! Page « Labo réseau » : barre d'outils, plan, volet de réglage et console.

mod canvas;
mod console;
mod panel;
mod store;

use std::collections::HashMap;
use std::net::IpAddr;
use std::path::Path;
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::thread;

use eframe::egui::{
    self, Align, CentralPanel, Color32, ComboBox, Context, CursorIcon, Frame, Key, Layout, Margin,
    Modifiers, Panel, Ui, Vec2, vec2,
};
use vmm_core::net;
use vmm_lab::{Device, Echo, Hop, Kind, Lab, Link, Mac, Outcome, Topology};

use crate::app::Action;
use crate::dialogs::Dialog;
use crate::icons::Icon;
use crate::library::{Library, Networks};
use crate::theme::palette;
use crate::widgets::tool_button;
use console::Console;
use panel::Form;
use store::Store;

/// Modifications qu'on peut annuler.
const UNDO_LEN: usize = 100;
/// Durée pendant laquelle des modifications qui se suivent n'en font qu'une.
const UNDO_GROUP: f64 = 1.0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum NewDevice {
    Pc,
    Server,
    Vm,
    Switch,
    Router,
}

impl NewDevice {
    fn kind(self) -> Kind {
        match self {
            Self::Pc => Kind::pc(),
            Self::Server => Kind::server(),
            Self::Vm => Kind::vm(),
            Self::Switch => Kind::switch(),
            Self::Router => Kind::router(),
        }
    }
}

/// Ce que fait un clic sur le plan. Câble et ping retiennent le premier appareil.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Tool {
    Select,
    Place(NewDevice),
    Cable(Option<u32>),
    Ping(Option<u32>),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Selected {
    Nothing,
    Device(u32),
    Link(Link),
}

struct Animation {
    hops: Vec<Hop>,
    /// Instant de départ, dans l'horloge de l'interface.
    start: f64,
}

/// Résultat affiché sur le plan.
struct Report {
    /// Absent tant qu'on attend la réponse.
    success: Option<bool>,
    title: String,
    reasons: Vec<String>,
}

impl Report {
    fn failure(title: impl Into<String>, reason: impl Into<String>) -> Self {
        Self {
            success: Some(false),
            title: title.into(),
            reasons: vec![reason.into()],
        }
    }
}

/// Demande dont la réponse peut venir d'une VM.
struct Pinging {
    title: Title,
    echo: Receiver<Echo>,
}

/// « PC1 → VM1 : 192.168.1.20 », puis ce qui s'ajoute selon le résultat.
struct Title {
    text: String,
    success: &'static str,
    failure: &'static str,
}

pub struct LabPage {
    store: Store,
    lab: Lab,
    name: String,
    undo: Vec<Topology>,
    changed_at: f64,
    tool: Tool,
    selected: Selected,
    /// Déplacement du plan ; absent tant qu'il n'a pas été centré.
    offset: Option<Vec2>,
    /// L'appareil choisi doit rester visible, même si la console vient de s'ouvrir.
    reveal: bool,
    consoles: HashMap<u32, Console>,
    form: Form,
    animation: Option<Animation>,
    report: Option<Report>,
    pinging: Option<Pinging>,
}

/// La même adresse, pour le réglage de la VM.
fn card_mac(mac: Mac) -> net::Mac {
    net::Mac(mac.0)
}

fn icon(kind: &Kind) -> Icon {
    match kind {
        Kind::Pc(_) => Icon::Machines,
        Kind::Vm(_) => Icon::Vm,
        Kind::Switch(_) => Icon::Switch,
        Kind::Router(_) => Icon::Router,
        Kind::Server(_) => Icon::Server,
    }
}

impl LabPage {
    pub fn new(data: &Path) -> Self {
        let mut page = Self {
            store: Store::open(data),
            lab: Lab::default(),
            name: String::new(),
            undo: Vec::new(),
            changed_at: 0.0,
            tool: Tool::Select,
            selected: Selected::Nothing,
            offset: None,
            reveal: false,
            consoles: HashMap::new(),
            form: Form::default(),
            animation: None,
            report: None,
            pinging: None,
        };
        page.load();
        page
    }

    /// Labos illisibles à l'ouverture.
    pub fn take_error(&mut self) -> Option<String> {
        self.store.error.take()
    }

    fn load(&mut self) {
        let stored = self.store.current();
        self.lab = self.store.open_current();
        self.name.clone_from(&stored.name);
        self.undo.clear();
        self.tool = Tool::Select;
        self.selected = Selected::Nothing;
        self.offset = None;
        self.consoles.clear();
        self.form = Form::default();
        self.animation = None;
        self.report = None;
        self.pinging = None;
    }

    /// Relie chaque VM en marche au labo où elle est posée.
    pub fn follow(&mut self, networks: &Networks) {
        for plug in networks.plugs() {
            plug.move_to(self.store.home_of(plug.mac()));
        }
        self.store.expire();
    }

    /// Cartes des VM posées quelque part, même depuis la dernière image.
    pub fn taken_cards(&self) -> Vec<net::Mac> {
        let shown = self.lab.topology.vm_cards();
        self.store.vm_cards().chain(shown).map(card_mac).collect()
    }

    /// Fait de cet appareil la VM qui a cette carte.
    pub fn set_vm(&mut self, device: u32, card: net::Mac, name: &str) {
        if let Some(device) = self.lab.topology.device_mut(device)
            && let Kind::Vm(vm) = &mut device.kind
        {
            vm.card = Some(Mac(card.0));
            device.name = name.to_owned();
        }
    }

    pub fn delete_current(&mut self) -> Result<(), String> {
        self.store.delete_current()?;
        self.load();
        Ok(())
    }

    /// Prend en compte les labos déposés par une extension.
    pub fn sync(&mut self) {
        if self.store.sync() {
            self.load();
        }
    }

    /// Enregistre ce qui a changé.
    pub fn save_changes(&mut self, ctx: &Context) -> Result<(), String> {
        let stored = self.store.current();
        let moved = stored.topology != self.lab.topology;
        if !moved && stored.name == self.name {
            return Ok(());
        }
        if moved {
            let now = ctx.input(|i| i.time);
            if now - self.changed_at > UNDO_GROUP || self.undo.is_empty() {
                self.undo.push(stored.topology.clone());
                if self.undo.len() > UNDO_LEN {
                    self.undo.remove(0);
                }
            }
            self.changed_at = now;
            // Le résultat du dernier ping ne vaut plus.
            self.report = None;
            self.pinging = None;
        }
        self.lab.refresh();
        self.store.save(&self.name, &self.lab.topology)
    }

    fn undo(&mut self) -> Result<(), String> {
        if let Some(topology) = self.undo.pop() {
            self.lab.topology = topology;
            self.report = None;
            self.pinging = None;
            self.animation = None;
            self.lab.refresh();
            self.check_selection();
            // Enregistré ici : ce retour n'est pas une modification à annuler.
            return self.store.save(&self.name, &self.lab.topology);
        }
        Ok(())
    }

    /// Désélectionne ce qui n'existe plus.
    fn check_selection(&mut self) {
        let topology = &self.lab.topology;
        let exists = match self.selected {
            Selected::Nothing => true,
            Selected::Device(id) => topology.device(id).is_some(),
            Selected::Link(link) => topology.links.contains(&link),
        };
        if !exists {
            self.selected = Selected::Nothing;
        }
        self.consoles.retain(|&id, _| topology.device(id).is_some());
        if let Tool::Cable(Some(id)) | Tool::Ping(Some(id)) = self.tool
            && topology.device(id).is_none()
        {
            self.tool = Tool::Select;
        }
    }

    fn delete_selected(&mut self) {
        match self.selected {
            Selected::Nothing => {}
            Selected::Device(id) => self.lab.topology.remove(id),
            Selected::Link(link) => self.lab.topology.links.retain(|l| *l != link),
        }
        self.check_selection();
    }

    fn animate(&mut self, ctx: &Context, hops: Vec<Hop>) {
        self.animation = (!hops.is_empty()).then(|| Animation {
            hops,
            start: ctx.input(|i| i.time),
        });
    }

    /// Ping d'un appareil à l'autre, avec son trajet et son résultat.
    fn ping(&mut self, ctx: &Context, from: u32, to: u32) {
        let topology = &self.lab.topology;
        let (Some(source), Some(target)) = (topology.device(from), topology.device(to)) else {
            return;
        };
        let title = format!("{} → {}", source.name, target.name);
        if let Some(reason) = self.obstacle(source, target) {
            self.report = Some(Report::failure(format!("{title} : impossible"), reason));
            return;
        }
        let Some(goal) = self.goal(source, target) else {
            return;
        };
        let title = Title {
            text: format!("{title} : {goal}"),
            success: "répond",
            failure: "ne répond pas",
        };
        self.launch(ctx, title, move |lab| lab.ping(from, goal));
    }

    /// Redemande une adresse au DHCP.
    fn renew(&mut self, ctx: &Context, device: u32) {
        let Some(found) = self.lab.topology.device(device) else {
            return;
        };
        let title = Title {
            text: format!("{} : demande DHCP", found.name),
            success: "acceptée",
            failure: "sans réponse",
        };
        self.launch(ctx, title, move |lab| lab.renew(device));
    }

    fn launch(
        &mut self,
        ctx: &Context,
        title: Title,
        ask: impl FnOnce(&mut Lab) -> Echo + Send + 'static,
    ) {
        if !self.lab.has_vms() {
            let echo = ask(&mut self.lab);
            return self.show_echo(ctx, &title, echo);
        }
        // Une VM peut tarder à répondre : l'interface ne l'attend pas.
        let (tx, echo) = channel();
        let (mut lab, ctx) = (self.lab.follower(), ctx.clone());
        thread::spawn(move || {
            // Échoue si la demande a été abandonnée.
            let _ = tx.send(ask(&mut lab));
            ctx.request_repaint();
        });
        self.report = Some(Report {
            success: None,
            title: format!("{}, en attente…", title.text),
            reasons: Vec::new(),
        });
        self.pinging = Some(Pinging { title, echo });
    }

    /// Ce qui empêche de lancer un ping entre ces appareils.
    fn obstacle(&self, source: &Device, target: &Device) -> Option<String> {
        if let Kind::Vm(_) = source.kind {
            let name = &source.name;
            return Some(format!(
                "{name} est une vraie VM : lancez la commande « ping » dans sa fenêtre"
            ));
        }
        [source, target].into_iter().find_map(|device| {
            let reason = match &device.kind {
                Kind::Vm(vm) => match vm.card.and_then(|card| self.lab.vm_address(card)) {
                    None => "cette VM n'est pas en marche",
                    Some(None) => {
                        "adresse encore inconnue. Réglez-la dans la VM, puis lancez-y un ping"
                    }
                    Some(Some(_)) => return None,
                },
                _ if !self.lab.addresses(device.id).is_empty() => return None,
                Kind::Switch(_) => "un switch n'a pas d'adresse, sauf si vous lui en donnez une",
                _ if !self.lab.addresses6(device.id).is_empty() => return None,
                _ => "pas d'adresse IP",
            };
            Some(format!("{} : {reason}", device.name))
        })
    }

    /// Adresse à viser.
    fn goal(&self, source: &Device, target: &Device) -> Option<IpAddr> {
        if let Kind::Vm(vm) = &target.kind {
            return self.lab.vm_address(vm.card?)?.map(IpAddr::V4);
        }
        // Un routeur a plusieurs adresses : on vise celle qui est du même côté.
        let near = self.lab.addresses(source.id);
        let goals = self.lab.addresses(target.id);
        // L'IPv6 sert quand l'un des deux n'a que lui.
        if near.is_empty() || goals.is_empty() {
            let near = self.lab.addresses6(source.id);
            let goals = self.lab.addresses6(target.id);
            let is_near = |ip| near.iter().any(|a| a.subnet().contains(ip));
            let same_side = goals.iter().find(|goal| is_near(goal.ip()));
            return same_side.or(goals.first()).map(|goal| goal.ip().into());
        }
        let same_side = goals
            .iter()
            .find(|goal| near.iter().any(|a| a.subnet().contains(goal.ip())));
        same_side.or(goals.first()).map(|goal| goal.ip().into())
    }

    fn show_echo(&mut self, ctx: &Context, title: &Title, echo: Echo) {
        let success = matches!(echo.outcome, Outcome::Reply { .. });
        let result = match success {
            true => title.success,
            false => title.failure,
        };
        self.report = Some(Report {
            success: Some(success),
            title: format!("{} {result}", title.text),
            reasons: echo.reasons,
        });
        self.animate(ctx, echo.hops);
    }

    /// Affiche la réponse attendue d'une VM, une fois venue.
    fn finish_ping(&mut self, ctx: &Context) {
        let Some(pinging) = self.pinging.take() else {
            return;
        };
        match pinging.echo.try_recv() {
            Ok(echo) => self.show_echo(ctx, &pinging.title, echo),
            Err(TryRecvError::Empty) => self.pinging = Some(pinging),
            Err(TryRecvError::Disconnected) => {}
        }
    }

    fn toolbar(&mut self, ui: &mut Ui) -> (Option<Action>, Result<(), String>) {
        let colors = palette(ui.ctx());
        let mut action = None;
        let mut result = Ok(());
        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
            ui.spacing_mut().button_padding.x = 8.0;
            ui.spacing_mut().item_spacing.x = 4.0;
            let current = self.store.index;
            let mut chosen = current;
            ComboBox::from_id_salt("labo")
                .width(130.0)
                .truncate()
                .selected_text(&self.name)
                .show_ui(ui, |ui| {
                    for (index, name) in self.store.names().enumerate() {
                        ui.selectable_value(&mut chosen, index, name);
                    }
                });
            if chosen != current {
                self.store.index = chosen;
                self.load();
            }
            if tool_button(ui, Icon::New, colors.accent, "", true)
                .on_hover_text("Nouveau labo")
                .clicked()
            {
                result = self.store.create();
                self.load();
            }
            if tool_button(ui, Icon::Delete, colors.danger, "", true)
                .on_hover_text("Supprimer ce labo…")
                .clicked()
            {
                action = Some(Action::Show(Dialog::DeleteLab(self.name.clone())));
            }
            ui.separator();
            for (tool, icon, name, help) in [
                (
                    Tool::Place(NewDevice::Pc),
                    Icon::Machines,
                    "PC",
                    "Ajouter un PC",
                ),
                (
                    Tool::Place(NewDevice::Server),
                    Icon::Server,
                    "Serveur",
                    "Ajouter un serveur : web, DNS et DHCP",
                ),
                (
                    Tool::Place(NewDevice::Vm),
                    Icon::Vm,
                    "VM",
                    "Ajouter l'une de vos VM",
                ),
                (
                    Tool::Place(NewDevice::Switch),
                    Icon::Switch,
                    "Switch",
                    "Ajouter un switch",
                ),
                (
                    Tool::Place(NewDevice::Router),
                    Icon::Router,
                    "Routeur",
                    "Ajouter un routeur",
                ),
                (
                    Tool::Cable(None),
                    Icon::Cable,
                    "Câble",
                    "Relier deux appareils",
                ),
                (
                    Tool::Ping(None),
                    Icon::Ping,
                    "Ping",
                    "Tester la liaison entre deux appareils",
                ),
            ] {
                let same = std::mem::discriminant(&tool) == std::mem::discriminant(&self.tool);
                let selected = match tool {
                    Tool::Place(_) => tool == self.tool,
                    _ => same,
                };
                if mode_button(ui, icon, name, selected)
                    .on_hover_text(help)
                    .clicked()
                {
                    self.tool = if selected { Tool::Select } else { tool };
                }
            }
            ui.separator();
            let can_undo = !self.undo.is_empty();
            if tool_button(ui, Icon::Undo, colors.accent, "Annuler", can_undo)
                .on_hover_text("Annuler la dernière modification (Ctrl+Z)")
                .clicked()
            {
                result = self.undo();
            }
        });
        (action, result)
    }

    fn shortcuts(&mut self, ctx: &Context) -> Result<(), String> {
        if ctx.egui_wants_keyboard_input() {
            return Ok(());
        }
        let pressed = |modifiers, key| ctx.input_mut(|i| i.consume_key(modifiers, key));
        if pressed(Modifiers::NONE, Key::Escape) {
            self.tool = Tool::Select;
            self.report = None;
        }
        if pressed(Modifiers::NONE, Key::Delete) {
            self.delete_selected();
        }
        match pressed(Modifiers::COMMAND, Key::Z) {
            true => self.undo(),
            false => Ok(()),
        }
    }

    /// `blocked` : une fenêtre est ouverte par-dessus, le clavier est à elle.
    pub fn show(
        &mut self,
        ui: &mut Ui,
        blocked: bool,
        library: &Library,
    ) -> (Option<Action>, Result<(), String>) {
        let ctx = ui.ctx().clone();
        let colors = palette(&ctx);
        let plain = Frame::NONE.fill(colors.background);
        self.finish_ping(&ctx);
        let undone = match blocked {
            true => Ok(()),
            false => self.shortcuts(&ctx),
        };
        let (action, result) = Panel::top("outils-labo")
            .exact_size(48.0)
            .frame(plain.inner_margin(Margin::symmetric(10, 0)))
            .show(ui, |ui| self.toolbar(ui))
            .inner;
        let asked = Panel::right("volet-labo")
            .exact_size(312.0)
            .resizable(false)
            .frame(plain.inner_margin(Margin::symmetric(12, 10)))
            .show(ui, |ui| panel::show(ui, self, library))
            .inner;
        // Le volet a pu supprimer ce qui était choisi.
        self.check_selection();
        if let Selected::Device(id) = self.selected
            && self.has_console(id)
        {
            Panel::bottom("console-labo")
                .resizable(true)
                .default_size(230.0)
                .size_range(120.0..=460.0)
                .frame(
                    Frame::NONE
                        .fill(crate::terminal::BACKGROUND)
                        .inner_margin(10),
                )
                .show(ui, |ui| {
                    let console = self.consoles.entry(id).or_insert_with(|| Console::new(id));
                    let hops = console.show(ui, &mut self.lab);
                    if let Some(hops) = hops {
                        self.report = None;
                        self.pinging = None;
                        self.animate(&ctx, hops);
                    }
                });
        }
        CentralPanel::no_frame()
            .frame(plain)
            .show(ui, |ui| canvas::show(ui, self));
        (action.or(asked), undone.and(result))
    }

    /// Celle d'une VM est dans sa propre fenêtre.
    fn has_console(&self, device: u32) -> bool {
        let device = self.lab.topology.device(device);
        device.is_some_and(|device| !matches!(device.kind, Kind::Vm(_)))
    }
}

/// Bouton d'un outil, qui reste enfoncé tant qu'il sert.
fn mode_button(ui: &mut Ui, icon: Icon, text: &str, selected: bool) -> egui::Response {
    let colors = palette(ui.ctx());
    let button = egui::Button::image_and_text(icon.image(20.0, colors.accent), text)
        .fill(if selected {
            colors.selected
        } else {
            Color32::TRANSPARENT
        })
        .frame_when_inactive(selected)
        .min_size(vec2(0.0, 36.0));
    let response = ui.add(button).on_hover_cursor(CursorIcon::PointingHand);
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, selected, text));
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::tests::TempRoot;
    use eframe::egui::{Event, PointerButton, Pos2, RawInput, Rect, pos2};

    /// Joue l'utilisateur, sans fenêtre.
    struct User {
        ctx: Context,
        page: LabPage,
        library: Library,
        time: f64,
        _root: TempRoot,
    }

    impl User {
        fn new(name: &str) -> Self {
            let root = TempRoot::new(name);
            let ctx = Context::default();
            crate::theme::install(&ctx);
            let mut user = Self {
                ctx,
                page: LabPage::new(&root.0),
                library: crate::library::tests::open(&root.0),
                time: 0.0,
                _root: root,
            };
            user.frame(Vec::new());
            user
        }

        fn frame(&mut self, events: Vec<Event>) {
            self.time += 0.05;
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1130.0, 700.0))),
                time: Some(self.time),
                events,
                ..RawInput::default()
            };
            let (page, library, ctx) = (&mut self.page, &self.library, self.ctx.clone());
            let mut output = self.ctx.run_ui(input, |ui| {
                page.show(ui, false, library).1.unwrap();
                if !ctx.input(|i| i.pointer.any_down()) {
                    page.save_changes(&ctx).unwrap();
                }
            });
            // Rien ne s'affiche.
            output.textures_delta.clear();
        }

        fn button(&mut self, pos: Pos2, pressed: bool) {
            self.frame(vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                },
            ]);
        }

        fn click(&mut self, pos: Pos2) {
            self.frame(vec![Event::PointerMoved(pos)]);
            self.button(pos, true);
            self.button(pos, false);
            self.frame(Vec::new());
            // Au-delà, la modification suivante s'annule à part.
            self.time += 2.0 * UNDO_GROUP;
        }

        fn type_line(&mut self, line: &str) {
            let key = |pressed| Event::Key {
                key: Key::Enter,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: Modifiers::NONE,
            };
            self.frame(vec![Event::Text(line.into())]);
            self.frame(vec![key(true)]);
            self.frame(vec![key(false)]);
        }

        fn device(&self, index: usize) -> &Device {
            &self.page.lab.topology.devices[index]
        }

        /// Place à l'écran, sous la barre d'outils.
        fn place(&self, index: usize) -> Pos2 {
            let device = self.device(index);
            pos2(0.0, 48.0) + self.page.offset.unwrap() + vec2(device.x, device.y)
        }

        fn add(&mut self, new: NewDevice, at: Pos2) {
            self.page.tool = Tool::Place(new);
            self.click(at);
        }
    }

    #[test]
    fn a_lab_is_built_with_the_mouse_and_the_console() {
        let mut user = User::new("labo-souris");
        user.add(NewDevice::Pc, pos2(200.0, 200.0));
        user.add(NewDevice::Switch, pos2(400.0, 200.0));
        user.add(NewDevice::Pc, pos2(600.0, 200.0));
        assert_eq!(user.page.lab.topology.devices.len(), 3);

        // Glisser déplace l'appareil, et lui seul.
        let (from, before) = (user.place(1), user.device(0).clone());
        user.button(from, true);
        for step in 1..=4 {
            let at = from + vec2(10.0, 15.0) * step as f32;
            user.frame(vec![Event::PointerMoved(at)]);
        }
        user.button(from + vec2(40.0, 60.0), false);
        user.frame(Vec::new());
        assert!(user.place(1).distance(from + vec2(40.0, 60.0)) < 1.0);
        assert_eq!(*user.device(0), before);
        user.time += 5.0;

        user.page.tool = Tool::Cable(None);
        for index in [0, 1, 1, 2] {
            user.click(user.place(index));
        }
        assert_eq!(user.page.lab.topology.links.len(), 2);
        user.page.tool = Tool::Select;

        for (index, address) in [(0, "10.0.0.1/24"), (2, "10.0.0.2/24")] {
            user.click(user.place(index));
            user.click(pos2(300.0, 680.0));
            user.type_line(&format!("ip {address}"));
            assert_eq!(user.device(index).addresses(), [address.parse().unwrap()]);
        }
        user.page.tool = Tool::Ping(None);
        user.click(user.place(0));
        user.click(user.place(2));
        assert!(
            user.page
                .report
                .as_ref()
                .is_some_and(|r| r.success == Some(true))
        );
        assert!(user.page.animation.is_some());

        // Tout est enregistré, et s'annule pas à pas.
        assert!(user.page.store.current().topology == user.page.lab.topology);
        user.page.undo().unwrap();
        assert!(user.device(2).addresses().is_empty());
        while !user.page.undo.is_empty() {
            user.page.undo().unwrap();
        }
        assert!(user.page.lab.topology.devices.is_empty());
        assert!(user.page.selected == Selected::Nothing);
    }

    #[test]
    fn the_panel_checks_addresses() {
        let mut user = User::new("labo-volet");
        user.add(NewDevice::Router, pos2(300.0, 200.0));
        user.add(NewDevice::Pc, pos2(500.0, 200.0));
        // Champ « Adresse IP et masque » du volet.
        user.click(pos2(960.0, 238.0));
        user.type_line("192.168.1.10");
        user.frame(Vec::new());
        // Le masque habituel s'ajoute de lui-même.
        let address = user.device(1).addresses().first().map(ToString::to_string);
        assert_eq!(address.as_deref(), Some("192.168.1.10/24"));

        // Le PC passe au DHCP par la case, puis reçoit l'adresse du serveur.
        user.add(NewDevice::Server, pos2(500.0, 350.0));
        let [pc, server] = [1, 2].map(|index| user.device(index).id);
        user.page.lab.topology.connect(pc, server).unwrap();
        if let Kind::Server(server) = &mut user.page.lab.topology.device_mut(server).unwrap().kind {
            server.card.address = "10.0.0.1/24".parse().ok();
            server.dhcp.pools.push(vmm_lab::Pool {
                network: "10.0.0.0/24".parse().ok(),
                ..Default::default()
            });
        }
        user.click(user.place(1));
        user.click(pos2(828.0, 177.0));
        let address = user.page.lab.addresses(pc);
        assert_eq!(address, ["10.0.0.2/24".parse().unwrap()]);
        user.page.renew(&user.ctx.clone(), pc);
        assert_eq!(user.page.report.as_ref().unwrap().success, Some(true));
    }

    #[test]
    fn a_running_machine_joins_the_lab() {
        use crate::library::tests::new_machine;
        use std::net::SocketAddr;
        use std::time::{Duration, Instant};
        use vmm_core::net::{NetBackend, SwitchPort};

        let mut user = User::new("labo-vm");
        user.library.create(new_machine("Serveur")).unwrap();
        for (new, x) in [(NewDevice::Vm, 200.0), (NewDevice::Pc, 500.0)] {
            user.add(new, pos2(x, 200.0));
        }
        let (vm, pc) = (user.device(0).id, user.device(1).id);
        user.page.lab.topology.connect(vm, pc).unwrap();
        if let Kind::Pc(pc) = &mut user.page.lab.topology.device_mut(pc).unwrap().kind {
            pc.address = "10.0.0.1/24".parse().ok();
        }
        let card = user.library.lab_card(0, &user.page.taken_cards()).unwrap();
        user.page.set_vm(vm, card, "Serveur");
        user.frame(Vec::new());
        // Une carte déjà posée ne sert pas deux fois.
        let other = user.library.lab_card(0, &user.page.taken_cards()).unwrap();
        assert_ne!(card, other);
        assert_eq!(user.library.lab_card(0, &[card]), Ok(other));
        user.page.ping(&user.ctx.clone(), pc, vm);
        let reason = |page: &LabPage| page.report.as_ref().unwrap().reasons[0].clone();
        assert!(reason(&user.page).contains("pas en marche"));

        // Ce que fait la VM à son démarrage.
        let (index, place) = user.library.card_owner(card).unwrap();
        let card = user.library.machines[index].config.cards[place].clone();
        let networks = &mut user.library.networks;
        let option = card.option(networks).unwrap();
        let parts: Vec<_> = option.split(',').collect();
        let address: SocketAddr = parts[2].parse().unwrap();
        let mut port = SwitchPort::connect(address, parts[3]).unwrap();
        port.start(Box::new(|| ())).unwrap();
        user.page.follow(networks);
        user.page.ping(&user.ctx.clone(), pc, vm);
        assert!(reason(&user.page).contains("inconnue"));

        let mac = card.mac.0;
        let request = [
            &[0xFF; 6][..],
            &mac,
            &[8, 6, 0, 1, 8, 0, 6, 4, 0, 1],
            &mac,
            &[10, 0, 0, 2, 0, 0, 0, 0, 0, 0, 10, 0, 0, 1],
        ]
        .concat();
        port.send(request);
        let start = Instant::now();
        let reply = loop {
            if let Some(frame) = port.receive() {
                break frame;
            }
            assert!(start.elapsed() < Duration::from_secs(5), "pas de réponse");
            thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(
            (&reply[..6], &reply[28..32]),
            (&mac[..], &[10, 0, 0, 1][..])
        );

        // Le ping part, et l'interface continue sans attendre sa réponse.
        user.page.ping(&user.ctx.clone(), pc, vm);
        assert!(user.page.report.as_ref().unwrap().success.is_none());
        while user.page.pinging.is_some() {
            user.frame(Vec::new());
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(user.page.report.as_ref().unwrap().success, Some(false));
        assert!(reason(&user.page).contains("n'a pas répondu"));

        // Par la console, à une VM qui répond.
        user.click(user.place(1));
        user.click(pos2(300.0, 680.0));
        user.type_line("ping 10.0.0.2");
        let start = Instant::now();
        while user.page.consoles[&pc].is_waiting() {
            assert!(start.elapsed() < Duration::from_secs(20), "ping sans fin");
            while let Some(mut frame) = port.receive() {
                // Demande de ping : adresses échangées, type 0 au lieu de 8.
                if frame[12..14] == [8, 0] && frame[34] == 8 {
                    let (to, from) = frame.split_at_mut(6);
                    to.swap_with_slice(&mut from[..6]);
                    let (from, to) = frame.split_at_mut(30);
                    from[26..].swap_with_slice(&mut to[..4]);
                    frame[34] = 0;
                    let sum = u32::from(u16::from_be_bytes([frame[36], frame[37]])) + 0x800;
                    let sum = (sum & 0xFFFF) + (sum >> 16);
                    frame[36..38].copy_from_slice(&(sum as u16).to_be_bytes());
                    port.send(frame);
                }
            }
            user.frame(Vec::new());
            thread::sleep(Duration::from_millis(2));
        }
        let text = user.page.consoles[&pc].text();
        assert!(text.contains("Réponse de 10.0.0.2 : TTL=128"), "{text}");
        assert!(text.contains("perdus = 0"), "{text}");
        assert!(user.page.animation.is_some());

        // Un autre labo affiché, elle reste reliée au sien.
        user.page.store.create().unwrap();
        user.page.load();
        user.page.follow(&user.library.networks);
        assert!(user.page.store.home_of(Mac(mac)).is_some());
        user.library.networks.unplug_unused(|_| false);
        assert_eq!(user.library.networks.plugs().count(), 0);
    }
}

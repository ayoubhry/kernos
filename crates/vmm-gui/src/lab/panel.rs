//! Volet de réglage de l'appareil ou du câble choisi.

use std::net::Ipv4Addr;

use eframe::egui::{
    Align, CollapsingHeader, ComboBox, Label, Layout, RichText, ScrollArea, TextEdit, Ui, vec2,
};
use vmm_lab::{
    Acl, Address, Device, DhcpServer, End, Kind, Lab, Link, PAGE_LEN, Pc, Pool, PortMode, Range,
    Record, Route, Router, Rule, Server, Switch, Topology, Vm,
};

use super::canvas::is_on;
use super::{LabPage, Selected, card_mac, icon};
use crate::app::Action;
use crate::dialogs::Dialog;
use crate::library::{self, Library, Machine, Status};
use crate::theme::{danger_button, palette, primary_button};
use crate::widgets::{dot, field_label, status_color, status_text, text_row, title_row};

const PC_HINT: &str = "192.168.1.10/24";
const ROUTER_HINT: &str = "192.168.1.1/24";
const NAME_LEN: usize = 30;

/// Textes en cours de saisie, tant qu'ils ne sont pas forcément valables.
#[derive(Default)]
pub struct Form {
    /// Appareil réglé, tel que le volet l'a laissé.
    shown: Option<(u32, Kind)>,
    addresses: Vec<Field>,
    gateway: Field,
    dns: Field,
    /// Réseau, passerelle et DNS de chaque plage DHCP.
    pools: Vec<[Field; 3]>,
    excluded: String,
    record: [String; 2],
    route: [String; 2],
    vlan: String,
    /// Liste de filtrage affichée.
    acl: Option<String>,
    rule: RuleForm,
    /// Refus du dernier ajout, et la partie du volet où il s'affiche.
    refusal: Option<(Section, String)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    Vlans,
    Routes,
    Dhcp,
    Names,
    Filters,
}

/// Règle de filtrage en préparation.
#[derive(Default)]
struct RuleForm {
    permit: bool,
    what: What,
    port: String,
    from: String,
    to: String,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum What {
    #[default]
    All,
    Ping,
    Web,
    Tcp,
    Udp,
}

impl What {
    const ALL: [Self; 5] = [Self::All, Self::Ping, Self::Web, Self::Tcp, Self::Udp];

    fn name(self) -> &'static str {
        match self {
            Self::All => "Tout",
            Self::Ping => "Ping",
            Self::Web => "Web",
            Self::Tcp => "Port TCP",
            Self::Udp => "Port UDP",
        }
    }
}

impl RuleForm {
    fn rule(&self, extended: bool) -> Result<Rule, String> {
        let action = if self.permit { "permit" } else { "deny" };
        let target = |text: &str| match text.trim() {
            "" => "any".to_owned(),
            text => text.to_owned(),
        };
        let (from, to, port) = (target(&self.from), target(&self.to), self.port.trim());
        let text = match self.what {
            _ if !extended => format!("{action} {from}"),
            What::All => format!("{action} ip {from} {to}"),
            What::Ping => format!("{action} icmp {from} {to} echo"),
            What::Web => format!("{action} tcp {from} {to} eq 80"),
            What::Tcp => format!("{action} tcp {from} {to} eq {port}"),
            What::Udp => format!("{action} udp {from} {to} eq {port}"),
        };
        text.parse()
    }
}

#[derive(Default)]
struct Field {
    text: String,
    error: Option<String>,
}

impl Field {
    fn new(value: Option<impl ToString>) -> Self {
        Self {
            text: value.map(|v| v.to_string()).unwrap_or_default(),
            error: None,
        }
    }

    fn ip(&mut self, ui: &mut Ui, hint: &str, value: &mut Option<Ipv4Addr>) -> bool {
        self.edit(ui, hint, value, parse_ip, |_| None)
    }

    /// Un texte vide ou refusé ne laisse aucune valeur. Renvoie vrai s'il a changé.
    fn edit<T>(
        &mut self,
        ui: &mut Ui,
        hint: &str,
        value: &mut Option<T>,
        parse: impl Fn(&str) -> Result<T, String>,
        finish: impl Fn(&str) -> Option<String>,
    ) -> bool {
        let field = TextEdit::singleline(&mut self.text)
            .hint_text(hint)
            .desired_width(f32::INFINITY);
        let response = ui.add(field);
        let mut changed = response.changed();
        if response.lost_focus()
            && let Some(text) = finish(self.text.trim())
        {
            self.text = text;
            changed = true;
        }
        if changed {
            let text = self.text.trim();
            let parsed = (!text.is_empty()).then(|| parse(text)).transpose();
            self.error = parsed.as_ref().err().cloned();
            *value = parsed.unwrap_or(None);
        }
        // Pas de reproche au milieu de la saisie.
        if let Some(error) = self.error.as_ref().filter(|_| !response.has_focus()) {
            refusal(ui, error);
        }
        changed
    }

    fn address(
        &mut self,
        ui: &mut Ui,
        hint: &str,
        value: &mut Option<Address>,
        parse: impl Fn(&str) -> Result<Address, String>,
    ) -> bool {
        self.edit(ui, hint, value, parse, |text| {
            // Le masque habituel, quand il n'est pas donné.
            text.parse::<Ipv4Addr>().ok().map(|ip| format!("{ip}/24"))
        })
    }
}

fn parse_ip(text: &str) -> Result<Ipv4Addr, String> {
    let text = text.trim();
    text.parse()
        .map_err(|_| format!("« {text} » n'est pas une adresse IP"))
}

/// Ligne dont le bouton « Retirer » est à droite ; vrai s'il est cliqué.
fn removable(ui: &mut Ui, text: impl Into<String>) -> bool {
    let row = |ui: &mut Ui| {
        let clicked = ui.button("Retirer").clicked();
        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
            let text = RichText::new(text).small();
            let shown = ui.add(Label::new(text.clone()).truncate());
            shown.on_hover_text(text);
        });
        clicked
    };
    ui.horizontal(|ui| {
        let layout = Layout::right_to_left(Align::Center);
        ui.with_layout(layout, row).inner
    })
    .inner
}

fn wide_field(ui: &mut Ui, text: &mut String, hint: &str) {
    let field = TextEdit::singleline(text).hint_text(hint);
    ui.add(field.desired_width(f32::INFINITY));
}

fn refusal(ui: &mut Ui, text: &str) {
    let text = RichText::new(text).small().color(palette(ui.ctx()).danger);
    ui.add(Label::new(text).wrap());
}

fn muted(ui: &mut Ui, text: impl Into<String>) {
    // Sans coupure entre un mot et sa ponctuation.
    let text = text
        .into()
        .replace("« ", "«\u{A0}")
        .replace(" »", "\u{A0}»");
    let text = RichText::new(text.replace(" :", "\u{A0}:"));
    let text = text.small().color(palette(ui.ctx()).muted);
    ui.add(Label::new(text).wrap());
}

fn pool_fields(pool: &Pool) -> [Field; 3] {
    [
        Field::new(pool.network),
        Field::new(pool.gateway),
        Field::new(pool.dns),
    ]
}

impl Form {
    /// Retient ou efface le refus de cette partie du volet.
    fn note<T>(&mut self, section: Section, result: Result<T, String>) -> bool {
        self.refusal = result.err().map(|error| (section, error));
        self.refusal.is_none()
    }

    fn show_refusal(&self, ui: &mut Ui, section: Section) {
        if let Some((_, error)) = self.refusal.as_ref().filter(|(at, _)| *at == section) {
            refusal(ui, error);
        }
    }

    /// Reprend les réglages de l'appareil s'ils ont changé ailleurs que dans le volet.
    fn follow(&mut self, device: &Device) {
        let same = |(id, kind): &(u32, Kind)| *id == device.id && *kind == device.kind;
        if self.shown.as_ref().is_some_and(same) {
            return;
        }
        let shown = Some((device.id, device.kind.clone()));
        let pools = device.kind.dhcp().map_or(&[][..], |dhcp| &dhcp.pools);
        let form = Self {
            pools: pools.iter().map(pool_fields).collect(),
            // La liste affichée le reste quand la console la modifie.
            acl: self.acl.take(),
            shown,
            ..Self::default()
        };
        *self = match (&device.kind, device.kind.card()) {
            (_, Some(card)) => Self {
                addresses: vec![Field::new(card.address)],
                gateway: Field::new(card.gateway),
                dns: Field::new(card.dns),
                ..form
            },
            (Kind::Router(router), _) => Self {
                addresses: router
                    .interfaces
                    .iter()
                    .map(|i| Field::new(i.address))
                    .collect(),
                ..form
            },
            _ => form,
        };
    }
}

pub fn show(ui: &mut Ui, page: &mut LabPage, library: &Library) -> Option<Action> {
    let content = |ui: &mut Ui| {
        // Place de la barre de défilement.
        ui.set_width(ui.available_width() - 6.0);
        match page.selected {
            Selected::Nothing => about(ui, page),
            Selected::Link(link) => cable(ui, page, link),
            Selected::Device(id) => return device(ui, page, id, library),
        }
        None
    };
    let area = ScrollArea::vertical().auto_shrink(false);
    area.show(ui, content).inner
}
fn about(ui: &mut Ui, page: &mut LabPage) {
    field_label(ui, "Nom du labo");
    ui.add(
        TextEdit::singleline(&mut page.name)
            .char_limit(NAME_LEN)
            .desired_width(f32::INFINITY),
    );
    field_label(ui, "Mode d'emploi");
    for text in [
        "1. Posez des appareils sur le plan.",
        "2. Reliez-les avec « Câble ».",
        "3. Choisissez un appareil pour régler ses adresses ici, ou par sa console.",
        "4. Testez avec « Ping » : le trajet des trames s'affiche.",
        "Un serveur donne une page web, des noms (DNS) et des adresses (DHCP).",
        "Avec « VM », l'une de vos VM rejoint le plan et parle à ses appareils.",
    ] {
        ui.add(Label::new(text).wrap());
    }
    field_label(ui, "Couleurs");
    let colors = palette(ui.ctx());
    for (color, text) in [
        (colors.running, "Câble en service, ou réponse"),
        (colors.danger, "Câble éteint, ou message d'erreur"),
        (colors.second, "Port coupé contre les boucles, ou ARP"),
        (colors.accent, "Ping, ou demande à un service"),
    ] {
        crate::widgets::text_row(ui, |ui| {
            crate::widgets::dot(ui, color);
            ui.label(RichText::new(text).small());
        });
    }
    ui.add_space(6.0);
    muted(
        ui,
        "Ce labo est enregistré à chaque changement. Seules ses VM sont réelles : le reste est \
         simulé.",
    );
}

fn cable(ui: &mut Ui, page: &mut LabPage, link: Link) {
    let colors = palette(ui.ctx());
    title_row(ui, crate::icons::Icon::Cable, colors.text, "Câble");
    let topology = &page.lab.topology;
    let mut new = link;
    for (index, end) in [link.a, link.b].into_iter().enumerate() {
        let Some(device) = topology.device(end.device) else {
            continue;
        };
        field_label(ui, &device.name);
        let mut port = end.port;
        let mut ports = topology.free_ports(end.device);
        ports.push(end.port);
        ports.sort_unstable();
        ComboBox::from_id_salt(("port", index))
            .width(ui.available_width())
            .selected_text(device.kind.port_name(port))
            .show_ui(ui, |ui| {
                for choice in ports {
                    ui.selectable_value(&mut port, choice, device.kind.port_name(choice));
                }
            });
        let end = End { port, ..end };
        match index {
            0 => new.a = end,
            _ => new.b = end,
        }
    }
    let off = |end: &&End| !is_on(&page.lab, end);
    let topology = &page.lab.topology;
    if [link.a, link.b].iter().find(off).is_some() {
        ui.add_space(4.0);
        muted(ui, "La VM n'est pas en marche.");
    } else if !topology.is_up(&link) {
        ui.add_space(4.0);
        refusal(ui, "Un de ses deux ports est éteint.");
    } else if [link.a, link.b]
        .iter()
        .any(|end| topology.blocked_ports().contains(end))
    {
        ui.add_space(4.0);
        muted(
            ui,
            "En réserve : il servira si un autre câble est coupé. Sans cela, les trames \
             tourneraient en boucle.",
        );
    }
    if new != link {
        let links = &mut page.lab.topology.links;
        if let Some(place) = links.iter_mut().find(|l| **l == link) {
            *place = new;
        }
        page.selected = Selected::Link(new);
    }
    ui.add_space(14.0);
    if ui
        .add(danger_button(ui.ctx(), "Retirer le câble"))
        .clicked()
    {
        page.delete_selected();
    }
}

/// Nom de l'appareil relié à ce port.
fn neighbor(topology: &Topology, end: End) -> Option<&str> {
    let other = topology.link_at(end)?.other(end)?;
    Some(topology.device(other.device)?.name.as_str())
}

fn device(ui: &mut Ui, page: &mut LabPage, id: u32, library: &Library) -> Option<Action> {
    let colors = palette(ui.ctx());
    let form = &mut page.form;
    let found = page.lab.topology.device(id)?;
    form.follow(found);
    // Réglé à part, pour pouvoir consulter le reste du labo.
    let mut device = found.clone();
    let topology = &page.lab.topology;
    let title = match device.kind {
        Kind::Pc(_) => "PC",
        Kind::Switch(_) => "Switch",
        Kind::Router(_) => "Routeur",
        Kind::Server(_) => "Serveur",
        Kind::Vm(_) => "VM",
    };
    title_row(ui, icon(&device.kind), colors.text, title);
    field_label(ui, "Nom");
    ui.add(
        TextEdit::singleline(&mut device.name)
            .char_limit(NAME_LEN)
            .desired_width(f32::INFINITY),
    );
    let mut action = None;
    let mut renewed = false;
    match &mut device.kind {
        Kind::Vm(settings) => action = vm(ui, settings, id, &page.lab, library),
        Kind::Pc(settings) => renewed = pc(ui, form, settings, page.lab.card(id)),
        Kind::Server(settings) => server(ui, form, settings),
        Kind::Switch(settings) => switch(ui, form, settings, topology, id),
        Kind::Router(settings) => router(ui, form, settings, topology, id),
    }
    let own = page.lab.addresses(id);
    let twin = topology.devices.iter().find(|other| {
        let used = page.lab.addresses(other.id);
        other.id != id && used.iter().any(|a| own.iter().any(|o| o.ip() == a.ip()))
    });
    if let Some(twin) = twin {
        let text = format!(
            "{} a la même adresse IP : l'un des deux doit changer.",
            twin.name
        );
        refusal(ui, &text);
    }
    ui.add_space(14.0);
    let text = match device.kind {
        Kind::Vm(_) => "Retirer du plan",
        _ => "Supprimer",
    };
    let deleted = ui.add(danger_button(ui.ctx(), text)).clicked();
    page.form.shown = Some((id, device.kind.clone()));
    if let Some(place) = page.lab.topology.device_mut(id) {
        *place = device;
    }
    if deleted {
        page.delete_selected();
    } else if renewed {
        page.renew(ui.ctx(), id);
    }
    action
}

/// Choix de la VM, son état et de quoi la mettre en marche.
fn vm(ui: &mut Ui, vm: &Vm, device: u32, lab: &Lab, library: &Library) -> Option<Action> {
    let mut action = None;
    let owner = vm.card.and_then(|card| library.card_owner(card_mac(card)));
    let current = owner.map(|(index, _)| index);
    let shown = match (vm.card, current) {
        (_, Some(index)) => &library.machines[index].config.name,
        (Some(_), None) => "VM disparue",
        (None, None) => "Choisir…",
    };
    field_label(ui, "Machine de Kernos");
    ComboBox::from_id_salt("machine")
        .width(ui.available_width())
        .truncate()
        .selected_text(shown)
        .show_ui(ui, |ui| {
            for (index, machine) in library.machines.iter().enumerate() {
                let same = current == Some(index);
                if ui.selectable_label(same, &machine.config.name).clicked() && !same {
                    action = Some(Action::JoinLab { index, device });
                }
            }
        });
    let Some((index, place)) = owner else {
        let text = match library.machines.is_empty() {
            true => "Créez d'abord une VM dans la page « Machines ».",
            false => {
                "Kernos lui ajoutera une carte réseau pour ce labo. Ses autres cartes, comme \
                      l'accès à Internet, ne changent pas."
            }
        };
        muted(ui, text);
        return action;
    };
    let machine = &library.machines[index];
    let plugged = vm.card.and_then(|card| lab.vm_address(card));
    machine_state(ui, machine, index, plugged.is_some(), &mut action);

    field_label(ui, &format!("Carte réseau {}", place + 1));
    if machine.config.cards[place].link != library::Link::Lab {
        refusal(ui, "Cette carte n'est plus reliée au labo réseau.");
        if ui.button("Cartes réseau…").clicked() {
            action = Some(Action::Show(Dialog::Cards(index)));
        }
        return action;
    }
    if let Some(address) = plugged.flatten() {
        ui.label(format!("Adresse : {address}"));
        return action;
    }
    let is_windows = machine
        .config
        .uefi
        .as_ref()
        .is_some_and(|uefi| uefi.windows);
    let mut servers = lab.topology.devices.iter().filter_map(|d| d.kind.dhcp());
    let has_dhcp = servers.any(|dhcp| !dhcp.pools.is_empty());
    if has_dhcp && is_windows {
        muted(
            ui,
            "Windows demande de lui-même son adresse au DHCP du plan. Elle s'affiche ici dès qu'il \
             l'a reçue.",
        );
        return action;
    }
    let place_to_type = match is_windows {
        true => "Dans PowerShell, en administrateur, par exemple :",
        false => "Sous Alpine, par exemple :",
    };
    muted(
        ui,
        format!(
            "Son adresse se règle dans la VM, et s'affiche ici dès qu'elle l'utilise. {place_to_type}"
        ),
    );
    let command = match is_windows {
        true => {
            let mac = machine.config.cards[place].mac.to_string();
            let mac = mac.replace(':', "-").to_uppercase();
            format!(
                "$c = Get-NetAdapter | ? MacAddress -eq \"{mac}\"\nNew-NetIPAddress -InterfaceIndex \
                 $c.ifIndex -IPAddress 192.168.1.20 -PrefixLength 24"
            )
        }
        false if has_dhcp => format!("ip link set eth{place} up\nudhcpc -i eth{place}"),
        false => format!("ip link set eth{place} up\nip addr add 192.168.1.20/24 dev eth{place}"),
    };
    ui.add(Label::new(RichText::new(command).monospace().size(11.5)).wrap());
    action
}

fn machine_state(
    ui: &mut Ui,
    machine: &Machine,
    index: usize,
    plugged: bool,
    action: &mut Option<Action>,
) {
    text_row(ui, |ui| {
        dot(ui, status_color(ui.ctx(), machine.status()));
        ui.label(RichText::new(status_text(machine)).small());
    });
    if machine.is_active() {
        if machine.has_display() && ui.button("Afficher sa fenêtre").clicked() {
            *action = Some(Action::Open(index));
        }
        if !plugged {
            muted(ui, "Elle rejoindra ce labo à son prochain démarrage.");
        }
    } else {
        let text = match machine.status() {
            Status::Paused => "Reprendre",
            _ => "Démarrer",
        };
        if ui.add(primary_button(ui.ctx(), text)).clicked() {
            *action = Some(Action::Start(index));
        }
    }
}

/// Réglages d'un PC. Vrai s'il faut redemander une adresse au DHCP.
fn pc(ui: &mut Ui, form: &mut Form, pc: &mut Pc, active: Option<Pc>) -> bool {
    ui.add_space(6.0);
    let mut auto = pc.auto;
    ui.checkbox(&mut auto, "Adresse automatique (DHCP)");
    let active = active.unwrap_or_default();
    if auto != pc.auto {
        *pc = match auto {
            true => Pc {
                auto,
                ..Pc::default()
            },
            // Les réglages reçus deviennent ceux du PC.
            false => Pc { auto, ..active },
        };
        form.addresses = vec![Field::new(pc.address)];
        form.gateway = Field::new(pc.gateway);
        form.dns = Field::new(pc.dns);
        return false;
    }
    if !auto {
        card(ui, form, pc);
        return false;
    }
    match active.address {
        Some(address) => {
            let or_none = |ip: Option<Ipv4Addr>| ip.map_or("aucun".into(), |ip| ip.to_string());
            for (name, value) in [
                ("Adresse IP et masque", address.to_string()),
                ("Passerelle", or_none(active.gateway)),
                ("Serveur DNS", or_none(active.dns)),
            ] {
                field_label(ui, name);
                ui.label(value);
            }
        }
        None => muted(
            ui,
            "Aucune adresse reçue. Il faut un câble, et une plage DHCP sur un routeur, un serveur \
             ou une VM du même réseau.",
        ),
    }
    ui.add_space(6.0);
    ui.button("Redemander une adresse").clicked()
}

/// Réglages faits à la main.
fn card(ui: &mut Ui, form: &mut Form, card: &mut Pc) {
    field_label(ui, "Adresse IP et masque");
    if let Some(field) = form.addresses.first_mut() {
        field.address(ui, PC_HINT, &mut card.address, str::parse);
    }
    field_label(ui, "Passerelle");
    form.gateway.ip(ui, "Aucune", &mut card.gateway);
    match (card.address, card.gateway) {
        (Some(address), Some(gateway)) if !address.subnet().contains(gateway) => {
            refusal(ui, "Elle doit être sur le même réseau que cet appareil.");
        }
        _ => muted(ui, "L'adresse du routeur, pour sortir de ce réseau."),
    }
    field_label(ui, "Serveur DNS");
    form.dns.ip(ui, "Aucun", &mut card.dns);
}

fn server(ui: &mut Ui, form: &mut Form, server: &mut Server) {
    card(ui, form, &mut server.card);
    ui.add_space(8.0);
    CollapsingHeader::new("Page web")
        .default_open(server.page.is_some())
        .show(ui, |ui| {
            let mut on = server.page.is_some();
            if ui.checkbox(&mut on, "Servir une page web").changed() {
                server.page = on.then(|| "Bonjour !".into());
            }
            if let Some(page) = &mut server.page {
                let field = TextEdit::multiline(page).char_limit(PAGE_LEN);
                ui.add(field.desired_rows(3).desired_width(f32::INFINITY));
            }
            muted(
                ui,
                "À lire avec « curl » dans la console d'un PC, ou depuis une VM.",
            );
        });
    CollapsingHeader::new("Noms (DNS)")
        .default_open(!server.names.is_empty())
        .show(ui, |ui| names(ui, form, &mut server.names));
    let own = server.card.address;
    let offer = own.map(|address| Pool {
        network: Some(address.subnet()),
        gateway: server.card.gateway,
        dns: (!server.names.is_empty()).then_some(address.ip()),
        ..Pool::default()
    });
    dhcp(ui, form, &mut server.dhcp, offer.into_iter().collect());
}

fn names(ui: &mut Ui, form: &mut Form, names: &mut Vec<Record>) {
    let mut removed = None;
    for (index, record) in names.iter().enumerate() {
        if removable(ui, format!("{} : {}", record.name, record.ip)) {
            removed = Some(index);
        }
    }
    if let Some(index) = removed {
        names.remove(index);
    }
    let [name, ip] = &mut form.record;
    wide_field(ui, name, "Nom : intranet.labo");
    wide_field(ui, ip, "Adresse : 192.168.1.5");
    if ui.button("Ajouter le nom").clicked() {
        let new = name.trim().to_lowercase();
        let is_name = |c: char| c.is_alphanumeric() || ".-_".contains(c);
        let valid = new.split('.').all(|label| (1..=63).contains(&label.len()));
        let result = match new {
            _ if !valid || !new.chars().all(is_name) => {
                Err("Nom attendu, comme intranet.labo".into())
            }
            _ if names.iter().any(|record| record.name == new) => Err("Ce nom y est déjà".into()),
            name => parse_ip(ip).map(|ip| names.push(Record { name, ip })),
        };
        if form.note(Section::Names, result) {
            form.record = Default::default();
        }
    }
    form.show_refusal(ui, Section::Names);
}

/// Plages d'un serveur DHCP. `offers` : celles que propose le bouton d'ajout.
fn dhcp(ui: &mut Ui, form: &mut Form, dhcp: &mut DhcpServer, offers: Vec<Pool>) {
    let header = CollapsingHeader::new("DHCP").default_open(!dhcp.pools.is_empty());
    header.show(ui, |ui| {
        let mut removed = None;
        for (index, pool) in dhcp.pools.iter_mut().enumerate() {
            let Some([network, gateway, dns]) = form.pools.get_mut(index) else {
                break;
            };
            ui.push_id(index, |ui| {
                if removable(ui, format!("Plage {}", pool.name)) {
                    removed = Some(index);
                }
                let hint = "Réseau : 192.168.1.0/24";
                network.edit(ui, hint, &mut pool.network, str::parse, |_| None);
                gateway.ip(ui, "Passerelle à donner", &mut pool.gateway);
                dns.ip(ui, "Serveur DNS à donner", &mut pool.dns);
            });
            ui.add_space(4.0);
        }
        if let Some(index) = removed {
            dhcp.pools.remove(index);
            form.pools.remove(index);
        }
        if ui.button("Ajouter une plage").clicked() {
            let served = |pool: &Pool| dhcp.pools.iter().any(|p| p.network == pool.network);
            let mut pool = offers.into_iter().find(|o| !served(o)).unwrap_or_default();
            pool.name = (1..)
                .map(|n| format!("LAN{n}"))
                .find(|name| dhcp.pools.iter().all(|pool| pool.name != *name))
                .unwrap_or_default();
            form.pools.push(pool_fields(&pool));
            dhcp.pools.push(pool);
        }
        if dhcp.pools.is_empty() {
            return muted(ui, "Pour donner leurs réglages aux PC et aux VM.");
        }
        ui.add_space(4.0);
        ui.label("Adresses à ne pas donner");
        let mut removed = None;
        for (index, range) in dhcp.excluded.iter().enumerate() {
            if removable(ui, range.to_string()) {
                removed = Some(index);
            }
        }
        if let Some(index) = removed {
            dhcp.excluded.remove(index);
        }
        wide_field(ui, &mut form.excluded, "192.168.1.1 - 192.168.1.9");
        if ui.button("Exclure").clicked() {
            let range = form.excluded.parse::<Range>();
            if form.note(Section::Dhcp, range.map(|range| dhcp.exclude(range))) {
                form.excluded.clear();
            }
        }
        form.show_refusal(ui, Section::Dhcp);
        muted(
            ui,
            "Celles déjà utilisées sur le plan sont évitées d'office.",
        );
    });
}

fn switch(ui: &mut Ui, form: &mut Form, switch: &mut Switch, topology: &Topology, id: u32) {
    field_label(ui, "Ports");
    let vlans: Vec<_> = switch.vlans.iter().map(|vlan| vlan.id).collect();
    let mode_text = |mode| match mode {
        PortMode::Trunk => "Trunk".to_owned(),
        PortMode::Access(vlan) if vlans.contains(&vlan) => format!("VLAN {vlan}"),
        PortMode::Access(vlan) => format!("VLAN {vlan} supprimé"),
    };
    for (index, port) in (0..).zip(&mut switch.ports) {
        ui.horizontal(|ui| {
            let end = End {
                device: id,
                port: index,
            };
            ui.checkbox(&mut port.enabled, format!("Fa0/{}", index + 1))
                .on_hover_text("Port allumé");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let mut mode = port.mode();
                ComboBox::from_id_salt(("mode", index))
                    .width(96.0)
                    .selected_text(mode_text(mode))
                    .show_ui(ui, |ui| {
                        let access = vlans.iter().map(|&vlan| PortMode::Access(vlan));
                        for choice in access.chain([PortMode::Trunk]) {
                            ui.selectable_value(&mut mode, choice, mode_text(choice));
                        }
                    });
                if mode != port.mode() {
                    port.set_mode(mode);
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    if let Some(name) = neighbor(topology, end) {
                        ui.add(Label::new(RichText::new(name).small()).truncate());
                    }
                });
            });
        });
    }
    muted(
        ui,
        "Un trunk transporte tous les VLAN, vers un switch ou un routeur.",
    );
    field_label(ui, "VLAN");
    let mut removed = None;
    for vlan in &mut switch.vlans {
        ui.horizontal(|ui| {
            ui.add_sized(vec2(36.0, 20.0), Label::new(vlan.id.to_string()));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if vlan.id != 1 && ui.button("Retirer").clicked() {
                    removed = Some(vlan.id);
                }
                let name = TextEdit::singleline(&mut vlan.name)
                    .char_limit(NAME_LEN)
                    .desired_width(f32::INFINITY);
                ui.add_enabled(vlan.id != 1, name);
            });
        });
        // La console sépare ses mots par des espaces.
        vlan.name.retain(|c| !c.is_whitespace());
    }
    if let Some(vlan) = removed {
        form.note(Section::Vlans, switch.remove_vlan(vlan));
    }
    ui.horizontal(|ui| {
        let number = TextEdit::singleline(&mut form.vlan)
            .hint_text("10")
            .desired_width(60.0);
        ui.add(number);
        if ui.button("Ajouter un VLAN").clicked() {
            let number = form.vlan.trim().parse().unwrap_or(0);
            if form.note(Section::Vlans, switch.add_vlan(number)) {
                form.vlan.clear();
            }
        }
    });
    form.show_refusal(ui, Section::Vlans);
}

fn router(ui: &mut Ui, form: &mut Form, router: &mut Router, topology: &Topology, id: u32) {
    field_label(ui, "Interfaces");
    for index in 0..router.interfaces.len() {
        ui.push_id(index, |ui| {
            let mut interface = router.interfaces[index].clone();
            ui.horizontal(|ui| {
                let name = interface.name();
                ui.checkbox(&mut interface.enabled, name)
                    .on_hover_text("Interface allumée");
                let port = interface.port;
                let note = match (interface.sub, interface.vlan) {
                    (Some(_), Some(vlan)) => Some(format!("VLAN {vlan}")),
                    (Some(_), None) => Some("sans VLAN".into()),
                    _ => neighbor(topology, End { device: id, port }).map(str::to_owned),
                };
                if let Some(note) = note {
                    ui.add(Label::new(RichText::new(note).small()).truncate());
                }
            });
            router.interfaces[index].enabled = interface.enabled;
            let Some(field) = form.addresses.get_mut(index) else {
                return;
            };
            let had_address = interface.address.is_some();
            let check = |text: &str| {
                let address = text.parse()?;
                router.clone().set_address(index, address)?;
                Ok(address)
            };
            if field.address(ui, ROUTER_HINT, &mut interface.address, check) {
                let place = &mut router.interfaces[index];
                place.address = interface.address;
                // Donner une adresse, c'est vouloir s'en servir.
                place.enabled |= !had_address && place.address.is_some();
            }
        });
    }
    muted(
        ui,
        "Sous-interfaces, pour plusieurs VLAN sur un câble : par la console, avec « interface \
         g0/0.10 ».",
    );
    field_label(ui, "Routes ajoutées");
    let mut removed = None;
    for (index, route) in router.routes.iter().enumerate() {
        if removable(ui, format!("{} par {}", route.to, route.via)) {
            removed = Some(index);
        }
    }
    if let Some(index) = removed {
        router.routes.remove(index);
    }
    let [to, via] = &mut form.route;
    wide_field(ui, to, "Réseau à joindre : 192.168.2.0/24");
    wide_field(ui, via, "Routeur suivant : 10.0.0.2");
    if ui.button("Ajouter la route").clicked() {
        let route = to
            .parse()
            .and_then(|to| parse_ip(via).map(|via| Route { to, via }));
        if form.note(Section::Routes, route.map(|route| router.add_route(route))) {
            form.route = Default::default();
        }
    }
    form.show_refusal(ui, Section::Routes);
    ui.add_space(8.0);
    let addresses = router.interfaces.iter().filter_map(|i| i.address);
    let offer = |address: Address| Pool {
        network: Some(address.subnet()),
        gateway: Some(address.ip()),
        ..Pool::default()
    };
    let offers = addresses.map(offer).collect();
    dhcp(ui, form, &mut router.dhcp, offers);
    CollapsingHeader::new("Filtrage (ACL)")
        .default_open(!router.acls.is_empty())
        .show(ui, |ui| filters(ui, form, router));
}

fn filters(ui: &mut Ui, form: &mut Form, router: &mut Router) {
    // La liste choisie a pu être supprimée par la console.
    form.acl.take_if(|name| router.acl(name).is_none());
    let mut chosen = form
        .acl
        .clone()
        .or_else(|| Some(router.acls.first()?.name.clone()));
    ui.horizontal(|ui| {
        if !router.acls.is_empty() {
            ComboBox::from_id_salt("liste")
                .width(110.0)
                .truncate()
                .selected_text(format!("Liste {}", chosen.as_deref().unwrap_or_default()))
                .show_ui(ui, |ui| {
                    for acl in &router.acls {
                        let text = format!("Liste {}", acl.name);
                        ui.selectable_value(&mut chosen, Some(acl.name.clone()), text);
                    }
                });
        }
        if ui.button("Nouvelle liste").clicked() {
            let mut names = (100..200).map(|number: u16| number.to_string());
            if let Some(name) = names.find(|name| router.acl(name).is_none()) {
                router.acls.push(Acl::new(&name, true));
                chosen = Some(name);
            }
        }
    });
    form.acl.clone_from(&chosen);
    let Some(name) = chosen else {
        return muted(ui, "Pour bloquer ou autoriser ce qui traverse ce routeur.");
    };
    let Some(place) = router.acls.iter().position(|acl| acl.name == name) else {
        return;
    };
    rules(ui, form, &mut router.acls[place]);

    ui.add_space(4.0);
    ui.label("Appliquer la liste à ce qui…");
    for interface in &mut router.interfaces {
        ui.horizontal(|ui| {
            let label = Label::new(RichText::new(interface.name()).small());
            ui.add_sized(vec2(48.0, 20.0), label);
            for (side, text) in [
                (&mut interface.acl_in, "entre"),
                (&mut interface.acl_out, "sort"),
            ] {
                let mut on = side.as_ref() == Some(&name);
                if ui.checkbox(&mut on, text).changed() {
                    *side = on.then(|| name.clone());
                }
            }
        });
    }
    if ui.button("Supprimer la liste").clicked() {
        router.acls.remove(place);
        for interface in &mut router.interfaces {
            for side in [&mut interface.acl_in, &mut interface.acl_out] {
                side.take_if(|used| *used == name);
            }
        }
    }
}

fn rules(ui: &mut Ui, form: &mut Form, acl: &mut Acl) {
    let mut removed = None;
    for (index, rule) in acl.rules.iter().enumerate() {
        if removable(ui, rule.to_string()) {
            removed = Some(index);
        }
    }
    if let Some(index) = removed {
        acl.rules.remove(index);
    }
    muted(
        ui,
        match acl.rules.is_empty() {
            true => "Sans règle, tout passe.",
            false => {
                "La première qui convient décide. Ce qu'aucune n'autorise est bloqué : finissez au \
                 besoin par « Autoriser », « Tout »."
            }
        },
    );
    let rule = &mut form.rule;
    ui.horizontal(|ui| {
        let action = |permit| if permit { "Autoriser" } else { "Bloquer" };
        ComboBox::from_id_salt("action")
            .width(100.0)
            .selected_text(action(rule.permit))
            .show_ui(ui, |ui| {
                for choice in [false, true] {
                    ui.selectable_value(&mut rule.permit, choice, action(choice));
                }
            });
        if acl.extended {
            ComboBox::from_id_salt("quoi")
                .width(94.0)
                .selected_text(rule.what.name())
                .show_ui(ui, |ui| {
                    for choice in What::ALL {
                        ui.selectable_value(&mut rule.what, choice, choice.name());
                    }
                });
            if matches!(rule.what, What::Tcp | What::Udp) {
                let port = TextEdit::singleline(&mut rule.port).hint_text("443");
                ui.add(port.desired_width(f32::INFINITY));
            }
        }
    });
    wide_field(ui, &mut rule.from, "De partout, ou 192.168.1.0/24");
    if acl.extended {
        wide_field(ui, &mut rule.to, "Vers partout, ou 192.168.2.5");
    }
    if ui.button("Ajouter la règle").clicked() {
        let result = rule.rule(acl.extended).and_then(|rule| acl.add(rule));
        form.note(Section::Filters, result);
    }
    form.show_refusal(ui, Section::Filters);
}

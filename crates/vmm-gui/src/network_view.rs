//! Page « Réseau », et réglage des réseaux et des cartes des VM.

use eframe::egui::{
    self, Align, ComboBox, DragValue, Label, Layout, RichText, ScrollArea, TextEdit, Ui, vec2,
};
use vmm_core::net::NetworkSettings;

use crate::app::Action;
use crate::dialogs::{Dialog, buttons};
use crate::icons::Icon;
use crate::library::{
    Card, Library, Link, MAX_CARDS, Machine, Network, NetworkForm, Networks, Rule,
};
use crate::pages::page;
use crate::theme::{self, palette, primary_button};
use crate::widgets::{card, field_label, property, strip};

fn muted(ui: &mut Ui, text: impl Into<String>) {
    let text = RichText::new(text).small().color(palette(ui.ctx()).muted);
    ui.add(Label::new(text).wrap());
}

fn link_text(link: Option<Link>, networks: &Networks) -> String {
    match link {
        None => "Aucune carte".into(),
        Some(Link::Nat) => "Internet (NAT)".into(),
        Some(Link::Lab) => "Labo réseau".into(),
        Some(Link::Unplugged) => "Débranchée".into(),
        Some(Link::Network(id)) => match networks.get(id) {
            Some(network) => network.name.clone(),
            None => "Réseau disparu".into(),
        },
    }
}

/// Ce à quoi la carte est branchée, avec son adresse si Kernos la connaît.
pub fn card_text(card: &Card, networks: &Networks) -> String {
    let text = link_text(Some(card.link), networks);
    let address = match card.link {
        Link::Nat => Some(NetworkSettings::PRIVATE_GUEST),
        Link::Network(id) => networks.address(id, card.mac),
        Link::Lab | Link::Unplugged => None,
    };
    match address {
        Some(address) => format!("{text}, {address}"),
        None => text,
    }
}

pub fn cards_text(cards: &[Card], networks: &Networks) -> String {
    if cards.is_empty() {
        return link_text(None, networks);
    }
    let names = cards.iter().map(|c| link_text(Some(c.link), networks));
    names.collect::<Vec<_>>().join(" + ")
}

/// Choix de ce à quoi une carte est branchée. Renvoie vrai s'il a changé.
pub fn link_choice(
    ui: &mut Ui,
    id: &str,
    link: &mut Option<Link>,
    last: Option<Link>,
    networks: &Networks,
) -> bool {
    let mut changed = false;
    let network = networks.list.iter().map(|n| Some(Link::Network(n.id)));
    ComboBox::from_id_salt(id)
        .width(230.0)
        .selected_text(link_text(*link, networks))
        .show_ui(ui, |ui| {
            let first = [Some(Link::Nat)].into_iter();
            for choice in first.chain(network).chain([Some(Link::Lab), last]) {
                let text = link_text(choice, networks);
                changed |= ui.selectable_value(link, choice, text).changed();
            }
        });
    changed
}

/// Redirections de ports. `guest` est l'adresse proposée, vide si la VM est
/// seule. Renvoie vrai si l'une a changé.
fn rules_editor(ui: &mut Ui, rules: &mut Vec<Rule>, guest: &str) -> bool {
    let mut changed = false;
    let mut removed = None;
    for (index, rule) in rules.iter_mut().enumerate() {
        ui.push_id(index, |ui| {
            ui.horizontal(|ui| {
                ComboBox::from_id_salt("protocole")
                    .width(54.0)
                    .selected_text(if rule.udp { "UDP" } else { "TCP" })
                    .show_ui(ui, |ui| {
                        for (udp, name) in [(false, "TCP"), (true, "UDP")] {
                            changed |= ui.selectable_value(&mut rule.udp, udp, name).changed();
                        }
                    });
                let port = |port| DragValue::new(port).range(1..=u16::MAX).speed(0.2);
                changed |= ui
                    .add(port(&mut rule.host_port))
                    .on_hover_text("Port de ce PC")
                    .changed();
                ui.label("vers la VM");
                if !guest.is_empty() || !rule.guest.is_empty() {
                    let address = TextEdit::singleline(&mut rule.guest).desired_width(110.0);
                    changed |= ui.add(address).on_hover_text("Adresse de la VM").changed();
                }
                changed |= ui
                    .add(port(&mut rule.guest_port))
                    .on_hover_text("Port de la VM")
                    .changed();
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.button("Retirer").clicked() {
                        removed = Some(index);
                    }
                });
            });
            let text = "Ouvert aux autres appareils du réseau local";
            changed |= ui.checkbox(&mut rule.lan, text).changed();
        });
    }
    if let Some(index) = removed {
        rules.remove(index);
        changed = true;
    }
    if ui.button("Rediriger un port").clicked() {
        rules.push(Rule::suggest(rules, guest.to_owned()));
        changed = true;
    }
    changed
}

/// Cartes réseau d'une VM.
pub fn cards_dialog(ui: &mut Ui, machine: &mut Machine, networks: &Networks) -> Option<Action> {
    let locked = machine.lock_reason();
    ui.heading("Cartes réseau");
    ui.label(RichText::new(&machine.config.name).color(palette(ui.ctx()).muted));
    if let Some(reason) = locked {
        ui.label(reason);
    }
    ui.add_space(4.0);
    let mut changed = false;
    ui.add_enabled_ui(locked.is_none(), |ui| {
        let cards = &mut machine.config.cards;
        let mut removed = None;
        ScrollArea::vertical().max_height(400.0).show(ui, |ui| {
            if cards.is_empty() {
                ui.label("Cette VM n'a pas de carte réseau.");
            }
            for (index, details) in cards.iter_mut().enumerate() {
                let edited = ui.push_id(index, |ui| {
                    let mut remove = false;
                    let changed = card(ui, |ui| {
                        card_editor(ui, index, details, networks, &mut remove)
                    });
                    if remove {
                        removed = Some(index);
                    }
                    changed
                });
                changed |= edited.inner;
            }
        });
        if let Some(index) = removed {
            cards.remove(index);
            changed = true;
        }
        let room = cards.len() < MAX_CARDS;
        let add = egui::Button::new("Ajouter une carte");
        if ui.add_enabled(room, add).clicked() {
            // Deux cartes sur le NAT auraient la même adresse.
            let network = networks.list.iter().map(|n| Link::Network(n.id));
            let mut choices = [Link::Nat].into_iter().chain(network);
            let free = choices.find(|link| cards.iter().all(|card| card.link != *link));
            cards.push(Card::new(free.unwrap_or(Link::Unplugged)));
            changed = true;
        }
        if networks.list.is_empty() {
            muted(
                ui,
                "Pour relier des VM entre elles, créez d'abord un réseau dans la page « Réseau ».",
            );
        }
    });
    machine.unsaved |= changed;

    ui.add_space(12.0);
    let size = vec2(ui.available_width(), 36.0);
    let layout = Layout::right_to_left(Align::Center);
    let close = ui.allocate_ui_with_layout(size, layout, |ui| {
        ui.add(primary_button(ui.ctx(), "Terminé")).clicked()
    });
    close.inner.then_some(Action::Close)
}

fn card_editor(
    ui: &mut Ui,
    index: usize,
    details: &mut Card,
    networks: &Networks,
    remove: &mut bool,
) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.label(RichText::new(format!("Carte {}", index + 1)).font(theme::strong(14.5)));
        let mut link = Some(details.link);
        if link_choice(
            ui,
            "branchement",
            &mut link,
            Some(Link::Unplugged),
            networks,
        ) {
            details.link = link.unwrap_or(Link::Unplugged);
            changed = true;
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            *remove = ui.button("Retirer").clicked();
        });
    });
    let note = match details.link {
        Link::Nat => "La VM y est seule, à l'adresse 10.0.2.15.".into(),
        Link::Lab => "Posez la VM sur le plan d'un labo, avec l'outil « VM ».".into(),
        Link::Unplugged => "Comme sans câble.".into(),
        Link::Network(id) => match networks.address(id, details.mac) {
            Some(address) => format!("Adresse donnée par le DHCP : {address}."),
            None => "Son adresse apparaîtra ici si le DHCP la donne.".into(),
        },
    };
    muted(ui, format!("{note} Adresse MAC : {}", details.mac));
    if details.link == Link::Nat {
        changed |= rules_editor(ui, &mut details.rules, "");
    }
    changed
}

pub fn network_page(ui: &mut Ui, library: &Library) -> Option<Action> {
    let mut action = None;
    let networks = &library.networks;
    let text = "Une carte de VM mène à Internet par un NAT où elle est seule, ou à un réseau créé \
                ici, qui relie plusieurs VM entre elles.";
    page(ui, "Réseau", text, |ui| {
        if ui.add(primary_button(ui.ctx(), "Nouveau réseau")).clicked() {
            let form = networks.suggestion();
            action = Some(Action::Show(Dialog::Network(form)));
        }
        ui.add_space(4.0);
        for network in &networks.list {
            ui.push_id(network.id, |ui| {
                let shown = card(ui, |ui| network_card(ui, network, library));
                action = action.take().or(shown);
            });
        }
        card(ui, |ui| {
            strip(ui, Icon::Machines, "Cartes des VM");
            if library.machines.is_empty() {
                ui.label("Aucune VM pour l'instant.");
            }
            for (index, machine) in library.machines.iter().enumerate() {
                ui.push_id(index, |ui| {
                    let text = cards_text(&machine.config.cards, networks);
                    if row(ui, &machine.config.name, &text) {
                        action = Some(Action::Show(Dialog::Cards(index)));
                    }
                });
            }
        });
    });
    action
}

/// Ligne « nom : valeur » suivie de « Modifier… » ; renvoie vrai si on le choisit.
fn row(ui: &mut Ui, name: &str, value: &str) -> bool {
    ui.horizontal(|ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let edit = ui.button("Modifier…").clicked();
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                property(ui, name, value);
            });
            edit
        })
        .inner
    })
    .inner
}

fn network_card(ui: &mut Ui, network: &Network, library: &Library) -> Option<Action> {
    let mut action = None;
    strip(ui, Icon::Network, &network.name);
    property(ui, "Adresses", &network.subnet.to_string());
    let access = match network.internet {
        true => "Internet et réseau local, par NAT",
        false => "Aucun : les VM ne voient qu'elles",
    };
    property(ui, "Accès extérieur", access);
    let dhcp = match network.dhcp {
        Some((first, last)) => format!("De {first} à {last}"),
        None => "Désactivé".into(),
    };
    property(ui, "DHCP", &dhcp);
    if !network.rules.is_empty() {
        let rules: Vec<_> = network.rules.iter().map(Rule::to_string).collect();
        property(ui, "Ports redirigés", &rules.join(", "));
    }
    let mut members = Vec::new();
    for machine in &library.machines {
        for card in &machine.config.cards {
            if card.link == Link::Network(network.id) {
                let name = &machine.config.name;
                members.push(match library.networks.address(network.id, card.mac) {
                    Some(address) => format!("{name} ({address})"),
                    None => name.clone(),
                });
            }
        }
    }
    let members = match members.is_empty() {
        true => "Aucune".into(),
        false => members.join(", "),
    };
    property(ui, "VM reliées", &members);
    let busy = library.is_network_busy(network.id);
    ui.horizontal(|ui| {
        ui.add_space(8.0);
        ui.add_enabled_ui(!busy, |ui| {
            if ui.button("Modifier…").clicked() {
                let form = NetworkForm::edit(network);
                action = Some(Action::Show(Dialog::Network(form)));
            }
            if ui.button("Supprimer…").clicked() {
                action = Some(Action::Show(Dialog::DeleteNetwork(network.id)));
            }
        });
        if busy {
            muted(ui, "En service : à modifier VM éteintes.");
        }
    });
    action
}

/// Création ou modification d'un réseau.
pub fn network_dialog(ui: &mut Ui, form: &mut NetworkForm, networks: &Networks) -> Option<Action> {
    ui.heading(match form.id {
        Some(_) => "Modifier le réseau",
        None => "Nouveau réseau",
    });
    ScrollArea::vertical().max_height(480.0).show(ui, |ui| {
        field_label(ui, "Nom");
        ui.add(TextEdit::singleline(&mut form.name).desired_width(f32::INFINITY));
        field_label(ui, "Plage d'adresses");
        let subnet = TextEdit::singleline(&mut form.subnet).desired_width(f32::INFINITY);
        if ui.add(subnet).changed() {
            form.follow_subnet();
        }
        field_label(ui, "Services");
        ui.checkbox(
            &mut form.internet,
            "Accès à Internet et au réseau local (NAT)",
        );
        ui.checkbox(&mut form.dhcp, "Donner une adresse aux VM (DHCP)");
        if form.dhcp {
            ui.horizontal(|ui| {
                let [first, last] = &mut form.range;
                ui.label("De");
                ui.add(TextEdit::singleline(first).desired_width(120.0));
                ui.label("à");
                ui.add(TextEdit::singleline(last).desired_width(120.0));
            });
        }
        if let Ok(subnet) = form.subnet.parse::<vmm_core::net::Subnet>() {
            let gateway = subnet.gateway();
            muted(
                ui,
                match form.internet {
                    true => format!(
                        "Kernos s'y réserve {gateway}, la passerelle, et {}, le serveur DNS.",
                        subnet.dns()
                    ),
                    false => format!("Kernos s'y réserve {gateway} et {}.", subnet.dns()),
                },
            );
        }
        field_label(ui, "Ports de ce PC redirigés vers une VM");
        let guest = form.range[0].clone();
        rules_editor(ui, &mut form.rules, &guest);
    });
    let problem = networks.check(form).err();
    if let Some(problem) = &problem {
        ui.add_space(6.0);
        let text = RichText::new(problem).color(palette(ui.ctx()).danger);
        ui.add(Label::new(text).wrap());
    }
    ui.add_space(12.0);
    let answer = buttons(ui, |ui| {
        let store = primary_button(ui.ctx(), "Enregistrer");
        ui.add_enabled(problem.is_none(), store).clicked()
    })?;
    Some(match answer {
        true => Action::StoreNetwork(form.clone()),
        false => Action::Close,
    })
}

//! The devices in the home network.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};
use klingeldraht_core::hosts::{self, Host, Link};
use klingeldraht_core::mesh::Mesh;
use klingeldraht_core::wlan::Band;

use crate::app::State;
use crate::duo::{self, Duo};
use crate::pane::Pane;
use crate::text::{self, fill, t};
use crate::{rows, wifi};

struct Row {
    row: adw::ActionRow,
    speed: gtk::Label,
    /// Below its station instead of in the plain list.
    mesh: bool,
}

/// The router or a repeater, above its devices.
#[derive(Clone, PartialEq, Eq)]
struct Head {
    title: String,
    details: String,
    speed: Option<String>,
    /// Hardware address of a repeater with a page of its own.
    page: Option<String>,
    update: Option<String>,
    reachable: bool,
}

#[derive(Clone)]
struct Section {
    title: String,
    head: Option<Head>,
    hosts: Vec<Host>,
}

struct Shown {
    section: Section,
    head: Option<Row>,
    rows: Vec<Row>,
}

pub struct Devices {
    pub duo: Rc<Duo>,
    pub search: gtk::ToggleButton,
    entry: gtk::SearchEntry,
    switch: adw::ToggleGroup,
    content: adw::PreferencesPage,
    pane: Pane,
    groups: RefCell<Vec<adw::PreferencesGroup>>,
    shown: RefCell<Vec<Shown>>,
    hosts: RefCell<Option<Vec<Host>>>,
    mesh: RefCell<Mesh>,
    failed: Cell<bool>,
}

/// Where a device is listed.
fn place(host: &Host) -> u8 {
    match (host.active, host.guest) {
        (true, false) => 0,
        (true, true) => 1,
        (false, _) => 2,
    }
}

/// The same devices in the same places, only their values may differ.
fn same(a: &Section, b: &Section) -> bool {
    let host = |a: &Host, b: &Host| {
        (&a.name, &a.mac, &a.ip, a.active, a.vpn) == (&b.name, &b.mac, &b.ip, b.active, b.vpn)
    };
    let head =
        |a: &Head, b: &Head| (&a.page, &a.update, a.reachable) == (&b.page, &b.update, b.reachable);
    a.title == b.title
        && match (&a.head, &b.head) {
            (Some(a), Some(b)) => head(a, b),
            (None, None) => true,
            _ => false,
        }
        && a.hosts.len() == b.hosts.len()
        && a.hosts.iter().zip(&b.hosts).all(|(a, b)| host(a, b))
}

fn head(mesh: &Mesh, at: usize, hosts: &[Host], count: usize) -> Head {
    let station = &mesh.stations[at];
    let host = hosts::find(hosts, &station.mac);
    let mut details = Vec::new();
    if let Some(uplink) = &station.uplink {
        // TRANSLATORS: like Wi-Fi 5 GHz link to FRITZ!Box
        details.push(fill(
            &fill(&t("{} link to {}"), &way(uplink.link, Some(uplink.band))),
            &mesh.stations[uplink.to].name,
        ));
    }
    let reachable = station.master || station.uplink.is_some();
    if reachable {
        if let Some(version) = &station.version {
            details.push(fill("FRITZ!OS {}", version));
        }
        details.push(fill(&t("{} connected"), &count.to_string()));
    }
    Head {
        title: match (station.master, reachable) {
            (true, _) => t("Mesh Master"),
            (false, true) => t("Mesh Repeater"),
            (false, false) => t("Unreachable"),
        },
        details: rows::join(&details),
        speed: station.uplink.as_ref().and_then(|u| rate(u.speed)),
        page: host.filter(|_| !station.master).and_then(|h| h.mac.clone()),
        update: host
            .filter(|h| h.update && reachable && !station.master)
            .and_then(|h| h.mac.clone()),
        reachable,
    }
}

impl Devices {
    pub fn new() -> Rc<Self> {
        let search = rows::search_button();
        let header = adw::HeaderBar::new();
        header.pack_start(&search);
        let view = adw::ToolbarView::new();
        let (entry, bar) = rows::search_bar(&search, &view);
        entry.set_placeholder_text(Some(&t("Name or address")));
        let switch = adw::ToggleGroup::builder()
            .halign(gtk::Align::Center)
            .margin_top(6)
            .margin_bottom(6)
            .visible(false)
            .build();
        for (name, label) in [("list", t("List")), ("mesh", t("Mesh"))] {
            switch.add(adw::Toggle::builder().name(name).label(label).build());
        }
        switch.set_active_name(Some("list"));
        let content = adw::PreferencesPage::new();
        view.add_top_bar(&header);
        view.add_top_bar(&bar);
        view.add_top_bar(&switch);
        let pane = Pane::new(&content);
        view.set_content(Some(&pane.view));
        let duo = Duo::new(
            &t("Devices"),
            &view,
            "network-workgroup-symbolic",
            &t("No Device Selected"),
        );
        let this = Rc::new(Self {
            duo,
            search,
            entry,
            switch,
            content,
            pane,
            groups: RefCell::default(),
            shown: RefCell::default(),
            hosts: RefCell::default(),
            mesh: RefCell::default(),
            failed: Cell::new(false),
        });
        let weak = Rc::downgrade(&this);
        this.entry.connect_search_changed(move |_| {
            if let Some(this) = weak.upgrade() {
                this.fill();
            }
        });
        let weak = Rc::downgrade(&this);
        this.switch.connect_active_name_notify(move |_| {
            if let Some(this) = weak.upgrade() {
                this.content.scroll_to_top();
                this.fill();
            }
        });
        this.fill();
        this
    }

    pub fn update(&self, state: &State) {
        let failed = state.home.is_none() && state.home_failed;
        let hosts = state.home.as_ref().map(|home| {
            let mut hosts = home.hosts.clone();
            hosts.sort_by_cached_key(|h| {
                (
                    place(h),
                    glib::FilenameCollationKey::from(h.name.to_lowercase()),
                )
            });
            hosts
        });
        let mesh = state.home.as_ref().map(|h| h.mesh.clone());
        self.failed.set(failed);
        self.hosts.replace(hosts);
        self.mesh.replace(mesh.unwrap_or_default());
        self.switch.set_visible(self.mesh.borrow().has_repeaters());

        let new = self.sections();
        let mut shown = self.shown.borrow_mut();
        let kept = !new.is_empty()
            && new.len() == shown.len()
            && new.iter().zip(&*shown).all(|(a, b)| same(a, &b.section));
        if !kept {
            drop(shown);
            self.fill();
            return;
        }
        // New rows would close an open menu and move the focus.
        for (section, shown) in new.into_iter().zip(&mut *shown) {
            if let (Some(row), Some(head)) = (&shown.head, &section.head) {
                row.set_head(head);
            }
            for (host, row) in section.hosts.iter().zip(&shown.rows) {
                row.set(host);
            }
            shown.section = section;
        }
    }

    fn sections(&self) -> Vec<Section> {
        let needle = self.entry.text().trim().to_lowercase();
        let hosts = self.hosts.borrow();
        let hosts = hosts.as_deref().unwrap_or_default();
        let wanted = |h: &&Host| {
            [Some(&h.name), h.ip.as_ref(), h.mac.as_ref()]
                .into_iter()
                .flatten()
                .any(|text| text.to_lowercase().contains(&needle))
        };
        let mesh = self.mesh.borrow();
        let mesh: &Mesh = &mesh;
        if !mesh.has_repeaters() || self.switch.active_name().as_deref() != Some("mesh") {
            return [t("Connected"), t("Guests"), t("Offline")]
                .into_iter()
                .zip(0..)
                .map(|(title, at)| Section {
                    title,
                    head: None,
                    hosts: hosts
                        .iter()
                        .filter(|h| place(h) == at)
                        .filter(wanted)
                        .cloned()
                        .collect(),
                })
                .filter(|s| !s.hosts.is_empty())
                .collect();
        }

        let mut sections: Vec<Section> = mesh
            .stations
            .iter()
            .enumerate()
            .map(|(at, station)| {
                let here = || {
                    hosts
                        .iter()
                        .filter(move |h| h.active && mesh.place(h) == Some(at))
                };
                Section {
                    title: station.name.clone(),
                    head: Some(head(mesh, at, hosts, here().count())),
                    hosts: here().filter(wanted).cloned().collect(),
                }
            })
            .filter(|s| !s.hosts.is_empty() || s.title.to_lowercase().contains(&needle))
            .collect();
        let station = |h: &Host| {
            h.mac.as_ref().is_some_and(|mac| {
                mesh.stations
                    .iter()
                    .any(|s| s.mac.eq_ignore_ascii_case(mac))
            })
        };
        let rest: Vec<Host> = hosts
            .iter()
            .filter(|h| h.active && mesh.place(h).is_none() && !station(h))
            .filter(wanted)
            .cloned()
            .collect();
        if !rest.is_empty() {
            sections.push(Section {
                title: t("Connected Elsewhere"),
                head: None,
                hosts: rest,
            });
        }
        sections
    }

    fn fill(&self) {
        self.duo.refill(|| self.fill_list());
    }

    fn fill_list(&self) {
        rows::clear(&self.content, self.groups.take());
        let mut groups: Vec<adw::PreferencesGroup> = Vec::new();
        let mut list = Vec::new();
        let mesh = self.mesh.borrow().has_repeaters()
            && self.switch.active_name().as_deref() == Some("mesh");
        for section in self.sections() {
            let group = adw::PreferencesGroup::new();
            group.set_title(&glib::markup_escape_text(&section.title));
            let head = section.head.as_ref().map(|head| {
                if let Some(mac) = &head.update {
                    group.set_header_suffix(Some(
                        &gtk::Button::builder()
                            .label(t("Install Update…"))
                            .valign(gtk::Align::Center)
                            .action_name("app.update-device")
                            .action_target(&(mac.as_str(), section.title.as_str()).to_variant())
                            .build(),
                    ));
                }
                let row = Row::head(head);
                group.add(&row.row);
                row
            });
            let rows: Vec<Row> = section.hosts.iter().map(|h| Row::new(h, mesh)).collect();
            for row in &rows {
                group.add(&row.row);
            }
            groups.push(group);
            list.push(Shown {
                section,
                head,
                rows,
            });
        }
        if !groups.is_empty() {
            self.pane.content();
        } else if self.hosts.borrow().is_some() {
            self.pane.not_found();
        } else if self.failed.get() {
            self.pane.empty(
                "network-offline-symbolic",
                &t("No Devices"),
                &t("The router does not show its devices"),
                Some(&rows::retry_button()),
            );
        } else {
            self.pane.loading();
        }
        for group in &groups {
            self.content.add(group);
        }
        self.groups.replace(groups);
        self.shown.replace(list);
    }
}

/// The kind of a connection, for Wi-Fi with its band.
fn way(link: Link, band: Option<Band>) -> String {
    match link {
        Link::Wireless => match band.and_then(wifi::band) {
            Some(band) => format!("{} {band}", t("Wi-Fi")),
            None => t("Wi-Fi"),
        },
        Link::Powerline => t("Powerline"),
        Link::Ethernet | Link::Unknown => t("Cable"),
    }
}

pub fn icon(host: &Host) -> &'static str {
    match host.link {
        _ if host.vpn => "network-vpn-symbolic",
        Link::Wireless => "network-wireless-symbolic",
        Link::Ethernet | Link::Powerline => "network-wired-symbolic",
        Link::Unknown => "computer-symbolic",
    }
}

/// How it is connected.
pub fn link(host: &Host) -> Option<String> {
    match host.link {
        _ if host.vpn => Some("VPN".to_owned()),
        Link::Ethernet if host.port > 0 => Some(fill(&t("LAN {}"), &host.port.to_string())),
        Link::Ethernet => Some(t("Cable")),
        Link::Wireless | Link::Powerline => Some(way(host.link, host.radio.map(|r| r.band))),
        Link::Unknown => None,
    }
}

pub fn speed(host: &Host) -> Option<String> {
    rate(host.speed).filter(|_| host.active)
}

/// From Mbit/s, unless the router does not know it.
fn rate(speed: u32) -> Option<String> {
    (speed > 0).then(|| text::bits(u64::from(speed) * 1_000_000))
}

impl Row {
    fn head(head: &Head) -> Self {
        let row = adw::ActionRow::builder().use_markup(false).build();
        row.add_prefix(&gtk::Image::from_icon_name(if head.reachable {
            "network-server-symbolic"
        } else {
            "network-offline-symbolic"
        }));
        let speed = gtk::Label::builder()
            .css_classes(["dimmed", "numeric"])
            .build();
        row.add_suffix(&speed);
        if let Some(mac) = &head.page {
            row.add_suffix(&duo::arrow());
            row.set_activatable(true);
            row.set_action_name(Some("app.device"));
            row.set_action_target_value(Some(&mac.to_variant()));
            duo::set_key(&row, mac);
        }
        let this = Self {
            row,
            speed,
            mesh: true,
        };
        this.set_head(head);
        this
    }

    fn set_head(&self, head: &Head) {
        self.row.set_title(&head.title);
        self.row.set_subtitle(&head.details);
        self.set_speed(head.speed.clone());
    }

    fn set_speed(&self, speed: Option<String>) {
        self.speed.set_visible(speed.is_some());
        self.speed.set_label(&speed.unwrap_or_default());
    }

    fn new(host: &Host, mesh: bool) -> Self {
        let row = adw::ActionRow::builder()
            .title(&host.name)
            .use_markup(false)
            .build();
        let image = gtk::Image::from_icon_name(icon(host));
        if mesh {
            image.set_margin_start(18);
        }
        row.add_prefix(&image);
        let speed = gtk::Label::builder()
            .css_classes(["dimmed", "numeric"])
            .build();
        row.add_suffix(&speed);
        if let (false, Some(mac)) = (host.vpn, &host.mac) {
            if !host.active {
                row.add_suffix(
                    &gtk::Button::builder()
                        .label(t("Wake"))
                        .valign(gtk::Align::Center)
                        .action_name("app.wake")
                        .action_target(&(mac.as_str(), host.name.as_str()).to_variant())
                        .build(),
                );
            }
            row.add_suffix(&duo::arrow());
            row.set_activatable(true);
            row.set_action_name(Some("app.device"));
            row.set_action_target_value(Some(&mac.to_variant()));
            duo::set_key(&row, mac);
        } else if let Some(ip) = &host.ip {
            // Without a hardware address, the router can do nothing for it.
            let menu = gio::Menu::new();
            menu.append_item(&rows::item(
                &t("Copy IP Address"),
                "app.copy-text",
                &ip.to_variant(),
            ));
            row.add_suffix(&rows::menu_button(&menu));
        }
        let this = Self { row, speed, mesh };
        this.set(host);
        this
    }

    fn set(&self, host: &Host) {
        let mut details = Vec::new();
        if self.mesh {
            details.extend(link(host));
            if let Some(radio) = host.radio {
                details.push(fill(&t("Signal {}"), &format!("{}\u{a0}%", radio.signal)));
            }
        } else {
            details.extend(host.ip.clone());
            details.extend(link(host));
            if let Some(name) = &host.via {
                details.push(fill(&t("via {}"), name));
            }
            if host.update {
                details.push(t("Update available"));
            }
        }
        if host.internet.as_ref().is_some_and(|i| i.blocked) {
            details.push(t("Internet blocked"));
        }
        self.row.set_subtitle(&rows::join(&details));
        self.set_speed(speed(host));
    }
}

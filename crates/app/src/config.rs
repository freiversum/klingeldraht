//! The settings of the router.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};
use klingeldraht_core::config::{
    Alarm, BadRange, Basics, Dhcp, Diversion, Forwarding, From, Storage, System, Updates,
};
use klingeldraht_core::hosts::Host;
use klingeldraht_core::wlan::Network;
use klingeldraht_core::{Error, Router};

use crate::app::{App, State, spawn};
use crate::columns::Columns;
use crate::text::{self, fill, t};
use crate::{event_log, rows, setup, shell};

/// What the page shows. New rows only if this changes, they would move the
/// focus.
#[derive(Default, Clone, PartialEq)]
struct Shown {
    basics: Option<Basics>,
    failed: bool,
    guest: Option<Network>,
    unlocked: bool,
    system: Option<System>,
    system_failed: bool,
}

impl Shown {
    fn new(state: &State) -> Self {
        Self {
            basics: state.basics.clone(),
            failed: state.basics_failed,
            guest: state
                .home
                .as_ref()
                .and_then(|h| h.networks.iter().find(|n| n.guest).cloned()),
            unlocked: state.unlocked,
            system: state.system.clone(),
            system_failed: state.system_failed,
        }
    }
}

pub struct Page {
    pub view: adw::ToolbarView,
    app: Rc<App>,
    content: Columns,
    telephone: Telephone,
    groups: RefCell<Vec<adw::PreferencesGroup>>,
    shown: RefCell<Shown>,
    /// The list of forwardings is open.
    expanded: Rc<Cell<bool>>,
}

fn icon(row: &impl IsA<adw::ActionRow>, name: &str) {
    row.add_prefix(&gtk::Image::from_icon_name(name));
}

/// `run` is only called for changes by the user.
fn switch(title: &str, subtitle: &str, on: bool, run: impl Fn(bool) + 'static) -> adw::SwitchRow {
    let row = adw::SwitchRow::builder()
        .title(title)
        .subtitle(subtitle)
        .active(on)
        .use_markup(false)
        .build();
    row.connect_active_notify(move |row| run(row.is_active()));
    row
}

/// Leads on to a page, a dialog or a question.
fn link(
    symbol: &str,
    title: &str,
    subtitle: &str,
    run: impl Fn(&Rc<App>) + 'static,
    app: &Rc<App>,
) -> adw::ActionRow {
    let row = adw::ActionRow::builder()
        .title(title)
        .subtitle(subtitle)
        .activatable(true)
        .use_markup(false)
        .build();
    icon(&row, symbol);
    row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
    let app = app.clone();
    row.connect_activated(move |_| run(&app));
    row
}

/// Something that happens here, not on another page.
fn command(
    symbol: &str,
    title: &str,
    subtitle: &str,
    label: &str,
    run: impl Fn(&Rc<App>) + 'static,
    app: &Rc<App>,
) -> adw::ActionRow {
    let button = gtk::Button::builder()
        .label(label)
        .valign(gtk::Align::Center)
        .build();
    let row = adw::ActionRow::builder()
        .title(title)
        .subtitle(subtitle)
        .activatable_widget(&button)
        .use_markup(false)
        .build();
    icon(&row, symbol);
    row.add_suffix(&button);
    let app = app.clone();
    button.connect_clicked(move |_| run(&app));
    row
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Switch {
    Machine(u32),
    Diversion(u32),
    Alarm(u32),
}

impl Switch {
    fn turn(self, app: &Rc<App>, on: bool) {
        match self {
            Self::Machine(index) => app.change_basics(
                |b| {
                    let machines = b.answering.iter_mut().map(|a| &mut a.machine);
                    machines
                        .filter(|m| m.index == index)
                        .for_each(|m| m.enabled = on);
                },
                move |r| async move { r.switch_machine(index, on).await },
            ),
            Self::Diversion(id) => app.change_basics(
                |b| {
                    let list = b.diversions.iter_mut();
                    list.filter(|d| d.id == id).for_each(|d| d.enabled = on);
                },
                move |r| async move { r.switch_diversion(id, on).await },
            ),
            Self::Alarm(index) => app.change_basics(
                |b| {
                    let list = b.alarms.iter_mut();
                    list.filter(|a| a.index == index)
                        .for_each(|a| a.enabled = on);
                },
                move |r| async move { r.switch_alarm(index, on).await },
            ),
        }
    }
}

/// What a row says, without its state.
#[derive(Debug, Clone, PartialEq)]
struct Label {
    switch: Switch,
    icon: &'static str,
    title: String,
    details: String,
}

/// Answering machines, diversions and wake-up calls, on two pages.
pub struct Telephone {
    pub group: adw::PreferencesGroup,
    app: Rc<App>,
    rows: RefCell<Vec<(Label, adw::SwitchRow)>>,
    /// The rows are being set, the user does nothing.
    quiet: Rc<Cell<bool>>,
}

impl Telephone {
    pub fn new(app: &Rc<App>) -> Self {
        Self {
            group: adw::PreferencesGroup::builder()
                .title(t("Telephone"))
                .visible(false)
                .build(),
            app: app.clone(),
            rows: RefCell::default(),
            quiet: Rc::default(),
        }
    }

    fn labels(basics: &Basics) -> Vec<(Label, bool)> {
        let or = |name: &str, other: String| {
            if name.is_empty() {
                other
            } else {
                name.to_owned()
            }
        };
        let machines = basics.answering.iter().map(|answering| {
            let machine = &answering.machine;
            let label = Label {
                switch: Switch::Machine(machine.index),
                icon: "audio-input-microphone-symbolic",
                title: or(&machine.name, t("Answering Machine")),
                details: match answering.seconds {
                    Some(0) => t("Answers at once"),
                    Some(seconds) => fill(&t("Answers after {} seconds"), &seconds.to_string()),
                    None => String::new(),
                },
            };
            (label, machine.enabled)
        });
        let diversions = basics.diversions.iter().map(|diversion| {
            let label = Label {
                switch: Switch::Diversion(diversion.id),
                icon: "call-outgoing-symbolic",
                title: t("Call Diversion"),
                details: describe(diversion),
            };
            (label, diversion.enabled)
        });
        let alarms = basics.alarms.iter().map(|alarm| {
            let label = Label {
                switch: Switch::Alarm(alarm.index),
                icon: "alarm-symbolic",
                title: or(&alarm.name, t("Wake-up Call")),
                details: when(alarm),
            };
            (label, alarm.enabled)
        });
        machines.chain(diversions).chain(alarms).collect()
    }

    /// New rows only if they say something else, that would move the focus.
    pub fn update(&self, basics: Option<&Basics>) {
        let labels = basics.map(Self::labels).unwrap_or_default();
        self.group.set_visible(!labels.is_empty());
        let mut rows = self.rows.borrow_mut();
        if rows.iter().map(|r| &r.0).ne(labels.iter().map(|l| &l.0)) {
            for (_, row) in rows.drain(..) {
                self.group.remove(&row);
            }
            for (label, on) in &labels {
                let (app, quiet, which) = (self.app.clone(), self.quiet.clone(), label.switch);
                let row = switch(&label.title, &label.details, *on, move |on| {
                    if !quiet.get() {
                        which.turn(&app, on);
                    }
                });
                icon(&row, label.icon);
                self.group.add(&row);
                rows.push((label.clone(), row));
            }
        }
        self.quiet.set(true);
        for ((_, row), (_, on)) in rows.iter().zip(&labels) {
            row.set_active(*on);
        }
        self.quiet.set(false);
    }
}

impl Page {
    pub fn new(app: &Rc<App>) -> Self {
        let content = Columns::new();
        let view = adw::ToolbarView::new();
        view.add_top_bar(&adw::HeaderBar::new());
        view.set_content(Some(&content.view));
        let this = Self {
            view,
            app: app.clone(),
            content,
            telephone: Telephone::new(app),
            groups: RefCell::default(),
            shown: RefCell::default(),
            expanded: Rc::default(),
        };
        this.fill();
        this
    }

    pub fn update(&self, state: &State) {
        let new = Shown::new(state);
        if *self.shown.borrow() != new {
            self.shown.replace(new);
            self.fill();
        }
    }

    /// The rows show this state already, because the user made it.
    pub fn adopt(&self, state: &State) {
        // That may have been on the overview.
        self.telephone.update(state.basics.as_ref());
        self.shown.replace(Shown::new(state));
    }

    fn fill(&self) {
        rows::clear(&self.content, self.groups.take());
        let shown = self.shown.borrow();
        let mut groups = Vec::new();
        match &shown.basics {
            Some(basics) => {
                self.telephone.update(Some(basics));
                groups.push(self.telephone.group.clone());
                groups.push(self.network(basics, shown.guest.as_ref()));
            }
            None => {
                let group = adw::PreferencesGroup::new();
                group.add(&if shown.failed {
                    rows::placeholder(&t("The router does not show its settings"))
                } else {
                    rows::loading()
                });
                groups.push(group);
            }
        }
        groups.push(self.system(&shown));
        groups.push(self.elsewhere());
        for group in &groups {
            self.content.add(group);
        }
        self.groups.replace(groups);
    }

    fn network(&self, basics: &Basics, guest: Option<&Network>) -> adw::PreferencesGroup {
        let group = adw::PreferencesGroup::builder()
            .title(t("Wi-Fi and Home Network"))
            .build();
        if let Some(on) = basics.wifi {
            let row = adw::SwitchRow::builder()
                .title(t("Wi-Fi"))
                .subtitle(t("All bands, like the button on the router"))
                .active(on)
                .build();
            let (app, asking) = (self.app.clone(), Rc::new(Cell::new(false)));
            row.connect_active_notify(move |row| {
                let on = row.is_active();
                if asking.get() {
                    return;
                }
                if on {
                    app.change_basics(
                        |b| b.wifi = Some(true),
                        |r| async move { r.switch_wifi(true).await },
                    );
                    return;
                }
                // Stays on until the answer.
                let set = {
                    let (row, asking) = (row.downgrade(), asking.clone());
                    move |on| {
                        if let Some(row) = row.upgrade() {
                            asking.set(true);
                            row.set_active(on);
                            asking.set(false);
                        }
                    }
                };
                let off = set.clone();
                // Not at once: the switch inside is not done with this change.
                glib::idle_add_local_once(move || set(true));
                let this = app.clone();
                app.ask(
                    &t("Switch Off Wi-Fi?"),
                    &t("All devices on the Wi-Fi lose their connection, perhaps this computer, too. Without a cable, only the button on the router switches it on again."),
                    Some((&t("Switch Off"), adw::ResponseAppearance::Destructive)),
                    move || {
                        this.change_basics(
                            |b| b.wifi = Some(false),
                            |r| async move { r.switch_wifi(false).await },
                        );
                        off(false);
                    },
                );
            });
            icon(&row, "network-wireless-symbolic");
            group.add(&row);
        }
        if let Some(guest) = guest {
            let guest = guest.clone();
            group.add(&link(
                "network-wireless-hotspot-symbolic",
                &t("Guest Access"),
                &t("Name and password"),
                move |app| edit_guest(app, guest.clone()),
                &self.app,
            ));
        }
        group.add(&link(
            "network-workgroup-symbolic",
            &t("Device Names"),
            &t("Rename them on the page “Devices”"),
            |app| app.open(shell::DEVICES),
            &self.app,
        ));
        group
    }

    /// There is no documented way to change these.
    fn elsewhere(&self) -> adw::PreferencesGroup {
        let group = adw::PreferencesGroup::builder()
            .title(t("Only in the Interface of the Router"))
            .description(t("The router offers no way for apps to change these"))
            .build();
        for (symbol, title, subtitle, page) in [
            (
                "mail-unread-symbolic",
                t("Status Mails"),
                t("Under “Push Service”"),
                "push-service",
            ),
            (
                "printer-symbolic",
                t("Fax Function"),
                t("Faxes appear here if the router stores them internally"),
                "fax/settings",
            ),
            (
                "document-open-symbolic",
                t("Restore a Backup"),
                t("Needs the password of the file"),
                "backup/import",
            ),
        ] {
            let row = adw::ActionRow::builder()
                .title(title)
                .subtitle(subtitle)
                .activatable(true)
                .action_name("app.open-router")
                .action_target(&page.to_variant())
                .use_markup(false)
                .build();
            icon(&row, symbol);
            row.add_suffix(&gtk::Image::from_icon_name("adw-external-link-symbolic"));
            group.add(&row);
        }
        group
    }

    fn system(&self, shown: &Shown) -> adw::PreferencesGroup {
        let app = &self.app;
        let group = adw::PreferencesGroup::builder().title(t("System")).build();
        if !shown.unlocked {
            group.add(&link(
                "changes-prevent-symbolic",
                &t("Unlock"),
                &t("Updates, network, port forwardings, event log, backup and restart"),
                unlock,
                app,
            ));
            return group;
        }
        let lock = gtk::Button::builder()
            .label(t("Lock"))
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .build();
        lock.connect_clicked({
            let app = app.clone();
            move |_| app.lock()
        });
        group.set_header_suffix(Some(&lock));
        let Some(system) = &shown.system else {
            group.add(&if shown.system_failed {
                rows::placeholder(&t("The router does not show its settings"))
            } else {
                rows::loading()
            });
            return group;
        };
        self.add_firmware(&group, system);
        if let Some((first, second)) = &system.time_servers {
            let (first, second) = (first.clone(), second.clone());
            let names = [first.clone(), second.clone()];
            let names: Vec<_> = names.into_iter().filter(|n| !n.is_empty()).collect();
            group.add(&link(
                "preferences-system-time-symbolic",
                &t("Time Servers"),
                &names.join(", "),
                move |app| edit_time(app, &first, &second),
                app,
            ));
        }
        if let Some(dhcp) = &system.dhcp {
            let subtitle = if dhcp.enabled {
                fill(
                    &fill(&t("Addresses from {} to {}"), &dhcp.first.to_string()),
                    &dhcp.last.to_string(),
                )
            } else {
                t("Assigns no addresses")
            };
            let dhcp = dhcp.clone();
            group.add(&link(
                "network-wired-symbolic",
                &t("Home Network"),
                &subtitle,
                move |app| edit_dhcp(app, dhcp.clone()),
                app,
            ));
        }
        if let Some(list) = &system.forwardings {
            group.add(&self.forwardings(list));
        }
        if let Some(storage) = system.storage {
            let state = |on| if on { t("on") } else { t("off") };
            group.add(&link(
                "folder-remote-symbolic",
                &t("Network Storage"),
                &rows::join(&[
                    format!("SMB {}", state(storage.smb)),
                    format!("FTP {}", state(storage.ftp)),
                ]),
                move |app| edit_storage(app, storage),
                app,
            ));
        }
        group.add(&link(
            "view-list-symbolic",
            &t("Event Log"),
            &t("What the router has noted about itself"),
            event_log::open,
            app,
        ));
        group.add(&link(
            "document-save-symbolic",
            &t("Back Up Settings"),
            &t("As an encrypted file"),
            backup,
            app,
        ));
        group.add(&command(
            "view-refresh-symbolic",
            &t("Internet Connection"),
            &t("Most providers assign a new address"),
            &t("Reconnect…"),
            |app| {
                let this = app.clone();
                app.ask(
                    &t("Reconnect to the Internet?"),
                    &t("The internet and calls over it are interrupted for up to a few minutes."),
                    Some((&t("Reconnect"), adw::ResponseAppearance::Destructive)),
                    move || {
                        this.change_system(&t("The router connects again"), |r| async move {
                            r.renew_connection().await
                        });
                    },
                );
            },
            app,
        ));
        group.add(&command(
            "system-reboot-symbolic",
            &t("Router"),
            &t("Takes a few minutes"),
            &t("Restart…"),
            |app| {
                let this = app.clone();
                app.ask(
                    &t("Restart the Router?"),
                    &t("Internet, Wi-Fi and telephone are gone for some minutes. Calls end."),
                    Some((&t("Restart"), adw::ResponseAppearance::Destructive)),
                    move || {
                        this.change_system(&t("The router restarts"), |r| async move {
                            r.restart().await
                        });
                    },
                );
            },
            app,
        ));
        group
    }

    fn add_firmware(&self, group: &adw::PreferencesGroup, system: &System) {
        const MODES: [Updates; 3] = [Updates::All, Updates::Important, Updates::Never];
        let Some(firmware) = &system.firmware else {
            return;
        };
        let row = adw::ComboRow::builder()
            .title(fill("FRITZ!OS {}", &firmware.version))
            .subtitle(t("Automatic updates"))
            .model(&gtk::StringList::new(&[
                &t("All"),
                &t("Only important ones"),
                &t("Only report"),
            ]))
            .build();
        icon(&row, "software-update-available-symbolic");
        if let Some(at) = MODES.iter().position(|m| *m == firmware.updates) {
            row.set_selected(at as u32);
        }
        let app = self.app.clone();
        row.connect_selected_notify(move |row| {
            if let Some(mode) = MODES.get(row.selected() as usize).copied() {
                app.change_system(
                    &t("Saved"),
                    move |r| async move { r.set_updates(mode).await },
                );
            }
        });
        group.add(&row);
        if let Some(version) = &firmware.available {
            group.add(&command(
                "folder-download-symbolic",
                &fill("FRITZ!OS {}", version),
                &t("A new version is available"),
                &t("Install…"),
                |app| {
                    let this = app.clone();
                    app.ask(
                        &t("Install the Update?"),
                        &t("The router restarts for this. Internet, Wi-Fi and telephone are gone for some minutes. Do not unplug it meanwhile."),
                        Some((&t("Install"), adw::ResponseAppearance::Suggested)),
                        move || {
                            this.change_system(&t("The router installs the update"), |r| {
                                async move { r.update().await }
                            });
                        },
                    );
                },
                &self.app,
            ));
        } else {
            group.add(&command(
                "folder-download-symbolic",
                &t("Updates"),
                &t("No new version known"),
                &t("Search"),
                search_update,
                &self.app,
            ));
        }
    }

    fn forwardings(&self, list: &[Forwarding]) -> adw::ExpanderRow {
        let active = list.iter().filter(|f| f.enabled).count();
        let expander = adw::ExpanderRow::builder()
            .title(t("Port Forwardings"))
            .subtitle(if active == 0 {
                t("None active")
            } else {
                fill(&t("{} active"), &active.to_string())
            })
            .expanded(self.expanded.get())
            .build();
        expander.add_prefix(&gtk::Image::from_icon_name("network-server-symbolic"));
        let expanded = self.expanded.clone();
        expander.connect_expanded_notify(move |row| expanded.set(row.is_expanded()));
        for entry in list {
            let ports = if entry.outside == entry.inside {
                entry.outside.to_string()
            } else {
                format!("{} → {}", entry.outside, entry.inside)
            };
            let (app, changed) = (self.app.clone(), entry.clone());
            let row = switch(
                &entry.name,
                &rows::join(&[
                    entry.device.clone(),
                    format!("{} {ports}", if entry.udp { "UDP" } else { "TCP" }),
                ]),
                entry.enabled,
                move |on| {
                    let entry = Forwarding {
                        enabled: on,
                        ..changed.clone()
                    };
                    app.change_system(&t("Saved"), move |r| async move {
                        r.set_forwarding(&entry).await
                    });
                },
            );
            let delete = gtk::Button::builder()
                .icon_name("user-trash-symbolic")
                .tooltip_text(t("Delete"))
                .valign(gtk::Align::Center)
                .css_classes(["flat"])
                .build();
            let (app, entry) = (self.app.clone(), entry.clone());
            delete.connect_clicked(move |_| {
                let (this, entry) = (app.clone(), entry.clone());
                app.ask(
                    &t("Delete Port Forwarding?"),
                    &fill(
                        &t("“{}” can then no longer be reached from the internet."),
                        &entry.name,
                    ),
                    Some((&t("Delete"), adw::ResponseAppearance::Destructive)),
                    move || {
                        let entry = entry.clone();
                        this.change_system(&t("Port forwarding deleted"), move |r| async move {
                            r.delete_forwarding(&entry).await
                        });
                    },
                );
            });
            row.add_suffix(&delete);
            expander.add_row(&row);
        }
        let add = adw::ButtonRow::builder()
            .title(t("Add Port Forwarding…"))
            .start_icon_name("list-add-symbolic")
            .build();
        let app = self.app.clone();
        add.connect_activated(move |_| add_forwarding(&app));
        expander.add_row(&add);
        expander
    }
}

fn search_update(app: &Rc<App>) {
    app.toast(&t("The router searches for updates…"));
    app.request_full(
        |router| async move { router.check_update().await },
        |app, found| match found {
            // The row then has the version.
            Ok(true) => {
                app.toast(&t("A new version is available"));
                app.load_config();
            }
            Ok(false) => app.toast(&t("The router is up to date")),
            Err(e) => app.toast(&text::error(&e)),
        },
    );
}

fn describe(diversion: &Diversion) -> String {
    let from = match &diversion.from {
        From::All => t("All calls"),
        From::Withheld => t("Withheld numbers"),
        From::Caller(number) | From::Line(number) => number.clone(),
        From::Other => t("Some calls"),
    };
    format!("{from} → {}", diversion.to)
}

fn when(alarm: &Alarm) -> String {
    let names = [
        t("Mon"),
        t("Tue"),
        t("Wed"),
        t("Thu"),
        t("Fri"),
        t("Sat"),
        t("Sun"),
    ];
    let name = |day: &u8| names[usize::from(*day)].clone();
    let in_a_row = alarm.days.windows(2).all(|d| d[0] + 1 == d[1]);
    let days = match &alarm.days[..] {
        [] => t("Once"),
        [_, _, _, _, _, _, _] => t("Daily"),
        [first, _, .., last] if in_a_row => fill(&fill(&t("{} to {}"), &name(first)), &name(last)),
        days => days.iter().map(name).collect::<Vec<_>>().join(", "),
    };
    let mut parts = vec![days];
    parts.extend(alarm.time.map(|(h, m)| format!("{h:02}:{m:02}")));
    parts.push(alarm.phone.clone().unwrap_or_else(|| t("All phones")));
    rows::join(&parts)
}

/// A dialog with Cancel and one button that does it.
pub struct Form {
    dialog: adw::Dialog,
    save: gtk::Button,
    page: adw::PreferencesPage,
    message: gtk::Label,
}

impl Form {
    pub fn new(title: &str, save: &str, groups: &[&adw::PreferencesGroup]) -> Rc<Self> {
        let (cancel, save) = rows::cancel_and(save);
        let header = adw::HeaderBar::builder()
            .show_start_title_buttons(false)
            .show_end_title_buttons(false)
            .build();
        header.pack_start(&cancel);
        header.pack_end(&save);
        let page = adw::PreferencesPage::new();
        for group in groups {
            page.add(*group);
        }
        let message = gtk::Label::builder()
            .wrap(true)
            .justify(gtk::Justification::Center)
            .css_classes(["error"])
            .margin_top(12)
            .margin_bottom(18)
            .margin_start(18)
            .margin_end(18)
            .visible(false)
            .build();
        message
            .bind_property("label", &message, "visible")
            .transform_to(|_, text: &str| Some(!text.is_empty()))
            .build();
        let view = adw::ToolbarView::new();
        view.add_top_bar(&header);
        view.set_content(Some(&page));
        // In sight on small screens, too.
        view.add_bottom_bar(&message);
        let dialog = adw::Dialog::builder()
            .title(title)
            .content_width(420)
            .child(&view)
            .default_widget(&save)
            .build();
        cancel.connect_clicked({
            let dialog = dialog.downgrade();
            move |_| {
                if let Some(dialog) = dialog.upgrade() {
                    dialog.close();
                }
            }
        });
        Rc::new(Self {
            dialog,
            save,
            page,
            message,
        })
    }

    /// For forms that grow while they are open.
    pub fn set_height(&self, height: i32) {
        self.dialog.set_content_height(height);
    }

    /// `run` gets the form back, to call [`done`](Self::done) with it.
    pub fn open(self: Rc<Self>, app: &Rc<App>, run: impl Fn(&Rc<App>, Rc<Self>) + 'static) {
        app.present(&self.dialog);
        self.connect(app, run);
    }

    /// For one that belongs to another window than the main one.
    pub fn open_in(
        self: Rc<Self>,
        parent: &gtk::Widget,
        app: &Rc<App>,
        run: impl Fn(&Rc<App>, Rc<Self>) + 'static,
    ) {
        self.dialog.present(Some(parent));
        self.connect(app, run);
    }

    fn connect(self: Rc<Self>, app: &Rc<App>, run: impl Fn(&Rc<App>, Rc<Self>) + 'static) {
        let (app, form) = (app.clone(), Rc::downgrade(&self));
        let button = self.save.clone();
        // The button keeps the form alive for as long as the dialog is there.
        let keep = RefCell::new(Some(self));
        button.connect_clicked(move |_| {
            if let Some(form) = form.upgrade() {
                run(&app, form);
            }
        });
        let dialog = keep.borrow().as_ref().map(|f| f.dialog.clone());
        if let Some(dialog) = dialog {
            dialog.connect_closed(move |_| drop(keep.take()));
        }
    }

    pub fn is_open(&self) -> bool {
        self.dialog.is_mapped()
    }

    /// Whether there is something to do at all.
    pub fn allow(&self, on: bool) {
        self.save.set_sensitive(on);
    }

    pub fn close(&self) {
        self.dialog.close();
    }

    pub fn busy(&self, busy: bool) {
        self.save.set_sensitive(!busy);
        self.page.set_sensitive(!busy);
    }

    pub fn complain(&self, text: &str) {
        if self.message.label().is_empty() {
            // The dialog keeps its first size, so make room for the message.
            let height = self.dialog.child().map_or(0, |c| c.height());
            self.message.set_label(text);
            let (_, needed, _, _) = self
                .message
                .measure(gtk::Orientation::Vertical, self.page.width());
            self.dialog.set_content_height(height + needed);
        } else {
            self.message.set_label(text);
        }
    }

    pub fn done(&self, app: &Rc<App>, result: Result<(), Error>, success: &str) {
        self.busy(false);
        match result {
            Ok(()) => {
                self.dialog.close();
                app.toast(success);
            }
            Err(e) => self.complain(&text::error(&e)),
        }
    }

    /// Changes something with all rights.
    fn change<F, W>(self: Rc<Self>, app: &Rc<App>, success: String, work: W)
    where
        F: Future<Output = Result<(), Error>> + Send,
        W: FnOnce(Router) -> F + Send + 'static,
    {
        self.busy(true);
        app.request_full(work, move |app, result| {
            self.done(app, result, &success);
            app.load_config();
        });
    }
}

pub fn entry(title: &str, text: &str) -> adw::EntryRow {
    adw::EntryRow::builder()
        .title(title)
        .text(text)
        .activates_default(true)
        .build()
}

pub fn group(description: &str, list: &[&gtk::Widget]) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder()
        .description(description)
        .build();
    for row in list {
        group.add(*row);
    }
    group
}

/// Asks for a user with all rights.
pub fn unlock(app: &Rc<App>) {
    let user = adw::EntryRow::builder().title(t("User")).build();
    let password = adw::PasswordEntryRow::builder()
        .title(t("Password"))
        .build();
    let form = adw::PreferencesGroup::new();
    form.add(&user);
    form.add(&password);
    let message = gtk::Label::builder()
        .wrap(true)
        .justify(gtk::Justification::Center)
        .css_classes(["error"])
        .margin_top(12)
        .visible(false)
        .build();
    let button = gtk::Button::builder()
        .label(t("Unlock"))
        .halign(gtk::Align::Center)
        .css_classes(["pill", "suggested-action"])
        .margin_top(24)
        .sensitive(false)
        .build();
    let status = setup::hero(
        "changes-prevent-symbolic",
        &t("All Rights Needed"),
        &t(
            "The login of Klingeldraht may not change these settings. Log in at the router for this. The password is not saved, and it is forgotten after ten minutes.",
        ),
        &[form.upcast_ref(), message.upcast_ref(), button.upcast_ref()],
    );
    let view = adw::ToolbarView::new();
    view.add_top_bar(&adw::HeaderBar::new());
    view.set_content(Some(&status));
    let dialog = adw::Dialog::builder()
        .title(t("Unlock System"))
        .content_width(420)
        .content_height(640)
        .child(&view)
        .build();

    for row in [user.upcast_ref::<gtk::Editable>(), password.upcast_ref()] {
        let (user, password, button) = (user.downgrade(), password.downgrade(), button.downgrade());
        row.connect_changed(move |_| {
            if let (Some(user), Some(password), Some(button)) =
                (user.upgrade(), password.upgrade(), button.upgrade())
            {
                button.set_sensitive(!user.text().trim().is_empty() && !password.text().is_empty());
            }
        });
    }
    let submit = {
        let (app, weak) = (app.clone(), dialog.downgrade());
        let (user, password, button, form, message) = (
            user.downgrade(),
            password.downgrade(),
            button.downgrade(),
            form.downgrade(),
            message.downgrade(),
        );
        Rc::new(move || {
            let (Some(user), Some(password), Some(button), Some(form), Some(message)) = (
                user.upgrade(),
                password.upgrade(),
                button.upgrade(),
                form.upgrade(),
                message.upgrade(),
            ) else {
                return;
            };
            if !button.is_sensitive() {
                return;
            }
            button.set_sensitive(false);
            form.set_sensitive(false);
            message.set_visible(false);
            let weak = weak.clone();
            let (name, secret) = (user.text().trim().to_owned(), password.text().to_string());
            app.unlock(name, secret, move |error| {
                form.set_sensitive(true);
                match error {
                    None => {
                        password.set_text("");
                        if let Some(dialog) = weak.upgrade() {
                            dialog.close();
                        }
                    }
                    Some(e) => {
                        button.set_sensitive(true);
                        message.set_label(&text::error(&e));
                        message.set_visible(true);
                        password.grab_focus();
                    }
                }
            });
        })
    };
    button.connect_clicked({
        let submit = submit.clone();
        move |_| submit()
    });
    password.connect_entry_activated(move |_| submit());
    app.present(&dialog);
    user.grab_focus();

    // The one who logged in last at the router, most likely.
    let endpoint = app.endpoint();
    glib::spawn_future_local(async move {
        let Some(endpoint) = endpoint else {
            return;
        };
        let users = spawn(async move { Router::connect(&endpoint).await?.users().await })
            .await
            .expect("no panic");
        if let Some(last) = users.ok().and_then(|u| u.into_iter().find(|u| u.last))
            && user.text().is_empty()
        {
            user.set_text(&last.name);
            password.grab_focus();
        }
    });
}

fn edit_guest(app: &Rc<App>, guest: Network) {
    let network = guest.clone();
    app.request(
        move |router| async move { router.network_password(&network).await },
        move |app, password| match password {
            Ok(password) => guest_form(app, guest, password),
            Err(e) => app.toast(&text::error(&e)),
        },
    );
}

fn guest_form(app: &Rc<App>, guest: Network, old: Option<String>) {
    let unlocked = app.state.borrow().unlocked;
    let name = entry(&t("Name"), &guest.ssid);
    name.set_sensitive(unlocked);
    let password = adw::PasswordEntryRow::builder()
        .title(t("Password"))
        .text(old.as_deref().unwrap_or_default())
        .visible(old.is_some())
        .activates_default(true)
        .build();
    let names = group(
        &if unlocked {
            String::new()
        } else {
            t("Unlock “System” first to change the name")
        },
        &[name.upcast_ref()],
    );
    let passwords = group(
        &t("Guests have to enter the new password on their devices"),
        &[password.upcast_ref()],
    );
    passwords.set_visible(old.is_some());
    let form = Form::new(&t("Guest Access"), &t("Save"), &[&names, &passwords]);
    form.open(app, move |app, form| {
        let (new_name, new) = (name.text().to_string(), password.text().to_string());
        if !(1..=32).contains(&new_name.len()) {
            form.complain(&t("The name needs 1 to 32 characters"));
            return;
        }
        let printable = new.bytes().all(|b| (b' '..=b'~').contains(&b));
        if old.is_some() && !((8..=63).contains(&new.len()) && printable) {
            form.complain(&t(
                "The password needs 8 to 63 characters, without umlauts and the like",
            ));
            return;
        }
        let new_password = (old.as_ref() != Some(&new) && old.is_some()).then_some(new);
        let new_name = (new_name != guest.ssid).then_some(new_name);
        let guest = guest.clone();
        form.busy(true);
        let full = new_name.is_some();
        let work = move |router: Router| async move {
            if let Some(password) = new_password {
                router.set_network_password(&guest, &password).await?;
            }
            if let Some(name) = new_name {
                router.rename_network(&guest, &name).await?;
            }
            Ok(())
        };
        let done = move |app: &Rc<App>, result| {
            form.done(app, result, &t("Guest access saved"));
            app.load_home();
        };
        if full {
            app.request_full(work, done);
        } else {
            app.request(work, done);
        }
    });
}

pub fn rename_device(app: &Rc<App>, mac: String, old: &str) {
    let name = entry(&t("Name"), old);
    let form = Form::new(
        &t("Rename Device"),
        &t("Rename"),
        &[&group("", &[name.upcast_ref()])],
    );
    let field = name.clone();
    form.open(app, move |app, form| {
        let (mac, new) = (mac.clone(), name.text().trim().to_owned());
        if !(1..=64).contains(&new.chars().count()) {
            form.complain(&t("The name needs 1 to 64 characters"));
            return;
        }
        form.busy(true);
        app.request(
            move |router| async move { router.rename_device(&mac, &new).await },
            move |app, result| {
                form.done(app, result, &t("Device renamed"));
                app.load_home();
            },
        );
    });
    field.grab_focus();
}

fn edit_time(app: &Rc<App>, first: &str, second: &str) {
    let (first, second) = (
        entry(&t("First Server"), first),
        entry(&t("Second Server"), second),
    );
    let form = Form::new(
        &t("Time Servers"),
        &t("Save"),
        &[&group(
            &t("The router sets its clock by them"),
            &[first.upcast_ref(), second.upcast_ref()],
        )],
    );
    form.open(app, move |app, form| {
        let read = |row: &adw::EntryRow| row.text().trim().to_owned();
        let (first, second) = (read(&first), read(&second));
        let valid = |name: &str| {
            name.chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '.' | '-' | ':'))
        };
        if first.is_empty() || !valid(&first) || !valid(&second) {
            form.complain(&t("Enter a server name, for example ntp.example.org"));
            return;
        }
        form.change(app, t("Time servers saved"), move |r| async move {
            r.set_time_servers(&first, &second).await
        });
    });
}

fn edit_dhcp(app: &Rc<App>, old: Dhcp) {
    let on = adw::SwitchRow::builder()
        .title(t("Assign Addresses"))
        .subtitle(t("Without this, every device needs a fixed address"))
        .active(old.enabled)
        .build();
    let first = entry(&t("First Address"), &old.first.to_string());
    let last = entry(&t("Last Address"), &old.last.to_string());
    for row in [&first, &last] {
        on.bind_property("active", row, "sensitive")
            .sync_create()
            .build();
    }
    let form = Form::new(
        &t("Home Network"),
        &t("Save"),
        &[&group(
            &t("The router assigns addresses to devices in the home network (DHCP)"),
            &[on.upcast_ref(), first.upcast_ref(), last.upcast_ref()],
        )],
    );
    form.open(app, move |app, form| {
        let (Ok(from), Ok(to)) = (first.text().trim().parse(), last.text().trim().parse()) else {
            form.complain(&t("Enter addresses like 192.168.178.20"));
            return;
        };
        let new = Dhcp {
            enabled: on.is_active(),
            first: from,
            last: to,
            ..old.clone()
        };
        if let Err(wrong) = new.check() {
            form.complain(&match wrong {
                BadRange::Outside => t("The addresses are not in the home network"),
                BadRange::Reversed => t("The first address comes after the last one"),
                BadRange::Router => t("The address of the router lies in this range"),
            });
            return;
        }
        let old = old.clone();
        form.change(app, t("Home network saved"), move |r| async move {
            r.set_dhcp(&old, &new).await
        });
    });
}

fn edit_storage(app: &Rc<App>, old: Storage) {
    let row = |title: &str, subtitle: &str, on| {
        adw::SwitchRow::builder()
            .title(title)
            .subtitle(subtitle)
            .active(on)
            .build()
    };
    let smb = row("SMB", &t("For file managers"), old.smb);
    let ftp = row("FTP", &t("For FTP programs"), old.ftp);
    let form = Form::new(
        &t("Network Storage"),
        &t("Save"),
        &[&group(
            &t("Devices in the home network reach the storage of the router this way"),
            &[smb.upcast_ref(), ftp.upcast_ref()],
        )],
    );
    form.open(app, move |app, form| {
        let new = Storage {
            smb: smb.is_active(),
            ftp: ftp.is_active(),
        };
        form.change(app, t("Network storage saved"), move |r| async move {
            r.set_storage(old, new).await
        });
    });
}

fn add_forwarding(app: &Rc<App>) {
    let devices: Vec<(String, String)> = {
        let state = app.state.borrow();
        let hosts: &[Host] = state.home.as_ref().map_or(&[], |h| &h.hosts);
        let mut list: Vec<_> = hosts
            .iter()
            .filter(|h| !h.guest && !h.vpn)
            .filter_map(|h| Some((h.name.clone(), h.ip.clone()?)))
            .collect();
        list.sort_by_cached_key(|(name, _)| name.to_lowercase());
        list
    };
    let names: Vec<&str> = devices.iter().map(|d| d.0.as_str()).collect();
    let name = entry(&t("Name"), "");
    let device = adw::ComboRow::builder()
        .title(t("Device"))
        .model(&gtk::StringList::new(&names))
        .build();
    let protocol = adw::ComboRow::builder()
        .title(t("Protocol"))
        .model(&gtk::StringList::new(&["TCP", "UDP"]))
        .build();
    let outside = entry(&t("Port on the Internet"), "");
    let inside = entry(&t("Port on the Device"), "");
    for row in [&outside, &inside] {
        row.set_input_purpose(gtk::InputPurpose::Digits);
    }
    let form = Form::new(
        &t("New Port Forwarding"),
        &t("Add"),
        &[
            &group(
                &t(
                    "Anyone on the internet can then reach this port of the device. Only open what is protected and kept up to date.",
                ),
                &[name.upcast_ref(), device.upcast_ref()],
            ),
            &group(
                "",
                &[
                    protocol.upcast_ref(),
                    outside.upcast_ref(),
                    inside.upcast_ref(),
                ],
            ),
        ],
    );
    let field = name.clone();
    form.open(app, move |app, form| {
        let port = |row: &adw::EntryRow| row.text().trim().parse::<u16>().ok().filter(|p| *p > 0);
        let name = name.text().trim().to_owned();
        let Some((_, address)) = devices.get(device.selected() as usize) else {
            form.complain(&t("Choose a device"));
            return;
        };
        if name.is_empty() {
            form.complain(&t("Enter a name"));
            return;
        }
        let Some(from) = port(&outside) else {
            form.complain(&t("Enter a port from 1 to 65535"));
            return;
        };
        // Mostly the same, so an empty field is enough.
        let to = if inside.text().trim().is_empty() {
            Some(from)
        } else {
            port(&inside)
        };
        let Some(to) = to else {
            form.complain(&t("Enter a port from 1 to 65535"));
            return;
        };
        let udp = protocol.selected() == 1;
        let taken = app
            .state
            .borrow()
            .system
            .as_ref()
            .and_then(|s| s.forwardings.as_ref())
            .is_some_and(|l| l.iter().any(|f| f.outside == from && f.udp == udp));
        if taken {
            form.complain(&t("This port is already forwarded"));
            return;
        }
        let entry = Forwarding {
            enabled: true,
            name,
            udp,
            outside: from,
            inside: to,
            device: address.clone(),
            remote: String::new(),
        };
        form.change(app, t("Port forwarding added"), move |r| async move {
            r.set_forwarding(&entry).await
        });
    });
    field.grab_focus();
}

fn backup(app: &Rc<App>) {
    let row = |title: &str| {
        adw::PasswordEntryRow::builder()
            .title(title)
            .activates_default(true)
            .build()
    };
    let (password, again) = (row(&t("Password for the File")), row(&t("Repeat Password")));
    let form = Form::new(
        &t("Backup"),
        &t("Save…"),
        &[&group(
            &t(
                "The file holds all settings, with the passwords in it. You need this password to restore it, in the interface of the router.",
            ),
            &[password.upcast_ref(), again.upcast_ref()],
        )],
    );
    let field = password.clone();
    form.open(app, move |app, form| {
        let secret = password.text().to_string();
        if secret.is_empty() {
            form.complain(&t("Enter a password"));
            return;
        }
        if secret != again.text() {
            form.complain(&t("The passwords differ"));
            return;
        }
        let today = chrono::Local::now().format("%Y-%m-%d");
        let chooser = gtk::FileDialog::builder()
            .title(t("Back Up Settings"))
            .initial_name(format!("Fritzbox {today}.export"))
            .build();
        // First the place: the router offers the file for seconds only.
        chooser.save(app.window().as_ref(), gio::Cancellable::NONE, {
            let app = app.clone();
            move |file| {
                if let Some(path) = file.ok().and_then(|f| f.path()) {
                    save_backup(&app, form, secret, path);
                }
            }
        });
    });
    field.grab_focus();
}

fn save_backup(app: &Rc<App>, form: Rc<Form>, secret: String, path: std::path::PathBuf) {
    form.busy(true);
    app.request_full(
        move |router| async move {
            let data = router.backup(&secret).await?;
            write_private(&path, data.as_bytes())?;
            Ok(())
        },
        move |app, result| form.done(app, result, &t("Settings backed up")),
    );
}

/// Only for the user's own eyes. A file from before stays until the new one
/// is complete.
fn write_private(path: &std::path::Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut name = path.file_name().unwrap_or_default().to_owned();
    name.push(".part");
    let part = path.with_file_name(name);
    let result = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&part)
        .and_then(|mut file| {
            file.write_all(data)?;
            file.sync_all()
        })
        .and_then(|()| std::fs::rename(&part, path));
    if result.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    result
}

/// For the test, which has no file dialog.
#[cfg(debug_assertions)]
pub fn backup_to(app: &Rc<App>, secret: String, path: String) {
    app.request_full(
        move |router| async move {
            let data = router.backup(&secret).await?;
            Ok(write_private(path.as_ref(), data.as_bytes())?)
        },
        |app, result| match result {
            Ok(()) => app.toast(&t("Settings backed up")),
            Err(e) => app.toast(&text::error(&e)),
        },
    );
}

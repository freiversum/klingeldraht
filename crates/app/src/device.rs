//! The page of one device: its connection and its access to the internet.

use std::cell::{Cell, RefCell};
use std::future::Future;
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gtk::{gio, glib};
use klingeldraht_core::family::{self, Device, Kind, Profile, Times};
use klingeldraht_core::hosts::{self, Host};
use klingeldraht_core::{Error, Router};

use crate::app::{App, State};
use crate::text::{self, fill, t};
use crate::{devices, rows};

/// What only this page asks for.
struct Details {
    /// `None` if the router has no parental controls for it.
    device: Option<Device>,
    wakes: Option<bool>,
    has_page: bool,
}

pub struct Page {
    pub page: adw::NavigationPage,
    mac: String,
    /// Values are being filled in, not changed by the user.
    filling: Cell<bool>,
    /// A change is on its way, old answers would undo it.
    busy: Cell<bool>,
    turn: Cell<u32>,
    host: RefCell<Option<Host>>,
    profiles: RefCell<Vec<Profile>>,
    profile: RefCell<String>,
    menu: gio::Menu,
    connection: adw::ActionRow,
    icon: gtk::Image,
    speed: gtk::Label,
    wake: gtk::Button,
    signal: adw::ActionRow,
    strength: gtk::Label,
    internet: adw::PreferencesGroup,
    allow: adw::SwitchRow,
    choice: adw::ComboRow,
    time: adw::PreferencesRow,
    bar: gtk::ProgressBar,
    today: gtk::Label,
    more: gtk::Button,
    ip: adw::ActionRow,
    web: adw::ActionRow,
    wakes: adw::SwitchRow,
}

fn suffix_label() -> gtk::Label {
    gtk::Label::builder()
        .css_classes(["dimmed", "numeric"])
        .build()
}

/// Those that come with the router have no name of their own.
fn profile_name(profile: &Profile) -> String {
    match profile.kind {
        _ if !profile.name.is_empty() => profile.name.clone(),
        Kind::Standard => t("Standard"),
        Kind::Guest => t("Guests"),
        Kind::Unrestricted => t("Unrestricted"),
        Kind::Personal => t("Without a name"),
    }
}

fn clock(time: Duration) -> String {
    let minutes = time.as_secs() / 60;
    format!("{}:{:02}", minutes / 60, minutes % 60)
}

fn today(times: &Times) -> String {
    let used = clock(times.used);
    let mut parts = vec![match times.budget {
        // TRANSLATORS: time used and time allowed, like 1:24 of 2:00 hours
        Some(budget) => fill(&fill(&t("{} of {} hours"), &used), &clock(budget)),
        None => fill(&t("{} hours"), &used),
    }];
    if times.shared {
        parts.push(t("shared by all devices of the profile"));
    }
    if !times.extra.is_zero() {
        parts.push(fill(
            &t("{} more minutes running"),
            &(times.extra.as_secs() / 60).to_string(),
        ));
    }
    if times.waiting > 0 {
        parts.push(fill(
            &t("{} more minutes waiting"),
            &(times.waiting * 45).to_string(),
        ));
    }
    rows::join(&parts)
}

impl Page {
    pub fn open(app: &Rc<App>, mac: &str) -> Rc<Self> {
        let icon = gtk::Image::new();
        let connection = adw::ActionRow::new();
        connection.add_prefix(&icon);
        let speed = suffix_label();
        connection.add_suffix(&speed);
        let wake = gtk::Button::builder()
            .label(t("Wake"))
            .valign(gtk::Align::Center)
            .action_name("app.wake")
            .action_target(&(mac, mac).to_variant())
            .build();
        connection.add_suffix(&wake);
        let signal = adw::ActionRow::builder().title(t("Signal")).build();
        let strength = suffix_label();
        signal.add_suffix(&strength);
        let state = adw::PreferencesGroup::new();
        state.add(&connection);
        state.add(&signal);

        let internet = adw::PreferencesGroup::builder()
            .title(t("Internet Access"))
            .build();
        let allow = adw::SwitchRow::builder()
            .title(t("Allow Internet"))
            .subtitle(t("Off blocks at once, the home network stays reachable"))
            .build();
        let choice = adw::ComboRow::builder()
            .title(t("Access Profile"))
            .visible(false)
            .build();
        let (time, bar, today, more) = time_row();
        internet.add(&allow);
        internet.add(&choice);
        internet.add(&time);
        let edit = adw::ActionRow::builder()
            .title(t("Edit Profiles"))
            .subtitle(t("Times and filters are set on the router"))
            .build();
        edit.add_suffix(&rows::router_button("internet/filter/profiles"));
        internet.add(&edit);

        let ip = rows::property(&t("IPv4 Address"), "");
        let web = adw::ActionRow::builder()
            .title(t("Open Web Interface"))
            .activatable(true)
            .visible(false)
            .build();
        web.add_suffix(&gtk::Image::from_icon_name("adw-external-link-symbolic"));
        let wakes = adw::SwitchRow::builder()
            .title(t("Wake on Access"))
            .subtitle(t("The router wakes the device when someone talks to it"))
            .visible(false)
            .build();
        let about = adw::PreferencesGroup::builder().title(t("Device")).build();
        about.add(&ip);
        about.add(&rows::property(&t("MAC Address"), mac));
        about.add(&web);
        about.add(&wakes);

        let content = adw::PreferencesPage::new();
        content.add(&state);
        content.add(&internet);
        content.add(&about);
        let menu = gio::Menu::new();
        let header = adw::HeaderBar::new();
        header.pack_end(&rows::menu_button(&menu));
        let view = adw::ToolbarView::new();
        view.add_top_bar(&header);
        view.set_content(Some(&content));
        let this = Rc::new(Self {
            page: adw::NavigationPage::new(&view, &t("Device")),
            mac: mac.to_owned(),
            filling: Cell::new(false),
            busy: Cell::new(false),
            turn: Cell::new(0),
            host: RefCell::default(),
            profiles: RefCell::default(),
            profile: RefCell::default(),
            menu,
            connection,
            icon,
            speed,
            wake,
            signal,
            strength,
            internet,
            allow,
            choice,
            time,
            bar,
            today,
            more,
            ip,
            web,
            wakes,
        });
        this.connect(app);
        this.update(&app.state.borrow());
        this.load(app);
        this
    }

    fn connect(self: &Rc<Self>, app: &Rc<App>) {
        // The widgets hold these, so they must not hold the page.
        let on = |run: fn(&Rc<Self>, &Rc<App>)| {
            let (this, app) = (Rc::downgrade(self), app.clone());
            move || {
                if let Some(this) = this.upgrade()
                    && !this.filling.get()
                {
                    run(&this, &app);
                }
            }
        };
        let run = on(Self::switch_internet);
        self.allow.connect_active_notify(move |_| run());
        let run = on(Self::pick_profile);
        self.choice.connect_selected_notify(move |_| run());
        let run = on(Self::add_time);
        self.more.connect_clicked(move |_| run());
        let run = on(Self::switch_wakes);
        self.wakes.connect_active_notify(move |_| run());
        let run = on(|this, app| {
            if let Some(ip) = this.host.borrow().as_ref().and_then(|h| h.ip.clone()) {
                app.open_address(&format!("http://{ip}/"));
            }
        });
        self.web.connect_activated(move |_| run());
    }

    /// What the list of all devices says.
    pub fn update(&self, state: &State) {
        let list = state.home.as_ref().map(|h| &h.hosts[..]);
        let host = list.and_then(|l| hosts::find(l, &self.mac));
        let Some(host) = host else {
            self.connection.set_title(&if list.is_some() {
                t("No longer known to the router")
            } else {
                t("Loading…")
            });
            self.icon.set_icon_name(Some("computer-symbolic"));
            self.speed.set_visible(false);
            self.wake.set_visible(false);
            self.signal.set_visible(false);
            self.internet.set_visible(false);
            self.ip.set_visible(false);
            return;
        };
        self.page.set_title(&host.name);
        self.icon.set_icon_name(Some(devices::icon(host)));
        self.connection.set_title(&if host.active {
            t("Connected")
        } else {
            t("Offline")
        });
        let mut details: Vec<String> = devices::link(host).into_iter().collect();
        if let Some(name) = &host.via {
            details.push(fill(&t("via {}"), name));
        }
        self.connection.set_subtitle(&rows::join(&details));
        let speed = devices::speed(host);
        self.speed.set_visible(speed.is_some());
        self.speed.set_label(&speed.unwrap_or_default());
        self.wake.set_visible(!host.active);
        self.wake
            .set_action_target_value(Some(&(self.mac.as_str(), host.name.as_str()).to_variant()));
        self.signal.set_visible(host.radio.is_some());
        if let Some(radio) = host.radio {
            self.strength.set_label(&format!("{}\u{a0}%", radio.signal));
        }
        self.ip.set_visible(host.ip.is_some());
        if let Some(ip) = &host.ip {
            self.ip.set_subtitle(ip);
        }
        let internet = host.internet.as_ref().filter(|_| host.ip.is_some());
        self.internet
            .set_visible(internet.is_some_and(|i| i.editable));
        if let Some(internet) = internet
            && !self.busy.get()
        {
            self.fill(|| self.allow.set_active(!internet.blocked));
        }
        let changed = self.host.borrow().as_ref().map(|h| &h.name) != Some(&host.name);
        if changed || self.menu.n_items() == 0 {
            self.menu.remove_all();
            self.menu.append_item(&rows::item(
                &t("Rename…"),
                "app.rename-device",
                &(self.mac.as_str(), host.name.as_str()).to_variant(),
            ));
            if internet.is_some() {
                self.menu
                    .append(Some(&t("Create Ticket…")), Some("app.ticket"));
            }
            rows::add_keys(&self.menu);
        }
        self.host.replace(Some(host.clone()));
    }

    fn fill(&self, run: impl FnOnce()) {
        self.filling.set(true);
        run();
        self.filling.set(false);
    }

    /// Asks for what the list does not have.
    pub fn load(self: &Rc<Self>, app: &Rc<App>) {
        let turn = self.turn.get() + 1;
        self.turn.set(turn);
        let (this, mac, host) = (
            Rc::downgrade(self),
            self.mac.clone(),
            self.host.borrow().clone(),
        );
        app.request(
            move |router| async move {
                let has_page = async {
                    match &host {
                        Some(host) => family::has_page(host).await,
                        None => false,
                    }
                };
                let (device, wakes, has_page) =
                    tokio::join!(router.device(&mac), router.wakes_on_access(&mac), has_page);
                Ok(Details {
                    device: device.ok(),
                    wakes: wakes.ok(),
                    has_page,
                })
            },
            move |_, details| {
                let Some(this) = this.upgrade() else {
                    return;
                };
                if let Ok(details) = details
                    && this.turn.get() == turn
                    && !this.busy.get()
                {
                    this.show(details);
                }
            },
        );
    }

    fn show(&self, details: Details) {
        self.web.set_visible(details.has_page);
        self.wakes.set_visible(details.wakes.is_some());
        self.fill(|| self.wakes.set_active(details.wakes == Some(true)));
        self.choice.set_visible(details.device.is_some());
        self.time.set_visible(false);
        let Some(mut device) = details.device else {
            return;
        };
        // Only the router puts devices into the one for guests.
        device
            .profiles
            .retain(|p| p.kind != Kind::Guest || p.id == device.profile);
        let at = device.profiles.iter().position(|p| p.id == device.profile);
        self.fill(|| {
            if *self.profiles.borrow() != device.profiles {
                let names: Vec<_> = device.profiles.iter().map(profile_name).collect();
                self.choice.set_model(Some(&gtk::StringList::new(
                    &names.iter().map(String::as_str).collect::<Vec<_>>(),
                )));
            }
            self.choice
                .set_selected(at.map_or(gtk::INVALID_LIST_POSITION, |at| at as u32));
        });
        self.time
            .set_visible(at.is_some_and(|at| device.profiles[at].limited));
        self.today.set_label(&today(&device.times));
        self.bar.set_visible(device.times.budget.is_some());
        if let Some(budget) = device.times.budget {
            self.bar
                .set_fraction((device.times.used.as_secs_f64() / budget.as_secs_f64()).min(1.0));
        }
        self.profiles.replace(device.profiles);
        self.profile.replace(device.profile);
    }

    /// A row that is just changing does not take another value.
    fn later(self: &Rc<Self>, run: fn(&Self)) {
        let this = Rc::downgrade(self);
        glib::idle_add_local_once(move || {
            if let Some(this) = this.upgrade() {
                run(&this);
            }
        });
    }

    fn own(&self) -> bool {
        self.host.borrow().as_ref().is_some_and(|h| h.own)
    }

    fn switch_internet(self: &Rc<Self>, app: &Rc<App>) {
        let on = self.allow.is_active();
        if on || !self.own() {
            self.set_internet(app, on);
            return;
        }
        self.later(|this| this.fill(|| this.allow.set_active(true)));
        let (this, weak) = (Rc::downgrade(self), Rc::downgrade(app));
        app.ask(
            &t("Block This Computer?"),
            &t("This is the computer you are using. It has no internet until you allow it here again."),
            Some((&t("Block"), adw::ResponseAppearance::Destructive)),
            move || {
                if let (Some(this), Some(app)) = (this.upgrade(), weak.upgrade()) {
                    this.fill(|| this.allow.set_active(false));
                    this.set_internet(&app, false);
                }
            },
        );
    }

    fn set_internet(self: &Rc<Self>, app: &Rc<App>, on: bool) {
        let mac = self.mac.clone();
        self.change(
            app,
            if on {
                t("Internet allowed")
            } else {
                t("Internet blocked")
            },
            move |router| async move { router.block_internet(&mac, !on).await },
            move |state, mac| set_blocked(state, mac, !on),
        );
    }

    fn pick_profile(self: &Rc<Self>, app: &Rc<App>) {
        let chosen = self
            .profiles
            .borrow()
            .get(self.choice.selected() as usize)
            .map(|p| p.id.clone());
        let Some(id) = chosen.filter(|id| *id != *self.profile.borrow()) else {
            return;
        };
        if !self.own() {
            self.set_profile(app, id);
            return;
        }
        self.later(|this| this.restore_profile());
        let (this, weak) = (Rc::downgrade(self), Rc::downgrade(app));
        app.ask(
            &t("Change the Profile of This Computer?"),
            &t("This is the computer you are using. Another profile can limit its internet access."),
            Some((&t("Change"), adw::ResponseAppearance::Suggested)),
            move || {
                if let (Some(this), Some(app)) = (this.upgrade(), weak.upgrade()) {
                    this.set_profile(&app, id.clone());
                }
            },
        );
    }

    fn restore_profile(&self) {
        let profiles = self.profiles.borrow();
        let at = profiles.iter().position(|p| p.id == *self.profile.borrow());
        self.fill(|| {
            self.choice
                .set_selected(at.map_or(gtk::INVALID_LIST_POSITION, |at| at as u32));
        });
    }

    fn set_profile(self: &Rc<Self>, app: &Rc<App>, id: String) {
        let mac = self.mac.clone();
        self.change(
            app,
            t("Profile changed"),
            move |router| async move { router.set_profile(&mac, &id).await },
            |_, _| {},
        );
    }

    fn add_time(self: &Rc<Self>, app: &Rc<App>) {
        let mac = self.mac.clone();
        self.change(
            app,
            t("45 more minutes added"),
            move |router| async move { router.add_time(&mac).await },
            |_, _| {},
        );
    }

    fn switch_wakes(self: &Rc<Self>, app: &Rc<App>) {
        let (mac, on) = (self.mac.clone(), self.wakes.is_active());
        self.change(
            app,
            if on {
                t("The router wakes the device")
            } else {
                t("The router lets the device sleep")
            },
            move |router| async move { router.set_wakes_on_access(&mac, on).await },
            |_, _| {},
        );
    }

    /// One change at a time. Whatever comes of it, the page shows what the
    /// router says afterwards.
    fn change<F, W>(
        self: &Rc<Self>,
        app: &Rc<App>,
        success: String,
        work: W,
        adopt: impl FnOnce(&mut State, &str) + 'static,
    ) where
        F: Future<Output = Result<(), Error>> + Send,
        W: FnOnce(Router) -> F + Send + 'static,
    {
        self.set_busy(true);
        let this = self.clone();
        app.request(work, move |app, result| {
            this.set_busy(false);
            match result {
                Ok(()) => {
                    adopt(&mut app.state.borrow_mut(), &this.mac);
                    app.toast(&success);
                }
                Err(e) => app.toast(&error(&e)),
            }
            this.restore_profile();
            this.update(&app.state.borrow());
            // Reads this page again as well.
            app.load_home();
        });
    }

    fn set_busy(&self, busy: bool) {
        self.busy.set(busy);
        self.internet.set_sensitive(!busy);
        self.wakes.set_sensitive(!busy);
    }
}

/// So the list is right before it is read again.
pub fn set_blocked(state: &mut State, mac: &str, blocked: bool) {
    let internet = state
        .home
        .iter_mut()
        .flat_map(|h| &mut h.hosts)
        .filter(|h| h.mac.as_deref() == Some(mac))
        .find_map(|h| h.internet.as_mut());
    if let Some(internet) = internet {
        internet.blocked = blocked;
        internet.granted = None;
    }
}

pub fn error(error: &Error) -> String {
    match error {
        Error::Router { code: 880 } => t("The router does not allow this for this device"),
        Error::Router { code: 501 } => {
            t("The router has no parental controls while it works as a bridge")
        }
        Error::Changed => t("The device has another address now. Try again."),
        e => text::error(e),
    }
}

fn time_row() -> (
    adw::PreferencesRow,
    gtk::ProgressBar,
    gtk::Label,
    gtk::Button,
) {
    let bar = gtk::ProgressBar::new();
    let today = gtk::Label::builder()
        .xalign(0.0)
        .wrap(true)
        .css_classes(["dimmed", "caption", "numeric"])
        .build();
    let texts = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(3)
        .hexpand(true)
        .valign(gtk::Align::Center)
        .build();
    texts.append(
        &gtk::Label::builder()
            .label(t("Online Today"))
            .xalign(0.0)
            .build(),
    );
    texts.append(&today);
    let more = gtk::Button::builder()
        .label(t("45 More Minutes"))
        .valign(gtk::Align::Center)
        .build();
    let top = gtk::Box::builder().spacing(12).build();
    top.append(&texts);
    top.append(&more);
    // Below both, or it would be too wide for a narrow window.
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .margin_top(12)
        .margin_bottom(12)
        .margin_start(12)
        .margin_end(12)
        .build();
    content.append(&top);
    content.append(&bar);
    let row = adw::PreferencesRow::builder()
        .title(t("Online Today"))
        .activatable(false)
        .child(&content)
        .visible(false)
        .build();
    (row, bar, today, more)
}

/// A code for more time, to pass on.
pub fn ticket(app: &Rc<App>) {
    app.request(
        |router| async move { router.ticket().await },
        |app, code| match code {
            Ok(Some(code)) => show_ticket(app, &code),
            Ok(None) => offer_discard(app),
            Err(e) => app.toast(&error(&e)),
        },
    );
}

fn show_ticket(app: &Rc<App>, code: &str) {
    let label = gtk::Label::builder()
        .label(
            // In two halves, that is easier to pass on.
            code.split_at_checked(3)
                .map_or_else(|| code.to_owned(), |(a, b)| format!("{a}\u{a0}{b}")),
        )
        .css_classes(["title-1", "numeric"])
        .build();
    let dialog = adw::AlertDialog::builder()
        .heading(t("Ticket"))
        .body(t(
            "The code gives 45 more minutes. It works once and is entered on the page that shows up in the browser when the time is over.",
        ))
        .extra_child(&label)
        .close_response("close")
        .default_response("copy")
        .build();
    dialog.add_responses(&[("close", &t("Close")), ("copy", &t("Copy"))]);
    dialog.set_response_appearance("copy", adw::ResponseAppearance::Suggested);
    let (weak, code) = (Rc::downgrade(app), code.to_owned());
    dialog.connect_response(Some("copy"), move |_, _| {
        if let Some(app) = weak.upgrade() {
            app.copy(&code, t("Copied"));
        }
    });
    app.present(dialog.upcast_ref());
}

fn offer_discard(app: &Rc<App>) {
    let weak = Rc::downgrade(app);
    app.ask(
        &t("Discard All Tickets?"),
        &t("All tickets are handed out. Discarding makes every one invalid that has not been used yet, and creates a new one."),
        Some((&t("Discard"), adw::ResponseAppearance::Destructive)),
        move || {
            let Some(app) = weak.upgrade() else {
                return;
            };
            app.request(
                |router| async move { router.discard_tickets().await },
                |app, result| match result {
                    Ok(()) => ticket(app),
                    Err(e) => app.toast(&error(&e)),
                },
            );
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn time_today() {
        let mut times = Times {
            used: Duration::from_secs(5040),
            budget: Some(Duration::from_secs(7200)),
            ..Times::default()
        };
        assert_eq!(today(&times).replace('\u{a0}', " "), "1:24 of 2:00 hours");
        times.budget = None;
        times.extra = Duration::from_secs(45 * 60);
        times.waiting = 2;
        assert_eq!(
            today(&times).replace('\u{a0}', " "),
            "1:24 hours · 45 more minutes running · 90 more minutes waiting"
        );
    }
}

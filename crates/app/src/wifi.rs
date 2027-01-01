//! The wireless networks: guest access, and QR codes to join.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use klingeldraht_core::wlan::{self, Band, Network, Wps};

use crate::app::{App, State};
use crate::columns::Columns;
use crate::pane::Pane;
use crate::rows;
use crate::text::{self, fill, t};

/// The switch for the guest access, on two pages.
pub struct Guest {
    pub row: adw::SwitchRow,
    updating: Rc<Cell<bool>>,
}

impl Guest {
    pub fn new(app: &Rc<App>) -> Self {
        let row = adw::SwitchRow::builder()
            .title(t("Guest Access"))
            .visible(false)
            .use_markup(false)
            .build();
        row.add_prefix(&gtk::Image::from_icon_name(
            "network-wireless-hotspot-symbolic",
        ));
        let updating = Rc::new(Cell::new(false));
        row.connect_active_notify({
            let (app, updating) = (app.clone(), updating.clone());
            move |row| {
                if !updating.get() {
                    row.set_sensitive(false);
                    app.switch_guests(row.is_active());
                }
            }
        });
        Self { row, updating }
    }

    pub fn update(&self, state: &State) {
        let guest = state
            .home
            .as_ref()
            .and_then(|h| h.networks.iter().find(|n| n.guest));
        self.row.set_visible(guest.is_some());
        if let Some(guest) = guest {
            self.updating.set(true);
            let count = state.home.as_ref().map_or(0, |h| {
                h.hosts.iter().filter(|h| h.guest && h.active).count()
            });
            let mut details = vec![guest.ssid.clone()];
            if guest.enabled && count > 0 {
                details.push(fill(&t("{} connected"), &count.to_string()));
            }
            self.row.set_subtitle(&rows::join(&details));
            self.row.set_active(guest.enabled);
            self.row.set_sensitive(!state.switching);
            self.updating.set(false);
        }
    }
}

pub struct Wifi {
    pub view: adw::ToolbarView,
    app: Rc<App>,
    guest: Guest,
    guest_group: adw::PreferencesGroup,
    guest_code: adw::ActionRow,
    own: adw::PreferencesGroup,
    join: adw::PreferencesGroup,
    pane: Pane,
    rows: RefCell<Vec<adw::ActionRow>>,
    shown: RefCell<Option<Vec<Network>>>,
}

impl Wifi {
    pub fn new(app: &Rc<App>) -> Self {
        let guest = Guest::new(app);
        let guest_code = adw::ActionRow::builder()
            .title(t("Show QR Code"))
            .subtitle(t("Guests scan it with the camera"))
            .activatable(true)
            .build();
        guest_code.add_prefix(&gtk::Image::from_icon_name("camera-photo-symbolic"));
        guest_code.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
        guest_code.connect_activated({
            let app = app.clone();
            move |_| show_guest_code(&app)
        });
        let guest_group = adw::PreferencesGroup::builder()
            .title(t("Guests"))
            .description(t(
                "Guests get to the internet, but not to the devices in your home network",
            ))
            .visible(false)
            .build();
        guest_group.add(&guest.row);
        guest_group.add(&guest_code);
        let own = adw::PreferencesGroup::builder()
            .title(t("Home Network"))
            .build();
        let button = adw::ActionRow::builder()
            .title(t("Connect a Device With WPS"))
            .subtitle(t("At the press of a button, without the password"))
            .activatable(true)
            .action_name("app.join-by-button")
            .build();
        button.add_prefix(&gtk::Image::from_icon_name("list-add-symbolic"));
        button.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
        let join = adw::PreferencesGroup::builder().visible(false).build();
        join.add(&button);
        let content = Columns::new();
        content.add(&guest_group);
        content.add(&own);
        content.add(&join);
        let view = adw::ToolbarView::new();
        view.add_top_bar(&adw::HeaderBar::new());
        let pane = Pane::new(&content.view);
        view.set_content(Some(&pane.view));
        pane.loading();
        Self {
            view,
            app: app.clone(),
            guest,
            guest_group,
            guest_code,
            own,
            join,
            pane,
            rows: RefCell::default(),
            shown: RefCell::default(),
        }
    }

    fn show(&self, rows: Vec<adw::ActionRow>) {
        for row in self.rows.take() {
            self.own.remove(&row);
        }
        for row in &rows {
            self.own.add(row);
        }
        self.rows.replace(rows);
    }

    pub fn update(&self, state: &State) {
        self.guest.update(state);
        let networks = state.home.as_ref().map(|h| &h.networks);
        let guest = networks.and_then(|n| n.iter().find(|n| n.guest));
        self.guest_group.set_visible(guest.is_some());
        self.join
            .set_visible(networks.is_some_and(|n| n.iter().any(|n| !n.guest && n.enabled)));
        self.guest_code
            .set_visible(guest.is_some_and(|g| g.enabled));
        let Some(networks) = networks else {
            if state.home_failed {
                self.pane.empty(
                    "network-wireless-disabled-symbolic",
                    &t("No Networks"),
                    &t("The router does not show its networks"),
                    Some(&rows::retry_button()),
                );
            }
            return;
        };
        if self.shown.borrow().as_ref() == Some(networks) {
            return;
        }
        self.shown.replace(Some(networks.clone()));
        let own: Vec<_> = networks.iter().filter(|n| !n.guest).collect();
        let mut names: Vec<&str> = Vec::new();
        for network in &own {
            if !names.contains(&network.ssid.as_str()) {
                names.push(&network.ssid);
            }
        }
        let rows: Vec<_> = names
            .iter()
            .map(|name| {
                let same: Vec<_> = own.iter().filter(|n| n.ssid == *name).collect();
                self.row(name, &same)
            })
            .collect();
        self.own.set_visible(!rows.is_empty());
        if networks.is_empty() {
            self.pane.empty(
                "network-wireless-disabled-symbolic",
                &t("No Wi-Fi"),
                &t("This router has no Wi-Fi"),
                None,
            );
        } else {
            self.pane.content();
        }
        self.show(rows);
    }

    /// One row for all bands with the same name.
    fn row(&self, name: &str, networks: &[&&Network]) -> adw::ActionRow {
        let bands: Vec<_> = networks
            .iter()
            .filter(|n| n.enabled)
            .filter_map(|n| band(n.band))
            .collect();
        let on = networks.iter().find(|n| n.enabled);
        let row = adw::ActionRow::builder()
            .title(name)
            .subtitle(match on {
                Some(_) => rows::join(&bands),
                None => t("Switched off"),
            })
            .use_markup(false)
            .build();
        row.add_prefix(&gtk::Image::from_icon_name(if on.is_some() {
            "network-wireless-symbolic"
        } else {
            "network-wireless-disabled-symbolic"
        }));
        if let Some(network) = on {
            let button = gtk::Button::builder()
                .label(t("QR Code"))
                .valign(gtk::Align::Center)
                .build();
            let (app, network) = (self.app.clone(), (**network).clone());
            button.connect_clicked(move |_| show_code(&app, network.clone()));
            row.add_suffix(&button);
        }
        row
    }
}

/// WPS: the router lets one device in after the press of a button on both.
pub fn join_by_button(app: &Rc<App>) {
    app.request(
        |router| async move { router.wps().await },
        |app, wps| match wps {
            Ok(Wps::Off) => {
                let this = app.clone();
                app.offer(
                    &t("WPS Is Off"),
                    &t("The router can switch it on. It then stays on, and every start still needs a press of a button."),
                    &t("Switch On"),
                    move || start_wps(&this, true),
                );
            }
            Ok(_) => start_wps(app, false),
            Err(e) => app.toast(&text::error(&e)),
        },
    );
}

fn start_wps(app: &Rc<App>, enable: bool) {
    let status = adw::StatusPage::builder()
        .title(t("Press the Button on the Device"))
        .description(t(
            "It is called WPS or has two arrows in a circle. The router waits for two minutes.",
        ))
        .build();
    status.set_paintable(Some(&adw::SpinnerPaintable::new(Some(&status))));
    let view = adw::ToolbarView::new();
    view.add_top_bar(&adw::HeaderBar::new());
    view.set_content(Some(&status));
    let dialog = adw::Dialog::builder()
        .title(t("Connect a Device"))
        .content_width(400)
        // Fixed, the texts at the end need more room than the first ones.
        .content_height(400)
        .child(&view)
        .build();
    let waiting = Rc::new(Cell::new(true));
    dialog.connect_closed({
        let (app, waiting) = (app.clone(), waiting.clone());
        move |_| {
            // Nobody waits any more, so nobody shall get in.
            if waiting.replace(false) {
                app.request(
                    |router| async move { router.start_wps(false).await },
                    |app, result| {
                        if let Err(e) = result {
                            app.toast(&text::error(&e));
                        }
                    },
                );
            }
        }
    });
    app.present(&dialog);
    app.request(
        move |router| async move {
            if enable {
                router.enable_wps().await?;
            }
            router.join_by_button().await
        },
        move |app, result| {
            // Closed meanwhile.
            if !waiting.replace(false) {
                return;
            }
            let (icon, title, description) = match result {
                Ok(Wps::Joined) => {
                    app.load_home();
                    (
                        "object-select-symbolic",
                        t("Device Connected"),
                        String::new(),
                    )
                }
                Ok(Wps::TimedOut) => (
                    "dialog-warning-symbolic",
                    t("No Device Found"),
                    t("Nobody pressed the button in time"),
                ),
                Ok(_) => (
                    "dialog-warning-symbolic",
                    t("Not Connected"),
                    t("The router ended the attempt. Networks with WPA3 alone do not allow WPS."),
                ),
                Err(e) => (
                    "dialog-warning-symbolic",
                    t("Not Connected"),
                    text::error(&e),
                ),
            };
            status.set_paintable(gtk::gdk::Paintable::NONE);
            status.set_icon_name(Some(icon));
            status.set_title(&title);
            status.set_description(Some(&description));
        },
    );
}

pub fn show_guest_code(app: &Rc<App>) {
    let guest = app
        .state
        .borrow()
        .home
        .as_ref()
        .and_then(|h| h.networks.iter().find(|n| n.guest).cloned());
    if let Some(guest) = guest {
        show_code(app, guest);
    }
}

/// Fetches the password only now, it is kept nowhere.
fn show_code(app: &Rc<App>, network: Network) {
    let shown = network.clone();
    app.request(
        move |router| async move { router.network_password(&network).await },
        move |app, password| match password {
            Ok(password) => app.present(&dialog(&shown, password)),
            Err(e) => app.toast(&text::error(&e)),
        },
    );
}

fn dialog(network: &Network, password: Option<String>) -> adw::Dialog {
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(18)
        .margin_top(6)
        .margin_bottom(24)
        .margin_start(24)
        .margin_end(24)
        .build();
    if let Some(code) = code(&wlan::join_code(&network.ssid, password.as_deref())) {
        content.append(&code);
    }
    content.append(
        &gtk::Label::builder()
            .label(t("Scan it with the camera of a phone to join"))
            .wrap(true)
            .justify(gtk::Justification::Center)
            .build(),
    );
    let list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["boxed-list"])
        .build();
    list.append(&rows::property(&t("Network"), &network.ssid));
    if let Some(password) = &password {
        list.append(&rows::secret(&t("Password"), password));
    }
    content.append(&list);
    let view = adw::ToolbarView::new();
    view.add_top_bar(&adw::HeaderBar::new());
    view.set_content(Some(
        &gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .child(&content)
            .build(),
    ));
    adw::Dialog::builder()
        .title(t("Join the Wi-Fi"))
        .content_width(340)
        .child(&view)
        .build()
}

/// Black on white in the dark style as well, or cameras fail to read it.
fn code(text: &str) -> Option<gtk::DrawingArea> {
    const QUIET: usize = 4;
    let code = qrcode::QrCode::new(text).ok()?;
    let width = code.width();
    let dark: Vec<bool> = code
        .into_colors()
        .into_iter()
        .map(|c| c == qrcode::Color::Dark)
        .collect();
    let all = width + 2 * QUIET;
    // Whole pixels for each module keep the edges sharp.
    let module = (240 / all).max(4);
    let size = (all * module) as i32;
    let area = gtk::DrawingArea::builder()
        .content_width(size)
        .content_height(size)
        .halign(gtk::Align::Center)
        .accessible_role(gtk::AccessibleRole::Img)
        .build();
    area.update_property(&[gtk::accessible::Property::Label(&t("QR Code"))]);
    area.set_draw_func(move |_, cairo, _, _| {
        cairo.set_source_rgb(1.0, 1.0, 1.0);
        let _ = cairo.paint();
        cairo.set_source_rgb(0.0, 0.0, 0.0);
        for (i, _) in dark.iter().enumerate().filter(|(_, d)| **d) {
            let at = |n: usize| ((n + QUIET) * module) as f64;
            cairo.rectangle(at(i % width), at(i / width), module as f64, module as f64);
        }
        let _ = cairo.fill();
    });
    Some(area)
}

pub fn band(band: Band) -> Option<String> {
    match band {
        Band::Ghz2 => Some(t("2.4 GHz")),
        Band::Ghz5 => Some(t("5 GHz")),
        Band::Ghz6 => Some(t("6 GHz")),
        Band::Unknown => None,
    }
}

//! The overview: state of the call notification, latest calls and messages.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use klingeldraht_core::service::{self, Monitor};

use crate::app::{App, State};
use crate::columns::Columns;
use crate::talks::Talks;
use crate::text::{self, fill, t};
use crate::wifi::Guest;
use crate::{internet, messages, rows, setup, shell};

const LATEST: usize = 5;

pub struct Home {
    pub view: adw::ToolbarView,
    banner: adw::Banner,
    router: adw::ActionRow,
    monitor: adw::ActionRow,
    guest: Guest,
    internet: adw::ActionRow,
    devices: adw::ActionRow,
    talks: Talks,
    calls: List,
    messages: List,
}

impl Home {
    pub fn new(app: &Rc<App>) -> Self {
        let banner = adw::Banner::new("");
        banner.connect_button_clicked({
            let app = app.clone();
            move |_| {
                if app.state.borrow().error.is_some() {
                    app.set_up();
                } else {
                    app.push(&setup::monitor(&app, false));
                }
            }
        });

        let router = adw::ActionRow::builder().title(t("Router")).build();
        router.add_prefix(&gtk::Image::from_icon_name("network-wired-symbolic"));
        router.set_use_markup(false);
        let monitor = adw::ActionRow::builder()
            .title(t("Call Notifications"))
            .build();
        monitor.add_prefix(&gtk::Image::from_icon_name("call-incoming-symbolic"));
        let status = adw::PreferencesGroup::builder()
            .title("Klingeldraht")
            .build();
        status.add(&router);
        status.add(&monitor);

        let calls = List::new(app, &t("Latest Calls"), shell::CALLS);
        let messages = List::new(app, &t("Answering Machine"), shell::MESSAGES);
        let content = Columns::new();
        let guest = Guest::new(app);
        let link = |icon: &str, title: String, position: u32| {
            let row = adw::ActionRow::builder()
                .title(title)
                .subtitle(t("Loading…"))
                .activatable(true)
                .build();
            row.add_prefix(&gtk::Image::from_icon_name(icon));
            row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
            let app = app.clone();
            row.connect_activated(move |_| app.open(position));
            row
        };
        let internet = link(
            "network-transmit-receive-symbolic",
            t("Internet"),
            shell::INTERNET,
        );
        let devices = link("network-workgroup-symbolic", t("Devices"), shell::DEVICES);
        let network = adw::PreferencesGroup::builder()
            .title(t("Home Network"))
            .build();
        network.add(&internet);
        network.add(&devices);
        network.add(&guest.row);
        let talks = Talks::new();
        content.add(&talks.group);
        content.add(&calls.group);
        content.add(&messages.group);
        content.add(&network);
        content.add(&status);

        let view = adw::ToolbarView::new();
        view.add_top_bar(&adw::HeaderBar::new());
        view.add_top_bar(&banner);
        view.set_content(Some(&content.view));
        Self {
            view,
            banner,
            router,
            monitor,
            guest,
            internet,
            devices,
            talks,
            calls,
            messages,
        }
    }

    pub fn update_network(&self, state: &State) {
        self.guest.update(state);
        self.internet.set_subtitle(&match &state.internet {
            Some(i) if i.connected => {
                let mut details = vec![internet::summary(i)];
                if let Some((_, rates)) = state.rates.back() {
                    details.push(format!("↓ {}", text::bits(rates.down * 8)));
                    details.push(format!("↑ {}", text::bits(rates.up * 8)));
                }
                rows::join(&details)
            }
            Some(i) => internet::summary(i),
            None if state.internet_failed => t("Not known"),
            None => t("Loading…"),
        });
        self.devices.set_subtitle(&match &state.home {
            Some(home) => fill(
                &t("{} connected"),
                &home.hosts.iter().filter(|h| h.active).count().to_string(),
            ),
            None if state.home_failed => t("Not known"),
            None => t("Loading…"),
        });
    }

    pub fn update_talks(&self, state: &State) {
        self.talks.update(state);
    }

    pub fn update(&self, state: &State, lists: bool) {
        let model = state.data.as_ref().map(|d| d.model.clone());
        self.router.set_title(&model.unwrap_or_else(|| t("Router")));
        self.router.set_subtitle(&state.host);

        let broken = state.error.as_ref().filter(|e| service::needs_setup(e));
        self.monitor.set_subtitle(&match (broken, state.monitor) {
            (Some(_), _) => t("Paused until the login works again"),
            (_, None) => t("Connecting…"),
            (_, Some(Monitor::Waiting)) => t("Waiting for calls"),
            (_, Some(Monitor::Off)) => t("The call monitor of the router is off"),
            (_, Some(Monitor::Unreachable)) => t("The router cannot be reached"),
        });

        match &state.error {
            Some(e) => {
                self.banner.set_title(&match e {
                    klingeldraht_core::Error::WrongCredentials => {
                        t("The router no longer accepts the login of Klingeldraht")
                    }
                    e => text::error(e),
                });
                self.banner
                    .set_button_label(broken.map(|_| t("Set Up Again")).as_deref());
            }
            None => {
                self.banner.set_title(&t(
                    "Calls are not reported, the call monitor of the router is off",
                ));
                self.banner.set_button_label(Some(&t("Switch On…")));
            }
        }
        self.banner
            .set_revealed(state.error.is_some() || state.monitor == Some(Monitor::Off));

        if !lists {
            return;
        }
        let Some(data) = &state.data else {
            // The banner says why there is nothing.
            self.calls.group.set_visible(state.error.is_none());
            self.calls.show(vec![rows::loading()]);
            self.messages.group.set_visible(false);
            return;
        };
        self.calls.group.set_visible(true);
        let calls: Vec<_> = data
            .calls
            .iter()
            .take(LATEST)
            .map(|c| rows::call_row(c, true, false))
            .collect();
        self.calls.show(if calls.is_empty() {
            vec![rows::placeholder(&t("No calls yet"))]
        } else {
            calls
        });
        let messages: Vec<_> = data
            .messages
            .iter()
            .take(3)
            .map(|m| messages::row(m, false))
            .collect();
        self.messages.group.set_visible(!messages.is_empty());
        self.messages.show(messages);
    }
}

/// The first few of a longer list, with a way to the rest.
struct List {
    group: adw::PreferencesGroup,
    rows: RefCell<Vec<adw::ActionRow>>,
}

impl List {
    fn new(app: &Rc<App>, title: &str, position: u32) -> Self {
        let all = gtk::Button::builder()
            .label(t("Show All"))
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .build();
        let app = app.clone();
        all.connect_clicked(move |_| app.open(position));
        Self {
            group: adw::PreferencesGroup::builder()
                .title(title)
                .header_suffix(&all)
                .build(),
            rows: RefCell::default(),
        }
    }

    fn show(&self, rows: Vec<adw::ActionRow>) {
        for row in self.rows.take() {
            self.group.remove(&row);
        }
        for row in &rows {
            self.group.add(row);
        }
        self.rows.replace(rows);
    }
}

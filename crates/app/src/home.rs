//! The overview: what is new, latest calls, and the state of the home.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use chrono::Local;
use klingeldraht_core::news::Item;
use klingeldraht_core::record::Record;
use klingeldraht_core::service::{self, Monitor};

use crate::app::{App, State};
use crate::columns::Columns;
use crate::config::Telephone;
use crate::news::News;
use crate::talks::Talks;
use crate::text::{self, fill, t};
use crate::wifi::Guest;
use crate::{internet, rows, setup, shell, spam, vpn, wifi};

const LATEST: usize = 5;

pub struct Home {
    app: Rc<App>,
    pub view: adw::ToolbarView,
    banner: adw::Banner,
    router: adw::ActionRow,
    guest: Guest,
    code: gtk::Button,
    vpn: vpn::Switch,
    internet: adw::ActionRow,
    graph: internet::Graph,
    /// Bytes, while that is recorded.
    today: Cell<Option<u64>>,
    devices: adw::ActionRow,
    telephone: Telephone,
    talks: Talks,
    news: Rc<News>,
    calls: List,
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
        let news = News::new();
        let calls = List::new(app, &t("Latest Calls"), shell::CALLS);
        let content = Columns::new();
        // The titles with a button are higher than those without.
        content.even();
        let guest = Guest::new(app);
        let code = gtk::Button::builder()
            .icon_name("camera-photo-symbolic")
            .tooltip_text(t("Show QR Code"))
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .build();
        code.connect_clicked({
            let app = app.clone();
            move |_| wifi::show_guest_code(&app)
        });
        guest.row.add_suffix(&code);
        // Before the switch, so that all switches stand in one line.
        if let Some(suffixes) = code.parent().and_downcast::<gtk::Box>() {
            suffixes.reorder_child_after(&code, gtk::Widget::NONE);
        }
        let vpn = vpn::Switch::new(app);
        let link = |icon: &str, title: String, position: u32| {
            let row = adw::ActionRow::builder()
                .title(title)
                .subtitle(t("Loading…"))
                .activatable(true)
                .use_markup(false)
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
        network.add(&devices);
        network.add(&guest.row);
        network.add(&vpn.row);
        network.add(&router);
        let graph = internet::Graph::new(84);
        let connection = adw::PreferencesGroup::builder()
            .title(t("Internet"))
            .build();
        connection.add(&internet);
        connection.add(&graph.row);
        let telephone = Telephone::new(app);
        let talks = Talks::new();
        content.add(&talks.group);
        content.add(&news.group);
        content.add(&calls.group);
        content.add(&connection);
        content.add(&network);
        content.add(&telephone.group);
        content.break_before(&connection);

        let view = adw::ToolbarView::new();
        let header = adw::HeaderBar::new();
        let button = |icon: &str, tip: String, action: &str| {
            gtk::Button::builder()
                .icon_name(icon)
                .tooltip_text(tip)
                .action_name(action)
                .build()
        };
        header.pack_start(&button(
            "call-start-symbolic",
            t("Dial Number…"),
            "app.dial-number",
        ));
        header.pack_end(&button(
            "document-send-symbolic",
            t("Send Fax…"),
            "app.new-fax",
        ));
        view.add_top_bar(&header);
        view.add_top_bar(&banner);
        view.set_content(Some(&content.view));
        Self {
            app: app.clone(),
            view,
            banner,
            router,
            guest,
            code,
            vpn,
            internet,
            graph,
            today: Cell::default(),
            devices,
            telephone,
            talks,
            news,
            calls,
        }
    }

    pub fn update_news(&self, items: Vec<Item>) {
        self.news.update(items);
    }

    pub fn update_config(&self, state: &State) {
        self.telephone.update(state.basics.as_ref());
    }

    /// `None` while nothing is recorded.
    pub fn update_record(&self, state: &State, record: Option<&Record>) {
        let today = record.map(|r| r.day(Local::now().date_naive()).sum());
        if self.today.replace(today) != today {
            self.update_internet(state);
        }
    }

    fn update_internet(&self, state: &State) {
        let (title, details) = match &state.internet {
            Some(i) => {
                let mut details = internet::details(i);
                let today = self.today.get().filter(|b| i.connected && *b > 0);
                details.extend(today.map(|b| fill(&t("{} today"), &text::bytes(b))));
                (internet::summary(i), details)
            }
            None if state.internet_failed => (t("Not known"), Vec::new()),
            None => (t("Loading…"), Vec::new()),
        };
        self.internet.set_title(&title);
        self.internet.set_subtitle(&rows::join(&details));
    }

    pub fn update_network(&self, state: &State) {
        self.guest.update(state);
        self.vpn.update(&state.vpn);
        self.update_internet(state);
        self.graph.row.set_visible(state.internet.is_some());
        self.graph.show(&state.rates);
        let on =
            |h: &klingeldraht_core::cache::Home| h.networks.iter().any(|n| n.guest && n.enabled);
        self.code.set_visible(state.home.as_ref().is_some_and(on));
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

        let broken = state.error.as_ref().filter(|e| service::needs_setup(e));
        let monitor = match (broken, state.monitor) {
            (Some(_), _) => t("Paused until the login works again"),
            (_, None) => t("Connecting…"),
            (_, Some(Monitor::Waiting)) => t("Waiting for calls"),
            (_, Some(Monitor::Off)) => t("The call monitor of the router is off"),
            (_, Some(Monitor::Unreachable)) => t("The router cannot be reached"),
        };
        self.router
            .set_subtitle(&rows::join(&[state.host.clone(), monitor]));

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
        if state.data.is_none() {
            // The banner says why there is nothing.
            self.calls.group.set_visible(state.error.is_none());
            self.calls.show(vec![rows::loading()]);
            return;
        }
        self.calls.group.set_visible(true);
        let calls: Vec<_> = state
            .listed()
            .take(LATEST)
            .map(|c| rows::call_row(c, &spam::mark(&self.app, c), true, false))
            .collect();
        self.calls.show(if calls.is_empty() {
            vec![rows::placeholder(&t("No calls yet"))]
        } else {
            calls
        });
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

//! What is new, at the top of the overview. Each row leads to what takes it
//! off the list.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use klingeldraht_core::news::Item;

use crate::text::{fill, nt, t};
use crate::{messages, rows, usage};

/// More only on request.
const MOST: usize = 5;

pub struct News {
    pub group: adw::PreferencesGroup,
    rows: RefCell<Vec<gtk::Widget>>,
    shown: RefCell<Vec<Item>>,
    all: Cell<bool>,
}

impl News {
    pub fn new() -> Rc<Self> {
        let seen = gtk::Button::builder()
            .label(t("Mark All as Seen"))
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .action_name("app.dismiss-news")
            .build();
        Rc::new(Self {
            group: adw::PreferencesGroup::builder()
                .title(t("New"))
                .header_suffix(&seen)
                .visible(false)
                .build(),
            rows: RefCell::default(),
            shown: RefCell::default(),
            all: Cell::default(),
        })
    }

    pub fn update(self: &Rc<Self>, items: Vec<Item>) {
        if *self.shown.borrow() == items {
            return;
        }
        self.group.set_visible(!items.is_empty());
        if items.len() <= MOST {
            self.all.set(false);
        }
        self.shown.replace(items);
        self.fill();
    }

    fn fill(self: &Rc<Self>) {
        for row in self.rows.take() {
            self.group.remove(&row);
        }
        let items = self.shown.borrow();
        let most = if self.all.get() || items.len() <= MOST {
            items.len()
        } else {
            // The last place is for the button.
            MOST - 1
        };
        let mut rows: Vec<gtk::Widget> = items[..most].iter().map(|i| row(i).upcast()).collect();
        let more = items.len() - most;
        if more > 0 {
            let text = nt("Show {} More", "Show {} More", more);
            let button = adw::ButtonRow::builder()
                .title(fill(&text, &more.to_string()))
                .build();
            let this = Rc::downgrade(self);
            button.connect_activated(move |_| {
                // Not while the row that goes away is still being pressed.
                let this = this.clone();
                gtk::glib::idle_add_local_once(move || {
                    if let Some(this) = this.upgrade() {
                        this.all.set(true);
                        this.fill();
                    }
                });
            });
            rows.push(button.upcast());
        }
        for row in &rows {
            self.group.add(row);
        }
        self.rows.replace(rows);
    }
}

fn row(item: &Item) -> adw::ActionRow {
    let when = |date: Option<chrono::NaiveDateTime>| date.map(rows::when);
    let number = |text: String, count: usize| fill(&text, &count.to_string());
    let (icon, title, details) = match item {
        Item::Missed { call, count } => {
            let name = call.name.clone().or_else(|| call.number.clone());
            let text = number(nt("{} missed call", "{} missed calls", *count), *count);
            (
                "call-missed-symbolic",
                name.unwrap_or_else(|| t("Withheld number")),
                [Some(text), when(call.date)],
            )
        }
        Item::Message(message) => (
            "audio-input-microphone-symbolic",
            fill(&t("Message from {}"), &messages::title(message)),
            [when(message.date), messages::length(message)],
        ),
        Item::Fax(call) => (
            "printer-symbolic",
            fill(&t("Fax from {}"), &crate::fax::who(call)),
            [when(call.date), None],
        ),
        Item::Joined(joined) => (
            "network-workgroup-symbolic",
            fill(&t("New device: {}"), &joined.name),
            [when(Some(joined.at)), None],
        ),
        Item::Outage { from, to, count } => (
            "network-offline-symbolic",
            if *count == 1 {
                t("Internet was down")
            } else {
                number(
                    nt(
                        "Internet was down {} time",
                        "Internet was down {} times",
                        *count,
                    ),
                    *count,
                )
            },
            [when(Some(*from)), Some(usage::outage(*to - *from))],
        ),
        Item::Update { name, .. } => (
            "software-update-available-symbolic",
            fill(&t("Update for {}"), name),
            [Some(t("Ready to install")), None],
        ),
    };
    let row = adw::ActionRow::builder()
        .title(title)
        .subtitle(rows::join(
            &details.into_iter().flatten().collect::<Vec<_>>(),
        ))
        .use_markup(false)
        .build();
    row.add_prefix(&gtk::Image::from_icon_name(icon));
    let button = |icon: &str, tip: String, action: &str, target: &gtk::glib::Variant| {
        let button = gtk::Button::builder()
            .icon_name(icon)
            .tooltip_text(tip)
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .build();
        button.set_action_target_value(Some(target));
        button.set_action_name(Some(action));
        row.add_suffix(&button);
    };
    let link = |action: &str, target: Option<&gtk::glib::Variant>| {
        row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
        row.set_activatable(true);
        row.set_action_target_value(target);
        row.set_action_name(Some(action));
    };
    match item {
        Item::Missed { call, .. } => match &call.number {
            Some(number) => {
                let name = call.name.as_ref().unwrap_or(number);
                let target = (number.as_str(), name.as_str()).to_variant();
                button("call-start-symbolic", t("Call Back"), "app.dial", &target);
            }
            None => link("app.show-calls", None),
        },
        Item::Message(message) if message.path.is_some() => {
            let target = (message.machine, message.index).to_variant();
            button(
                "media-playback-start-symbolic",
                t("Play"),
                "app.play-message",
                &target,
            );
        }
        Item::Message(_) => link("app.show-messages", None),
        Item::Fax(call) => link("app.open-fax", Some(&call.id.to_variant())),
        Item::Joined(joined) => link("app.device", Some(&joined.mac.to_variant())),
        Item::Outage { .. } => link("app.show-internet", None),
        Item::Update { mac, name } => link(
            "app.update-device",
            Some(&(mac.as_str(), name.as_str()).to_variant()),
        ),
    }
    row
}

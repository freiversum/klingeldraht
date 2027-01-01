//! The call list with search and filter.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::gio;
use klingeldraht_core::calls::{Call, Kind, Medium};

use crate::app::{App, State};
use crate::duo::{self, Duo};
use crate::pane::Pane;
use crate::person::{self, Who};
use crate::rows;
use crate::talks::Talks;
use crate::text::{self, t};

/// Rows are not cheap, and hardly anyone scrolls through all calls.
const STEP: usize = 60;

pub struct Calls {
    pub duo: Rc<Duo>,
    app: Rc<App>,
    person: RefCell<Option<person::Page>>,
    pub search: gtk::ToggleButton,
    entry: gtk::SearchEntry,
    filter: adw::ToggleGroup,
    content: adw::PreferencesPage,
    pane: Pane,
    talks: Talks,
    groups: RefCell<Vec<adw::PreferencesGroup>>,
    calls: RefCell<Option<Vec<Call>>>,
    limit: Cell<usize>,
    menu: gtk::MenuButton,
}

fn csv<'a>(calls: impl Iterator<Item = &'a Call>) -> String {
    let head = [
        t("Date"),
        t("Kind"),
        t("Name"),
        t("Number"),
        t("Own Number"),
        t("Phone"),
        t("Minutes"),
    ];
    let line = |call: &Call| {
        let text = |t: &Option<String>| t.clone().unwrap_or_default();
        vec![
            call.date
                .map(|d| d.format("%F %H:%M").to_string())
                .unwrap_or_default(),
            rows::call_kind(call).1,
            text(&call.name),
            text(&call.number),
            text(&call.line),
            text(&call.device),
            call.minutes.to_string(),
        ]
    };
    text::csv(std::iter::once(head.to_vec()).chain(calls.map(line)))
}

impl Calls {
    pub fn new(app: &Rc<App>) -> Rc<Self> {
        let search = rows::search_button();
        let header = adw::HeaderBar::new();
        header.pack_start(&search);
        let menu = gtk::MenuButton::builder()
            .icon_name("view-more-symbolic")
            .tooltip_text(t("More Options"))
            .build();
        header.pack_end(&menu);
        header.pack_end(
            &gtk::Button::builder()
                .icon_name("call-start-symbolic")
                .tooltip_text(t("Dial Number…"))
                .action_name("app.dial-number")
                .build(),
        );
        let view = adw::ToolbarView::new();
        let (entry, bar) = rows::search_bar(&search, &view);
        let filter = adw::ToggleGroup::builder()
            .halign(gtk::Align::Center)
            .margin_top(6)
            .margin_bottom(6)
            .margin_start(12)
            .margin_end(12)
            .build();
        for (name, label) in [
            ("all", t("All")),
            ("missed", t("Missed")),
            ("incoming", t("Incoming")),
            ("outgoing", t("Outgoing")),
        ] {
            filter.add(adw::Toggle::builder().name(name).label(label).build());
        }
        filter.set_active_name(Some("all"));
        let content = adw::PreferencesPage::new();
        let talks = Talks::new();
        content.add(&talks.group);
        view.add_top_bar(&header);
        view.add_top_bar(&bar);
        view.add_top_bar(&filter);
        let pane = Pane::new(&content);
        view.set_content(Some(&pane.view));
        let duo = Duo::new(
            &t("Calls"),
            &view,
            "phone-old-symbolic",
            &t("No Call Selected"),
        );
        let this = Rc::new(Self {
            duo,
            app: app.clone(),
            person: RefCell::default(),
            search,
            entry,
            filter,
            content,
            pane,
            talks,
            groups: RefCell::default(),
            calls: RefCell::default(),
            limit: Cell::new(STEP),
            menu,
        });
        this.update_archive(false);
        let weak = Rc::downgrade(&this);
        this.entry.connect_search_changed(move |_| {
            if let Some(this) = weak.upgrade() {
                this.limit.set(STEP);
                this.fill();
            }
        });
        let weak = Rc::downgrade(&this);
        this.filter.connect_active_notify(move |_| {
            if let Some(this) = weak.upgrade() {
                this.limit.set(STEP);
                this.fill();
            }
        });
        let weak = Rc::downgrade(&this);
        this.duo.connect_wide(move || {
            if let Some(this) = weak.upgrade() {
                this.fill_list();
            }
        });
        this.fill();
        this
    }

    pub fn update_talks(self: &Rc<Self>, state: &State) {
        self.talks.update(state);
        if self.groups.borrow().is_empty() {
            self.fill();
        }
    }

    pub fn update_archive(&self, filled: bool) {
        let menu = gio::Menu::new();
        menu.append(Some(&t("Export as CSV…")), Some("app.export-calls"));
        if filled {
            let section = gio::Menu::new();
            section.append(Some(&t("Delete Archive…")), Some("app.delete-archive"));
            menu.append_section(None, &section);
        }
        rows::add_keys(&menu);
        self.menu.set_menu_model(Some(&menu));
    }

    /// `older` are those only the archive has.
    pub fn update(self: &Rc<Self>, calls: &[Call], older: &[Call]) {
        let mut calls = [calls, older].concat();
        calls.sort_by_key(|c| std::cmp::Reverse(c.date));
        self.calls.replace(Some(calls));
        self.fill();
        if let Some(person) = &*self.person.borrow() {
            person.renew();
        }
    }

    /// The calls that search and filter leave, as a table for other programs.
    pub fn table(&self) -> String {
        let calls = self.calls.borrow();
        csv(calls.iter().flatten().filter(|c| self.wanted(c)))
    }

    fn wanted(&self, call: &Call) -> bool {
        let kind = match self.filter.active_name().as_deref() {
            Some("missed") => {
                matches!(call.kind, Kind::Missed | Kind::Rejected)
                    || call.medium == Medium::AnsweringMachine
            }
            Some("incoming") => {
                matches!(call.kind, Kind::Incoming | Kind::ActiveIncoming)
                    && call.medium != Medium::AnsweringMachine
            }
            Some("outgoing") => call.kind.is_outgoing(),
            _ => true,
        };
        kind && rows::matches(
            &self.entry.text(),
            call.name.as_deref(),
            call.number.as_deref(),
        )
    }

    /// Shows the person next to the list, or in its place.
    fn choose(&self, key: &str, number: &str, name: Option<&str>) {
        if self.duo.shows(key) {
            return;
        }
        let who = Who::Number(number.to_owned(), name.map(Into::into));
        let person = person::Page::new(&self.app, who);
        self.duo.open(key, &person.page);
        self.person.replace(Some(person));
    }

    pub fn close(&self) {
        self.person.replace(None);
        self.duo.close();
    }

    fn row(self: &Rc<Self>, call: &Call) -> adw::ActionRow {
        let wide = self.duo.is_wide();
        let row = rows::call_row(call, false, wide);
        if let Some(number) = call.number.clone().filter(|_| wide) {
            // The archive has calls of more than one router, with equal ids.
            let key = format!("{} {}", call.id, call.date.unwrap_or_default());
            duo::set_key(&row, &key);
            row.set_activatable(true);
            let (weak, name) = (Rc::downgrade(self), call.name.clone());
            row.connect_activated(move |_| {
                if let Some(this) = weak.upgrade() {
                    this.choose(&key, &number, name.as_deref());
                }
            });
        }
        row
    }

    fn fill(self: &Rc<Self>) {
        self.duo.refill(|| self.fill_list());
    }

    fn fill_list(self: &Rc<Self>) {
        rows::clear(&self.content, self.groups.take());
        let mut groups = Vec::new();
        let calls = self.calls.borrow();
        let mut found = calls.iter().flatten().filter(|c| self.wanted(c)).peekable();
        if found.peek().is_some() || self.talks.group.is_visible() {
            self.pane.content();
        } else if calls.is_none() {
            self.pane.loading();
        } else if !self.entry.text().is_empty() {
            self.pane.not_found();
        } else {
            let (icon, title) = match self.filter.active_name().as_deref() {
                Some("missed") => ("call-missed-symbolic", t("No Missed Calls")),
                Some("incoming") => ("call-incoming-symbolic", t("No Incoming Calls")),
                Some("outgoing") => ("call-outgoing-symbolic", t("No Outgoing Calls")),
                _ => ("call-start-symbolic", t("No Calls")),
            };
            self.pane
                .empty(icon, &title, &t("Calls of all phones appear here"), None);
        }
        let mut last = None;
        for call in found.by_ref().take(self.limit.get()) {
            let day = call.date.map(|d| d.date());
            if last != Some(day) {
                last = Some(day);
                groups.push(
                    adw::PreferencesGroup::builder()
                        .title(day.map(rows::day).unwrap_or_default())
                        .build(),
                );
            }
            if let Some(group) = groups.last() {
                group.add(&self.row(call));
            }
        }
        if found.peek().is_some() {
            let more = adw::ButtonRow::builder()
                .title(t("Show Older Calls"))
                .build();
            let weak = Rc::downgrade(self);
            more.connect_activated(move |_| {
                if let Some(this) = weak.upgrade() {
                    this.limit.set(this.limit.get() + STEP);
                    this.fill();
                }
            });
            let group = adw::PreferencesGroup::new();
            group.add(&more);
            groups.push(group);
        }
        for group in &groups {
            self.content.add(group);
        }
        self.groups.replace(groups);
    }
}

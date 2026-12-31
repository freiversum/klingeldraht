//! The call list with search and filter.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::gio;
use klingeldraht_core::calls::{Call, Kind, Medium};

use crate::app::State;
use crate::rows;
use crate::talks::Talks;
use crate::text::t;

/// Rows are not cheap, and hardly anyone scrolls through all calls.
const STEP: usize = 60;

pub struct Calls {
    pub view: adw::ToolbarView,
    pub search: gtk::ToggleButton,
    entry: gtk::SearchEntry,
    filter: adw::ToggleGroup,
    content: adw::PreferencesPage,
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
    let mut out = String::from("\u{feff}");
    let mut line = |cells: &[String]| {
        let cells: Vec<_> = cells.iter().map(|c| cell(c)).collect();
        out.push_str(&cells.join(","));
        out.push_str("\r\n");
    };
    line(&head);
    for call in calls {
        let text = |t: &Option<String>| t.clone().unwrap_or_default();
        line(&[
            call.date
                .map(|d| d.format("%F %H:%M").to_string())
                .unwrap_or_default(),
            rows::call_kind(call).1,
            text(&call.name),
            text(&call.number),
            text(&call.line),
            text(&call.device),
            call.minutes.to_string(),
        ]);
    }
    out
}

/// Quoted if needed. A name must not become a formula in a spreadsheet.
fn cell(text: &str) -> String {
    let formula = text.starts_with(['=', '@', '-', '+', '\t'])
        && !text
            .chars()
            .all(|c| c.is_ascii_digit() || " +-/()*#".contains(c));
    let text = format!("{}{text}", if formula { "'" } else { "" });
    if text.contains(['"', ',', '\n', '\r', ';']) {
        format!("\"{}\"", text.replace('"', "\"\""))
    } else {
        text
    }
}

impl Calls {
    pub fn new() -> Rc<Self> {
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
        view.set_content(Some(&content));
        let this = Rc::new(Self {
            view,
            search,
            entry,
            filter,
            content,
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
        this.fill();
        this
    }

    pub fn update_talks(&self, state: &State) {
        self.talks.update(state);
    }

    pub fn update_archive(&self, filled: bool) {
        let menu = gio::Menu::new();
        menu.append(Some(&t("Export as CSV…")), Some("app.export-calls"));
        if filled {
            let section = gio::Menu::new();
            section.append(Some(&t("Delete Archive…")), Some("app.delete-archive"));
            menu.append_section(None, &section);
        }
        self.menu.set_menu_model(Some(&menu));
    }

    /// `older` are those only the archive has.
    pub fn update(self: &Rc<Self>, calls: &[Call], older: &[Call]) {
        let mut calls = [calls, older].concat();
        calls.sort_by_key(|c| std::cmp::Reverse(c.date));
        self.calls.replace(Some(calls));
        self.fill();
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

    fn fill(self: &Rc<Self>) {
        rows::clear(&self.content, self.groups.take());
        let mut groups = Vec::new();
        let calls = self.calls.borrow();
        let mut found = calls.iter().flatten().filter(|c| self.wanted(c)).peekable();
        if found.peek().is_none() {
            let group = adw::PreferencesGroup::new();
            group.add(&rows::placeholder(&if calls.is_none() {
                t("Loading…")
            } else {
                t("No calls found")
            }));
            groups.push(group);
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
                group.add(&rows::call_row(call, false));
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

#[cfg(test)]
mod tests {
    use super::cell;

    #[test]
    fn cells() {
        for (text, wanted) in [
            ("Jonas", "Jonas"),
            ("+49 171", "+49 171"),
            ("A, \"B\"", "\"A, \"\"B\"\"\""),
            ("=1+1", "'=1+1"),
            ("-Chef-", "'-Chef-"),
        ] {
            assert_eq!(cell(text), wanted);
        }
    }
}

//! What the router has noted about itself. Needs all rights.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use klingeldraht_core::log::Entry;

use crate::app::App;
use crate::pane::Pane;
use crate::rows;
use crate::text::{self, t};

const STEP: usize = 60;

struct Page {
    content: adw::PreferencesPage,
    pane: Pane,
    entry: gtk::SearchEntry,
    groups: RefCell<Vec<adw::PreferencesGroup>>,
    entries: RefCell<Vec<Entry>>,
    limit: Cell<usize>,
}

pub fn open(app: &Rc<App>) {
    let search = rows::search_button();
    let save = gtk::Button::builder()
        .icon_name("document-save-symbolic")
        .tooltip_text(t("Save As…"))
        .sensitive(false)
        .build();
    app.page_search.set(Some(&search));
    let header = adw::HeaderBar::new();
    header.pack_start(&search);
    header.pack_end(&save);
    let view = adw::ToolbarView::new();
    view.add_top_bar(&header);
    let (entry, bar) = rows::search_bar(&search, &view);
    view.add_top_bar(&bar);
    let content = adw::PreferencesPage::new();
    let pane = Pane::new(&content);
    view.set_content(Some(&pane.view));
    let page = Rc::new(Page {
        content,
        pane,
        entry,
        groups: RefCell::default(),
        entries: RefCell::default(),
        limit: Cell::new(STEP),
    });
    page.pane.loading();
    page.entry.set_placeholder_text(Some(&t("Search")));
    page.entry.connect_search_changed({
        let page = Rc::downgrade(&page);
        move |_| {
            if let Some(page) = page.upgrade() {
                page.limit.set(STEP);
                page.fill();
            }
        }
    });
    save.connect_clicked({
        let (app, page) = (app.clone(), Rc::downgrade(&page));
        move |_| {
            if let Some(page) = page.upgrade() {
                let name = format!(
                    "{} {}.txt",
                    t("Event Log"),
                    chrono::Local::now().format("%F")
                );
                app.save_file(&name, page.file().into_bytes(), t("File saved"));
            }
        }
    });
    let weak = Rc::downgrade(&page);
    app.request_full(
        |router| async move { router.event_log().await },
        move |_, result| {
            let Some(page) = weak.upgrade() else {
                return;
            };
            match result {
                Ok(entries) => {
                    save.set_sensitive(!entries.is_empty());
                    page.entries.replace(entries);
                    page.fill();
                }
                Err(e) => page.pane.empty(
                    "dialog-warning-symbolic",
                    &t("Event Log Not Available"),
                    &text::error(&e),
                    None,
                ),
            }
        },
    );
    let place = adw::NavigationPage::new(&view, &t("Event Log"));
    // Lives until the place is left.
    place.connect_hidden(move |_| {
        page.entries.take();
    });
    app.push(&place);
}

impl Page {
    fn file(&self) -> String {
        let line = |e: &Entry| {
            let date = e.date.map(|d| d.format("%F %T  ").to_string());
            format!("{}{}\n", date.unwrap_or_default(), e.text)
        };
        self.entries.borrow().iter().map(line).collect()
    }

    fn fill(self: &Rc<Self>) {
        let needle = self.entry.text().trim().to_lowercase();
        let entries = self.entries.borrow();
        let mut found = entries
            .iter()
            .filter(|e| e.text.to_lowercase().contains(&needle))
            .peekable();
        if found.peek().is_some() {
            self.pane.content();
        } else if needle.is_empty() {
            self.pane.empty(
                "view-list-symbolic",
                &t("No Entries"),
                &t("The router has noted nothing so far"),
                None,
            );
        } else {
            self.pane.not_found();
        }
        rows::clear(&self.content, self.groups.take());
        let mut groups: Vec<adw::PreferencesGroup> = Vec::new();
        let mut last = None;
        for entry in found.by_ref().take(self.limit.get()) {
            let day = entry.date.map(|d| d.date());
            if last != Some(day) {
                last = Some(day);
                groups.push(
                    adw::PreferencesGroup::builder()
                        .title(day.map(rows::day).unwrap_or_default())
                        .build(),
                );
            }
            let row = adw::ActionRow::builder()
                .title(&entry.text)
                .subtitle(
                    entry
                        .date
                        .map(|d| d.format("%H:%M:%S").to_string())
                        .unwrap_or_default(),
                )
                .use_markup(false)
                .title_selectable(true)
                .build();
            if let Some(group) = groups.last() {
                group.add(&row);
            }
        }
        if found.peek().is_some() {
            let more = adw::ButtonRow::builder()
                .title(t("Show Older Entries"))
                .build();
            let weak = Rc::downgrade(self);
            more.connect_activated(move |_| {
                if let Some(page) = weak.upgrade() {
                    page.limit.set(page.limit.get() + STEP);
                    page.fill();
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

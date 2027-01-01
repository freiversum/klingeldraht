//! Everything about one person: numbers, calls, messages and faxes.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::gio;
use klingeldraht_core::calls::{Call, Medium};
use klingeldraht_core::faxes;
use klingeldraht_core::number::Region;
use klingeldraht_core::phonebook::{Contact, Number};

use crate::app::{App, State};
use crate::text::{fill, t};
use crate::{contacts, messages, rows, spam};

const LATEST: usize = 10;

#[derive(Clone, PartialEq, Eq)]
pub enum Who {
    Contact(rows::Place),
    /// From the list of calls, with the name there.
    Number(String, Option<String>),
}

pub struct Page {
    pub page: adw::NavigationPage,
    who: Who,
    app: Rc<App>,
    content: adw::PreferencesPage,
    menu: gtk::MenuButton,
    groups: RefCell<Vec<adw::PreferencesGroup>>,
}

/// Whether the two are the same, however they are written.
fn same(region: &Region, a: &str, b: &str) -> bool {
    a == b
        || region
            .normalize(a)
            .is_some_and(|a| region.normalize(b) == Some(a))
}

fn has(region: &Region, contact: &Contact, number: &str) -> bool {
    contact
        .numbers
        .iter()
        .any(|n| same(region, &n.number, number))
}

impl Page {
    pub fn new(app: &Rc<App>, who: Who) -> Self {
        let content = adw::PreferencesPage::new();
        let menu = gtk::MenuButton::builder()
            .icon_name("view-more-symbolic")
            .tooltip_text(t("More"))
            .build();
        let header = adw::HeaderBar::builder().show_title(false).build();
        header.pack_end(&menu);
        let view = adw::ToolbarView::new();
        view.add_top_bar(&header);
        view.set_content(Some(&content));
        let this = Self {
            page: adw::NavigationPage::new(&view, &t("Contact")),
            who,
            app: app.clone(),
            content,
            menu,
            groups: RefCell::default(),
        };
        this.update(&app.state.borrow());
        this
    }

    /// `false` if the contact is gone.
    pub fn update(&self, state: &State) -> bool {
        let Some(data) = &state.data else {
            return true;
        };
        let region = &data.region;
        let contact = data.contacts.iter().find(|c| match &self.who {
            Who::Contact(place) => c.book.zip(c.id) == Some(*place),
            Who::Number(number, _) => has(region, c, number),
        });
        let person = match (&self.who, contact) {
            (_, Some(contact)) => contact.clone(),
            (Who::Contact(_), None) => return false,
            (Who::Number(number, name), None) => Contact {
                book: None,
                id: None,
                name: name.clone().unwrap_or_else(|| number.clone()),
                numbers: vec![Number {
                    kind: String::new(),
                    number: number.clone(),
                }],
            },
        };
        let named = contact.is_some() || matches!(&self.who, Who::Number(_, Some(_)));
        let theirs = |number: &Option<String>| {
            number
                .as_ref()
                .is_some_and(|number| has(region, &person, number))
        };
        self.page.set_title(&person.name);

        let mut groups = vec![self.head(&person, named)];
        if person.numbers.len() > 1 {
            let group = adw::PreferencesGroup::builder()
                .title(t("Phone Numbers"))
                .build();
            for number in &person.numbers {
                let row = adw::ActionRow::builder()
                    .title(&number.number)
                    .subtitle(contacts::kind(number))
                    .use_markup(false)
                    .build();
                rows::add_number_actions(&row, &number.number, Some(&person.name), false, None);
                group.add(&row);
            }
            groups.push(group);
        }

        let (faxes, calls): (Vec<&Call>, Vec<&Call>) = data
            .calls
            .iter()
            .chain(&state.older)
            .filter(|c| theirs(&c.number))
            .partition(|c| c.medium == Medium::Fax);
        let group = adw::PreferencesGroup::builder()
            .title(t("Latest Calls"))
            .build();
        for call in calls.iter().take(LATEST) {
            group.add(&call_row(call));
        }
        if calls.is_empty() {
            group.add(&rows::placeholder(&t("No calls yet")));
        }
        groups.push(group);

        let group = adw::PreferencesGroup::builder()
            .title(t("Messages and Faxes"))
            .build();
        let mut any = false;
        for message in data.messages.iter().filter(|m| theirs(&m.number)) {
            let row = messages::row(message, false);
            row.set_title(&t("Message"));
            group.add(&row);
            any = true;
        }
        for fax in faxes
            .iter()
            .filter(|c| faxes::is_received(c) && c.path.is_some())
            .take(LATEST)
        {
            group.add(&fax_row(fax));
            any = true;
        }
        if any {
            groups.push(group);
        }

        rows::clear(&self.content, self.groups.take());
        for group in &groups {
            self.content.add(group);
        }
        self.groups.replace(groups);
        self.update_menu(&person, named);
        true
    }

    fn head(&self, person: &Contact, named: bool) -> adw::PreferencesGroup {
        let column = gtk::Box::new(gtk::Orientation::Vertical, 6);
        column.append(
            &adw::Avatar::builder()
                .size(96)
                .text(&person.name)
                // Without a name, there are no initials.
                .show_initials(named)
                .accessible_role(gtk::AccessibleRole::Presentation)
                .margin_bottom(6)
                .build(),
        );
        column.append(
            &gtk::Label::builder()
                .label(&person.name)
                .wrap(true)
                .wrap_mode(gtk::pango::WrapMode::WordChar)
                .justify(gtk::Justification::Center)
                .css_classes(["title-1"])
                .build(),
        );
        if let [number] = &person.numbers[..] {
            let mut details = Vec::new();
            if named {
                details.push(number.number.clone());
            }
            if !number.kind.is_empty() {
                details.push(contacts::kind(number));
            }
            if !details.is_empty() {
                column.append(
                    &gtk::Label::builder()
                        .label(rows::join(&details))
                        .css_classes(["dimmed"])
                        .build(),
                );
            }
            if let Some(hit) = spam::hit(&self.app, Some(&number.number), None).filter(|_| !named) {
                column.append(
                    &gtk::Label::builder()
                        .label(rows::join(&[spam::title(&hit), spam::reports(&hit)]))
                        .wrap(true)
                        .justify(gtk::Justification::Center)
                        .css_classes(["warning"])
                        .build(),
                );
            }
            let target = (number.number.as_str(), person.name.as_str()).to_variant();
            let button = |label: String, action: &str| {
                gtk::Button::builder()
                    .label(label)
                    .action_name(action)
                    .action_target(&target)
                    .build()
            };
            let call = button(t("Call"), "app.dial");
            call.add_css_class("suggested-action");
            let buttons = gtk::Box::builder()
                .spacing(12)
                .halign(gtk::Align::Center)
                .margin_top(12)
                .build();
            buttons.append(&call);
            buttons.append(&button(t("Block Number…"), "app.block"));
            column.append(&buttons);
        }
        let group = adw::PreferencesGroup::new();
        group.add(&column);
        group
    }

    fn update_menu(&self, person: &Contact, named: bool) {
        let menu = gio::Menu::new();
        if let [number] = &person.numbers[..] {
            let target = number.number.to_variant();
            menu.append_item(&rows::item(&t("Copy Number"), "app.copy-number", &target));
            if !named {
                menu.append_item(&rows::item(
                    &t("Add to Phone Book…"),
                    "app.add-contact",
                    &target,
                ));
            }
        }
        if let Some(place) = person.book.zip(person.id) {
            menu.append_section(None, &rows::contact_menu(place));
        }
        rows::add_keys(&menu);
        self.menu.set_visible(menu.n_items() > 0);
        self.menu.set_menu_model(Some(&menu));
    }

    /// With the state as it is now.
    pub fn renew(&self) -> bool {
        self.update(&self.app.state.borrow())
    }
}

fn call_row(call: &Call) -> adw::ActionRow {
    let (icon, kind) = rows::call_kind(call);
    let mut details: Vec<_> = call.date.map(rows::when).into_iter().collect();
    if call.minutes > 0 && call.medium == Medium::Voice {
        details.push(fill(&t("{} min"), &call.minutes.to_string()));
    }
    details.extend(call.device.clone().filter(|d| !d.is_empty()));
    let row = adw::ActionRow::builder()
        .title(kind)
        .subtitle(rows::join(&details))
        .use_markup(false)
        .build();
    row.add_prefix(&gtk::Image::from_icon_name(icon));
    row.add_suffix(&rows::menu_button(&rows::delete_call_menu(call)));
    row
}

fn fax_row(call: &Call) -> adw::ActionRow {
    let details: Vec<_> = call.date.map(rows::when).into_iter().collect();
    let row = adw::ActionRow::builder()
        .title(t("Fax"))
        .subtitle(rows::join(&details))
        .activatable(true)
        .action_name("app.open-fax")
        .action_target(&call.id.to_variant())
        .build();
    row.add_prefix(&gtk::Image::from_icon_name("printer-symbolic"));
    row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
    row
}

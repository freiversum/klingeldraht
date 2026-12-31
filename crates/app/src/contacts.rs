//! The phone book of the router, and the blocked numbers.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use klingeldraht_core::phonebook::{Contact, Number};

use crate::app::App;
use crate::config::{self, Form};
use crate::rows;
use crate::text::{fill, t};

#[derive(Default)]
struct Lists {
    contacts: Vec<Contact>,
    blocked: Vec<Contact>,
}

pub struct Contacts {
    pub view: adw::ToolbarView,
    pub search: gtk::ToggleButton,
    entry: gtk::SearchEntry,
    switch: adw::ToggleGroup,
    content: adw::PreferencesPage,
    groups: RefCell<Vec<adw::PreferencesGroup>>,
    lists: RefCell<Option<Lists>>,
}

impl Contacts {
    pub fn new() -> Rc<Self> {
        let search = rows::search_button();
        let header = adw::HeaderBar::new();
        header.pack_start(
            &gtk::Button::builder()
                .icon_name("list-add-symbolic")
                .tooltip_text(t("Add Contact…"))
                .action_name("app.add-contact")
                .action_target(&"".to_variant())
                .build(),
        );
        header.pack_start(&search);
        let view = adw::ToolbarView::new();
        let (entry, bar) = rows::search_bar(&search, &view);
        let switch = adw::ToggleGroup::builder()
            .halign(gtk::Align::Center)
            .margin_top(6)
            .margin_bottom(6)
            .build();
        for (name, label) in [("contacts", t("Contacts")), ("blocked", t("Blocked"))] {
            switch.add(adw::Toggle::builder().name(name).label(label).build());
        }
        switch.set_active_name(Some("contacts"));
        let content = adw::PreferencesPage::new();
        view.add_top_bar(&header);
        view.add_top_bar(&bar);
        view.add_top_bar(&switch);
        view.set_content(Some(&content));
        let this = Rc::new(Self {
            view,
            search,
            entry,
            switch,
            content,
            groups: RefCell::default(),
            lists: RefCell::default(),
        });
        let weak = Rc::downgrade(&this);
        this.entry.connect_search_changed(move |_| {
            if let Some(this) = weak.upgrade() {
                this.fill();
            }
        });
        let weak = Rc::downgrade(&this);
        this.switch.connect_active_notify(move |_| {
            if let Some(this) = weak.upgrade() {
                this.fill();
            }
        });
        this.fill();
        this
    }

    pub fn update(&self, contacts: &[Contact], blocked: &[Contact]) {
        let sorted = |list: &[Contact]| {
            let mut list = list.to_vec();
            // Umlauts sort as the locale has it.
            list.sort_by_cached_key(|c| {
                gtk::glib::FilenameCollationKey::from(c.name.to_lowercase())
            });
            list
        };
        self.lists.replace(Some(Lists {
            contacts: sorted(contacts),
            blocked: sorted(blocked),
        }));
        self.fill();
    }

    fn fill(&self) {
        rows::clear(&self.content, self.groups.take());
        let group = adw::PreferencesGroup::new();
        let needle = self.entry.text();
        let blocked = self.switch.active_name().as_deref() == Some("blocked");
        let lists = self.lists.borrow();
        let list = match &*lists {
            None => &[][..],
            Some(lists) if blocked => &lists.blocked,
            Some(lists) => &lists.contacts,
        };
        let mut empty = true;
        for contact in list {
            let hit = rows::matches(&needle, Some(&contact.name), None)
                || contact
                    .numbers
                    .iter()
                    .any(|n| rows::matches(&needle, None, Some(&n.number)));
            if !hit {
                continue;
            }
            empty = false;
            if blocked {
                group.add(&blocked_row(contact));
            } else {
                add_contact(&group, contact);
            }
        }
        if empty {
            group.add(&rows::placeholder(&match (&*lists, blocked) {
                (None, _) => t("Loading…"),
                _ if !needle.is_empty() => t("Nothing found"),
                (_, true) => t("No numbers are blocked"),
                (_, false) => t("The phone book is empty"),
            }));
        }
        self.content.add(&group);
        self.groups.replace(vec![group]);
    }
}

pub fn kind(number: &Number) -> String {
    kind_name(&number.kind)
}

fn kind_name(kind: &str) -> String {
    match kind {
        "home" => t("Home"),
        "mobile" => t("Mobile"),
        "work" => t("Work"),
        "intern" => t("Internal"),
        k if k.starts_with("fax") => t("Fax"),
        _ => t("Other"),
    }
}

fn add_contact(group: &adw::PreferencesGroup, contact: &Contact) {
    let place = contact.book.zip(contact.id);
    if let [number] = &contact.numbers[..] {
        let row = adw::ActionRow::builder()
            .title(&contact.name)
            .subtitle(format!("{} · {}", kind(number), number.number))
            .use_markup(false)
            .build();
        rows::add_number_actions(&row, &number.number, Some(&contact.name), place);
        group.add(&row);
        return;
    }
    let row = adw::ExpanderRow::builder()
        .title(&contact.name)
        .subtitle(
            contact
                .numbers
                .iter()
                .map(kind)
                .collect::<Vec<_>>()
                .join(", "),
        )
        .use_markup(false)
        .build();
    if let Some(place) = place {
        row.add_suffix(&rows::menu_button(&rows::contact_menu(place)));
    }
    for number in &contact.numbers {
        let child = adw::ActionRow::builder()
            .title(&number.number)
            .subtitle(kind(number))
            .use_markup(false)
            .build();
        rows::add_number_actions(&child, &number.number, Some(&contact.name), None);
        row.add_row(&child);
    }
    group.add(&row);
}

fn blocked_row(contact: &Contact) -> adw::ActionRow {
    let numbers: Vec<_> = contact.numbers.iter().map(|n| n.number.as_str()).collect();
    let row = adw::ActionRow::builder()
        .title(&contact.name)
        .use_markup(false)
        .build();
    if numbers != [contact.name.as_str()] {
        row.set_subtitle(&numbers.join(", "));
    }
    if let Some(id) = contact.id {
        row.add_suffix(
            &gtk::Button::builder()
                .label(t("Unblock"))
                .valign(gtk::Align::Center)
                .action_name("app.unblock")
                .action_target(&id.to_variant())
                .build(),
        );
    }
    row
}

/// Adds a contact, with a number from the call list for example.
pub fn add(app: &Rc<App>, number: &str) {
    let numbers = vec![Number {
        kind: "home".into(),
        number: number.to_owned(),
    }];
    form(app, None, numbers);
}

pub fn edit(app: &Rc<App>, contact: Contact) {
    let numbers = contact.numbers.clone();
    form(app, Some(contact), numbers);
}

/// Rows with a number and its kind, and one to add more.
struct Numbers {
    group: adw::PreferencesGroup,
    more: adw::ButtonRow,
    rows: RefCell<Vec<(adw::EntryRow, gtk::DropDown, Vec<String>)>>,
}

impl Numbers {
    fn new(numbers: &[Number]) -> Rc<Self> {
        let more = adw::ButtonRow::builder()
            .title(t("Add Number"))
            .start_icon_name("list-add-symbolic")
            .build();
        let this = Rc::new(Self {
            group: adw::PreferencesGroup::builder()
                .title(t("Phone Numbers"))
                .build(),
            more,
            rows: RefCell::default(),
        });
        this.group.add(&this.more);
        for number in numbers {
            this.add(number);
        }
        let weak = Rc::downgrade(&this);
        this.more.connect_activated(move |_| {
            if let Some(this) = weak.upgrade() {
                this.add(&Number {
                    kind: "mobile".into(),
                    number: String::new(),
                })
                .grab_focus();
            }
        });
        this
    }

    fn add(&self, number: &Number) -> adw::EntryRow {
        let mut kinds: Vec<String> = ["home", "mobile", "work", "fax_work"]
            .map(Into::into)
            .into();
        // Kinds the router has beyond these stay as they are.
        if !kinds.contains(&number.kind) {
            kinds.push(number.kind.clone());
        }
        let names: Vec<_> = kinds.iter().map(|k| kind_name(k)).collect();
        let choice =
            gtk::DropDown::from_strings(&names.iter().map(String::as_str).collect::<Vec<_>>());
        choice.set_valign(gtk::Align::Center);
        choice.add_css_class("flat");
        choice.update_property(&[gtk::accessible::Property::Label(&t("Kind of Number"))]);
        if let Some(at) = kinds.iter().position(|k| *k == number.kind) {
            choice.set_selected(at as u32);
        }
        let row = config::entry(&t("Number"), &number.number);
        row.set_input_purpose(gtk::InputPurpose::Phone);
        row.add_suffix(&choice);
        // The row to add more stays the last one.
        self.group.remove(&self.more);
        self.group.add(&row);
        self.group.add(&self.more);
        self.rows.borrow_mut().push((row.clone(), choice, kinds));
        row
    }

    fn get(&self) -> Vec<Number> {
        self.rows
            .borrow()
            .iter()
            .map(|(row, choice, kinds)| Number {
                kind: kinds
                    .get(choice.selected() as usize)
                    .cloned()
                    .unwrap_or_default(),
                number: row.text().trim().to_owned(),
            })
            .collect()
    }
}

pub fn is_number(text: &str) -> bool {
    text.contains(|c: char| c.is_ascii_digit())
        && text
            .chars()
            .all(|c| c.is_ascii_digit() || " +-/()*#".contains(c))
}

fn form(app: &Rc<App>, old: Option<Contact>, numbers: Vec<Number>) {
    let name = config::entry(&t("Name"), old.as_ref().map_or("", |c| &c.name));
    let numbers = Numbers::new(&numbers);
    if old.is_some() {
        numbers
            .group
            .set_description(Some(&t("Empty a field to remove its number.")));
    }
    let form = Form::new(
        &if old.is_some() {
            t("Edit Contact")
        } else {
            t("Add Contact")
        },
        &t("Save"),
        &[&config::group("", &[name.upcast_ref()]), &numbers.group],
    );
    let field = name.clone();
    form.open(app, move |app, form| {
        let name = name.text().trim().to_owned();
        let numbers = numbers.get();
        if name.is_empty() {
            return form.complain(&t("Enter a name."));
        }
        let mut given = numbers.iter().filter(|n| !n.number.is_empty()).peekable();
        if given.peek().is_none() {
            return form.complain(&t("Enter a phone number."));
        }
        if let Some(wrong) = given.find(|n| !is_number(&n.number)) {
            return form.complain(&fill(&t("“{}” is not a phone number."), &wrong.number));
        }
        form.busy(true);
        let old = old.clone();
        app.request(
            move |router| async move {
                match old {
                    Some(old) => router.edit_contact(&old, &name, &numbers).await,
                    None => router.add_contact(&name, &numbers).await,
                }
            },
            move |app, result| {
                form.done(app, result, &t("Contact saved"));
                app.reload();
            },
        );
    });
    field.grab_focus();
}

#[cfg(test)]
mod tests {
    use super::is_number;

    #[test]
    fn numbers() {
        for good in ["030 23125-014", "+49 (171) 392/0021", "**9", "#96*5*"] {
            assert!(is_number(good), "{good}");
        }
        for bad in ["", "-", "0171x", "Jonas"] {
            assert!(!is_number(bad), "{bad}");
        }
    }
}

//! The phone book of the router, and the blocked numbers.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::gio;
use klingeldraht_core::phonebook::{Book, Contact, Number};

use crate::app::App;
use crate::books;
use crate::config::{self, Form};
use crate::duo::{self, Duo};
use crate::pane::Pane;
use crate::person::{self, Who};
use crate::rows;
use crate::text::{fill, t};

#[derive(Default)]
struct Lists {
    books: Vec<Book>,
    contacts: Vec<Contact>,
    blocked: Vec<Contact>,
}

pub struct Contacts {
    pub duo: Rc<Duo>,
    app: Rc<App>,
    person: RefCell<Option<person::Page>>,
    pub search: gtk::ToggleButton,
    entry: gtk::SearchEntry,
    switch: adw::ToggleGroup,
    /// Filling the switch is no choice.
    filling: Cell<bool>,
    menu: gtk::MenuButton,
    content: adw::PreferencesPage,
    pane: Pane,
    groups: RefCell<Vec<adw::PreferencesGroup>>,
    lists: RefCell<Option<Lists>>,
}

impl Contacts {
    pub fn new(app: &Rc<App>) -> Rc<Self> {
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
        let menu = gtk::MenuButton::builder()
            .icon_name("view-more-symbolic")
            .tooltip_text(t("More Options"))
            .build();
        header.pack_end(&menu);
        let view = adw::ToolbarView::new();
        let (entry, bar) = rows::search_bar(&search, &view);
        let switch = adw::ToggleGroup::builder()
            .halign(gtk::Align::Center)
            .margin_top(6)
            .margin_bottom(6)
            .margin_start(12)
            .margin_end(12)
            .build();
        let content = adw::PreferencesPage::new();
        view.add_top_bar(&header);
        view.add_top_bar(&bar);
        view.add_top_bar(&switch);
        let pane = Pane::new(&content);
        view.set_content(Some(&pane.view));
        let duo = Duo::new(
            &t("Phone Book"),
            &view,
            "x-office-address-book-symbolic",
            &t("No Contact Selected"),
        );
        let this = Rc::new(Self {
            duo,
            app: app.clone(),
            person: RefCell::default(),
            search,
            entry,
            switch,
            filling: Cell::default(),
            menu,
            content,
            pane,
            groups: RefCell::default(),
            lists: RefCell::default(),
        });
        let weak = Rc::downgrade(&this);
        this.entry.connect_search_changed(move |_| {
            if let Some(this) = weak.upgrade() {
                this.fill();
            }
        });
        this.show_books(&[]);
        let weak = Rc::downgrade(&this);
        this.switch.connect_active_notify(move |_| {
            if let Some(this) = weak.upgrade().filter(|t| !t.filling.get()) {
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

    /// The phone book in sight, or the first one.
    pub fn book(&self) -> Option<u32> {
        let name = self.switch.active_name();
        let shown = name.as_deref().and_then(|n| n.parse().ok());
        let lists = self.lists.borrow();
        shown.or_else(|| Some(lists.as_ref()?.books.first()?.id))
    }

    /// Looks for a name or number, in a phone book that has it.
    pub fn find(&self, text: &str) {
        let fits = |c: &&Contact| {
            crate::dial::hits(std::slice::from_ref(*c), text)
                .next()
                .is_some()
        };
        let shown = self.book();
        let book = self.lists.borrow().as_ref().and_then(|lists| {
            let mut books = lists.contacts.iter().filter(fits).map(|c| c.book);
            let first = books.next()?;
            if first == shown || books.any(|b| b == shown) {
                shown
            } else {
                first
            }
        });
        // The page of a person would cover the list.
        self.close();
        if let Some(book) = book {
            self.switch.set_active_name(Some(&book.to_string()));
        }
        self.search.set_active(true);
        self.entry.set_text(text);
    }

    fn show_books(&self, books: &[Book]) {
        let old = self.switch.active_name();
        self.filling.set(true);
        self.switch.remove_all();
        let add = |name: &str, label: &str| {
            let toggle = adw::Toggle::builder().name(name).label(label);
            // Narrow windows cut long names.
            self.switch.add(toggle.tooltip(label).build());
        };
        match books {
            [] => add("contacts", &t("Contacts")),
            [book] => add(&book.id.to_string(), &t("Contacts")),
            books => {
                for book in books {
                    add(&book.id.to_string(), &book.name);
                }
            }
        }
        add("blocked", &t("Blocked"));
        match old.filter(|name| self.switch.toggle_by_name(name).is_some()) {
            Some(name) => self.switch.set_active_name(Some(&name)),
            None => self.switch.set_active(0),
        }
        self.filling.set(false);
    }

    /// What can be done with the phone book in sight.
    fn update_menu(&self) {
        let shown = self
            .switch
            .active_name()
            .and_then(|n| n.parse::<u32>().ok());
        let menu = gio::Menu::new();
        menu.append(Some(&t("Import vCard File…")), Some("app.import-contacts"));
        if shown.is_some() {
            menu.append(Some(&t("Export as vCard…")), Some("app.export-contacts"));
        }
        let section = gio::Menu::new();
        section.append(Some(&t("New Phone Book…")), Some("app.new-book"));
        // The router keeps its first one.
        if shown.is_some_and(|id| id != 0) {
            section.append(Some(&t("Delete Phone Book…")), Some("app.delete-book"));
        }
        menu.append_section(None, &section);
        rows::add_keys(&menu);
        self.menu.set_menu_model(Some(&menu));
    }

    pub fn update(self: &Rc<Self>, books: &[Book], contacts: &[Contact], blocked: &[Contact]) {
        let sorted = |list: &[Contact]| {
            let mut list = list.to_vec();
            // Umlauts sort as the locale has it.
            list.sort_by_cached_key(|c| {
                gtk::glib::FilenameCollationKey::from(c.name.to_lowercase())
            });
            list
        };
        let same = self
            .lists
            .borrow()
            .as_ref()
            .is_some_and(|l| l.books == books);
        self.lists.replace(Some(Lists {
            books: books.to_vec(),
            contacts: sorted(contacts),
            blocked: sorted(blocked),
        }));
        if !same {
            self.show_books(books);
        }
        self.fill();
        let person = self.person.borrow();
        if person.as_ref().is_some_and(|p| !p.renew()) {
            drop(person);
            self.close();
        }
    }

    fn choose(&self, place: rows::Place) {
        let key = format!("{} {}", place.0, place.1);
        if self.duo.shows(&key) {
            return;
        }
        let person = person::Page::new(&self.app, Who::Contact(place));
        self.duo.open(&key, &person.page);
        self.person.replace(Some(person));
    }

    pub fn close(&self) {
        self.person.replace(None);
        self.duo.close();
    }

    /// Its numbers are on the page next to the list.
    fn short_row(self: &Rc<Self>, contact: &Contact, place: rows::Place) -> adw::ActionRow {
        let details = match &contact.numbers[..] {
            [number] => format!("{} · {}", kind(number), number.number),
            numbers => numbers.iter().map(kind).collect::<Vec<_>>().join(", "),
        };
        let row = adw::ActionRow::builder()
            .title(&contact.name)
            .subtitle(details)
            .activatable(true)
            .use_markup(false)
            .build();
        duo::set_key(&row, &format!("{} {}", place.0, place.1));
        let weak = Rc::downgrade(self);
        row.connect_activated(move |_| {
            if let Some(this) = weak.upgrade() {
                this.choose(place);
            }
        });
        row
    }

    fn fill(self: &Rc<Self>) {
        self.duo.refill(|| self.fill_list());
    }

    fn fill_list(self: &Rc<Self>) {
        rows::clear(&self.content, self.groups.take());
        self.update_menu();
        let group = adw::PreferencesGroup::new();
        let needle = self.entry.text();
        let name = self.switch.active_name();
        let blocked = name.as_deref() == Some("blocked");
        let book = name.as_deref().and_then(|n| n.parse::<u32>().ok());
        let lists = self.lists.borrow();
        let list = match &*lists {
            None => &[][..],
            Some(lists) if blocked => &lists.blocked,
            Some(lists) => &lists.contacts,
        };
        let mut empty = true;
        for contact in list {
            if !blocked && contact.book != book {
                continue;
            }
            let hit = rows::matches(&needle, Some(&contact.name), None)
                || contact
                    .numbers
                    .iter()
                    .any(|n| rows::matches(&needle, None, Some(&n.number)));
            if !hit {
                continue;
            }
            empty = false;
            let place = contact.book.zip(contact.id).filter(|_| self.duo.is_wide());
            if blocked {
                group.add(&blocked_row(contact));
            } else if let Some(place) = place {
                group.add(&self.short_row(contact, place));
            } else {
                add_contact(&group, contact);
            }
        }
        match (&*lists, blocked) {
            _ if !empty => self.pane.content(),
            (None, _) => self.pane.loading(),
            _ if !needle.is_empty() => self.pane.not_found(),
            (_, true) => self.pane.empty(
                "call-stop-symbolic",
                &t("No Blocked Numbers"),
                &t("Block a number in the menu of a call"),
                None,
            ),
            (_, false) => self.pane.empty(
                "x-office-address-book-symbolic",
                &t("Phone Book Is Empty"),
                &t("All phones that use it see its contacts"),
                Some(
                    &gtk::Button::builder()
                        .label(t("Add Contact…"))
                        .action_name("app.add-contact")
                        .action_target(&"".to_variant())
                        .build(),
                ),
            ),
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
        let menu = place.map(rows::contact_menu);
        rows::add_number_actions(
            &row,
            &number.number,
            Some(&contact.name),
            false,
            menu.as_ref(),
        );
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
        rows::add_number_actions(&child, &number.number, Some(&contact.name), false, None);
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
    let books = books::books(app);
    let target = books::book_row(&t("Phone Book"), &books, app.selected_book());
    if old.is_some() {
        target.set_visible(false);
    }
    let numbers = Numbers::new(&numbers);
    if old.is_some() {
        numbers
            .group
            .set_description(Some(&t("Empty a field to remove its number")));
    }
    let form = Form::new(
        &if old.is_some() {
            t("Edit Contact")
        } else {
            t("Add Contact")
        },
        &t("Save"),
        &[
            &config::group("", &[name.upcast_ref(), target.upcast_ref()]),
            &numbers.group,
        ],
    );
    let field = name.clone();
    form.open(app, move |app, form| {
        let name = name.text().trim().to_owned();
        let numbers = numbers.get();
        if name.is_empty() {
            return form.complain(&t("Enter a name"));
        }
        let mut given = numbers.iter().filter(|n| !n.number.is_empty()).peekable();
        if given.peek().is_none() {
            return form.complain(&t("Enter a phone number"));
        }
        if let Some(wrong) = given.find(|n| !is_number(&n.number)) {
            return form.complain(&fill(&t("“{}” is not a phone number"), &wrong.number));
        }
        // Without a list, the router has the first one at least.
        let book = books.get(target.selected() as usize).map_or(0, |b| b.id);
        form.busy(true);
        let old = old.clone();
        app.request(
            move |router| async move {
                match old {
                    Some(old) => router.edit_contact(&old, &name, &numbers).await,
                    None => router.add_contact(book, &name, &numbers).await,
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

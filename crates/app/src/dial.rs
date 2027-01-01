//! Calls that the router makes for the app: a phone in the home rings, and
//! the number is dialled when somebody picks it up.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;
use klingeldraht_core::Error;
use klingeldraht_core::phonebook::Contact;

use crate::app::App;
use crate::config::{self, Form};
use crate::contacts::is_number;
use crate::phone;
use crate::rows;
use crate::settings;
use crate::text::{self, fill, t};

/// More would push the choice of the phone out of sight.
const HITS: usize = 4;

/// A number on its way to the phone that rings for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dialing {
    pub number: String,
    pub name: Option<String>,
    pub phone: String,
}

/// The router names its phones with their kind in front, such as
/// "DECT: Mobilteil 1".
pub fn phone_name(phone: &str) -> &str {
    phone.split_once(": ").map_or(phone, |(_, name)| name)
}

/// The names to show, with the kind only where it is needed.
fn labels(phones: &[String]) -> Vec<&str> {
    phones
        .iter()
        .map(|phone| {
            let name = phone_name(phone);
            let twice = phones.iter().filter(|p| phone_name(p) == name).count() > 1;
            if twice { phone } else { name }
        })
        .collect()
}

/// What the call is made with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum With {
    Here,
    /// A phone that rings for it.
    Phone(String),
}

/// Lets the user choose what to call with.
pub struct PhoneRow {
    pub row: adw::ComboRow,
    subtitle: String,
    phones: RefCell<Vec<String>>,
    /// Why there are none.
    trouble: RefCell<Option<String>>,
    choices: RefCell<Vec<With>>,
    /// What the router has now.
    current: RefCell<Option<String>>,
    /// Filling in the choices is no choice.
    filling: Cell<bool>,
}

impl PhoneRow {
    pub fn new(app: &Rc<App>, subtitle: &str) -> Rc<Self> {
        let this = Rc::new(Self {
            row: adw::ComboRow::builder()
                .title(t("Rings On"))
                .subtitle(t("Loading…"))
                .sensitive(false)
                .build(),
            subtitle: subtitle.to_owned(),
            phones: RefCell::default(),
            trouble: RefCell::new(Some(t("Loading…"))),
            choices: RefCell::default(),
            current: RefCell::default(),
            filling: Cell::default(),
        });
        // This computer needs no answer from the router.
        this.update(app);
        let weak = Rc::downgrade(&this);
        app.request(
            |router| async move { Ok((router.phones().await?, router.dialling_phone().await?)) },
            move |app, result| {
                if let Some(this) = weak.upgrade() {
                    this.fill(app, result);
                }
            },
        );
        let weak = Rc::downgrade(&this);
        this.row.connect_selected_notify(move |_| {
            if let Some(this) = weak.upgrade().filter(|t| !t.filling.get()) {
                this.explain();
            }
        });
        this
    }

    fn fill(&self, app: &Rc<App>, result: Result<(Vec<String>, Option<String>), Error>) {
        match result {
            Ok((phones, current)) => {
                self.trouble.replace(phones.is_empty().then(|| {
                    t("The router has no phone for this. It works with cordless phones and those plugged into the router.")
                }));
                self.phones.replace(phones);
                self.current.replace(current);
            }
            Err(e) => {
                self.trouble.replace(Some(text::error(&e)));
            }
        }
        self.update(app);
    }

    /// The choices there are now.
    pub fn update(&self, app: &Rc<App>) {
        let here = app.phone.is_on();
        let mut choices: Vec<With> = Vec::new();
        let mut names = Vec::new();
        if here {
            choices.push(With::Here);
            names.push(t("This Computer"));
        }
        let phones = self.phones.borrow();
        choices.extend(phones.iter().cloned().map(With::Phone));
        names.extend(labels(&phones).into_iter().map(ToOwned::to_owned));
        if here && *self.choices.borrow() == choices {
            return self.explain();
        }
        let wanted = if here && settings::computer().dial {
            Some(With::Here)
        } else {
            self.current.borrow().clone().map(With::Phone)
        };
        let at = choices.iter().position(|c| Some(c) == wanted.as_ref());
        self.filling.set(true);
        let names: Vec<_> = names.iter().map(String::as_str).collect();
        self.row.set_model(Some(&gtk::StringList::new(&names)));
        self.row
            .set_selected(at.map_or(gtk::INVALID_LIST_POSITION, |at| at as u32));
        self.row.set_sensitive(!choices.is_empty());
        self.row
            .set_title(&if here { t("Call With") } else { t("Rings On") });
        self.choices.replace(choices);
        self.filling.set(false);
        self.explain();
    }

    fn explain(&self) {
        let trouble = self
            .trouble
            .borrow()
            .clone()
            .filter(|_| self.choices.borrow().is_empty());
        self.row.set_subtitle(&match (trouble, self.chosen()) {
            (Some(trouble), _) => trouble,
            (None, Some(With::Here)) => t("Dials at once, without picking up"),
            (None, _) => self.subtitle.clone(),
        });
    }

    fn chosen(&self) -> Option<With> {
        self.choices
            .borrow()
            .get(self.row.selected() as usize)
            .cloned()
    }

    /// Hands every choice to the router at once.
    pub fn save_changes(self: &Rc<Self>, app: &Rc<App>) {
        let (weak, app) = (Rc::downgrade(self), app.clone());
        self.row.connect_selected_notify(move |_| {
            let Some(this) = weak.upgrade().filter(|t| !t.filling.get()) else {
                return;
            };
            let Some(chosen) = this.chosen() else {
                return;
            };
            remember(&app, &chosen);
            let With::Phone(phone) = chosen else {
                return;
            };
            if this.current.borrow().as_ref() == Some(&phone) {
                return;
            }
            let wanted = phone.clone();
            app.request(
                move |router| async move { router.set_dialling_phone(&phone).await },
                move |app, result| match result {
                    Ok(()) => {
                        this.current.replace(Some(wanted));
                    }
                    Err(e) => {
                        app.toast(&text::error(&e));
                        this.choices.take();
                        this.update(app);
                    }
                },
            );
        });
    }
}

/// The next call starts with the same choice.
fn remember(app: &Rc<App>, with: &With) {
    let mut computer = settings::computer();
    let here = *with == With::Here;
    if app.phone.is_on() && computer.dial != here {
        computer.dial = here;
        if let Err(e) = settings::set_computer(&computer) {
            app.toast(&fill(&t("Not saved: {}"), &e));
        }
    }
}

/// Name, number and kind of the numbers that fit, none without a needle.
pub fn hits<'a>(
    contacts: &'a [Contact],
    needle: &'a str,
) -> impl Iterator<Item = (&'a str, &'a str, String)> {
    contacts
        .iter()
        .flat_map(|c| c.numbers.iter().map(move |n| (c, n)))
        .filter(move |(c, n)| {
            !needle.trim().is_empty() && rows::matches(needle, Some(&c.name), Some(&n.number))
        })
        .map(|(c, n)| (c.name.as_str(), n.number.as_str(), crate::contacts::kind(n)))
}

/// The number in a link such as `tel:+49-30-23125014`. Codes for the router
/// have no place on a website, so `*` and `#` are refused.
pub fn link_number(link: &str) -> Option<String> {
    let (scheme, rest) = link.split_once(':')?;
    if !scheme.eq_ignore_ascii_case("tel") {
        return None;
    }
    let text = glib::Uri::unescape_string(rest, None::<&str>)?;
    // What follows is the area it belongs to, or an extension.
    let number = text.trim_start_matches('/').split(';').next()?.trim();
    (is_number(number) && !number.contains(['*', '#']) && number.len() <= 40)
        .then(|| number.to_owned())
}

/// Where a name or a number is typed, with what fits from the phone book.
struct Search {
    entry: adw::EntryRow,
    list: adw::PreferencesGroup,
    picked: Rc<RefCell<Option<(String, String)>>>,
}

impl Search {
    fn new(app: &Rc<App>, number: &str, name: Option<&str>) -> Self {
        let entry = config::entry(&t("Name or Number"), "");
        let list = config::group("", &[entry.upcast_ref()]);
        // The name belongs to the number it came with.
        let picked = Rc::new(RefCell::new(
            name.filter(|n| *n != number)
                .map(|n| (number.to_owned(), n.to_owned())),
        ));
        let shown: Rc<RefCell<Vec<adw::ActionRow>>> = Rc::default();
        entry.connect_changed({
            let (app, picked, list) = (app.clone(), picked.clone(), list.clone());
            move |entry| {
                for row in shown.take() {
                    list.remove(&row);
                }
                let text = entry.text();
                if picked.borrow().as_ref().is_some_and(|(n, _)| *n == *text) {
                    return;
                }
                picked.replace(None);
                let state = app.state.borrow();
                let contacts = state.data.as_ref().map_or(&[][..], |d| &d.contacts);
                for (name, number, kind) in hits(contacts, &text).take(HITS) {
                    let row = adw::ActionRow::builder()
                        .title(name)
                        .subtitle(rows::join(&[number.to_owned(), kind]))
                        .activatable(true)
                        .use_markup(false)
                        .build();
                    row.add_prefix(&gtk::Image::from_icon_name("avatar-default-symbolic"));
                    let (entry, picked) = (entry.downgrade(), picked.clone());
                    let chosen = (number.to_owned(), name.to_owned());
                    row.connect_activated(move |_| {
                        if let Some(entry) = entry.upgrade() {
                            picked.replace(Some(chosen.clone()));
                            entry.set_text(&chosen.0);
                            entry.grab_focus();
                            entry.set_position(-1);
                        }
                    });
                    list.add(&row);
                    shown.borrow_mut().push(row);
                }
            }
        });

        // Looks for the number in the phone book.
        entry.set_text(number);
        Self {
            entry,
            list,
            picked,
        }
    }

    fn focus(&self) {
        self.entry.grab_focus();
        self.entry.set_position(-1);
    }

    /// Number and name, if there is no doubt.
    fn target(&self, app: &App) -> Option<(String, Option<String>)> {
        let text = self.entry.text().trim().to_owned();
        let mut target = self
            .picked
            .borrow()
            .clone()
            .filter(|(n, _)| *n == text)
            .map(|(number, name)| (number, Some(name)));
        if target.is_none() && is_number(&text) {
            target = Some((text.clone(), None));
        }
        if target.is_none() {
            let state = app.state.borrow();
            let contacts = state.data.as_ref().map_or(&[][..], |d| &d.contacts);
            // A name with a single number leaves no doubt.
            let mut found = hits(contacts, &text);
            if let (Some((name, number, _)), None) = (found.next(), found.next()) {
                target = Some((number.to_owned(), Some(name.to_owned())));
            }
        }
        target
    }
}

/// Asks for a number. `number` and `name` are filled in, if there are any.
pub fn open(app: &Rc<App>, number: &str, name: Option<&str>) {
    // Another link was clicked meanwhile.
    if let Some(old) = app.window().and_then(|w| w.visible_dialog())
        && old.title() == t("Dial Number")
    {
        old.force_close();
    }
    let search = Rc::new(Search::new(app, number, name));
    let phone = PhoneRow::new(app, &t("Pick it up to start the call"));
    let form = Form::new(
        &t("Dial Number"),
        &t("Call"),
        &[&search.list, &config::group("", &[phone.row.upcast_ref()])],
    );
    form.set_height(460);

    let field = search.clone();
    form.open(app, move |app, form| {
        let Some((number, name)) = search.target(app) else {
            return form.complain(&t("Enter a number or pick one from the phone book"));
        };
        let Some(chosen) = phone.chosen() else {
            return form.complain(&t("Choose the phone that rings"));
        };
        remember(app, &chosen);
        let chosen = match chosen {
            With::Phone(phone) => phone,
            With::Here => {
                form.close();
                return phone::dial(app, number, name);
            }
        };
        let change = phone.current.borrow().as_ref() != Some(&chosen);
        form.busy(true);
        app.place_call(
            Dialing {
                number,
                name,
                phone: chosen,
            },
            change,
            move |app, result| form.done(app, result, &t("Pick up the phone")),
        );
    });
    field.focus();
}

/// Asks who should get the call that the user has on this computer.
pub fn transfer(app: &Rc<App>) {
    let Some(parent) = phone::parent(app) else {
        return;
    };
    let search = Rc::new(Search::new(app, "", None));
    let home = adw::PreferencesGroup::builder()
        .title(t("Phones on the Router"))
        .description(t(
            "They have internal numbers, such as **610. The router shows them in its list of phones.",
        ))
        .build();
    {
        let state = app.state.borrow();
        let contacts = state.data.as_ref().map_or(&[][..], |d| &d.contacts);
        let inside = contacts
            .iter()
            .flat_map(|c| c.numbers.iter().map(move |n| (c, n)))
            .filter(|(_, n)| n.kind == "intern");
        for (contact, number) in inside {
            let row = adw::ActionRow::builder()
                .title(&contact.name)
                .subtitle(fill(&t("Internal {}"), &number.number))
                .activatable(true)
                .use_markup(false)
                .build();
            row.add_prefix(&gtk::Image::from_icon_name("phone-old-symbolic"));
            let (search, chosen) = (
                Rc::downgrade(&search),
                (number.number.clone(), contact.name.clone()),
            );
            row.connect_activated(move |_| {
                if let Some(search) = search.upgrade() {
                    search.picked.replace(Some(chosen.clone()));
                    search.entry.set_text(&chosen.0);
                    search.focus();
                }
            });
            home.add(&row);
        }
    }
    let form = Form::new(
        &t("Transfer"),
        &t("Call"),
        &[
            &search.list,
            &home,
            &config::group(
                &t(
                    "The other side waits while you talk to the next one. You leave with “Connect”.",
                ),
                &[],
            ),
        ],
    );
    form.set_height(520);
    let field = search.clone();
    form.open_in(&parent, app, move |app, form| {
        let Some((number, name)) = search.target(app) else {
            return form.complain(&t("Enter a number or pick one from the phone book"));
        };
        form.close();
        phone::dial(app, number, name);
    });
    field.focus();
}

/// Asks first: a phone somewhere in the home starts to ring.
pub fn ask(app: &Rc<App>, number: String, name: String) {
    if app.phone.is_ready() && settings::computer().dial {
        let this = app.clone();
        return app.offer(
            &fill(&t("Call {}?"), &name),
            &fill(&t("This computer dials {}."), &number),
            &t("Call"),
            move || {
                let name = Some(name.clone()).filter(|n| *n != number);
                phone::dial(&this, number.clone(), name);
            },
        );
    }
    app.request(
        |router| async move { router.dialling_phone().await },
        move |app, phone| match phone {
            Err(e) => app.toast(&text::error(&e)),
            // No phone is chosen yet.
            Ok(None) => open(app, &number, Some(&name)),
            Ok(Some(phone)) => {
                let body = fill(
                    &fill(
                        &t("“{}” rings. When you pick up, the router dials {}."),
                        phone_name(&phone),
                    ),
                    &number,
                );
                let this = app.clone();
                let heading = fill(&t("Call {}?"), &name);
                let dialing = Dialing {
                    name: Some(name).filter(|n| *n != number),
                    number,
                    phone,
                };
                app.offer(&heading, &body, &t("Call"), move || {
                    this.place_call(dialing.clone(), false, |app, result| match result {
                        Ok(()) => app.toast(&t("Pick up the phone")),
                        Err(e) => app.toast(&text::error(&e)),
                    });
                });
            }
        },
    );
}

#[cfg(test)]
mod tests {
    use super::{labels, link_number};

    #[test]
    fn links() {
        for (link, number) in [
            ("tel:+49-30-23125014", "+49-30-23125014"),
            ("TEL:030%2023125%20014", "030 23125 014"),
            ("tel:23125014;phone-context=+4930", "23125014"),
            ("tel://03023125014", "03023125014"),
        ] {
            assert_eq!(link_number(link).as_deref(), Some(number), "{link}");
        }
        for bad in [
            "tel:%2396*5*",
            "tel:**9",
            "tel:",
            "mailto:030@example.org",
            "03023125014",
            "tel:030<b>",
        ] {
            assert_eq!(link_number(bad), None, "{bad}");
        }
    }

    #[test]
    fn names_of_phones() {
        let phones = ["DECT: Mobilteil 1", "FON1: Telefon", "FON2: Telefon", "Fax"];
        assert_eq!(
            labels(&phones.map(Into::into)),
            ["Mobilteil 1", "FON1: Telefon", "FON2: Telefon", "Fax"]
        );
    }
}

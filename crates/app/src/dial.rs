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
use crate::rows;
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

/// Lets the user choose the phone that rings.
pub struct PhoneRow {
    pub row: adw::ComboRow,
    phones: RefCell<Vec<String>>,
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
            phones: RefCell::default(),
            current: RefCell::default(),
            filling: Cell::default(),
        });
        let (weak, subtitle) = (Rc::downgrade(&this), subtitle.to_owned());
        app.request(
            |router| async move { Ok((router.phones().await?, router.dialling_phone().await?)) },
            move |_, result| {
                if let Some(this) = weak.upgrade() {
                    this.fill(result, &subtitle);
                }
            },
        );
        this
    }

    fn fill(&self, result: Result<(Vec<String>, Option<String>), Error>, subtitle: &str) {
        let (phones, current) = match result {
            Ok(found) => found,
            Err(e) => return self.row.set_subtitle(&text::error(&e)),
        };
        if phones.is_empty() {
            self.row.set_subtitle(&t(
                "The router has no phone for this. It works with cordless phones and those plugged into the router.",
            ));
            return;
        }
        self.filling.set(true);
        self.row
            .set_model(Some(&gtk::StringList::new(&labels(&phones))));
        let at = phones.iter().position(|p| Some(p) == current.as_ref());
        self.row
            .set_selected(at.map_or(gtk::INVALID_LIST_POSITION, |at| at as u32));
        self.row.set_subtitle(subtitle);
        self.row.set_sensitive(true);
        self.phones.replace(phones);
        self.current.replace(current);
        self.filling.set(false);
    }

    fn chosen(&self) -> Option<String> {
        self.phones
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
            let Some(phone) = this.chosen() else {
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
                        let old = this.current.borrow().clone();
                        let at = this
                            .phones
                            .borrow()
                            .iter()
                            .position(|p| Some(p) == old.as_ref());
                        this.filling.set(true);
                        this.row
                            .set_selected(at.map_or(gtk::INVALID_LIST_POSITION, |at| at as u32));
                        this.filling.set(false);
                    }
                },
            );
        });
    }
}

/// Name, number and kind of the numbers that fit.
fn hits<'a>(contacts: &'a [Contact], needle: &str) -> Vec<(&'a str, &'a str, String)> {
    if needle.trim().is_empty() {
        return Vec::new();
    }
    contacts
        .iter()
        .flat_map(|c| c.numbers.iter().map(move |n| (c, n)))
        .filter(|(c, n)| rows::matches(needle, Some(&c.name), Some(&n.number)))
        .map(|(c, n)| (c.name.as_str(), n.number.as_str(), crate::contacts::kind(n)))
        .take(HITS)
        .collect()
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

/// Asks for a number. `number` and `name` are filled in, if there are any.
pub fn open(app: &Rc<App>, number: &str, name: Option<&str>) {
    // Another link was clicked meanwhile.
    if let Some(old) = app.window().and_then(|w| w.visible_dialog())
        && old.title() == t("Dial Number")
    {
        old.force_close();
    }
    let entry = config::entry(&t("Name or Number"), "");
    let list = config::group("", &[entry.upcast_ref()]);
    let phone = PhoneRow::new(app, &t("Pick it up to start the call"));
    let form = Form::new(
        &t("Dial Number"),
        &t("Call"),
        &[&list, &config::group("", &[phone.row.upcast_ref()])],
    );
    form.set_height(460);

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
            for (name, number, kind) in hits(contacts, &text) {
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

    let field = entry.clone();
    form.open(app, move |app, form| {
        let text = entry.text().trim().to_owned();
        let mut target = picked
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
            if let [(name, number, _)] = hits(contacts, &text)[..] {
                target = Some((number.to_owned(), Some(name.to_owned())));
            }
        }
        let Some((number, name)) = target else {
            return form.complain(&t("Enter a number or pick one from the phone book."));
        };
        let Some(chosen) = phone.chosen() else {
            return form.complain(&t("Choose the phone that rings."));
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
    field.grab_focus();
    field.set_position(-1);
}

/// Asks first: a phone somewhere in the home starts to ring.
pub fn ask(app: &Rc<App>, number: String, name: String) {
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
                app.ask(
                    &heading,
                    &body,
                    Some((&t("Call"), adw::ResponseAppearance::Suggested)),
                    move || {
                        this.place_call(dialing.clone(), false, |app, result| match result {
                            Ok(()) => app.toast(&t("Pick up the phone")),
                            Err(e) => app.toast(&text::error(&e)),
                        });
                    },
                );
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

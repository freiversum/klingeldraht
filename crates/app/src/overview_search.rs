//! Contacts in the search of the GNOME overview. Only the running app
//! answers, GNOME does not start it for a search.

use std::collections::HashMap;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gio, glib};
use klingeldraht_core::phonebook::Contact;

use crate::app::App;
use crate::{dial, rows, shell};

/// Also in `data/de.linuxundich.Klingeldraht.search-provider.ini`.
const PATH: &str = "/de/linuxundich/Klingeldraht/SearchProvider";
const INTERFACE: &str = r#"<node><interface name="org.gnome.Shell.SearchProvider2">
<method name="GetInitialResultSet"><arg type="as" direction="in"/><arg type="as" direction="out"/></method>
<method name="GetSubsearchResultSet"><arg type="as" direction="in"/><arg type="as" direction="in"/><arg type="as" direction="out"/></method>
<method name="GetResultMetas"><arg type="as" direction="in"/><arg type="aa{sv}" direction="out"/></method>
<method name="ActivateResult"><arg type="s" direction="in"/><arg type="as" direction="in"/><arg type="u" direction="in"/></method>
<method name="LaunchSearch"><arg type="as" direction="in"/><arg type="u" direction="in"/></method>
</interface></node>"#;

/// GNOME shows five and counts the others.
const MOST: usize = 20;
/// A single letter fits nearly everybody.
const LEAST: usize = 2;

struct Hit {
    /// Stays the same when the phone book is loaded again.
    id: String,
    name: String,
    number: String,
    kind: String,
}

fn hits(contacts: &[Contact], terms: &[String]) -> Vec<Hit> {
    let needle = terms.join(" ");
    if needle.trim().chars().count() < LEAST {
        return Vec::new();
    }
    let mut hits: Vec<Hit> = Vec::new();
    for (name, number, kind) in dial::hits(contacts, &needle) {
        let id = id(name, number);
        // The same person may be in several phone books.
        if hits.iter().all(|h| h.id != id) {
            hits.push(Hit {
                id,
                name: name.to_owned(),
                number: number.to_owned(),
                kind,
            });
        }
        if hits.len() == MOST {
            break;
        }
    }
    hits
}

fn id(name: &str, number: &str) -> String {
    format!("{number}\n{name}")
}

/// Only what is in the phone book: anybody on the bus may call this.
fn find(contacts: &[Contact], wanted: &str) -> Option<Hit> {
    let (number, name) = wanted.split_once('\n')?;
    contacts
        .iter()
        .filter(|c| c.name == name)
        .flat_map(|c| &c.numbers)
        .find(|n| n.number == number)
        .map(|n| Hit {
            id: wanted.to_owned(),
            name: name.to_owned(),
            number: number.to_owned(),
            kind: crate::contacts::kind(n),
        })
}

fn meta(hit: Hit) -> HashMap<&'static str, glib::Variant> {
    let mut meta = HashMap::from([
        ("id", hit.id.to_variant()),
        ("name", hit.name.to_variant()),
        (
            "description",
            rows::join(&[hit.number, hit.kind]).to_variant(),
        ),
    ]);
    if let Some(icon) = gio::ThemedIcon::new("avatar-default-symbolic").serialize() {
        meta.insert("icon", icon);
    }
    meta
}

pub fn offer(app: &Rc<App>) {
    let Some(bus) = app.application().dbus_connection() else {
        return;
    };
    let interface = gio::DBusNodeInfo::for_xml(INTERFACE)
        .ok()
        .and_then(|n| n.lookup_interface("org.gnome.Shell.SearchProvider2"))
        .expect("a valid interface");
    let app = app.clone();
    let done = bus
        .register_object(PATH, &interface)
        .method_call(move |_, _, _, _, method, arguments, call| {
            match answer(&app, method, &arguments) {
                Some(answer) => call.return_value(answer.as_ref()),
                None => call.return_error(gio::DBusError::InvalidArgs, "unexpected arguments"),
            }
        })
        .build();
    if let Err(e) = done {
        eprintln!("klingeldraht: search: {e}");
    }
}

/// None if it makes no sense, and nothing inside if there is nothing to say.
fn answer(app: &Rc<App>, method: &str, arguments: &glib::Variant) -> Option<Option<glib::Variant>> {
    let contacts = || {
        let state = app.state.borrow();
        state
            .data
            .as_ref()
            .map_or_else(Vec::new, |d| d.contacts.clone())
    };
    let search = |terms: Vec<String>| {
        let ids: Vec<_> = hits(&contacts(), &terms)
            .into_iter()
            .map(|h| h.id)
            .collect();
        Some(Some((ids,).to_variant()))
    };
    match method {
        "GetInitialResultSet" => search(arguments.get::<(Vec<String>,)>()?.0),
        "GetSubsearchResultSet" => search(arguments.get::<(Vec<String>, Vec<String>)>()?.1),
        "GetResultMetas" => {
            let (ids,) = arguments.get::<(Vec<String>,)>()?;
            let contacts = contacts();
            let metas: Vec<_> = ids
                .iter()
                .filter_map(|id| find(&contacts, id))
                .map(meta)
                .collect();
            Some(Some((metas,).to_variant()))
        }
        "ActivateResult" => {
            let (id, _, _) = arguments.get::<(String, Vec<String>, u32)>()?;
            app.show();
            if let Some(hit) = find(&contacts(), &id) {
                app.dismiss_question();
                dial::ask(app, hit.number, hit.name);
            }
            Some(None)
        }
        "LaunchSearch" => {
            let (terms, _) = arguments.get::<(Vec<String>, u32)>()?;
            app.show();
            app.open(shell::CONTACTS);
            app.find_contacts(&terms.join(" "));
            Some(None)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{find, hits};
    use klingeldraht_core::phonebook::{Contact, Number};

    fn contact(book: u32, name: &str, numbers: &[&str]) -> Contact {
        Contact {
            book: Some(book),
            id: Some(1),
            name: name.into(),
            numbers: numbers
                .iter()
                .map(|n| Number {
                    kind: "home".into(),
                    number: (*n).into(),
                })
                .collect(),
        }
    }

    #[test]
    fn each_number_once() {
        let contacts = [
            contact(0, "Anna Albrecht", &["030 23125077", "0171 39200001"]),
            contact(1, "Anna Albrecht", &["030 23125077"]),
            contact(0, "Jonas Vogt", &["040 66969118"]),
        ];
        let found = |terms: &[&str]| {
            let terms: Vec<_> = terms.iter().map(|t| (*t).to_owned()).collect();
            hits(&contacts, &terms)
                .into_iter()
                .map(|h| h.number)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            found(&["albrecht", "anna"]),
            ["030 23125077", "0171 39200001"]
        );
        assert_eq!(found(&["040", "669"]), ["040 66969118"]);
        assert!(found(&["a"]).is_empty());
        assert!(found(&[]).is_empty());
        assert!(found(&["anna", "vogt"]).is_empty());
    }

    #[test]
    fn only_the_phone_book() {
        let contacts = [contact(0, "Jonas Vogt", &["040 66969118"])];
        assert!(find(&contacts, "040 66969118\nJonas Vogt").is_some());
        for bad in ["0900 1\nJonas Vogt", "040 66969118", "040 66969118\nX", ""] {
            assert!(find(&contacts, bad).is_none(), "{bad:?}");
        }
    }
}

//! Names from GNOME Contacts, read from Evolution Data Server. Nothing is
//! ever changed there.

use std::collections::HashMap;

use gtk::prelude::*;
use gtk::{gio, glib};
use klingeldraht_core::phonebook::Contact;
use klingeldraht_core::vcard;

const SOURCES: &str = "org.gnome.evolution.dataserver.Sources5";
const SOURCES_PATH: &str = "/org/gnome/evolution/dataserver/SourceManager";
const SOURCE: &str = "org.gnome.evolution.dataserver.Source";
const FACTORY: &str = "org.gnome.evolution.dataserver.AddressBook10";
const FACTORY_PATH: &str = "/org/gnome/evolution/dataserver/AddressBookFactory";
const BOOK: &str = "org.gnome.evolution.dataserver.AddressBook";
/// An address book in the internet may take a while.
const TIMEOUT: i32 = 30_000;

type Properties = HashMap<String, glib::Variant>;
type Objects = HashMap<glib::variant::ObjectPath, HashMap<String, Properties>>;

async fn call(
    name: &str,
    path: &str,
    interface: &str,
    method: &str,
    arguments: Option<glib::Variant>,
) -> Result<glib::Variant, glib::Error> {
    gio::bus_get_future(gio::BusType::Session)
        .await?
        .call_future(
            Some(name),
            path,
            interface,
            method,
            arguments.as_ref(),
            None,
            gio::DBusCallFlags::NONE,
            TIMEOUT,
        )
        .await
}

fn read<T: glib::variant::FromVariant>(answer: &glib::Variant) -> Result<T, glib::Error> {
    answer
        .get()
        .ok_or_else(|| glib::Error::new(gio::IOErrorEnum::InvalidData, "unexpected answer"))
}

/// Whether the service is installed.
pub async fn is_available() -> bool {
    let bus = "org.freedesktop.DBus";
    call(
        bus,
        "/org/freedesktop/DBus",
        bus,
        "ListActivatableNames",
        None,
    )
    .await
    .and_then(|a| read::<(Vec<String>,)>(&a))
    .is_ok_and(|(names,)| {
        [SOURCES, FACTORY]
            .iter()
            .all(|n| names.iter().any(|m| m == n))
    })
}

/// The contacts with a number of all address books that are switched on.
pub async fn contacts() -> Result<Vec<Contact>, glib::Error> {
    let answer = call(
        SOURCES,
        SOURCES_PATH,
        "org.freedesktop.DBus.ObjectManager",
        "GetManagedObjects",
        None,
    )
    .await?;
    let (objects,): (Objects,) = read(&answer)?;
    let mut contacts = Vec::new();
    for source in objects.values().filter_map(|o| o.get(SOURCE)) {
        let text = |key: &str| source.get(key).and_then(glib::Variant::get::<String>);
        let (Some(uid), Some(data)) = (text("UID"), text("Data")) else {
            continue;
        };
        if !is_book(&data) {
            continue;
        }
        // One that does not answer does not spoil the others.
        match read_book(&uid).await {
            Ok(mut list) => contacts.append(&mut list),
            Err(e) => eprintln!("klingeldraht: address book: {}", e.message()),
        }
    }
    // The order of the answers must not count as a change.
    contacts.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(contacts)
}

fn is_book(data: &str) -> bool {
    let file = glib::KeyFile::new();
    file.load_from_data(data, glib::KeyFileFlags::NONE).is_ok()
        && file.has_group("Address Book")
        && file.boolean("Data Source", "Enabled").unwrap_or(true)
}

async fn read_book(uid: &str) -> Result<Vec<Contact>, glib::Error> {
    let arguments = Some((uid,).to_variant());
    let answer = call(
        FACTORY,
        FACTORY_PATH,
        "org.gnome.evolution.dataserver.AddressBookFactory",
        "OpenAddressBook",
        arguments,
    )
    .await?;
    let (path, name): (String, String) = read(&answer)?;
    let ask = async |method, arguments| call(&name, &path, BOOK, method, arguments).await;
    let list = match ask("Open", None).await {
        Ok(_) => ask("GetContactList", Some(("(exists \"phone\")",).to_variant())).await,
        Err(e) => Err(e),
    };
    let _ = ask("Close", None).await;
    let (cards,): (Vec<String>,) = read(&list?)?;
    Ok(vcard::parse(cards.join("\n").as_bytes())
        .into_iter()
        .filter(|c| !c.numbers.is_empty())
        .collect())
}

#[cfg(test)]
mod tests {
    use super::is_book;

    #[test]
    fn only_address_books_that_are_on() {
        let source = |rest: &str| format!("\n[Data Source]\nDisplayName=x\n{rest}");
        assert!(is_book(&source(
            "Enabled=true\n\n[Address Book]\nBackendName=local\n"
        )));
        assert!(!is_book(&source("Enabled=false\n[Address Book]\n")));
        assert!(!is_book(&source("Enabled=true\n[Calendar]\n")));
        assert!(!is_book("nonsense"));
    }
}

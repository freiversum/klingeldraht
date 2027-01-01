//! Parts that several pages share.

// Builders set `use_markup` last: GTK announces the last property first, and a
// name with "&" would otherwise count as broken markup and end up in the log.

use adw::prelude::*;
use chrono::{Local, NaiveDate, NaiveDateTime};
use gtk::{gio, glib};
use klingeldraht_core::calls::{Call, Kind, Medium};

use crate::columns::Groups;
use crate::spam::{self, Mark};
use crate::text::{self, fill, t};

pub fn clear(page: &impl Groups, groups: Vec<adw::PreferencesGroup>) {
    for group in groups {
        page.take_out(&group);
    }
}

/// Opens a page in the interface of the router, see [`page_address`].
pub fn router_button(page: &str) -> gtk::Button {
    gtk::Button::builder()
        .label(t("Open Router"))
        .valign(gtk::Align::Center)
        .action_name("app.open-router")
        .action_target(&page.to_variant())
        .build()
}

pub fn retry_button() -> gtk::Button {
    gtk::Button::builder()
        .label(t("Try Again"))
        .action_name("app.refresh")
        .build()
}

/// The pages are those of FRITZ!OS 8. The login page passes the target on, a
/// version that does not know it shows its overview instead.
pub fn page_address(host: &str, page: &str) -> String {
    format!("http://{host}/?forward=/{page}")
}

/// For a part of a page with nothing in it. A whole page has a `Pane`.
pub fn placeholder(text: &str) -> adw::ActionRow {
    adw::ActionRow::builder()
        .title(text)
        .css_classes(["dimmed"])
        .build()
}

pub fn loading() -> adw::ActionRow {
    let row = placeholder(&t("Loading…"));
    row.add_prefix(&adw::Spinner::new());
    row
}

/// Gives every item an access key, for German other ones than for English.
pub fn add_keys(menu: &gio::Menu) {
    fn walk(menu: &gio::Menu, taken: &mut Vec<char>) {
        for at in 0..menu.n_items() {
            if let Some(section) = menu.item_link(at, gio::MENU_LINK_SECTION) {
                if let Ok(section) = section.downcast() {
                    walk(&section, taken);
                }
                continue;
            }
            let label = menu
                .item_attribute_value(at, gio::MENU_ATTRIBUTE_LABEL, None)
                .and_then(|l| l.get::<String>());
            // Once is enough for menus that are filled again.
            if let Some(label) = label.filter(|l| !l.contains('_')) {
                let item = gio::MenuItem::from_model(menu, at);
                item.set_label(Some(&text::with_key(&label, taken)));
                menu.remove(at);
                menu.insert_item(at, &item);
            }
        }
    }
    walk(menu, &mut Vec::new());
}

/// The buttons of a dialog that does one thing, with access keys that differ.
pub fn cancel_and(label: &str) -> (gtk::Button, gtk::Button) {
    let mut taken = Vec::new();
    let cancel = gtk::Button::with_mnemonic(&text::with_key(&t("Cancel"), &mut taken));
    let action = gtk::Button::with_mnemonic(&text::with_key(label, &mut taken));
    action.add_css_class("suggested-action");
    (cancel, action)
}

pub fn search_button() -> gtk::ToggleButton {
    gtk::ToggleButton::builder()
        .icon_name("system-search-symbolic")
        .tooltip_text(t("Search"))
        .build()
}

/// Search field that the button and typing open.
pub fn search_bar(
    button: &gtk::ToggleButton,
    page: &impl IsA<gtk::Widget>,
) -> (gtk::SearchEntry, gtk::SearchBar) {
    let entry = gtk::SearchEntry::builder()
        .placeholder_text(t("Name or number"))
        .hexpand(true)
        .build();
    let bar = gtk::SearchBar::builder()
        .child(
            &adw::Clamp::builder()
                .maximum_size(400)
                .child(&entry)
                .build(),
        )
        .build();
    bar.connect_entry(&entry);
    bar.set_key_capture_widget(Some(page));
    button
        .bind_property("active", &bar, "search-mode-enabled")
        .bidirectional()
        .build();
    (entry, bar)
}

/// Compares names by letters, with the words in any order, and numbers by digits.
pub fn matches(needle: &str, name: Option<&str>, number: Option<&str>) -> bool {
    let needle = needle.trim().to_lowercase();
    let in_name = |name: &str| {
        let name = name.to_lowercase();
        needle.split_whitespace().all(|word| name.contains(word))
    };
    if needle.is_empty() || name.is_some_and(in_name) {
        return true;
    }
    let digits = |t: &str| t.chars().filter(char::is_ascii_digit).collect::<String>();
    let wanted = digits(&needle);
    // "+49 171" is the same as "0171" to a person.
    let wanted = match needle.strip_prefix("+49") {
        Some(rest) => digits(rest),
        None => wanted,
    };
    !wanted.is_empty()
        && !needle.contains(char::is_alphabetic)
        && number.is_some_and(|n| digits(n).contains(&wanted))
}

/// Phone book and id, for the actions with contacts.
pub type Place = (u32, u32);

pub fn contact_menu(place: Place) -> gio::Menu {
    let menu = gio::Menu::new();
    let target = place.to_variant();
    menu.append_item(&item(&t("Edit…"), "app.edit-contact", &target));
    menu.append_item(&item(&t("Delete…"), "app.delete-contact", &target));
    menu
}

/// Call back, and a menu with the rest.
pub fn add_number_actions(
    row: &impl IsA<adw::ActionRow>,
    number: &str,
    name: Option<&str>,
    can_report: bool,
    extra: Option<&gio::Menu>,
) {
    let target = (number, name.unwrap_or(number)).to_variant();
    row.add_suffix(
        &gtk::Button::builder()
            .icon_name("call-start-symbolic")
            .tooltip_text(t("Call"))
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .action_name("app.dial")
            .action_target(&target)
            .build(),
    );
    let menu = gio::Menu::new();
    menu.append_item(&item(
        &t("Copy Number"),
        "app.copy-number",
        &number.to_variant(),
    ));
    if name.is_none() {
        menu.append_item(&item(
            &t("Add to Phone Book…"),
            "app.add-contact",
            &number.to_variant(),
        ));
    }
    menu.append_item(&item(&t("Block Number…"), "app.block", &target));
    if can_report {
        menu.append_item(&report_item(number));
    }
    if let Some(extra) = extra {
        menu.append_section(None, extra);
    }
    row.add_suffix(&menu_button(&menu));
}

pub fn item(label: &str, action: &str, target: &glib::Variant) -> gio::MenuItem {
    let item = gio::MenuItem::new(Some(label), None);
    item.set_action_and_target_value(Some(action), Some(target));
    item
}

fn report_item(number: &str) -> gio::MenuItem {
    item(
        &t("Report as Spam…"),
        "app.report-spam",
        &number.to_variant(),
    )
}

pub fn menu_button(menu: &gio::Menu) -> gtk::MenuButton {
    add_keys(menu);
    gtk::MenuButton::builder()
        .icon_name("view-more-symbolic")
        .tooltip_text(t("More"))
        .valign(gtk::Align::Center)
        .css_classes(["flat"])
        .menu_model(menu)
        .build()
}

/// For the header of a page.
pub fn page_menu(menu: &gio::Menu) -> gtk::MenuButton {
    add_keys(menu);
    gtk::MenuButton::builder()
        .icon_name("view-more-symbolic")
        .tooltip_text(t("More Options"))
        .menu_model(menu)
        .build()
}

fn plain_property(name: &str, value: &str) -> adw::ActionRow {
    adw::ActionRow::builder()
        .title(name)
        .subtitle(value)
        .subtitle_selectable(true)
        .css_classes(["property"])
        .use_markup(false)
        .build()
}

pub fn copy_button(value: &str) -> gtk::Button {
    gtk::Button::builder()
        .icon_name("edit-copy-symbolic")
        .tooltip_text(t("Copy"))
        .valign(gtk::Align::Center)
        .css_classes(["flat"])
        .action_name("app.copy-text")
        .action_target(&value.to_variant())
        .build()
}

/// A name and a value that can be copied.
pub fn property(name: &str, value: &str) -> adw::ActionRow {
    let row = plain_property(name, value);
    row.add_suffix(&copy_button(value));
    row
}

/// Like [`property`], but the value can only be read after a click.
pub fn secret(name: &str, value: &str) -> adw::ActionRow {
    // Always as many, the length is nobody's business either.
    const HIDDEN: &str = "••••••••";
    let row = plain_property(name, HIDDEN);
    row.set_subtitle_selectable(false);
    let eye = gtk::ToggleButton::builder()
        .icon_name("view-reveal-symbolic")
        .tooltip_text(t("Show Password"))
        .valign(gtk::Align::Center)
        .css_classes(["flat"])
        .build();
    let (weak, copy) = (row.downgrade(), copy_button(value));
    let value = value.to_owned();
    eye.connect_toggled(move |eye| {
        let (shown, Some(row)) = (eye.is_active(), weak.upgrade()) else {
            return;
        };
        row.set_subtitle(if shown { &value } else { HIDDEN });
        row.set_subtitle_selectable(shown);
        eye.set_icon_name(if shown {
            "view-conceal-symbolic"
        } else {
            "view-reveal-symbolic"
        });
        eye.set_tooltip_text(Some(&if shown {
            t("Hide Password")
        } else {
            t("Show Password")
        }));
    });
    row.add_suffix(&eye);
    row.add_suffix(&copy);
    row
}

/// Icon and name of what happened.
pub fn call_kind(call: &Call) -> (&'static str, String) {
    match (call.kind, call.medium) {
        (Kind::Missed, _) => ("call-missed-symbolic", t("Missed")),
        (Kind::Rejected, _) => ("call-stop-symbolic", t("Rejected")),
        (Kind::Outgoing | Kind::ActiveOutgoing, _) => ("call-outgoing-symbolic", t("Outgoing")),
        (_, Medium::AnsweringMachine) => ("call-missed-symbolic", t("Answering machine")),
        _ => ("call-incoming-symbolic", t("Incoming")),
    }
}

/// `short` leaves out what is right next to it, see [`crate::person`].
pub fn call_row(call: &Call, mark: &Mark, with_day: bool, short: bool) -> adw::ActionRow {
    let (icon, kind) = call_kind(call);
    let title = call
        .name
        .clone()
        .or_else(|| call.number.clone())
        .unwrap_or_else(|| t("Withheld number"));
    let mut details: Vec<_> = mark.hit.as_ref().map(spam::title).into_iter().collect();
    details.push(kind);
    if call.name.is_some() && !short {
        details.extend(call.number.clone());
    }
    if call.minutes > 0 && call.medium == Medium::Voice {
        details.push(fill(&t("{} min"), &call.minutes.to_string()));
    }
    details.extend(call.date.map(|d| {
        if with_day {
            when(d)
        } else {
            d.format("%H:%M").to_string()
        }
    }));
    let row = adw::ActionRow::builder()
        .title(title)
        .subtitle(join(&details))
        .use_markup(false)
        .build();
    let image = gtk::Image::from_icon_name(icon);
    if mark.hit.is_some() {
        image.set_icon_name(Some("dialog-warning-symbolic"));
        image.add_css_class("warning");
    }
    row.add_prefix(&image);
    let delete = delete_call_menu(call);
    match call.number.as_ref().filter(|_| !short) {
        Some(number) => {
            let name = call.name.as_deref();
            add_number_actions(&row, number, name, mark.can_report, Some(&delete));
        }
        None => {
            let menu = gio::Menu::new();
            // The rest is next to the list.
            if let Some(number) = call.number.as_ref().filter(|_| mark.can_report) {
                menu.append_item(&report_item(number));
            }
            menu.append_section(None, &delete);
            row.add_suffix(&menu_button(&menu));
        }
    }
    row
}

/// Finds a call again, also one in the archive.
pub fn call_target(call: &Call) -> glib::Variant {
    klingeldraht_core::hidden::key(call).to_variant()
}

pub fn delete_call_menu(call: &Call) -> gio::Menu {
    let menu = gio::Menu::new();
    menu.append_item(&item(&t("Delete"), "app.delete-call", &call_target(call)));
    if let Some(number) = &call.number {
        let who = call.name.as_ref().unwrap_or(number);
        let target = (number.as_str(), who.as_str()).to_variant();
        menu.append_item(&item(
            &t("Delete All With This Number…"),
            "app.delete-calls-of",
            &target,
        ));
    }
    menu
}

/// Narrow windows wrap the line, but never in front of a dot or inside a part.
pub fn join(details: &[String]) -> String {
    details
        .iter()
        .map(|d| d.replace(' ', "\u{a0}"))
        .collect::<Vec<_>>()
        .join("\u{a0}· ")
}

pub fn day(date: NaiveDate) -> String {
    match (Local::now().date_naive() - date).num_days() {
        0 => t("Today"),
        1 => t("Yesterday"),
        _ => self::date(date),
    }
}

/// As the language of the desktop writes it.
pub fn date(date: NaiveDate) -> String {
    use chrono::Datelike;
    glib::DateTime::from_local(
        date.year(),
        date.month() as i32,
        date.day() as i32,
        0,
        0,
        0.0,
    )
    .and_then(|d| d.format("%x"))
    .map_or_else(|_| date.to_string(), Into::into)
}

pub fn when(date: NaiveDateTime) -> String {
    let time = date.format("%H:%M").to_string();
    if date.date() == Local::now().date_naive() {
        time
    } else {
        format!("{}, {time}", day(date.date()))
    }
}

#[cfg(test)]
mod tests {
    use super::matches;

    #[test]
    fn pages_of_the_router() {
        assert_eq!(
            super::page_address("fritz.box", "users/apps"),
            "http://fritz.box/?forward=/users/apps"
        );
    }

    #[test]
    fn search() {
        let (name, number) = (Some("Praxis Dr. Lindner"), Some("030 23125-014"));
        for hit in [
            "",
            " lind",
            "lindner praxis",
            "23125014",
            "+49 30 23125",
            "030/231",
        ] {
            assert!(matches(hit, name, number), "{hit}");
        }
        for miss in ["vogt", "praxis vogt", "0171", "praxis 030", "-"] {
            assert!(!matches(miss, name, number), "{miss}");
        }
    }
}

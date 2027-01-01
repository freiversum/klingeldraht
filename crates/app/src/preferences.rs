//! The preferences of the app itself. What belongs to the router has a page
//! of its own, see [`crate::config`].

use std::rc::Rc;

use adw::prelude::*;
use gtk::gio;

use crate::app::{App, Stored};
use crate::dial::PhoneRow;
use crate::phone_setup;
use crate::quiet;
use crate::rows;
use crate::settings::{self, Fax, Notify};
use crate::spam;
use crate::text::{self, fill, nt, t};

pub struct Preferences {
    pub dialog: adw::PreferencesDialog,
    printer: adw::ActionRow,
    printer_button: gtk::Button,
    test: adw::ActionRow,
    phone: phone_setup::Group,
    spam: spam::Group,
    data: DataPage,
    /// Waits for its answer.
    dialling: Rc<PhoneRow>,
}

impl Preferences {
    pub fn new(app: &Rc<App>) -> Self {
        let general = adw::PreferencesGroup::new();
        general.add(&background_row(app));
        general.add(&record_row(app));

        let notify = adw::PreferencesGroup::builder()
            .title(t("Notifications"))
            .build();
        let notice = |title: String, field: fn(&mut Notify) -> &mut bool| {
            let row = adw::SwitchRow::builder()
                .title(title)
                .active(*field(&mut settings::notify()))
                .build();
            let app = app.clone();
            row.connect_active_notify(move |row| {
                let mut notify = settings::notify();
                *field(&mut notify) = row.is_active();
                saved(&app, settings::set_notify(&notify));
            });
            row
        };
        notify.add(&notice(t("Incoming Calls"), |n| &mut n.calls));
        notify.add(&notice(t("Missed Calls"), |n| &mut n.missed));
        notify.add(&notice(t("Received Faxes"), |n| &mut n.faxes));
        let devices = notice(t("New Devices in the Home Network"), |n| &mut n.devices);
        devices.connect_active_notify({
            let app = app.clone();
            move |_| app.follow_devices()
        });
        notify.add(&devices);
        notify.add(&notice(t("Internet Outages"), |n| &mut n.outages));

        let printer_button = gtk::Button::builder().valign(gtk::Align::Center).build();
        printer_button.connect_clicked({
            let app = app.clone();
            move |_| app.switch_printer()
        });
        let printer = adw::ActionRow::builder()
            .title(t("Printer “Klingeldraht Fax”"))
            .build();
        printer.add_suffix(&printer_button);
        let test = adw::ActionRow::builder().title(t("Test Fax")).build();
        test.add_suffix(
            &gtk::Button::builder()
                .label(t("Send…"))
                .valign(gtk::Align::Center)
                .action_name("app.test-fax")
                .build(),
        );
        let tools = adw::PreferencesGroup::new();
        tools.add(&printer);
        tools.add(&test);

        let computer = phone_setup::Group::new(app);
        let calls = adw::PreferencesGroup::builder().title(t("Calling")).build();
        let phone = PhoneRow::new(app, &t("When you call someone from the app"));
        phone.save_changes(app);
        calls.add(&phone.row);
        if let Some(row) = links_row(app) {
            calls.add(&row);
        }

        let talks = adw::PreferencesGroup::builder()
            .title(t("While Somebody Is on the Phone"))
            .build();
        talks.add(&music_row(app));
        if let Some(row) = quiet_row(app) {
            talks.add(&row);
        }

        let spam = spam::Group::new(app);
        let lists = lists(app);

        let data = DataPage::new();

        let page = |title: String, icon: &str, groups: &[&adw::PreferencesGroup]| {
            let page = adw::PreferencesPage::builder()
                .title(title)
                .icon_name(icon)
                .build();
            for group in groups {
                page.add(*group);
            }
            page
        };
        let pages = [
            page(
                t("General"),
                "preferences-system-symbolic",
                &[&general, &notify],
            ),
            page(
                t("Phone"),
                "phone-old-symbolic",
                &[&computer.group, &calls, &talks, &spam.group, &lists],
            ),
            page(t("Fax"), "printer-symbolic", &[&fax(app), &tools]),
            page(t("Data"), "user-trash-symbolic", &[&data.stored, &data.all]),
        ];
        let dialog = adw::PreferencesDialog::builder()
            .title(t("Preferences"))
            .content_width(520)
            .content_height(560)
            .build();
        for page in &pages {
            dialog.add(page);
        }
        let this = Self {
            dialog,
            printer,
            printer_button,
            test,
            phone: computer,
            spam,
            data,
            dialling: phone,
        };
        this.update_printer(settings::fax().printer);
        this
    }

    pub fn update_stored(&self, stored: &Stored) {
        self.data.update(stored);
    }

    pub fn update_spam(&self, app: &App) {
        self.spam.update(app);
    }

    pub fn update_phone(&self, app: &Rc<App>) {
        self.phone.update(app);
        self.dialling.update(app);
    }

    /// What the test does, or why it cannot be done now.
    pub fn update_test(&self, state: &str) {
        self.test.set_subtitle(state);
    }

    pub fn update_printer(&self, on: bool) {
        self.printer.set_subtitle(&if on {
            t("Pick it in the print dialog of any program")
        } else {
            t("Lets every program send a fax by printing")
        });
        self.printer_button
            .set_label(&if on { t("Remove…") } else { t("Set Up…") });
    }
}

/// What is kept on this computer, to delete it.
struct DataPage {
    stored: adw::PreferencesGroup,
    all: adw::PreferencesGroup,
    calls: (adw::ActionRow, gtk::Button),
    faxes: (adw::ActionRow, gtk::Button),
    record: (adw::ActionRow, gtk::Button),
    spam: (adw::ActionRow, gtk::Button),
    everything: adw::ButtonRow,
}

impl DataPage {
    fn new() -> Self {
        let row = |title: String, action: &str| {
            let row = adw::ActionRow::builder()
                .title(title)
                .use_markup(false)
                .build();
            let button = gtk::Button::builder()
                .label(t("Delete…"))
                .valign(gtk::Align::Center)
                .build();
            let action = action.to_owned();
            button.connect_clicked(move |button| {
                let _ = button.activate_action(&action, None);
            });
            row.add_suffix(&button);
            (row, button)
        };
        let calls = row(t("Archive of Calls"), "app.delete-archive");
        let faxes = row(t("Sent Faxes"), "app.delete-sent");
        let record = row(t("Data Usage and Outages"), "app.delete-record");
        let spam = row(t("Spam Callers"), "app.delete-spam");
        let stored = adw::PreferencesGroup::builder()
            .title(t("On This Computer"))
            .description(t(
                "Only you can read these files, but they are not encrypted",
            ))
            .build();
        for (row, _) in [&calls, &faxes, &record, &spam] {
            stored.add(row);
        }
        let everything = adw::ButtonRow::builder()
            .title(t("Delete All Data…"))
            .build();
        everything.add_css_class("destructive-action");
        everything.connect_activated(|row| {
            let _ = row.activate_action("app.delete-stored", None);
        });
        let all = adw::PreferencesGroup::new();
        all.add(&everything);
        Self {
            stored,
            all,
            calls,
            faxes,
            record,
            spam,
            everything,
        }
    }

    fn update(&self, stored: &Stored) {
        let show = |(row, button): &(adw::ActionRow, gtk::Button), text: Option<String>| {
            button.set_sensitive(text.is_some());
            row.set_subtitle(&text.unwrap_or_else(|| t("Nothing kept")));
        };
        let count = |text: String, n: usize| fill(&text, &n.to_string());
        let calls = nt("{} call", "{} calls", stored.calls);
        show(
            &self.calls,
            (stored.calls > 0).then(|| count(calls, stored.calls)),
        );
        let faxes = nt("{} fax", "{} faxes", stored.faxes);
        show(
            &self.faxes,
            (stored.faxes > 0)
                .then(|| rows::join(&[count(faxes, stored.faxes), text::bytes(stored.size)])),
        );
        show(
            &self.record,
            stored.record.then(|| match stored.since {
                Some(day) => fill(&t("Since {}"), &rows::date(day)),
                None => t("Connection Log"),
            }),
        );
        // Most people never have any.
        self.spam.0.set_visible(stored.spam > 0);
        let spam = nt("{} number", "{} numbers", stored.spam);
        show(
            &self.spam,
            (stored.spam > 0).then(|| count(spam, stored.spam)),
        );
        self.everything.set_sensitive(
            stored.calls > 0 || stored.faxes > 0 || stored.record || stored.spam > 0,
        );
    }
}

fn lists(app: &Rc<App>) -> adw::PreferencesGroup {
    let keep = adw::SwitchRow::builder()
        .title(t("Keep Calls"))
        .subtitle(t("On this computer, even after the router deletes them"))
        .active(settings::keep_calls())
        .build();
    keep.connect_active_notify({
        let app = app.clone();
        move |row| {
            saved(&app, settings::set_keep_calls(row.is_active()));
            app.update_archive();
        }
    });
    let names = adw::SwitchRow::builder()
        .title(t("Names From GNOME Contacts"))
        .subtitle(t(
            "For numbers that are not in the phone book of the router",
        ))
        .active(settings::gnome_names())
        .visible(false)
        .build();
    names.connect_active_notify({
        let app = app.clone();
        move |row| {
            saved(&app, settings::set_gnome_names(row.is_active()));
            app.load_names();
        }
    });
    let weak = names.downgrade();
    gtk::glib::spawn_future_local(async move {
        let there = crate::address_book::is_available().await;
        if let Some(names) = weak.upgrade() {
            names.set_visible(there);
        }
    });
    let group = adw::PreferencesGroup::builder()
        .title(t("Calls and Names"))
        .build();
    group.add(&keep);
    group.add(&names);
    group
}

/// The same values the dialog for sending starts with.
fn fax(app: &Rc<App>) -> adw::PreferencesGroup {
    let old = settings::fax();
    let lines = {
        let state = app.state.borrow();
        state
            .data
            .as_ref()
            .map(|d| d.numbers.clone())
            .unwrap_or_default()
    };
    let save = |app: &Rc<App>, change: &dyn Fn(&mut Fax)| {
        let mut fax = settings::fax();
        change(&mut fax);
        saved(app, settings::set_fax(&fax));
    };
    let sender = adw::EntryRow::builder()
        .title(t("Sender Name"))
        .text(&old.sender)
        .show_apply_button(true)
        .build();
    sender.connect_apply({
        let app = app.clone();
        move |row| save(&app, &|f| f.sender = row.text().trim().to_owned())
    });
    let from = adw::ComboRow::builder()
        .title(t("Send From"))
        .model(&gtk::StringList::new(
            &lines.iter().map(String::as_str).collect::<Vec<_>>(),
        ))
        .visible(lines.len() > 1)
        .build();
    if let Some(at) = lines.iter().position(|l| *l == old.line) {
        from.set_selected(at as u32);
    }
    from.connect_selected_notify({
        let app = app.clone();
        move |row| {
            if let Some(line) = lines.get(row.selected() as usize) {
                save(&app, &|f| f.line = line.clone());
            }
        }
    });
    let fine = adw::SwitchRow::builder()
        .title(t("Fine Resolution"))
        .subtitle(t("Easier to read, takes longer"))
        .active(!old.coarse)
        .build();
    fine.connect_active_notify({
        let app = app.clone();
        move |row| save(&app, &|f| f.coarse = !row.is_active())
    });
    let group = adw::PreferencesGroup::builder().title(t("Sending")).build();
    group.add(&sender);
    group.add(&from);
    group.add(&fine);
    group
}

fn saved(app: &Rc<App>, result: Result<(), String>) {
    if let Err(e) = result {
        app.toast(&fill(&t("Not saved: {}"), &e));
    }
}

const PHONE_LINK: &str = "x-scheme-handler/tel";

/// Which app opens phone links. `None` without an installed desktop file.
fn links_row(app: &Rc<App>) -> Option<adw::ActionRow> {
    let id = format!("{}.desktop", crate::APP_ID);
    let own = gio::AppInfo::all()
        .into_iter()
        .find(|a| a.id().as_deref() == Some(id.as_str()))?;
    let row = adw::ActionRow::builder()
        .title(t("Phone Links"))
        .use_markup(false)
        .build();
    let button = gtk::Button::builder()
        .label(t("Use Klingeldraht"))
        .valign(gtk::Align::Center)
        .build();
    row.add_suffix(&button);
    let update = {
        let (row, button) = (row.downgrade(), button.downgrade());
        move || {
            let (Some(row), Some(button)) = (row.upgrade(), button.upgrade()) else {
                return;
            };
            let current = gio::AppInfo::default_for_type(PHONE_LINK, false);
            let is_own = current.as_ref().and_then(|a| a.id()).as_deref() == Some(id.as_str());
            row.set_subtitle(&match &current {
                _ if is_own => t("Klingeldraht dials numbers on websites"),
                Some(other) => fill(&t("Opened with {} so far"), &other.display_name()),
                None => t("Not opened by any app so far"),
            });
            button.set_visible(!is_own);
        }
    };
    update();
    let app = app.clone();
    button.connect_clicked(move |_| {
        if let Err(e) = own.set_as_default_for_type(PHONE_LINK) {
            app.toast(&fill(&t("Not saved: {}"), e.message()));
        }
        update();
    });
    Some(row)
}

fn music_row(app: &Rc<App>) -> adw::SwitchRow {
    let row = adw::SwitchRow::builder()
        .title(t("Pause Music"))
        .subtitle(t("It plays on afterwards"))
        .active(settings::pause_music())
        .build();
    row.connect_active_notify({
        let app = app.clone();
        move |row| {
            saved(&app, settings::set_pause_music(row.is_active()));
            app.follow_calls();
        }
    });
    row
}

fn record_row(app: &Rc<App>) -> adw::SwitchRow {
    let row = adw::SwitchRow::builder()
        .title(t("Record Data Usage and Outages"))
        .subtitle(t("Only on this computer, for the page “Internet”"))
        .active(settings::record())
        .build();
    row.connect_active_notify({
        let app = app.clone();
        move |row| {
            saved(&app, settings::set_record(row.is_active()));
            app.follow_record();
        }
    });
    row
}

/// Also part of the setup.
pub fn background_row(app: &Rc<App>) -> adw::SwitchRow {
    let row = adw::SwitchRow::builder()
        .title(t("Run in Background"))
        .subtitle(t(
            "Reports calls without a window and starts when you log in",
        ))
        .active(settings::background())
        .build();
    row.connect_active_notify({
        let app = app.clone();
        move |row| {
            saved(&app, settings::set_background(row.is_active()));
            app.update_hold();
        }
    });
    row
}

/// `None` on other desktops than GNOME.
fn quiet_row(app: &Rc<App>) -> Option<adw::SwitchRow> {
    if !quiet::is_possible() {
        return None;
    }
    let row = adw::SwitchRow::builder()
        .title(t("Do Not Disturb"))
        .subtitle(t(
            "Notifications only go to the list, more calls get through",
        ))
        .active(settings::quiet())
        .build();
    row.connect_active_notify({
        let app = app.clone();
        move |row| {
            saved(&app, settings::set_quiet(row.is_active()));
            app.follow_calls();
        }
    });
    Some(row)
}

mod address_book;
mod app;
mod books;
mod calls;
mod columns;
mod config;
mod contacts;
mod device;
mod devices;
mod dial;
mod duo;
mod event_log;
mod fax;
mod fax_send;
mod fax_test;
mod home;
mod internet;
mod messages;
mod music;
mod news;
mod nm;
mod notify;
mod overview_search;
mod pane;
mod person;
mod phone;
mod phone_setup;
mod phone_window;
mod preferences;
mod printer;
mod quiet;
mod rows;
mod settings;
mod setup;
mod shell;
mod shortcuts;
mod sound;
mod spam;
mod talks;
mod text;
mod usage;
mod vpn;
mod wifi;

use std::os::unix::process::CommandExt;
use std::process::Command;

use adw::prelude::*;
use gtk::{gio, glib};

/// The only place with the app ID, besides the file names in `data/`.
pub const APP_ID: &str = "de.linuxundich.Klingeldraht";

fn main() -> glib::ExitCode {
    text::init();
    let application = adw::Application::builder()
        .application_id(APP_ID)
        .flags(gio::ApplicationFlags::HANDLES_COMMAND_LINE)
        .build();
    application.add_main_option(
        "background",
        glib::Char::from(b'b'),
        glib::OptionFlags::NONE,
        glib::OptionArg::None,
        &text::t("Report calls without opening a window"),
        None,
    );
    let app = app::App::new(&application);
    application.connect_startup({
        let app = app.clone();
        move |_| app.startup()
    });
    application.connect_command_line({
        let app = app.clone();
        move |_, line| {
            let background = line
                .options_dict()
                .lookup::<bool>("background")
                .ok()
                .flatten()
                .unwrap_or(false);
            // The program itself comes first.
            let link = line
                .arguments()
                .get(1)
                .map(|a| a.to_string_lossy().into_owned());
            if !background {
                // Lets the window come to the front after a restart as well.
                let token = line.platform_data().and_then(|data| {
                    glib::VariantDict::new(Some(&data))
                        .lookup::<String>("activation-token")
                        .ok()
                        .flatten()
                });
                if app.renew(token, link.as_deref()) {
                    return glib::ExitCode::SUCCESS;
                }
                app.show();
                if let Some(link) = link {
                    app.open_link(link);
                }
            }
            glib::ExitCode::SUCCESS
        }
    });
    let code = application.run();
    app.phone.stop();
    app.quiet.end();
    match app.successor() {
        Some(command) => replace(command),
        None => code,
    }
}

/// Goes on as the updated program, in the same process.
fn replace(mut command: Command) -> glib::ExitCode {
    // The name has to be free, or the new program would only call this one.
    if let Ok(bus) = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE) {
        let _ = bus.call_sync(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "ReleaseName",
            Some(&(APP_ID,).to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            2000,
            gio::Cancellable::NONE,
        );
        let _ = bus.flush_sync(gio::Cancellable::NONE);
    }
    eprintln!("klingeldraht: restart: {}", command.exec());
    glib::ExitCode::FAILURE
}

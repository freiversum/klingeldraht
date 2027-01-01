//! Switches on Do Not Disturb of GNOME while somebody is on the phone. The
//! setting belongs to the user, so it only changes if it was off before, and
//! whoever touches it during a call has the last word.

use std::cell::{Cell, OnceCell};
use std::rc::Rc;

use gtk::gio;
use gtk::gio::prelude::*;

use crate::settings;

const SCHEMA: &str = "org.gnome.desktop.notifications";
const BANNERS: &str = "show-banners";

#[derive(Default)]
pub struct Quiet {
    settings: OnceCell<Option<gio::Settings>>,
    wanted: Cell<bool>,
    /// This app has switched it on, and nobody has changed it since.
    ours: Cell<bool>,
}

/// Other desktops have a setting of their own, or none.
pub fn is_possible() -> bool {
    let gnome = std::env::var("XDG_CURRENT_DESKTOP")
        .is_ok_and(|names| names.split(':').any(|n| n.eq_ignore_ascii_case("gnome")));
    gnome
        && gio::SettingsSchemaSource::default()
            .and_then(|source| source.lookup(SCHEMA, true))
            .is_some_and(|schema| schema.has_key(BANNERS))
}

/// On disk, in case the app does not live to switch it off again.
fn note(on: bool) -> bool {
    settings::set_quiet_by_us(on)
        .inspect_err(|e| eprintln!("klingeldraht: do not disturb: {e}"))
        .is_ok()
}

impl Quiet {
    fn settings(self: &Rc<Self>) -> Option<&gio::Settings> {
        let settings = self.settings.get_or_init(|| {
            is_possible().then(|| {
                let settings = gio::Settings::new(SCHEMA);
                let weak = Rc::downgrade(self);
                settings.connect_changed(Some(BANNERS), move |settings, _| {
                    if let Some(this) = weak.upgrade()
                        && settings.boolean(BANNERS)
                        && this.ours.replace(false)
                    {
                        note(false);
                    }
                });
                settings
            })
        });
        settings.as_ref()
    }

    /// Whether only urgent notifications are shown because of this app.
    pub fn is_ours(&self) -> bool {
        self.ours.get()
    }

    /// A call that was cut short by a crash.
    pub fn recover(self: &Rc<Self>) {
        if settings::quiet_by_us() {
            self.ours.set(true);
            self.release();
        }
    }

    pub fn start(self: &Rc<Self>) {
        if self.wanted.replace(true) {
            return;
        }
        if let Some(settings) = self.settings()
            && settings.boolean(BANNERS)
            && note(true)
        {
            if settings.set_boolean(BANNERS, false).is_ok() {
                self.ours.set(true);
            } else {
                note(false);
            }
        }
    }

    pub fn end(self: &Rc<Self>) {
        self.wanted.set(false);
        self.release();
    }

    fn release(self: &Rc<Self>) {
        // First, or the change would look like one of the user.
        if self.ours.replace(false)
            && let Some(settings) = self.settings()
            && settings.set_boolean(BANNERS, true).is_ok()
        {
            gio::Settings::sync();
            note(false);
        }
    }
}

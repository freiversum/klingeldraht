//! A list, or what stands in its place while there is none.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gtk::glib;

/// Most answers are faster than that, a spinner would only flicker.
const PATIENCE: Duration = Duration::from_millis(500);

pub struct Pane {
    pub view: gtk::Stack,
    status: adw::StatusPage,
    spinner: adw::Spinner,
    /// Counts up, so that an old timer does nothing.
    turn: Rc<Cell<u32>>,
}

impl Pane {
    pub fn new(content: &impl IsA<gtk::Widget>) -> Self {
        let status = adw::StatusPage::new();
        let spinner = adw::Spinner::builder()
            .width_request(48)
            .height_request(48)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .visible(false)
            .build();
        let view = gtk::Stack::new();
        view.add_named(content, Some("content"));
        view.add_named(&status, Some("status"));
        view.add_named(&spinner, Some("loading"));
        Self {
            view,
            status,
            spinner,
            turn: Rc::default(),
        }
    }

    fn show(&self, name: &str) {
        self.turn.set(self.turn.get().wrapping_add(1));
        self.spinner.set_visible(name == "loading");
        self.view.set_visible_child_name(name);
    }

    pub fn content(&self) {
        self.show("content");
    }

    pub fn loading(&self) {
        // A stack shows no hidden child, so the spinner is only transparent.
        self.show("loading");
        self.spinner.set_opacity(0.0);
        let (turn, now) = (self.turn.clone(), self.turn.get());
        let spinner = self.spinner.downgrade();
        glib::timeout_add_local_once(PATIENCE, move || {
            if let Some(spinner) = spinner.upgrade().filter(|_| turn.get() == now) {
                spinner.set_opacity(1.0);
            }
        });
    }

    /// Nothing there, and perhaps what can be done about it.
    pub fn empty(&self, icon: &str, title: &str, text: &str, button: Option<&gtk::Button>) {
        self.status.set_icon_name(Some(icon));
        self.status.set_title(&glib::markup_escape_text(title));
        self.status
            .set_description(Some(&*glib::markup_escape_text(text)).filter(|t| !t.is_empty()));
        if let Some(button) = button {
            button.set_halign(gtk::Align::Center);
            button.add_css_class("pill");
        }
        self.status.set_child(button);
        self.show("status");
    }

    /// A search without a hit.
    pub fn not_found(&self) {
        self.empty(
            "system-search-symbolic",
            &crate::text::t("No Results Found"),
            &crate::text::t("Try a different search"),
            None,
        );
    }
}

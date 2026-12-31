//! The setup: find the router, log in once, switch on the call monitor.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gtk::glib;
use klingeldraht_core::router::User;
use klingeldraht_core::service::Monitor;
use klingeldraht_core::{Endpoint, Error, Router, discovery};

use crate::app::{App, spawn};
use crate::preferences::background_row;
use crate::text::{self, t};

/// Dialled on a phone, this switches on the call monitor.
const CODE: &str = "#96*5*";

fn page(title: &str, content: &impl IsA<gtk::Widget>) -> adw::NavigationPage {
    let view = adw::ToolbarView::new();
    view.add_top_bar(&adw::HeaderBar::new());
    view.set_content(Some(content));
    adw::NavigationPage::new(&view, title)
}

pub fn hero(icon: &str, title: &str, text: &str, groups: &[&gtk::Widget]) -> adw::StatusPage {
    let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
    for group in groups {
        column.append(*group);
    }
    adw::StatusPage::builder()
        .icon_name(icon)
        .title(title)
        .description(text)
        .child(
            &adw::Clamp::builder()
                .maximum_size(480)
                .child(&column)
                .build(),
        )
        .css_classes(["compact"])
        .build()
}

/// `KLINGELDRAHT_ROUTER=host:port:monitor-port` skips the search, for the
/// pretend router.
fn fixed() -> Option<Endpoint> {
    let value = std::env::var("KLINGELDRAHT_ROUTER").ok()?;
    let mut parts = value.split(':');
    Some(Endpoint {
        host: parts.next()?.to_owned(),
        http_port: parts.next()?.parse().ok()?,
        monitor_port: parts.next()?.parse().ok()?,
    })
}

struct Login {
    app: Rc<App>,
    status: adw::StatusPage,
    router_row: adw::ActionRow,
    spinner: adw::Spinner,
    address: adw::EntryRow,
    form: adw::PreferencesGroup,
    user_list: adw::ComboRow,
    user_entry: adw::EntryRow,
    password: adw::PasswordEntryRow,
    message: gtk::Label,
    connect: gtk::Button,
    router: RefCell<Option<Rc<Router>>>,
    users: RefCell<Vec<User>>,
    busy: Cell<bool>,
}

pub fn login(app: &Rc<App>) -> adw::NavigationPage {
    let router_row = adw::ActionRow::builder().use_markup(false).build();
    router_row.add_prefix(&gtk::Image::from_icon_name("network-wired-symbolic"));
    let spinner = adw::Spinner::new();
    router_row.add_suffix(&spinner);
    let edit = gtk::Button::builder()
        .icon_name("document-edit-symbolic")
        .tooltip_text(t("Other Address"))
        .valign(gtk::Align::Center)
        .css_classes(["flat"])
        .build();
    router_row.add_suffix(&edit);
    let address = adw::EntryRow::builder()
        .title(t("Address of the Router"))
        .show_apply_button(true)
        .visible(false)
        .build();
    let router_group = adw::PreferencesGroup::new();
    router_group.add(&router_row);
    router_group.add(&address);

    let user_list = adw::ComboRow::builder().title(t("User")).build();
    let user_entry = adw::EntryRow::builder().title(t("User")).build();
    let password = adw::PasswordEntryRow::builder()
        .title(t("Password"))
        .activates_default(false)
        .build();
    let form = adw::PreferencesGroup::builder().visible(false).build();
    form.add(&user_list);
    form.add(&user_entry);
    form.add(&password);

    let message = gtk::Label::builder()
        .wrap(true)
        .justify(gtk::Justification::Center)
        .css_classes(["error"])
        .visible(false)
        .build();
    let connect = gtk::Button::builder()
        .label(t("Connect"))
        .halign(gtk::Align::Center)
        .css_classes(["pill", "suggested-action"])
        .visible(false)
        .build();
    let status = hero(
        crate::APP_ID,
        &t("Connect to the Router"),
        "",
        &[
            router_group.upcast_ref(),
            form.upcast_ref(),
            message.upcast_ref(),
            connect.upcast_ref(),
        ],
    );
    let page = page(&t("Set Up"), &status);

    let this = Rc::new(Login {
        app: app.clone(),
        status,
        router_row,
        spinner,
        address,
        form,
        user_list,
        user_entry,
        password,
        message,
        connect,
        router: RefCell::default(),
        users: RefCell::default(),
        busy: Cell::new(false),
    });
    edit.connect_clicked({
        let this = this.clone();
        move |_| {
            this.address.set_visible(true);
            this.address.grab_focus();
        }
    });
    this.address.connect_apply({
        let this = this.clone();
        move |row| this.look(Some(Endpoint::new(row.text().trim())))
    });
    for row in [
        this.user_entry.upcast_ref::<gtk::Editable>(),
        this.password.upcast_ref(),
    ] {
        row.connect_changed({
            let this = this.clone();
            move |_| this.update_button()
        });
    }
    this.connect.connect_clicked({
        let this = this.clone();
        move |_| this.submit()
    });
    this.password.connect_entry_activated({
        let this = this.clone();
        move |_| this.submit()
    });
    if let Some(e) = &app.state.borrow().error {
        this.say(Some(&text::error(e)));
    }
    this.look(fixed());
    page
}

impl Login {
    fn say(&self, text: Option<&str>) {
        self.message.set_label(text.unwrap_or_default());
        self.message.set_visible(text.is_some());
    }

    fn user(&self) -> String {
        if self.user_list.is_visible() {
            self.users
                .borrow()
                .get(self.user_list.selected() as usize)
                .map(|u| u.name.clone())
                .unwrap_or_default()
        } else {
            self.user_entry.text().trim().to_owned()
        }
    }

    fn update_button(&self) {
        self.connect.set_sensitive(
            !self.busy.get() && !self.user().is_empty() && !self.password.text().is_empty(),
        );
        self.form.set_sensitive(!self.busy.get());
    }

    /// Looks for the router in the network, or at one address.
    fn look(self: &Rc<Self>, endpoint: Option<Endpoint>) {
        self.router.replace(None);
        self.form.set_visible(false);
        self.connect.set_visible(false);
        self.router_row.set_title(&t("Looking for the router…"));
        self.router_row.set_subtitle("");
        self.spinner.set_visible(true);
        self.status.set_description(Some(&t(
            "Klingeldraht looks for a FRITZ!Box in your home network.",
        )));
        let this = self.clone();
        glib::spawn_future_local(async move {
            let found = spawn(async move {
                let endpoint = match endpoint {
                    Some(endpoint) => endpoint,
                    None => discovery::find().await?,
                };
                let router = Router::connect(&endpoint).await?;
                let users = router.users().await.unwrap_or_default();
                Ok::<_, Error>((router, users))
            })
            .await
            .expect("no panic");
            this.spinner.set_visible(false);
            match found {
                Ok((router, users)) => this.found(router, users),
                Err(e) => {
                    this.router_row.set_title(&t("No router found"));
                    this.router_row
                        .set_subtitle(&t("Enter its address, for example 192.168.178.1"));
                    this.address.set_visible(true);
                    this.say(Some(&text::error(&e)));
                }
            }
        });
    }

    fn found(&self, router: Router, users: Vec<User>) {
        self.say(None);
        self.router_row.set_title(router.model());
        self.router_row.set_subtitle(&router.endpoint().host);
        self.address.set_visible(false);
        self.status.set_description(Some(&t(
            "Log in once with a user of the router. Klingeldraht creates its own login with fewer rights there and then forgets your password.",
        )));
        let names: Vec<&str> = users.iter().map(|u| u.name.as_str()).collect();
        self.user_list
            .set_model(Some(&gtk::StringList::new(&names)));
        if let Some(last) = users.iter().position(|u| u.last) {
            self.user_list.set_selected(last as u32);
        }
        self.user_list.set_visible(!users.is_empty());
        self.user_entry.set_visible(users.is_empty());
        self.users.replace(users);
        self.router.replace(Some(Rc::new(router)));
        self.form.set_visible(true);
        self.connect.set_visible(true);
        self.update_button();
        self.password.grab_focus();
    }

    fn submit(self: &Rc<Self>) {
        let (user, password) = (self.user(), self.password.text().to_string());
        if self.busy.get() || user.is_empty() || password.is_empty() {
            return;
        }
        let Some(router) = self.router.borrow().clone() else {
            return;
        };
        let endpoint = router.endpoint().clone();
        self.busy.set(true);
        self.say(None);
        self.password.remove_css_class("error");
        self.connect.set_label(&t("Connecting…"));
        self.update_button();
        let this = self.clone();
        glib::spawn_future_local(async move {
            let result = spawn(async move {
                Router::connect(&endpoint)
                    .await?
                    .set_up(&user, password.into())
                    .await
            })
            .await
            .expect("no panic");
            this.busy.set(false);
            this.connect.set_label(&t("Connect"));
            match result {
                Ok(access) => {
                    this.password.set_text("");
                    if let Err(e) = crate::settings::suggest_background() {
                        this.app.toast(&text::fill(&t("Not saved: {}"), &e));
                    }
                    // After the setting, which decides whether the process stays.
                    this.app.start(access);
                    let next = monitor(&this.app, true);
                    this.app.push(&next);
                }
                Err(e) => {
                    if matches!(e, Error::WrongCredentials) {
                        this.password.add_css_class("error");
                        this.password.grab_focus();
                    }
                    this.say(Some(&text::error(&e)));
                }
            }
            this.update_button();
        });
    }
}

/// How to switch on the call monitor. `first` ends the setup, otherwise the
/// page was opened from the overview.
pub fn monitor(app: &Rc<App>, first: bool) -> adw::NavigationPage {
    let dial = adw::ActionRow::builder()
        .title(t("Dial on a Phone"))
        .subtitle(t("A tone confirms it"))
        .build();
    dial.add_prefix(&gtk::Image::from_icon_name("phone-symbolic"));
    dial.add_suffix(
        &gtk::Label::builder()
            .label(CODE)
            .selectable(true)
            .css_classes(["title-4", "numeric"])
            .build(),
    );
    let wait = adw::ActionRow::new();
    let done = gtk::Image::from_icon_name("object-select-symbolic");
    done.add_css_class("success");
    let spinner = adw::Spinner::new();
    wait.add_prefix(&gtk::Image::from_icon_name("call-incoming-symbolic"));
    wait.add_suffix(&spinner);
    wait.add_suffix(&done);
    let steps = adw::PreferencesGroup::new();
    steps.add(&dial);
    steps.add(&wait);
    let background = adw::PreferencesGroup::builder().visible(first).build();
    background.add(&background_row(app));
    let finish = gtk::Button::builder()
        .halign(gtk::Align::Center)
        .css_classes(["pill"])
        .build();
    finish.connect_clicked({
        let app = app.clone();
        move |_| app.go_home()
    });

    let status = hero(
        "call-incoming-symbolic",
        "",
        "",
        &[
            steps.upcast_ref(),
            background.upcast_ref(),
            finish.upcast_ref(),
        ],
    );
    let page = page(&t("Call Notifications"), &status);
    // Going back would lead to a login that is already done.
    page.set_can_pop(!first);

    let show = move |state: Option<Monitor>| {
        let on = state == Some(Monitor::Waiting);
        status.set_title(&if on {
            t("Ready for Calls")
        } else {
            t("Switch On the Call Monitor")
        });
        status.set_description(Some(&if on {
            t("When someone calls, you see it on your desktop.")
        } else {
            t("To report calls at once, the router has to announce them in the home network. That can only be switched on with a connected phone.")
        }));
        dial.set_visible(!on);
        wait.set_title(&if on {
            t("The router reports calls")
        } else if state == Some(Monitor::Unreachable) {
            t("The router cannot be reached")
        } else {
            t("Waiting for the router…")
        });
        wait.set_subtitle(&if on {
            String::new()
        } else {
            t("Is noticed by itself")
        });
        spinner.set_visible(!on);
        done.set_visible(on);
        finish.set_label(&if on { t("Done") } else { t("Set Up Later") });
        if on {
            finish.add_css_class("suggested-action");
        } else {
            finish.remove_css_class("suggested-action");
        }
    };
    show(app.state.borrow().monitor);
    app.on_monitor.replace(Some(Box::new(show)));

    // The service waits longer and longer between attempts. Here the user
    // is looking, so ask often.
    let (weak, app) = (page.downgrade(), app.clone());
    glib::timeout_add_local(Duration::from_secs(3), move || {
        if weak.upgrade().is_none_or(|p| p.parent().is_none()) {
            return glib::ControlFlow::Break;
        }
        if app.state.borrow().monitor != Some(Monitor::Waiting) {
            app.reconnect();
        }
        glib::ControlFlow::Continue
    });
    page
}

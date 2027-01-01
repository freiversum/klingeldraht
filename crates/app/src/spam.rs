//! Warns of likely spam callers, with the list of PhoneBlock: linking the
//! account, looking up strangers, and reporting them.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use adw::prelude::*;
use chrono::Local;
use gtk::glib;
use klingeldraht_core::calls::{Call, Medium};
use klingeldraht_core::spam::{
    About, Account, Failed, Hit, Link, Linked, Notes, Service, international, is_available,
};

use crate::app::{App, spawn};
use crate::config::Form;
use crate::rows;
use crate::settings;
use crate::text::{self, fill, nt, t};
use crate::vpn::{hero, main_button, page};

/// Somebody who tries again gets no new question.
const FRESH: Duration = Duration::from_secs(3600);
/// After too many questions.
const BREAK: Duration = Duration::from_secs(600);

pub struct Spam {
    account: RefCell<Option<Account>>,
    /// PhoneBlock no longer accepts the account.
    lost: Cell<bool>,
    notes: RefCell<Notes>,
    /// The numbers asked for lately, also those without an answer so far.
    asked: RefCell<HashMap<String, Instant>>,
    silent_until: Cell<Option<Instant>>,
}

/// What a row in the list of calls says about the caller.
#[derive(Default)]
pub struct Mark {
    pub hit: Option<Hit>,
    pub can_report: bool,
}

pub fn title(hit: &Hit) -> String {
    if hit.fraud {
        t("Likely fraud")
    } else {
        t("Likely spam")
    }
}

pub fn reports(hit: &Hit) -> String {
    if hit.own {
        t("Blocked by you at PhoneBlock")
    } else {
        fill(
            &nt(
                "{} report at PhoneBlock",
                "{} reports at PhoneBlock",
                hit.reports as usize,
            ),
            &hit.reports.to_string(),
        )
    }
}

fn reason(error: &Failed) -> String {
    match error {
        Failed::Unreachable(_) => t("PhoneBlock cannot be reached"),
        Failed::LoggedOut => t("PhoneBlock no longer accepts this app"),
        Failed::TooMany => t("PhoneBlock had too many requests, try again later"),
        Failed::Answer(_) => t("PhoneBlock does not answer as expected"),
    }
}

impl Spam {
    pub fn open() -> Self {
        Self {
            account: RefCell::default(),
            lost: Cell::default(),
            notes: RefCell::new(Notes::open(&glib::user_data_dir().join("klingeldraht"))),
            asked: RefCell::default(),
            silent_until: Cell::default(),
        }
    }

    /// How many likely spam callers are noted.
    pub fn len(&self) -> usize {
        self.notes.borrow().len()
    }

    pub fn wipe(&self) -> std::io::Result<()> {
        self.asked.borrow_mut().clear();
        self.notes.borrow_mut().clear()
    }
}

/// Reads the account from the keyring.
pub fn load(app: &Rc<App>) {
    if !is_available() {
        return;
    }
    let app = app.clone();
    glib::spawn_future_local(async move {
        match spawn(Account::load()).await.expect("no panic") {
            Ok(account) => {
                app.spam.account.replace(account);
                app.refresh_spam();
            }
            Err(e) => eprintln!("klingeldraht: PhoneBlock: {e}"),
        }
    });
}

fn international_here(app: &App, number: &str) -> Option<String> {
    let state = app.state.borrow();
    international(&state.data.as_ref()?.region, number)
}

/// What is known already. Nobody is asked.
pub fn hit(app: &App, number: Option<&str>, name: Option<&str>) -> Option<Hit> {
    let number = number.filter(|_| name.is_none())?;
    app.spam
        .notes
        .borrow()
        .get(&international_here(app, number)?)
}

/// For notifications: only while warnings are wanted.
pub fn warning(app: &App, number: Option<&str>, name: Option<&str>) -> Option<Hit> {
    hit(app, number, name).filter(|_| settings::warn_of_spam())
}

pub fn mark(app: &App, call: &Call) -> Mark {
    let stranger = call.name.is_none() && !call.kind.is_outgoing() && call.medium != Medium::Fax;
    let number = call.number.as_deref().filter(|_| stranger);
    Mark {
        hit: hit(app, number, None),
        can_report: app.spam.account.borrow().is_some()
            && number.is_some_and(|n| international_here(app, n).is_some()),
    }
}

/// Asks about somebody who calls. Those in a phone book are nobody's business.
pub fn check(app: &Rc<App>, number: Option<&str>, name: Option<&str>) {
    let spam = &app.spam;
    let account = spam.account.borrow().clone();
    let (Some(account), Some(number)) = (account, number) else {
        return;
    };
    if name.is_some() || !settings::warn_of_spam() || !app.knows_names() {
        return;
    }
    let Some(number) = international_here(app, number) else {
        return;
    };
    let now = Instant::now();
    let fresh = spam
        .asked
        .borrow()
        .get(&number)
        .is_some_and(|at| now.duration_since(*at) < FRESH);
    if fresh {
        if spam.notes.borrow().get(&number).is_some() {
            tell(app, account, number);
        }
        return;
    }
    if spam.silent_until.get().is_some_and(|until| now < until) {
        return;
    }
    let mut asked = spam.asked.borrow_mut();
    asked.retain(|_, at| now.duration_since(*at) < FRESH);
    asked.insert(number.clone(), now);
    drop(asked);
    let app = app.clone();
    glib::spawn_future_local(async move {
        let (who, wanted) = (account.clone(), number.clone());
        let result = spawn(async move { Service::new()?.check(&who, &wanted).await })
            .await
            .expect("no panic");
        let hit = match result {
            Ok(hit) => hit,
            Err(e) => {
                app.spam.asked.borrow_mut().remove(&number);
                return failed(&app, &account, &e);
            }
        };
        let day = Local::now().date_naive();
        if let Err(e) = app.spam.notes.borrow_mut().set(&number, hit, day) {
            eprintln!("klingeldraht: spam callers: {e}");
        }
        if hit.is_some() {
            app.warn(&|other| international_here(&app, other).as_ref() == Some(&number));
            app.refresh_spam();
            tell(&app, account, number);
        }
    });
}

/// Tells PhoneBlock that this number is still active, if the user wants that.
fn tell(app: &Rc<App>, account: Account, number: String) {
    if !settings::report_spam() {
        return;
    }
    let app = app.clone();
    glib::spawn_future_local(async move {
        let who = account.clone();
        let result = spawn(async move { Service::new()?.called(&who, &number).await })
            .await
            .expect("no panic");
        if let Err(e) = result {
            failed(&app, &account, &e);
        }
    });
}

fn failed(app: &Rc<App>, account: &Account, error: &Failed) {
    eprintln!("klingeldraht: PhoneBlock: {error}");
    match error {
        Failed::TooMany => app.spam.silent_until.set(Some(Instant::now() + BREAK)),
        // Another account may be there by now.
        Failed::LoggedOut if app.spam.account.borrow().as_ref() == Some(account) => {
            app.spam.account.replace(None);
            app.spam.lost.set(true);
            glib::spawn_future_local(async {
                if let Err(e) = spawn(Account::forget()).await.expect("no panic") {
                    eprintln!("klingeldraht: PhoneBlock: {e}");
                }
            });
            app.toast(&reason(error));
            app.refresh_spam();
        }
        _ => {}
    }
}

/// Asks what the call was about, and tells PhoneBlock.
pub fn report(app: &Rc<App>, number: String) {
    let Some(sent) = international_here(app, &number) else {
        return;
    };
    let kinds = [
        (About::Ping, t("Rang only briefly")),
        (About::Advertising, t("Advertising")),
        (About::Poll, t("Survey")),
        (About::Gambling, t("Prize Draw")),
        (About::Fraud, t("Fraud")),
    ];
    let group = adw::PreferencesGroup::builder()
        .title(t("What Was It About?"))
        .description(fill(
            &t("PhoneBlock stores the number {} and what you say about it."),
            &number,
        ))
        .build();
    let mut checks: Vec<(About, gtk::CheckButton)> = Vec::new();
    for (about, title) in kinds {
        let check = gtk::CheckButton::builder()
            .valign(gtk::Align::Center)
            .build();
        check.set_group(checks.first().map(|(_, first)| first));
        check.set_active(about == About::Advertising);
        let row = adw::ActionRow::builder()
            .title(title)
            .activatable_widget(&check)
            .build();
        row.add_prefix(&check);
        group.add(&row);
        checks.push((about, check));
    }
    let form = Form::new(&t("Report Number"), &t("Report"), &[&group]);
    form.open(app, move |app, form| {
        let chosen = checks.iter().find(|(_, c)| c.is_active()).map(|(a, _)| *a);
        let account = app.spam.account.borrow().clone();
        let (Some(about), Some(account)) = (chosen, account) else {
            return form.close();
        };
        form.busy(true);
        let (app, sent) = (app.clone(), sent.clone());
        glib::spawn_future_local(async move {
            let who = account.clone();
            let result = spawn(async move { Service::new()?.rate(&who, &sent, about).await })
                .await
                .expect("no panic");
            form.busy(false);
            match result {
                Ok(()) => {
                    form.close();
                    app.toast(&t("Number reported"));
                }
                Err(e) => {
                    form.complain(&reason(&e));
                    failed(&app, &account, &e);
                }
            }
        });
    });
}

fn save(app: &Rc<App>, result: Result<(), String>) {
    if let Err(e) = result {
        app.toast(&fill(&t("Not saved: {}"), &e));
    }
}

/// The rows in the preferences.
pub struct Group {
    pub group: adw::PreferencesGroup,
    setup: adw::ActionRow,
    warn: adw::SwitchRow,
    account: adw::ActionRow,
    more: [gtk::Widget; 3],
}

impl Group {
    pub fn new(app: &Rc<App>) -> Self {
        let group = adw::PreferencesGroup::builder()
            .title(t("Spam Callers"))
            .visible(is_available())
            .build();
        let button = |label: String, run: fn(&Rc<App>)| {
            let button = gtk::Button::builder()
                .label(label)
                .valign(gtk::Align::Center)
                .build();
            let app = app.clone();
            button.connect_clicked(move |_| run(&app));
            button
        };
        let setup = adw::ActionRow::builder()
            .title(t("Warn of Spam Callers"))
            .build();
        setup.add_suffix(&button(t("Set Up…"), Setup::open));
        let warn = adw::SwitchRow::builder()
            .title(t("Warn of Spam Callers"))
            .subtitle(t("With the shared list of PhoneBlock"))
            .active(settings::warn_of_spam())
            .build();
        warn.connect_active_notify({
            let app = app.clone();
            move |row| save(&app, settings::set_warn_of_spam(row.is_active()))
        });
        let tell = adw::SwitchRow::builder()
            .title(t("Report Hits"))
            .subtitle(t(
                "Helps to keep the list up to date. PhoneBlock learns the number of the caller.",
            ))
            .active(settings::report_spam())
            .build();
        tell.connect_active_notify({
            let app = app.clone();
            move |row| save(&app, settings::set_report_spam(row.is_active()))
        });
        warn.bind_property("active", &tell, "sensitive")
            .sync_create()
            .build();
        let account = adw::ActionRow::builder()
            .title(t("Account at PhoneBlock"))
            .build();
        account.add_suffix(&button(t("Disconnect…"), disconnect));
        group.add(&setup);
        group.add(&warn);
        group.add(&tell);
        group.add(&account);
        let this = Self {
            group,
            setup,
            warn: warn.clone(),
            account: account.clone(),
            more: [warn.upcast(), tell.upcast(), account.upcast()],
        };
        this.update(app);
        this
    }

    pub fn update(&self, app: &App) {
        let account = app.spam.account.borrow();
        self.setup.set_visible(account.is_none());
        self.setup.set_subtitle(&if app.spam.lost.get() {
            t("PhoneBlock no longer accepts this app")
        } else {
            t("With the shared list of PhoneBlock")
        });
        // Linking the account switches it on.
        self.warn.set_active(settings::warn_of_spam());
        for row in &self.more {
            row.set_visible(account.is_some());
        }
        if let Some(account) = &*account {
            self.account
                .set_subtitle(&fill(&t("Connected since {}"), &rows::date(account.since)));
        }
    }
}

fn disconnect(app: &Rc<App>) {
    let this = app.clone();
    app.ask(
        &t("Disconnect PhoneBlock?"),
        &t("Klingeldraht no longer warns of spam callers. In your account at PhoneBlock, the access stays in the list until you delete it there."),
        Some((&t("Disconnect"), adw::ResponseAppearance::Destructive)),
        move || {
            let app = this.clone();
            glib::spawn_future_local(async move {
                match spawn(Account::forget()).await.expect("no panic") {
                    Ok(()) => {
                        app.spam.account.replace(None);
                        app.refresh_spam();
                        app.toast(&t("PhoneBlock disconnected"));
                    }
                    Err(e) => app.toast(&text::error(&e)),
                }
            });
        },
    );
}

/// What is sent, and then the code to confirm on the website.
struct Setup {
    app: Rc<App>,
    dialog: adw::Dialog,
    toasts: adw::ToastOverlay,
    navigation: adw::NavigationView,
    next: gtk::Button,
    closed: Cell<bool>,
}

fn header(start: &gtk::Button, end: Option<&gtk::Button>) -> adw::HeaderBar {
    let header = adw::HeaderBar::builder()
        .show_start_title_buttons(false)
        .show_end_title_buttons(false)
        .show_back_button(false)
        .build();
    header.pack_start(start);
    if let Some(end) = end {
        header.pack_end(end);
    }
    header
}

impl Setup {
    fn open(app: &Rc<App>) {
        let (_, next) = rows::cancel_and(&t("Continue"));
        let navigation = adw::NavigationView::new();
        let toasts = adw::ToastOverlay::new();
        toasts.set_child(Some(&navigation));
        let dialog = adw::Dialog::builder()
            .title(t("Spam Callers"))
            .content_width(420)
            .content_height(560)
            .child(&toasts)
            .default_widget(&next)
            .build();
        let this = Rc::new(Self {
            app: app.clone(),
            dialog,
            toasts,
            navigation,
            next,
            closed: Cell::default(),
        });
        this.about();
        app.present(&this.dialog);
        let keep = RefCell::new(Some(this.clone()));
        this.dialog.connect_closed(move |_| {
            if let Some(this) = keep.take() {
                this.closed.set(true);
            }
        });
    }

    fn cancel(&self) -> gtk::Button {
        let (cancel, _) = rows::cancel_and("");
        let dialog = self.dialog.downgrade();
        cancel.connect_clicked(move |_| {
            if let Some(dialog) = dialog.upgrade() {
                dialog.close();
            }
        });
        cancel
    }

    fn about(self: &Rc<Self>) {
        let content = adw::PreferencesPage::new();
        content.add(&hero(
            "dialog-warning-symbolic",
            &t("Warn of Spam Callers"),
            &t("PhoneBlock collects numbers that others have reported as a nuisance."),
        ));
        let group = adw::PreferencesGroup::builder()
            .title(t("What Is Sent"))
            .description(t("You need a free account at PhoneBlock."))
            .build();
        for (icon, title, subtitle) in [
            (
                "avatar-default-symbolic",
                t("Only Unknown Numbers"),
                t("Nobody in your phone book is ever looked up"),
            ),
            (
                "system-lock-screen-symbolic",
                t("Only a Part of a Checksum"),
                t("It fits thousands of numbers. PhoneBlock does not learn which one is calling."),
            ),
            (
                "network-transmit-receive-symbolic",
                t("Account and IP Address"),
                t("PhoneBlock sees that somebody unknown is calling"),
            ),
        ] {
            let row = adw::ActionRow::builder()
                .title(title)
                .subtitle(subtitle)
                .build();
            row.add_prefix(&gtk::Image::from_icon_name(icon));
            group.add(&row);
        }
        content.add(&group);
        let weak = Rc::downgrade(self);
        self.next.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.start();
            }
        });
        let header = header(&self.cancel(), Some(&self.next));
        self.navigation
            .add(&page(&t("Spam Callers"), &header, &content));
    }

    fn start(self: &Rc<Self>) {
        self.next.set_sensitive(false);
        let this = self.clone();
        glib::spawn_future_local(async move {
            let link = spawn(async { Service::new()?.link().await })
                .await
                .expect("no panic");
            match link {
                _ if this.closed.get() => {}
                Ok(link) => {
                    this.confirm(&link);
                    this.wait(link).await;
                }
                Err(e) => this.back(&reason(&e)),
            }
        });
    }

    /// To the first page, with a reason.
    fn back(&self, reason: &str) {
        self.next.set_sensitive(true);
        while self.navigation.navigation_stack().n_items() > 1 && self.navigation.pop() {}
        self.toasts.dismiss_all();
        self.toasts.add_toast(adw::Toast::new(reason));
    }

    fn confirm(&self, link: &Link) {
        let content = adw::PreferencesPage::new();
        content.add(&hero(
            "dialog-password-symbolic",
            &t("Confirm It in the Browser"),
            &t("Log in at PhoneBlock and enter this code there:"),
        ));
        let code = gtk::Label::builder()
            .label(&link.code)
            .css_classes(["title-1"])
            .build();
        let row = gtk::Box::builder()
            .halign(gtk::Align::Center)
            .spacing(6)
            .build();
        row.append(&code);
        row.append(&rows::copy_button(&link.code));
        let open = main_button(&t("Open PhoneBlock"));
        let address = link.page.clone();
        open.connect_clicked({
            let app = self.app.clone();
            move |_| app.open_address(&address)
        });
        let wait = gtk::Box::builder()
            .halign(gtk::Align::Center)
            .spacing(12)
            .build();
        wait.append(&adw::Spinner::new());
        wait.append(
            &gtk::Label::builder()
                .label(t("Waiting for the confirmation…"))
                .css_classes(["dimmed"])
                .build(),
        );
        let column = gtk::Box::new(gtk::Orientation::Vertical, 24);
        column.append(&row);
        column.append(&open);
        column.append(&wait);
        let group = adw::PreferencesGroup::new();
        group.add(&column);
        content.add(&group);
        let page = page(&t("Spam Callers"), &header(&self.cancel(), None), &content);
        page.set_can_pop(false);
        self.navigation.push(&page);
        open.grab_focus();
    }

    async fn wait(self: &Rc<Self>, link: Link) {
        let mut pause = link.pause;
        loop {
            glib::timeout_future(pause).await;
            if self.closed.get() {
                return;
            }
            let asked = link.clone();
            let result = spawn(async move { Service::new()?.linked(&asked).await })
                .await
                .expect("no panic");
            if self.closed.get() {
                return;
            }
            match result {
                Ok(Linked::Waiting) => {}
                Ok(Linked::Slower) => pause += Duration::from_secs(5),
                Ok(Linked::Yes(account)) => return self.done(account).await,
                Ok(Linked::No) => return self.back(&t("It was declined at PhoneBlock")),
                Ok(Linked::TooLate) => return self.back(&t("The code is no longer valid")),
                // The network may come back while the user is in the browser.
                Err(Failed::Unreachable(_)) => {}
                Err(e) => return self.back(&reason(&e)),
            }
        }
    }

    async fn done(&self, account: Account) {
        let stored = account.clone();
        let result = spawn(async move { stored.store().await })
            .await
            .expect("no panic");
        if let Err(e) = result {
            return self.back(&text::error(&e));
        }
        save(&self.app, settings::set_warn_of_spam(true));
        self.app.spam.account.replace(Some(account));
        self.app.spam.lost.set(false);
        self.dialog.close();
        self.app.refresh_spam();
        self.app.toast(&t("Klingeldraht now warns of spam callers"));
    }
}

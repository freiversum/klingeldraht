//! Making this computer a phone of the router, and its preferences.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gtk::{gio, glib};
use klingeldraht_core::Error;
use klingeldraht_core::desk::{Confirmation, Confirmed, Desk, Plan};
use klingeldraht_sip::State;
use klingeldraht_voice::{Check, Device, Playing, Tone};

use crate::app::App;
use crate::phone;
use crate::phone_window::device_row;
use crate::settings::{self, Computer};
use crate::text::{self, fill, t};
use crate::vpn::{hero, page};

/// Between two looks whether somebody has confirmed it.
const AGAIN: Duration = Duration::from_secs(2);

fn save(app: &Rc<App>, change: impl FnOnce(&mut Computer)) {
    let mut computer = settings::computer();
    change(&mut computer);
    if let Err(e) = settings::set_computer(&computer) {
        app.toast(&fill(&t("Not saved: {}"), &e));
    }
}

/// The rows in the preferences.
pub struct Group {
    pub group: adw::PreferencesGroup,
    setup: adw::ActionRow,
    switch: adw::SwitchRow,
    icon: gtk::Image,
    more: Vec<gtk::Widget>,
}

impl Group {
    pub fn new(app: &Rc<App>) -> Self {
        let group = adw::PreferencesGroup::builder()
            .title(t("This Computer as a Phone"))
            .visible(klingeldraht_voice::is_available())
            .build();
        let setup = adw::ActionRow::builder()
            .title(t("Make Calls on the Computer"))
            .build();
        setup.add_prefix(&gtk::Image::from_icon_name("computer-symbolic"));
        let button = gtk::Button::builder()
            .label(t("Set Up…"))
            .valign(gtk::Align::Center)
            .build();
        button.connect_clicked({
            let app = app.clone();
            move |_| Setup::open(&app)
        });
        setup.add_suffix(&button);
        setup.set_activatable_widget(Some(&button));

        let old = settings::computer();
        let switch = adw::SwitchRow::builder()
            .title(t("Make Calls on the Computer"))
            .active(old.on)
            .build();
        let icon = gtk::Image::from_icon_name("computer-symbolic");
        switch.add_prefix(&icon);
        switch.connect_active_notify({
            let app = app.clone();
            move |row| {
                save(&app, |c| c.on = row.is_active());
                phone::restart(&app);
            }
        });
        let ring = adw::SwitchRow::builder()
            .title(t("Ring on Calls"))
            .subtitle(t("Off: only to call others"))
            .active(old.ring)
            .build();
        ring.connect_active_notify({
            let app = app.clone();
            move |row| save(&app, |c| c.ring = row.is_active())
        });
        let remove = adw::ActionRow::builder()
            .title(t("Remove…"))
            .subtitle(t("Deletes the phone on the router, too"))
            .activatable(true)
            .build();
        remove.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
        remove.connect_activated({
            let app = app.clone();
            move |_| ask_to_remove(&app)
        });
        let more: Vec<gtk::Widget> = vec![
            ring.upcast(),
            device_row(app).upcast(),
            ringer_row(app).upcast(),
            remove.upcast(),
        ];
        group.add(&setup);
        group.add(&switch);
        for row in &more {
            group.add(row);
        }
        let this = Self {
            group,
            setup,
            switch,
            icon,
            more,
        };
        this.update(app);
        this
    }

    pub fn update(&self, app: &Rc<App>) {
        let desk = app.phone.desk.borrow();
        let state = app.phone.state.get();
        // The router has forgotten it, so begin again.
        let ready = desk.is_some() && state != Some(State::Rejected);
        self.setup.set_visible(!ready);
        self.setup.set_subtitle(&if desk.is_some() {
            t("The router no longer knows this phone")
        } else {
            t("With a headset or the speakers")
        });
        self.switch.set_visible(ready);
        for row in &self.more {
            row.set_visible(ready);
        }
        self.switch.set_subtitle(&match (state, &*desk) {
            (Some(State::Registered), Some(desk)) => {
                fill(&t("Connected, internal number **{}"), &desk.internal)
            }
            (Some(State::Connecting), _) => t("Connecting…"),
            (Some(State::Unreachable), _) => t("The router does not answer"),
            _ => t("Switched off"),
        });
        if state == Some(State::Registered) {
            self.icon.add_css_class("success");
        } else {
            self.icon.remove_css_class("success");
        }
    }
}

/// A choice of one device, filled in once they are known.
fn fill_row(
    row: &adw::ComboRow,
    devices: Vec<Device>,
    current: Option<&String>,
    chosen: impl Fn(Option<String>) + 'static,
) {
    let mut names = vec![t("As in the system")];
    names.extend(devices.iter().map(|d| d.name.clone()));
    let names: Vec<_> = names.iter().map(String::as_str).collect();
    row.set_model(Some(&gtk::StringList::new(&names)));
    let at = devices.iter().position(|d| Some(&d.id) == current);
    row.set_selected(at.map_or(0, |at| at as u32 + 1));
    row.connect_selected_notify(move |row| {
        let at = (row.selected() as usize).checked_sub(1);
        chosen(at.and_then(|at| devices.get(at)).map(|d| d.id.clone()));
    });
}

/// Next to it, long names have no room.
fn combo(title: &str) -> adw::ComboRow {
    adw::ComboRow::builder()
        .title(title)
        .use_subtitle(true)
        .model(&gtk::StringList::new(&[&t("As in the system")]))
        .build()
}

fn ringer_row(app: &Rc<App>) -> adw::ComboRow {
    let row = combo(&t("Rings Through"));
    row.set_tooltip_text(Some(&t("Also while a headset is plugged in")));
    let (app, weak) = (app.clone(), row.downgrade());
    glib::spawn_future_local(async move {
        let mut devices = gio::spawn_blocking(klingeldraht_voice::devices)
            .await
            .unwrap_or_default();
        devices.retain(|d| !d.microphone);
        if let Some(row) = weak.upgrade() {
            let current = settings::computer().ringer;
            fill_row(&row, devices, current.as_ref(), move |id| {
                save(&app, |c| c.ringer = id);
            });
        }
    });
    row
}

fn ask_to_remove(app: &Rc<App>) {
    let this = app.clone();
    app.ask(
        &t("Remove Phone?"),
        &t("This computer can no longer make calls. The phone is deleted on the router, too."),
        Some((&t("Remove"), adw::ResponseAppearance::Destructive)),
        move || {
            let Some(desk) = this.phone.desk.borrow().clone() else {
                return;
            };
            this.request(
                move |router| async move {
                    router.delete_phone(&desk).await?;
                    Desk::forget().await
                },
                |app, result| match result {
                    Ok(()) => {
                        app.phone.desk.replace(None);
                        phone::restart(app);
                        app.toast(&t("Phone removed"));
                    }
                    Err(e) => app.toast(&text::error(&e)),
                },
            );
        },
    );
}

/// The dialog with its three steps.
struct Setup {
    app: Rc<App>,
    dialog: adw::Dialog,
    toasts: adw::ToastOverlay,
    navigation: adw::NavigationView,
    next: gtk::Button,
    first: adw::PreferencesPage,
    waiting: RefCell<Option<Confirmation>>,
    closed: Cell<bool>,
    /// While the last page is open.
    check: RefCell<Option<Listening>>,
    tone: RefCell<Option<Playing>>,
}

struct Listening {
    _check: Check,
    _watch: gst::bus::BusWatchGuard,
}

fn header(start: Option<&gtk::Button>, end: Option<&gtk::Button>) -> adw::HeaderBar {
    let header = adw::HeaderBar::builder()
        .show_start_title_buttons(false)
        .show_end_title_buttons(false)
        .show_back_button(false)
        .build();
    if let Some(button) = start {
        header.pack_start(button);
    }
    if let Some(button) = end {
        header.pack_end(button);
    }
    header
}

impl Setup {
    fn open(app: &Rc<App>) {
        let next = gtk::Button::builder()
            .label(t("Continue"))
            .css_classes(["suggested-action"])
            .build();
        let navigation = adw::NavigationView::new();
        let toasts = adw::ToastOverlay::new();
        toasts.set_child(Some(&navigation));
        let dialog = adw::Dialog::builder()
            .title(t("Set Up Phone"))
            .content_width(420)
            .content_height(600)
            .child(&toasts)
            .default_widget(&next)
            .build();
        let this = Rc::new(Self {
            app: app.clone(),
            dialog,
            toasts,
            navigation,
            next,
            first: adw::PreferencesPage::new(),
            waiting: RefCell::default(),
            closed: Cell::default(),
            check: RefCell::default(),
            tone: RefCell::default(),
        });
        this.plan();
        app.present(&this.dialog);
        let keep = RefCell::new(Some(this.clone()));
        this.dialog.connect_closed(move |_| {
            if let Some(this) = keep.take() {
                this.closed.set(true);
                this.check.replace(None);
                this.tone.replace(None);
                this.stop_waiting();
            }
        });
    }

    fn cancel(&self) -> gtk::Button {
        let cancel = gtk::Button::with_label(&t("Cancel"));
        let dialog = self.dialog.downgrade();
        cancel.connect_clicked(move |_| {
            if let Some(dialog) = dialog.upgrade() {
                dialog.close();
            }
        });
        cancel
    }

    fn complain(&self, text: &str) {
        self.toasts.dismiss_all();
        self.toasts.add_toast(adw::Toast::new(text));
    }

    fn busy(&self, busy: bool) {
        self.next.set_sensitive(!busy);
        self.first.set_sensitive(!busy);
    }

    /// The first page: how the phone is to be.
    fn plan(self: &Rc<Self>) {
        let numbers = {
            let state = self.app.state.borrow();
            state
                .data
                .as_ref()
                .map(|d| d.numbers.clone())
                .unwrap_or_default()
        };
        let content = &self.first;
        content.add(&hero(
            "computer-symbolic",
            &t("This Computer as a Phone"),
            &t("Klingeldraht creates an IP phone for it on the router"),
        ));
        let host = glib::host_name();
        let name = adw::EntryRow::builder()
            .title(t("Name on the Router"))
            .text(format!("Klingeldraht {host}"))
            .activates_default(true)
            .build();
        let from = adw::ComboRow::builder()
            .title(t("Call From"))
            .subtitle(t("What the other side sees"))
            .model(&gtk::StringList::new(
                &numbers.iter().map(String::as_str).collect::<Vec<_>>(),
            ))
            .visible(numbers.len() > 1)
            .build();
        let group = adw::PreferencesGroup::new();
        group.add(&name);
        group.add(&from);
        content.add(&group);

        // The own number for faxes would pick up nothing but whistling.
        let fax = settings::fax().line;
        let group = adw::PreferencesGroup::builder()
            .title(t("Rings For"))
            .visible(numbers.len() > 1)
            .build();
        let lines: Vec<(String, adw::SwitchRow)> = numbers
            .into_iter()
            .map(|number| {
                let is_fax = number == fax;
                let row = adw::SwitchRow::builder()
                    .title(&number)
                    .active(!is_fax)
                    .build();
                if is_fax {
                    row.set_subtitle(&t("Used for faxes"));
                }
                group.add(&row);
                (number, row)
            })
            .collect();
        content.add(&group);

        name.bind_property("text", &self.next, "sensitive")
            .transform_to(|_, text: &str| Some(!text.trim().is_empty()))
            .sync_create()
            .build();
        let weak = Rc::downgrade(self);
        self.next.connect_clicked(move |_| {
            let Some(this) = weak.upgrade() else {
                return;
            };
            let several = lines.len() > 1;
            let incoming: Vec<String> = lines
                .iter()
                .filter(|(_, row)| several && row.is_active())
                .map(|(number, _)| number.clone())
                .collect();
            // For the router, no number means all of them.
            let silent = several && incoming.is_empty();
            save(&this.app, |c| {
                c.on = true;
                c.ring = !silent;
            });
            let plan = Plan {
                name: name.text().trim().to_owned(),
                outgoing: lines
                    .get(from.selected() as usize)
                    .filter(|_| several)
                    .map(|(number, _)| number.clone())
                    .unwrap_or_default(),
                incoming,
            };
            this.busy(true);
            this.create(plan, None);
        });
        self.navigation.add(&page(
            &t("Set Up Phone"),
            &header(Some(&self.cancel()), Some(&self.next)),
            content,
        ));
    }

    fn create(self: &Rc<Self>, plan: Plan, confirmation: Option<Confirmation>) {
        let Some(access) = self.app.access() else {
            return;
        };
        let this = self.clone();
        let wanted = plan.clone();
        let confirmed = confirmation.is_some();
        self.app.request(
            move |router| async move {
                let desk = router
                    .create_phone(&access, &wanted, confirmation.as_ref())
                    .await?;
                if let Err(e) = desk.store().await {
                    // Nobody could log in with it later.
                    let _ = router.delete_phone(&desk).await;
                    return Err(e);
                }
                Ok(desk)
            },
            move |app, result| match result {
                Ok(desk) => {
                    this.waiting.replace(None);
                    app.phone.desk.replace(Some(desk));
                    phone::restart(app);
                    if !this.closed.get() {
                        this.sound();
                    }
                }
                Err(Error::SecondFactorRequired) if !confirmed => this.confirm(plan),
                Err(e) => this.back(&text::error(&e)),
            },
        );
    }

    /// To the first page, with a reason.
    fn back(&self, reason: &str) {
        self.stop_waiting();
        self.busy(false);
        while self.navigation.navigation_stack().n_items() > 1 && self.navigation.pop() {}
        self.complain(reason);
    }

    fn confirm(self: &Rc<Self>, plan: Plan) {
        let this = self.clone();
        self.app.request(
            |router| async move { router.begin_confirmation().await },
            move |_, result| match result {
                Ok(confirmation) => {
                    this.waiting.replace(Some(confirmation.clone()));
                    if this.closed.get() {
                        return this.stop_waiting();
                    }
                    this.ways(&confirmation);
                    this.look(plan, confirmation);
                }
                Err(e) => this.back(&text::error(&e)),
            },
        );
    }

    /// The second page: how to confirm it.
    fn ways(&self, confirmation: &Confirmation) {
        let content = adw::PreferencesPage::new();
        let both = confirmation.button && confirmation.code.is_some();
        let mut about = t("So nobody can add a phone in secret.");
        if both {
            about = format!("{about} {}", t("One of the two is enough:"));
        }
        content.add(&hero(
            "system-lock-screen-symbolic",
            &t("Confirm It at the Router"),
            &about,
        ));
        let group = adw::PreferencesGroup::new();
        let add = |icon: &str, title: &str, subtitle: &str| {
            let row = adw::ActionRow::builder()
                .title(title)
                .subtitle(subtitle)
                .use_markup(false)
                .build();
            row.add_prefix(&gtk::Image::from_icon_name(icon));
            group.add(&row);
        };
        if confirmation.button {
            add(
                "network-wired-symbolic",
                &t("Press a Button on the Router"),
                &t("Any of them, only briefly"),
            );
        }
        if let Some(code) = &confirmation.code {
            add(
                "phone-old-symbolic",
                &fill(&t("Dial {}"), code),
                &t("On a phone connected to the router"),
            );
        }
        if !confirmation.button && confirmation.code.is_none() {
            add(
                "network-wired-symbolic",
                &t("Confirm It on Its Web Page"),
                &t("The router has no other way"),
            );
        }
        content.add(&group);
        let wait = gtk::Box::builder()
            .halign(gtk::Align::Center)
            .spacing(12)
            .build();
        wait.append(&adw::Spinner::new());
        wait.append(
            &gtk::Label::builder()
                .label(t("Waiting for the confirmation…"))
                .css_classes(["dim-label"])
                .build(),
        );
        let group = adw::PreferencesGroup::new();
        group.add(&wait);
        content.add(&group);
        let page = page(
            &t("Set Up Phone"),
            &header(Some(&self.cancel()), None),
            &content,
        );
        page.set_can_pop(false);
        self.navigation.push(&page);
    }

    fn look(self: &Rc<Self>, plan: Plan, confirmation: Confirmation) {
        let Some(access) = self.app.access() else {
            return;
        };
        let this = self.clone();
        let asked = confirmation.clone();
        self.app.request(
            move |router| async move { router.confirmation(&access, &asked).await },
            move |_, result| {
                if this.closed.get() {
                    return;
                }
                match result {
                    Ok(Confirmed::Yes) => this.create(plan, Some(confirmation)),
                    Ok(Confirmed::Waiting) => {
                        glib::timeout_add_local_once(AGAIN, move || {
                            if !this.closed.get() {
                                this.look(plan, confirmation);
                            }
                        });
                    }
                    Ok(Confirmed::No) => {
                        this.waiting.replace(None);
                        this.back(&t("Nobody confirmed it in time"));
                    }
                    Err(e) => this.back(&text::error(&e)),
                }
            },
        );
    }

    /// The router stops blinking.
    fn stop_waiting(&self) {
        let (Some(confirmation), Some(access)) = (self.waiting.take(), self.app.access()) else {
            return;
        };
        self.app.request(
            move |router| async move { router.stop_confirmation(&access, &confirmation).await },
            |_, result| {
                if let Err(e) = result {
                    eprintln!("klingeldraht: confirmation: {e}");
                }
            },
        );
    }

    /// The last page: whether one can hear and be heard.
    fn sound(self: &Rc<Self>) {
        let content = adw::PreferencesPage::new();
        content.add(&hero(
            "audio-headphones-symbolic",
            &t("Check the Sound"),
            &if klingeldraht_voice::cancels_echo() {
                t("The other side hears you best with a headset. With speakers, Klingeldraht filters the echo.")
            } else {
                t("Use a headset, or the other side hears an echo.")
            },
        ));
        let microphone = combo(&t("Microphone"));
        microphone.add_prefix(&gtk::Image::from_icon_name(
            "audio-input-microphone-symbolic",
        ));
        let speaker = combo(&t("Speaker"));
        speaker.add_prefix(&gtk::Image::from_icon_name("audio-headphones-symbolic"));

        let level = gtk::LevelBar::builder()
            .min_value(0.0)
            .max_value(1.0)
            .build();
        // Its colors would mean something else here.
        for offset in ["low", "high", "full"] {
            level.remove_offset_value(Some(offset));
        }
        let hint = gtk::Label::builder()
            .label(t("Say something, the bar should move"))
            .xalign(0.0)
            .wrap(true)
            .css_classes(["caption", "dim-label"])
            .build();
        let meter = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .margin_top(12)
            .margin_bottom(12)
            .margin_start(12)
            .margin_end(12)
            .build();
        meter.append(&hint);
        meter.append(&level);
        let meter_row = adw::PreferencesRow::builder()
            .title(t("Level"))
            .activatable(false)
            .child(&meter)
            .build();

        let play = gtk::Button::builder()
            .label(t("Play"))
            .valign(gtk::Align::Center)
            .build();
        play.connect_clicked({
            let weak = Rc::downgrade(self);
            move |_| {
                if let Some(this) = weak.upgrade() {
                    this.play();
                }
            }
        });
        let test = adw::ActionRow::builder().title(t("Test Tone")).build();
        test.add_suffix(&play);
        test.set_activatable_widget(Some(&play));

        let group = adw::PreferencesGroup::new();
        group.add(&microphone);
        group.add(&meter_row);
        content.add(&group);
        let group = adw::PreferencesGroup::new();
        group.add(&speaker);
        group.add(&test);
        content.add(&group);

        let done = gtk::Button::builder()
            .label(t("Done"))
            .css_classes(["suggested-action"])
            .build();
        done.connect_clicked({
            let dialog = self.dialog.downgrade();
            move |_| {
                if let Some(dialog) = dialog.upgrade() {
                    dialog.close();
                }
            }
        });
        let page = page(&t("Set Up Phone"), &header(None, Some(&done)), &content);
        page.set_can_pop(false);
        self.navigation.push(&page);
        self.dialog.set_default_widget(Some(&done));
        self.listen(&level);

        let this = self.clone();
        glib::spawn_future_local(async move {
            let devices = gio::spawn_blocking(klingeldraht_voice::devices)
                .await
                .unwrap_or_default();
            let (microphones, speakers): (Vec<_>, Vec<_>) =
                devices.into_iter().partition(|d| d.microphone);
            if microphones.is_empty() {
                hint.set_label(&t("No microphone found"));
            }
            let stored = settings::computer();
            let (app, weak) = (this.app.clone(), Rc::downgrade(&this));
            fill_row(
                &microphone,
                microphones,
                stored.microphone.as_ref(),
                move |id| {
                    save(&app, |c| c.microphone = id);
                    if let Some(this) = weak.upgrade() {
                        this.listen(&level);
                    }
                },
            );
            let (app, weak) = (this.app.clone(), Rc::downgrade(&this));
            fill_row(&speaker, speakers, stored.speaker.as_ref(), move |id| {
                save(&app, |c| c.speaker = id);
                if let Some(this) = weak.upgrade() {
                    this.play();
                }
            });
        });
    }

    /// Shows how loud the chosen microphone is.
    fn listen(self: &Rc<Self>, level: &gtk::LevelBar) {
        self.check.replace(None);
        level.set_value(0.0);
        let (this, level) = (self.clone(), level.downgrade());
        glib::spawn_future_local(async move {
            let microphone = settings::computer().microphone;
            let wanted = microphone.clone();
            let check = gio::spawn_blocking(move || Check::start(microphone.as_deref())).await;
            // Another one was chosen meanwhile, or the dialog is gone.
            if this.closed.get() || settings::computer().microphone != wanted {
                return;
            }
            let check = match check {
                Ok(Ok(check)) => check,
                Ok(Err(e)) => {
                    eprintln!("klingeldraht: sound: {e}");
                    return this.complain(&t("The microphone does not work"));
                }
                Err(_) => return,
            };
            let watch = check.bus().and_then(|bus| {
                bus.add_watch_local(move |_, message| {
                    if let (Some(value), Some(level)) = (Check::level(message), level.upgrade()) {
                        // Falls slowly, else it only flickers.
                        level.set_value(value.max(level.value() - 0.06).max(0.0));
                    }
                    glib::ControlFlow::Continue
                })
                .ok()
            });
            if let Some(watch) = watch {
                this.check.replace(Some(Listening {
                    _watch: watch,
                    _check: check,
                }));
            }
        });
    }

    fn play(self: &Rc<Self>) {
        self.tone.replace(None);
        let this = self.clone();
        glib::spawn_future_local(async move {
            let speaker = settings::computer().speaker;
            let tone =
                gio::spawn_blocking(move || Playing::start(Tone::Test, speaker.as_deref())).await;
            if this.closed.get() {
                return;
            }
            match tone {
                Ok(Ok(tone)) => {
                    this.tone.replace(Some(tone));
                }
                Ok(Err(e)) => {
                    eprintln!("klingeldraht: sound: {e}");
                    this.complain(&t("The speaker does not work"));
                }
                Err(_) => {}
            }
        });
    }
}

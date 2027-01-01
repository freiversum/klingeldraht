//! The small window of a call on this computer.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gtk::{gdk, glib};

use crate::app::App;
use crate::dial;
use crate::phone::{self, Call, Stage};
use crate::sound::{Choice, Pair, pairs};
use crate::spam;
use crate::talks::clock;
use crate::text::{fill, t};

const BUTTON: i32 = 56;
const KEYS: &str = "123456789*0#";

/// The only color that has no style class of its own.
pub fn style() {
    let provider = gtk::CssProvider::new();
    provider.load_from_string(
        "button.answer { background-color: var(--success-bg-color); color: var(--success-fg-color); }",
    );
    if let Some(display) = gdk::Display::default() {
        gtk::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }
}

/// What there is besides the call that the window is about.
pub struct Side {
    pub waiting: Option<Call>,
    pub joining: bool,
}

pub struct Window {
    window: adw::Window,
    toasts: adw::ToastOverlay,
    avatar: adw::Avatar,
    name: gtk::Label,
    detail: gtk::Label,
    line: gtk::Label,
    warning: gtk::Label,
    middle: gtk::Stack,
    ringing: gtk::Box,
    talking: gtk::Box,
    mute: gtk::ToggleButton,
    keypad: gtk::ToggleButton,
    hold: gtk::Button,
    hold_label: gtk::Label,
    /// Instead of holding, with two calls.
    join: gtk::Button,
    hold_or_join: gtk::Stack,
    hang_up: gtk::Button,
    /// The one that waits.
    waiting: adw::PreferencesGroup,
    waiting_row: adw::ActionRow,
    switch: gtk::Button,
    transfer: adw::ActionRow,
    other: Rc<RefCell<Option<Call>>>,
    call: Rc<RefCell<Option<Call>>>,
    timer: RefCell<Option<glib::SourceId>>,
    /// Closed because the call is over, not by the user.
    done: Rc<Cell<bool>>,
}

impl Drop for Window {
    fn drop(&mut self) {
        if let Some(timer) = self.timer.take() {
            timer.remove();
        }
    }
}

fn label(class: &str) -> gtk::Label {
    gtk::Label::builder()
        .wrap(true)
        .justify(gtk::Justification::Center)
        .css_classes([class])
        .build()
}

/// A round button with its name below.
fn round(button: &gtk::Button, icon: &str, name: &str) -> gtk::Box {
    button.set_icon_name(icon);
    button.set_size_request(BUTTON, BUTTON);
    button.set_halign(gtk::Align::Center);
    button.add_css_class("circular");
    button.set_tooltip_text(Some(name));
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(6)
        .width_request(76)
        .build();
    content.append(button);
    content.append(
        &gtk::Label::builder()
            .label(name)
            .css_classes(["caption", "dimmed"])
            .build(),
    );
    content
}

fn line_of(buttons: &[gtk::Box]) -> gtk::Box {
    let line = gtk::Box::builder()
        .halign(gtk::Align::Center)
        .spacing(6)
        .build();
    for button in buttons {
        line.append(button);
    }
    line
}

/// How a call stands, for the second line.
fn status(call: &Call) -> String {
    let time = match &call.stage {
        Stage::Ringing => return call.number.clone().unwrap_or_default(),
        Stage::Dialing => return t("Dialing…"),
        Stage::Waiting => return t("Ringing…"),
        Stage::Over(reason) => return reason.clone(),
        Stage::Talking(since) if call.held => {
            return format!("{} · {}", t("On Hold"), clock(*since));
        }
        Stage::Talking(since) => clock(*since),
    };
    if call.typed.is_empty() {
        return time;
    }
    // The last ones, if there are many.
    let typed: Vec<char> = call.typed.chars().collect();
    let shown: String = typed[typed.len().saturating_sub(12)..].iter().collect();
    format!("{time} · {}", fill(&t("Dialed: {}"), &shown))
}

/// For how long the call of the one who waits lasts.
fn waits(call: &Call) -> String {
    match call.stage {
        Stage::Talking(since) => clock(since),
        _ => String::new(),
    }
}

impl Window {
    pub fn new(app: &Rc<App>) -> Rc<Self> {
        let call: Rc<RefCell<Option<Call>>> = Rc::default();
        let avatar = adw::Avatar::new(88, None, false);
        let (name, detail, line) = (label("title-2"), label("dimmed"), label("dimmed"));
        let warning = label("warning");
        let head = gtk::Box::new(gtk::Orientation::Vertical, 6);
        avatar.set_margin_bottom(6);
        head.append(&avatar);
        for label in [&name, &detail, &warning, &line] {
            head.append(label);
        }

        let middle = gtk::Stack::builder()
            .vexpand(true)
            .valign(gtk::Align::Start)
            .transition_type(gtk::StackTransitionType::Crossfade)
            .build();
        middle.add_named(&gtk::Box::default(), Some("none"));
        let switch = gtk::Button::builder().valign(gtk::Align::Center).build();
        switch.connect_clicked({
            let app = app.clone();
            move |_| phone::switch(&app)
        });
        let waiting_row = adw::ActionRow::builder().use_markup(false).build();
        waiting_row.add_prefix(&gtk::Image::from_icon_name("avatar-default-symbolic"));
        waiting_row.add_suffix(&switch);
        let waiting = adw::PreferencesGroup::builder().title(t("On Hold")).build();
        waiting.add(&waiting_row);
        let transfer = adw::ActionRow::builder()
            .title(t("Transfer…"))
            .activatable(true)
            .build();
        transfer.add_prefix(&gtk::Image::from_icon_name("call-outgoing-symbolic"));
        transfer.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
        transfer.connect_activated({
            let app = app.clone();
            move |_| dial::transfer(&app)
        });
        let whom = adw::PreferencesGroup::new();
        whom.add(&transfer);
        // Not there with two calls.
        transfer
            .bind_property("visible", &whom, "visible")
            .sync_create()
            .build();
        // The stack would cut off the shadows of the cards.
        let lists = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(18)
            .margin_top(3)
            .margin_bottom(6)
            .margin_start(3)
            .margin_end(3)
            .build();
        lists.append(&waiting);
        lists.append(&sound(app));
        lists.append(&whom);
        middle.add_named(&lists, Some("sound"));
        middle.add_named(&keys(app), Some("keys"));

        let with = |button: &gtk::Button, run: fn(&Rc<App>, u32)| {
            let (app, call) = (app.clone(), call.clone());
            button.connect_clicked(move |_| {
                let id = call.borrow().as_ref().map(|c| c.id);
                if let Some(id) = id {
                    run(&app, id);
                }
            });
        };
        let (ignore, answer) = (gtk::Button::new(), gtk::Button::new());
        answer.add_css_class("answer");
        with(&ignore, phone::ignore);
        with(&answer, phone::answer);
        let ringing = line_of(&[
            round(&ignore, "notifications-disabled-symbolic", &t("Ignore")),
            round(&answer, "call-start-symbolic", &t("Answer")),
        ]);

        let (mute, keypad) = (gtk::ToggleButton::new(), gtk::ToggleButton::new());
        mute.connect_toggled({
            let app = app.clone();
            move |b| phone::mute(&app, b.is_active())
        });
        keypad.connect_toggled({
            let middle = middle.downgrade();
            move |b| {
                if let Some(middle) = middle.upgrade() {
                    middle.set_visible_child_name(if b.is_active() { "keys" } else { "sound" });
                }
            }
        });
        let hang_up = gtk::Button::builder()
            .css_classes(["destructive-action"])
            .build();
        with(&hang_up, |app, _| phone::hang_up(app));
        let (hold, join) = (gtk::Button::new(), gtk::Button::new());
        with(&hold, |app, _| phone::toggle_hold(app));
        with(&join, |app, _| phone::join(app));
        let hold_box = round(&hold, "media-playback-pause-symbolic", &t("Hold"));
        let hold_label = hold_box
            .last_child()
            .and_downcast::<gtk::Label>()
            .expect("the name");
        let hold_or_join = gtk::Stack::new();
        hold_or_join.add_child(&hold_box);
        hold_or_join.add_child(&round(&join, "call-outgoing-symbolic", &t("Connect")));
        let third = gtk::Box::default();
        third.append(&hold_or_join);
        let talking = line_of(&[
            round(
                mute.upcast_ref(),
                "microphone-sensitivity-muted-symbolic",
                &t("Mute"),
            ),
            round(keypad.upcast_ref(), "input-dialpad-symbolic", &t("Keypad")),
            third,
            round(&hang_up, "call-stop-symbolic", &t("Hang Up")),
        ]);

        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(24)
            .margin_top(12)
            .margin_bottom(24)
            .margin_start(15)
            .margin_end(15)
            .build();
        content.append(&head);
        content.append(&middle);
        content.append(&ringing);
        content.append(&talking);
        let view = adw::ToolbarView::new();
        view.add_top_bar(&adw::HeaderBar::new());
        view.set_content(Some(&content));
        let toasts = adw::ToastOverlay::new();
        toasts.set_child(Some(&view));
        let window = adw::Window::builder()
            .application(app.application())
            .title(t("Phone Call"))
            .default_width(360)
            .default_height(620)
            .resizable(false)
            .content(&toasts)
            .build();

        let typing = gtk::EventControllerKey::new();
        typing.set_propagation_phase(gtk::PropagationPhase::Capture);
        typing.connect_key_pressed({
            let (app, call, keypad) = (app.clone(), call.clone(), keypad.downgrade());
            move |_, key, _, state| {
                let key = key.to_unicode().filter(|k| KEYS.contains(*k));
                let ready = call.borrow().as_ref().is_some_and(|c| c.has_keys);
                let plain = !state
                    .intersects(gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::ALT_MASK);
                match key.filter(|_| ready && plain) {
                    Some(key) => {
                        if let Some(keypad) = keypad.upgrade() {
                            keypad.set_active(true);
                        }
                        phone::press(&app, key);
                        glib::Propagation::Stop
                    }
                    None => glib::Propagation::Proceed,
                }
            }
        });
        window.add_controller(typing);

        let done = Rc::new(Cell::new(false));
        window.connect_close_request({
            let (app, done) = (app.clone(), done.clone());
            move |_| {
                if !done.get() {
                    // Not from here, the window is still in use.
                    let app = app.clone();
                    glib::idle_add_local_once(move || phone::closed(&app));
                }
                glib::Propagation::Proceed
            }
        });
        Rc::new(Self {
            window,
            toasts,
            avatar,
            name,
            detail,
            line,
            warning,
            middle,
            ringing,
            talking,
            mute,
            keypad,
            hold,
            hold_label,
            join,
            hold_or_join,
            hang_up,
            waiting,
            waiting_row,
            switch,
            transfer,
            other: Rc::default(),
            call,
            timer: RefCell::default(),
            done,
        })
    }

    pub fn present(&self) {
        self.window.present();
    }

    pub fn close(&self) {
        self.done.set(true);
        self.window.close();
    }

    pub fn tell(&self, text: &str) {
        self.toasts.dismiss_all();
        self.toasts.add_toast(adw::Toast::new(text));
    }

    pub fn widget(&self) -> gtk::Widget {
        self.window.clone().upcast()
    }

    /// Who waits, and what can be done with both.
    fn update_side(&self, call: &Call, side: Side) {
        let Side { waiting, joining } = side;
        let talks = matches!(call.stage, Stage::Talking(_));
        let over = matches!(call.stage, Stage::Over(_));
        self.waiting.set_visible(waiting.is_some());
        self.transfer.set_visible(waiting.is_none());
        self.transfer.set_sensitive(talks);
        if let Some(waiting) = &waiting {
            self.waiting_row.set_title(&waiting.who());
            self.waiting_row.set_subtitle(&waits(waiting));
        }
        self.switch
            .set_label(&if over { t("Resume") } else { t("Switch") });
        self.switch.set_sensitive((talks || over) && !joining);
        let (icon, name) = if call.held {
            ("media-playback-start-symbolic", t("Resume"))
        } else {
            ("media-playback-pause-symbolic", t("Hold"))
        };
        self.hold.set_icon_name(icon);
        self.hold.set_tooltip_text(Some(&name));
        self.hold_label.set_label(&name);
        self.hold.set_sensitive(talks);
        self.join.set_sensitive(talks && !joining);
        let shown = if waiting.is_some() {
            self.join.parent()
        } else {
            self.hold.parent()
        };
        if let Some(shown) = shown {
            self.hold_or_join.set_visible_child(&shown);
        }
        self.other.replace(waiting);
    }

    pub fn update(&self, call: &Call, side: Side) {
        self.update_side(call, side);
        let new = self
            .call
            .borrow()
            .as_ref()
            .is_none_or(|old| old.id != call.id);
        self.call.replace(Some(call.clone()));
        let who = call.who();
        self.avatar.set_text(Some(&who));
        self.name.set_label(&who);
        let talks = matches!(call.stage, Stage::Talking(_));
        let detail = status(call);
        // Without a name, the number is already above.
        let twice = call.stage == Stage::Ringing && call.name.is_none();
        self.detail.set_visible(!detail.is_empty() && !twice);
        self.detail.set_label(&detail);
        self.detail.set_css_classes(if talks && !call.held {
            &["success", "numeric", "heading"]
        } else {
            &["dimmed", "numeric"]
        });
        let hit = call
            .hit
            .as_ref()
            .filter(|_| !matches!(call.stage, Stage::Over(_)));
        self.warning.set_visible(hit.is_some());
        if let Some(hit) = hit {
            let text = format!("{}\n{}", spam::title(hit), spam::reports(hit));
            self.warning.set_label(&text);
        }
        let called = call.stage == Stage::Ringing && !call.called.is_empty();
        self.line.set_visible(called);
        self.line.set_label(&fill(&t("Calls {}"), &call.called));

        if new {
            self.keypad.set_active(false);
        }
        let over = matches!(call.stage, Stage::Over(_));
        let rings = call.stage == Stage::Ringing;
        self.ringing.set_visible(rings);
        // Keeps its place, so that nothing jumps.
        self.talking.set_visible(!rings);
        self.talking.set_opacity(if over { 0.0 } else { 1.0 });
        self.talking.set_sensitive(!over);
        self.hang_up.set_sensitive(!over);
        self.mute.set_sensitive(talks && !call.held);
        self.mute.set_active(call.muted);
        self.keypad
            .set_sensitive(talks && call.has_keys && !call.held);
        self.middle
            .set_visible_child_name(if rings || over && self.other.borrow().is_none() {
                "none"
            } else if self.keypad.is_active() {
                "keys"
            } else {
                "sound"
            });

        if let Some(timer) = self.timer.take() {
            timer.remove();
        }
        if talks || self.other.borrow().is_some() {
            let (detail, call) = (self.detail.downgrade(), self.call.clone());
            let (row, other) = (self.waiting_row.downgrade(), self.other.clone());
            self.timer.replace(Some(glib::timeout_add_local(
                Duration::from_millis(500),
                move || {
                    if let (Some(detail), Some(call)) = (detail.upgrade(), &*call.borrow()) {
                        detail.set_label(&status(call));
                    }
                    if let (Some(row), Some(other)) = (row.upgrade(), &*other.borrow()) {
                        row.set_subtitle(&waits(other));
                    }
                    glib::ControlFlow::Continue
                },
            )));
        }
    }
}

/// Which headset, and how loud.
fn sound(app: &Rc<App>) -> gtk::ListBox {
    let list = gtk::ListBox::builder()
        .valign(gtk::Align::Start)
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["boxed-list"])
        .build();
    list.append(&device_row(app));
    let scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 1.0, 0.05);
    scale.set_value(1.0);
    scale.set_hexpand(true);
    scale.set_draw_value(false);
    scale.update_property(&[gtk::accessible::Property::Label(&t("Volume"))]);
    phone::set_volume(app, 1.0);
    scale.connect_value_changed({
        let app = app.clone();
        move |s| phone::set_volume(&app, s.value())
    });
    let row = adw::PreferencesRow::builder()
        .title(t("Volume"))
        .activatable(false)
        .build();
    let content = gtk::Box::builder()
        .spacing(6)
        .margin_top(6)
        .margin_bottom(6)
        .margin_start(12)
        .margin_end(12)
        .build();
    content.append(&gtk::Image::from_icon_name("audio-volume-high-symbolic"));
    content.append(&scale);
    row.set_child(Some(&content));
    list.append(&row);
    list
}

/// One choice for microphone and speaker. Also in the preferences.
pub fn device_row(app: &Rc<App>) -> adw::ComboRow {
    let row = adw::ComboRow::builder()
        .title(t("Microphone and Speaker"))
        .use_subtitle(true)
        .build();
    row.add_prefix(&gtk::Image::from_icon_name("audio-headphones-symbolic"));
    let mut found = vec![Pair {
        name: t("As in the system"),
        choice: Choice::default(),
    }];
    let names = |pairs: &[Pair]| {
        gtk::StringList::new(&pairs.iter().map(|p| p.name.as_str()).collect::<Vec<_>>())
    };
    row.set_model(Some(&names(&found)));
    let app = app.clone();
    let weak = row.downgrade();
    glib::spawn_future_local(async move {
        let devices = gtk::gio::spawn_blocking(klingeldraht_voice::devices)
            .await
            .unwrap_or_default();
        let Some(row) = weak.upgrade() else {
            return;
        };
        found.extend(pairs(&devices));
        let stored = Choice::stored();
        let known = |id: &Option<String>| {
            devices
                .iter()
                .find(|d| Some(&d.id) == id.as_ref())
                .map(|d| d.name.clone())
        };
        let mut at = found.iter().position(|p| p.choice == stored);
        // Two that do not belong together, from the setup.
        if at.is_none() {
            let parts: Vec<_> = [known(&stored.microphone), known(&stored.speaker)]
                .into_iter()
                .flatten()
                .collect();
            if !parts.is_empty() {
                found.push(Pair {
                    name: parts.join(" + "),
                    choice: stored,
                });
                at = Some(found.len() - 1);
            }
        }
        row.set_model(Some(&names(&found)));
        row.set_selected(at.unwrap_or(0) as u32);
        row.connect_selected_notify(move |row| {
            if let Some(pair) = found.get(row.selected() as usize)
                && let Err(e) = phone::use_devices(&app, pair.choice.clone())
            {
                app.toast(&fill(&t("Not saved: {}"), &e));
            }
        });
    });
    row
}

fn keys(app: &Rc<App>) -> gtk::Grid {
    let grid = gtk::Grid::builder()
        .halign(gtk::Align::Center)
        .row_spacing(6)
        .column_spacing(6)
        .build();
    for (at, key) in KEYS.chars().enumerate() {
        let button = gtk::Button::builder()
            .label(key.to_string())
            .width_request(68)
            .height_request(48)
            .css_classes(["title-4"])
            .build();
        let app = app.clone();
        button.connect_clicked(move |_| phone::press(&app, key));
        grid.attach(&button, (at % 3) as i32, (at / 3) as i32, 1, 1);
    }
    grid
}

//! The small window of a call on this computer.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gtk::{gdk, glib};

use crate::app::App;
use crate::phone::{self, Call, Stage};
use crate::sound::{Choice, Pair, pairs};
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

pub struct Window {
    window: adw::Window,
    toasts: adw::ToastOverlay,
    avatar: adw::Avatar,
    name: gtk::Label,
    detail: gtk::Label,
    line: gtk::Label,
    middle: gtk::Stack,
    ringing: gtk::Box,
    talking: gtk::Box,
    mute: gtk::ToggleButton,
    keypad: gtk::ToggleButton,
    hang_up: gtk::Button,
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
        .width_request(84)
        .build();
    content.append(button);
    content.append(
        &gtk::Label::builder()
            .label(name)
            .css_classes(["caption", "dim-label"])
            .build(),
    );
    content
}

fn line_of(buttons: &[gtk::Box]) -> gtk::Box {
    let line = gtk::Box::builder()
        .halign(gtk::Align::Center)
        .spacing(12)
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

impl Window {
    pub fn new(app: &Rc<App>) -> Rc<Self> {
        let call: Rc<RefCell<Option<Call>>> = Rc::default();
        let avatar = adw::Avatar::new(88, None, false);
        let (name, detail, line) = (label("title-2"), label("dim-label"), label("dim-label"));
        let head = gtk::Box::new(gtk::Orientation::Vertical, 6);
        avatar.set_margin_bottom(6);
        head.append(&avatar);
        for label in [&name, &detail, &line] {
            head.append(label);
        }

        let middle = gtk::Stack::builder()
            .vexpand(true)
            .valign(gtk::Align::Start)
            .transition_type(gtk::StackTransitionType::Crossfade)
            .build();
        middle.add_named(&gtk::Box::default(), Some("none"));
        middle.add_named(&sound(app), Some("sound"));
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
        let talking = line_of(&[
            round(
                mute.upcast_ref(),
                "microphone-sensitivity-muted-symbolic",
                &t("Mute"),
            ),
            round(keypad.upcast_ref(), "input-dialpad-symbolic", &t("Keypad")),
            round(&hang_up, "call-stop-symbolic", &t("Hang Up")),
        ]);

        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(24)
            .margin_top(12)
            .margin_bottom(24)
            .margin_start(18)
            .margin_end(18)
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
            .default_width(340)
            .default_height(580)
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
            middle,
            ringing,
            talking,
            mute,
            keypad,
            hang_up,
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

    pub fn update(&self, call: &Call) {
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
        self.detail.set_css_classes(if talks {
            &["success", "numeric", "heading"]
        } else {
            &["dim-label"]
        });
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
        self.mute.set_sensitive(talks);
        self.mute.set_active(call.muted);
        self.keypad.set_sensitive(talks && call.has_keys);
        self.middle.set_visible_child_name(if rings || over {
            "none"
        } else if self.keypad.is_active() {
            "keys"
        } else {
            "sound"
        });

        if let Some(timer) = self.timer.take() {
            timer.remove();
        }
        if talks {
            let (detail, call) = (self.detail.downgrade(), self.call.clone());
            self.timer.replace(Some(glib::timeout_add_local(
                Duration::from_millis(500),
                move || {
                    if let (Some(detail), Some(call)) = (detail.upgrade(), &*call.borrow()) {
                        detail.set_label(&status(call));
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

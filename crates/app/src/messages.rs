//! The answering machine: listen, mark, delete.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gst::prelude::*;
use gtk::{gio, glib};
use klingeldraht_core::messages::{Machine, Message};

use crate::app::App;
use crate::columns::Columns;
use crate::pane::Pane;
use crate::rows;
use crate::text::{self, fill, t};

pub struct Messages {
    pub view: adw::ToolbarView,
    content: Columns,
    pane: Pane,
    groups: RefCell<Vec<adw::PreferencesGroup>>,
    /// In two columns, a single list is cut in half.
    wide: Cell<bool>,
    shown: RefCell<(Vec<Machine>, Vec<Message>)>,
    player: Rc<Player>,
}

impl Messages {
    pub fn new() -> Rc<Self> {
        let content = Columns::new();
        let player = Player::new();
        let view = adw::ToolbarView::new();
        let header = adw::HeaderBar::new();
        let menu = gio::Menu::new();
        menu.append(Some(&t("Delete Heard Messages…")), Some("app.delete-heard"));
        header.pack_end(&rows::page_menu(&menu));
        view.add_top_bar(&header);
        let pane = Pane::new(&content.view);
        view.set_content(Some(&pane.view));
        view.add_bottom_bar(&player.bar);
        view.set_bottom_bar_style(adw::ToolbarStyle::RaisedBorder);
        let this = Rc::new(Self {
            view,
            content,
            pane,
            groups: RefCell::default(),
            wide: Cell::default(),
            shown: RefCell::default(),
            player,
        });
        this.pane.loading();
        this
    }

    fn show(&self, groups: Vec<adw::PreferencesGroup>) {
        rows::clear(&self.content, self.groups.take());
        for group in &groups {
            self.content.add(group);
        }
        self.groups.replace(groups);
    }

    pub fn set_wide(&self, wide: bool) {
        self.wide.set(wide);
        let (machines, messages) = self.shown.borrow().clone();
        // Before the first answer, there is nothing to arrange.
        if !machines.is_empty() {
            self.update(&machines, &messages);
        }
    }

    pub fn update(&self, machines: &[Machine], messages: &[Message]) {
        self.shown.replace((machines.to_vec(), messages.to_vec()));
        if machines.is_empty() {
            self.show(Vec::new());
            self.pane.empty(
                "audio-input-microphone-symbolic",
                &t("No Answering Machine"),
                &t("Set one up in the interface of the router"),
                Some(&rows::router_button("am")),
            );
            return;
        }
        if let [machine] = machines
            && messages.is_empty()
        {
            self.show(Vec::new());
            let text = if machine.enabled {
                t("New messages appear here")
            } else {
                t("The answering machine is switched off")
            };
            self.pane.empty(
                "audio-input-microphone-symbolic",
                &t("No Messages"),
                &text,
                None,
            );
            return;
        }
        self.pane.content();
        if let ([machine], true, 2..) = (machines, self.wide.get(), messages.len()) {
            let groups: Vec<_> = messages
                .chunks(messages.len().div_ceil(2))
                .map(|half| {
                    let group = adw::PreferencesGroup::new();
                    for message in half {
                        group.add(&row(message, true));
                    }
                    group
                })
                .collect();
            if !machine.enabled {
                groups[0].set_description(Some(&t("Switched off")));
            }
            self.show(groups);
            return;
        }
        let groups = machines
            .iter()
            .map(|machine| {
                let group = adw::PreferencesGroup::new();
                if machines.len() > 1 {
                    group.set_title(&glib::markup_escape_text(&machine.name));
                }
                if !machine.enabled {
                    group.set_description(Some(&t("Switched off")));
                }
                let mut own = messages
                    .iter()
                    .filter(|m| m.machine == machine.index)
                    .peekable();
                if own.peek().is_none() {
                    group.add(&rows::placeholder(&t("No messages")));
                }
                for message in own {
                    group.add(&row(message, true));
                }
                group
            })
            .collect();
        self.show(groups);
    }

    /// Loads the recording and plays it. That also marks it as heard.
    pub fn play(self: &Rc<Self>, app: &Rc<App>, message: Message) {
        self.player.open(&title(&message));
        let turn = self.player.turn.get();
        let (this, wanted) = (self.clone(), message.clone());
        app.request(
            move |router| async move { router.recording(&message).await },
            move |app, result| {
                // Closed, or another message was started meanwhile.
                if this.player.turn.get() != turn {
                    return;
                }
                match result {
                    Ok(wav) => {
                        this.player.start(&wav);
                        if wanted.new {
                            app.mark(wanted, false);
                        }
                    }
                    Err(e) => {
                        this.player.close();
                        app.toast(&text::error(&e));
                    }
                }
            },
        );
    }

    pub fn stop(&self) {
        self.player.close();
    }
}

pub fn title(message: &Message) -> String {
    message
        .name
        .clone()
        .or_else(|| message.number.clone())
        .unwrap_or_else(|| t("Withheld number"))
}

/// `Recording 2026-12-28 1403 Praxis Dr. Lindner.wav`
pub fn file_name(message: &Message) -> String {
    let date = message
        .date
        .map(|d| d.format(" %F %H%M").to_string())
        .unwrap_or_default();
    let who = title(message).replace(['/', '\0'], "-");
    format!("{}{date} {who}.wav", t("Recording"))
}

pub fn length(message: &Message) -> Option<String> {
    // The router rounds up.
    (message.minutes > 0).then(|| fill(&t("up to {} min"), &message.minutes.to_string()))
}

/// `manage` adds the menu.
pub fn row(message: &Message, manage: bool) -> adw::ActionRow {
    let mut details: Vec<String> = message.date.map(rows::when).into_iter().collect();
    details.extend(length(message));
    let row = adw::ActionRow::builder()
        .title(title(message))
        .subtitle(rows::join(&details))
        .use_markup(false)
        .build();
    let target = (message.machine, message.index).to_variant();
    let play = gtk::Button::builder()
        .icon_name("media-playback-start-symbolic")
        .tooltip_text(t("Play"))
        .valign(gtk::Align::Center)
        .css_classes(["flat", "circular"])
        .sensitive(message.path.is_some())
        .build();
    // The action decides whether it can be pressed from now on.
    if message.path.is_some() {
        play.set_action_target_value(Some(&target));
        play.set_action_name(Some("app.play-message"));
    }
    row.add_prefix(&play);
    if message.new {
        row.add_suffix(
            &gtk::Label::builder()
                .label(t("New"))
                .css_classes(["accent", "heading"])
                .build(),
        );
    }
    if manage {
        let menu = gio::Menu::new();
        let file = message
            .path
            .is_some()
            .then(|| rows::item(&t("Save As…"), "app.save-message", &target));
        if let Some(number) = &message.number {
            let section = gio::Menu::new();
            let both = (number.as_str(), title(message).as_str()).to_variant();
            section.append_item(&rows::item(&t("Call Back"), "app.dial", &both));
            section.append_item(&rows::item(
                &t("Copy Number"),
                "app.copy-number",
                &number.to_variant(),
            ));
            menu.append_section(None, &section);
        }
        let section = gio::Menu::new();
        let label = if message.new {
            t("Mark as Heard")
        } else {
            t("Mark as New")
        };
        section.append_item(&rows::item(&label, "app.toggle-message", &target));
        if let Some(file) = &file {
            section.append_item(file);
        }
        section.append_item(&rows::item(&t("Delete…"), "app.delete-message", &target));
        menu.append_section(None, &section);
        row.add_suffix(&rows::menu_button(&menu));
    }
    row
}

/// The bar at the bottom. The recording stays in memory.
struct Player {
    bar: gtk::Revealer,
    who: gtk::Label,
    button: gtk::Button,
    scale: gtk::Scale,
    time: gtk::Label,
    pipeline: RefCell<Option<Pipeline>>,
    /// Counts up with every recording, so late answers can be told apart.
    turn: Cell<u32>,
}

struct Pipeline {
    element: gst::Element,
    _watch: gst::bus::BusWatchGuard,
    timer: Option<glib::SourceId>,
}

impl Drop for Pipeline {
    fn drop(&mut self) {
        if let Some(timer) = self.timer.take() {
            timer.remove();
        }
        let _ = self.element.set_state(gst::State::Null);
    }
}

fn clock(time: gst::ClockTime) -> String {
    format!("{}:{:02}", time.minutes(), time.seconds() % 60)
}

impl Player {
    fn new() -> Rc<Self> {
        let who = gtk::Label::builder()
            .xalign(0.0)
            // In line with the trough of the scale.
            .margin_start(12)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .css_classes(["heading"])
            .build();
        let button = gtk::Button::builder()
            .icon_name("media-playback-pause-symbolic")
            .valign(gtk::Align::Center)
            .css_classes(["flat", "circular"])
            .build();
        let scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 1.0, 1.0);
        scale.set_hexpand(true);
        scale.update_property(&[gtk::accessible::Property::Label(&t("Position"))]);
        let time = gtk::Label::builder()
            .css_classes(["caption", "numeric"])
            .build();
        let close = gtk::Button::builder()
            .icon_name("window-close-symbolic")
            .tooltip_text(t("Close"))
            .valign(gtk::Align::Center)
            .css_classes(["flat", "circular"])
            .build();
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        line.append(&scale);
        line.append(&time);
        let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
        column.append(&who);
        column.append(&line);
        let content = gtk::Box::builder()
            .spacing(6)
            .margin_top(6)
            .margin_bottom(6)
            .margin_start(12)
            .margin_end(12)
            .build();
        content.append(&button);
        content.append(&column);
        content.append(&close);
        let bar = gtk::Revealer::builder()
            .transition_type(gtk::RevealerTransitionType::SlideUp)
            .child(
                &adw::Clamp::builder()
                    .maximum_size(600)
                    .child(&content)
                    .build(),
            )
            .build();
        let this = Rc::new(Self {
            bar,
            who,
            button,
            scale,
            time,
            pipeline: RefCell::default(),
            turn: Cell::default(),
        });
        let weak = Rc::downgrade(&this);
        this.button.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.toggle();
            }
        });
        let weak = Rc::downgrade(&this);
        close.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.close();
            }
        });
        let weak = Rc::downgrade(&this);
        this.scale.connect_change_value(move |_, _, value| {
            if let Some(this) = weak.upgrade()
                && let Some(pipeline) = &*this.pipeline.borrow()
            {
                let _ = pipeline.element.seek_simple(
                    gst::SeekFlags::FLUSH | gst::SeekFlags::ACCURATE,
                    gst::ClockTime::from_mseconds((value.max(0.0) * 1000.0) as u64),
                );
            }
            glib::Propagation::Proceed
        });
        this
    }

    /// Shows the bar while the recording loads.
    fn open(&self, who: &str) {
        self.pipeline.replace(None);
        self.turn.set(self.turn.get() + 1);
        self.who.set_label(who);
        self.time.set_label(&t("Loading…"));
        self.scale.set_value(0.0);
        self.button.set_sensitive(false);
        self.scale.set_sensitive(false);
        self.bar.set_reveal_child(true);
    }

    fn close(&self) {
        self.pipeline.replace(None);
        self.turn.set(self.turn.get() + 1);
        self.bar.set_reveal_child(false);
    }

    fn start(self: &Rc<Self>, recording: &[u8]) {
        if let Err(e) = self.try_start(recording) {
            eprintln!("klingeldraht: playback: {e}");
            self.failed();
        }
    }

    fn failed(&self) {
        self.pipeline.replace(None);
        self.button.set_sensitive(false);
        self.scale.set_sensitive(false);
        self.time.set_label(&t("Cannot be played"));
    }

    fn try_start(self: &Rc<Self>, recording: &[u8]) -> Result<(), glib::BoolError> {
        gst::init().map_err(|e| glib::bool_error!("{e}"))?;
        let uri = format!("data:audio/wav;base64,{}", glib::base64_encode(recording));
        let element = gst::ElementFactory::make("playbin3")
            .property("uri", uri)
            .build()?;
        // The test must not make a sound.
        #[cfg(debug_assertions)]
        if std::env::var_os("KLINGELDRAHT_SILENT").is_some() {
            let sink = gst::ElementFactory::make("fakesink")
                .property("sync", true)
                .build()?;
            element.set_property("audio-sink", sink);
        }
        let bus = element
            .bus()
            .ok_or_else(|| glib::bool_error!("no message bus"))?;
        let weak = Rc::downgrade(self);
        let watch = bus.add_watch_local(move |_, message| {
            let Some(this) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            match message.view() {
                gst::MessageView::Eos(_) => this.rewind(),
                gst::MessageView::Error(e) => {
                    eprintln!("klingeldraht: playback: {}", e.error());
                    // Not from here: it would remove the running watch.
                    glib::idle_add_local_once(move || this.failed());
                }
                _ => {}
            }
            glib::ControlFlow::Continue
        })?;
        element
            .set_state(gst::State::Playing)
            .map_err(|e| glib::bool_error!("{e}"))?;
        let weak = Rc::downgrade(self);
        let timer = glib::timeout_add_local(std::time::Duration::from_millis(200), move || {
            match weak.upgrade() {
                Some(this) => {
                    this.tick();
                    glib::ControlFlow::Continue
                }
                None => glib::ControlFlow::Break,
            }
        });
        self.pipeline.replace(Some(Pipeline {
            element,
            _watch: watch,
            timer: Some(timer),
        }));
        self.playing(true);
        self.button.set_sensitive(true);
        self.scale.set_sensitive(true);
        self.button.grab_focus();
        Ok(())
    }

    fn playing(&self, playing: bool) {
        let (icon, text) = if playing {
            ("media-playback-pause-symbolic", t("Pause"))
        } else {
            ("media-playback-start-symbolic", t("Play"))
        };
        self.button.set_icon_name(icon);
        self.button.set_tooltip_text(Some(&text));
    }

    fn toggle(&self) {
        if let Some(pipeline) = &*self.pipeline.borrow() {
            let play = pipeline.element.current_state() != gst::State::Playing;
            let state = if play {
                gst::State::Playing
            } else {
                gst::State::Paused
            };
            if pipeline.element.set_state(state).is_ok() {
                self.playing(play);
            }
        }
    }

    /// At the end, ready to be heard again.
    fn rewind(&self) {
        if let Some(pipeline) = &*self.pipeline.borrow() {
            let _ = pipeline.element.set_state(gst::State::Paused);
            let _ = pipeline
                .element
                .seek_simple(gst::SeekFlags::FLUSH, gst::ClockTime::ZERO);
        }
        self.playing(false);
    }

    fn tick(&self) {
        let pipeline = self.pipeline.borrow();
        let Some(element) = pipeline.as_ref().map(|p| &p.element) else {
            return;
        };
        let (Some(at), Some(length)) = (
            element.query_position::<gst::ClockTime>(),
            element.query_duration::<gst::ClockTime>(),
        ) else {
            return;
        };
        self.scale
            .set_range(0.0, (length.mseconds() as f64 / 1000.0).max(0.1));
        self.scale.set_value(at.mseconds() as f64 / 1000.0);
        self.time
            .set_label(&format!("{} / {}", clock(at), clock(length)));
    }
}

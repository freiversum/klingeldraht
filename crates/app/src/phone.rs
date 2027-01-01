//! This computer as a phone: its login at the router, and the calls it has.

use std::cell::{Cell, OnceCell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gtk::{gio, glib};
use klingeldraht_core::desk::Desk;
use klingeldraht_core::phonebook::Directory;
use klingeldraht_core::service::Ringing;
use klingeldraht_core::spam::Hit;
use klingeldraht_sip::{Command, End, Event, Media, State, next_id};
use klingeldraht_voice::{Line, Tone};
use tokio::sync::mpsc;
use tokio::time::Instant;

use crate::app::{self, App};
use crate::phone_window::{Side, Window};
use crate::sound::{Choice, Job, Report, Sound};
use crate::text::{fill, t};
use crate::{notify, settings, spam};

/// The call monitor tells the same at about the same time.
const MATCH: Duration = Duration::from_millis(400);
/// How long the window says why there was no talk.
const FAREWELL: Duration = Duration::from_secs(4);
/// The network needs a moment until it is really there.
const NETWORK: Duration = Duration::from_secs(2);
/// For hanging up and logging off at the end.
const LOG_OFF: Duration = Duration::from_millis(1500);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stage {
    /// It rings here.
    Ringing,
    Dialing,
    /// It rings there.
    Waiting,
    Talking(Instant),
    /// With the reason.
    Over(String),
}

#[derive(Debug, Clone)]
pub struct Call {
    pub id: u32,
    pub number: Option<String>,
    pub name: Option<String>,
    /// The own number that was called.
    pub called: String,
    pub outgoing: bool,
    pub stage: Stage,
    pub muted: bool,
    /// The keys pressed so far.
    pub typed: String,
    pub has_keys: bool,
    /// It rings on silently here.
    ignored: bool,
    line: Option<Line>,
    media: Option<Media>,
    /// The other side waits until the user comes back.
    pub held: bool,
    /// What the call monitor calls it.
    connection: Option<u32>,
    /// Others have reported the caller.
    pub hit: Option<Hit>,
}

impl Call {
    pub fn who(&self) -> String {
        self.name
            .clone()
            .or_else(|| self.number.clone())
            .unwrap_or_else(|| t("Withheld number"))
    }

    fn is_busy(&self) -> bool {
        matches!(
            self.stage,
            Stage::Dialing | Stage::Waiting | Stage::Talking(_)
        )
    }

    pub fn is_talk(&self) -> bool {
        matches!(self.stage, Stage::Talking(_))
    }

    fn rings(&self) -> bool {
        self.stage == Stage::Ringing && !self.ignored
    }

    fn note(&self) -> String {
        match self.connection {
            Some(connection) => notify::ringing_id(connection),
            None => format!("ringing-here-{}", self.id),
        }
    }
}

#[derive(Default)]
pub struct Phone {
    pub desk: RefCell<Option<Desk>>,
    pub state: Cell<Option<State>>,
    commands: RefCell<Option<mpsc::Sender<Command>>>,
    agent: RefCell<Option<tokio::task::JoinHandle<()>>>,
    calls: RefCell<Vec<Call>>,
    /// The call the sound belongs to.
    sounding: Cell<Option<u32>>,
    /// Two calls are about to become one.
    joining: Cell<bool>,
    sound: OnceCell<Sound>,
    errors: RefCell<Option<gst::bus::BusWatchGuard>>,
    window: RefCell<Option<Rc<Window>>>,
    /// A call goes on without the main window.
    hold: RefCell<Option<gio::ApplicationHoldGuard>>,
    network_turn: Cell<u32>,
    /// Counts the logins, one that ended says nothing any more.
    login: Cell<u32>,
}

impl Phone {
    /// Set up and switched on.
    pub fn is_on(&self) -> bool {
        self.commands.borrow().is_some()
    }

    pub fn is_ready(&self) -> bool {
        self.state.get() == Some(State::Registered)
    }

    pub fn in_call(&self) -> bool {
        !self.calls.borrow().is_empty()
    }

    pub fn is_talking(&self) -> bool {
        self.calls.borrow().iter().any(Call::is_busy)
    }

    /// At the end of the process.
    pub fn stop(&self) {
        self.commands.replace(None);
        if let Some(agent) = self.agent.take() {
            app::wait(agent, LOG_OFF);
        }
    }

    fn send(&self, command: Command) {
        if let Some(commands) = &*self.commands.borrow() {
            let _ = commands.try_send(command);
        }
    }

    fn job(&self, job: Job) {
        if let Some(sound) = self.sound.get() {
            sound.send(job);
        }
    }

    fn edit<T>(&self, id: u32, change: impl FnOnce(&mut Call) -> T) -> Option<T> {
        self.calls
            .borrow_mut()
            .iter_mut()
            .find(|c| c.id == id)
            .map(change)
    }

    /// The one the window is about.
    fn current(&self) -> Option<Call> {
        let calls = self.calls.borrow();
        let is_over = |c: &&Call| matches!(c.stage, Stage::Over(_));
        calls
            .iter()
            .find(|c| c.is_busy() && !c.held)
            // Why there was no talk, before going back to who waits.
            .or_else(|| calls.iter().find(is_over))
            .or_else(|| calls.iter().find(|c| c.is_busy()))
            .or_else(|| calls.iter().find(|c| c.rings()))
            .cloned()
    }

    /// The one that waits meanwhile.
    fn waiting(&self, current: &Call) -> Option<Call> {
        let calls = self.calls.borrow();
        calls.iter().find(|c| c.held && c.id != current.id).cloned()
    }

    fn hold_call(&self, id: u32, on: bool) {
        self.edit(id, |c| {
            c.held = on;
            if let Some(media) = c.media.as_mut().filter(|_| !on) {
                // What the router is going to say.
                media.receive = true;
            }
        });
        self.send(Command::Hold { id, on });
    }

    /// Nobody is ended for the next call as long as one of two can wait.
    fn must_end(&self, next: u32) -> Option<u32> {
        let calls = self.calls.borrow();
        let others = || calls.iter().filter(|c| c.id != next && c.is_busy());
        others()
            .find(|c| !c.held && (!c.is_talk() || others().any(|o| o.held)))
            .map(|c| c.id)
    }

    /// Connects microphone and speaker with the call that is not on hold.
    fn route(&self) {
        let call = {
            let calls = self.calls.borrow();
            calls
                .iter()
                .find(|c| c.is_busy() && !c.held && c.media.is_some())
                .cloned()
        };
        let id = call.as_ref().map(|c| c.id);
        if self.sounding.get() == id {
            return;
        }
        if self.sounding.replace(id).is_some() {
            self.errors.replace(None);
            self.job(Job::End);
        }
        if let Some(Call {
            line: Some(line),
            media: Some(media),
            muted,
            ..
        }) = call
        {
            self.job(Job::Talk(line, media));
            self.job(Job::Mute(muted));
        }
    }
}

/// Reads the login from the keyring and starts, if there is one.
pub fn load(app: &Rc<App>) {
    let app = app.clone();
    glib::spawn_future_local(async move {
        match app::spawn(Desk::load()).await.expect("no panic") {
            Ok(desk) => {
                app.phone.desk.replace(desk);
                restart(&app);
            }
            Err(e) => eprintln!("klingeldraht: phone: {e}"),
        }
    });
}

/// Logs in as set in the preferences, after ending what ran before.
pub fn restart(app: &Rc<App>) {
    let phone = &app.phone;
    phone.commands.replace(None);
    phone.agent.replace(None);
    for call in phone.calls.take() {
        app.withdraw(&call.note());
    }
    phone.job(Job::Tone(None));
    phone.job(Job::End);
    phone.sounding.set(None);
    phone.joining.set(false);
    phone.state.set(None);
    let login = phone.login.get().wrapping_add(1);
    phone.login.set(login);
    let desk = phone.desk.borrow().clone();
    if let Some(desk) = desk.filter(|_| settings::computer().on) {
        phone.sound.get_or_init(|| {
            let (sender, mut reports) = mpsc::unbounded_channel();
            let app = Rc::downgrade(app);
            glib::spawn_future_local(async move {
                while let Some(report) = reports.recv().await {
                    if let Some(app) = app.upgrade() {
                        heard(&app, report);
                    }
                }
            });
            Sound::new(sender)
        });
        let (commands, receiver) = mpsc::channel(16);
        let (sender, mut events) = mpsc::channel(32);
        phone.commands.replace(Some(commands));
        phone.agent.replace(Some(app::spawn(klingeldraht_sip::run(
            desk.account(),
            receiver,
            sender,
        ))));
        let app = app.clone();
        glib::spawn_future_local(async move {
            while let Some(event) = events.recv().await {
                if app.phone.login.get() == login {
                    handle(&app, event);
                }
            }
        });
    }
    changed(app);
    app.phone_changed();
}

/// After a suspend or in another network, unless somebody talks.
pub fn reconnect(app: &Rc<App>) {
    let turn = app.phone.network_turn.get().wrapping_add(1);
    app.phone.network_turn.set(turn);
    let app = app.clone();
    glib::timeout_add_local_once(NETWORK, move || {
        if app.phone.network_turn.get() == turn && !app.phone.in_call() {
            app.phone.send(Command::Reconnect);
        }
    });
}

fn heard(app: &Rc<App>, report: Report) {
    match report {
        Report::Bus(bus) => {
            let weak = Rc::downgrade(app);
            let watch = bus.add_watch_local(move |_, message| {
                if let gst::MessageView::Error(e) = message.view()
                    && let Some(app) = weak.upgrade()
                {
                    eprintln!("klingeldraht: sound: {}", e.error());
                    tell(&app, &t("The sound device does not work"));
                }
                glib::ControlFlow::Continue
            });
            app.phone.errors.replace(watch.ok());
        }
        Report::NoMicrophone => tell(app, &t("No microphone found")),
        Report::Failed(e) => {
            eprintln!("klingeldraht: sound: {e}");
            tell(app, &t("The sound device does not work"));
        }
    }
}

fn tell(app: &Rc<App>, text: &str) {
    match &*app.phone.window.borrow() {
        Some(window) => window.tell(text),
        None => app.toast(text),
    }
}

fn handle(app: &Rc<App>, event: Event) {
    let phone = &app.phone;
    match event {
        Event::State(state) => {
            phone.state.set(Some(state));
            return app.phone_changed();
        }
        Event::Incoming { id, number, name } => return incoming(app, id, number, name),
        Event::Ringing(id) => {
            phone.edit(id, |c| c.stage = Stage::Waiting);
            // Some networks have a sound of their own.
            if phone.sounding.get() != Some(id) {
                phone.job(Job::Tone(Some(Tone::Waiting)));
            }
        }
        Event::Media { id, media } => {
            phone.edit(id, |c| {
                c.has_keys = media.keys.is_some();
                c.media = Some(media.clone());
            });
            if phone.sounding.get() == Some(id) {
                phone.job(Job::Change(media));
            } else {
                phone.route();
            }
        }
        Event::Answered(id) => {
            phone.job(Job::Tone(None));
            phone.edit(id, |c| c.stage = Stage::Talking(Instant::now()));
        }
        // The window showed it at once.
        Event::Held { .. } => return,
        Event::Joined(done) => {
            phone.joining.set(false);
            if done {
                app.toast(&t("Both are connected with each other"));
            } else {
                tell(app, &t("Not connected, both are still there"));
            }
        }
        Event::Ended { id, end } => return ended(app, id, end),
    }
    changed(app);
}

fn incoming(app: &Rc<App>, id: u32, number: Option<String>, name: Option<String>) {
    let phone = &app.phone;
    if !settings::computer().ring {
        // The other phones ring on.
        return;
    }
    let name = number
        .as_deref()
        .and_then(|n| name_of(app, n))
        // The router knows names from its phone books, too.
        .or(name);
    let busy = phone.is_talking();
    phone.calls.borrow_mut().push(Call {
        id,
        number,
        name,
        called: String::new(),
        outgoing: false,
        stage: Stage::Ringing,
        muted: false,
        typed: String::new(),
        has_keys: false,
        ignored: false,
        line: None,
        media: None,
        held: false,
        connection: None,
        hit: None,
    });
    phone.job(Job::Tone(Some(if busy { Tone::Knock } else { Tone::Ring })));
    let known: Vec<Ringing> = app.ringing().into_iter().collect();
    if !known.iter().any(|r| matches(app, r)) {
        let app = app.clone();
        glib::timeout_add_local_once(MATCH, move || {
            let alone = app
                .phone
                .edit(id, |c| c.connection.is_none())
                .unwrap_or_default();
            if alone {
                let who = app.phone.edit(id, |c| (c.number.clone(), c.name.clone()));
                if let Some((number, name)) = who {
                    spam::check(&app, number.as_deref(), name.as_deref());
                }
                announce(&app, id);
            }
        });
    }
    if !busy && (app.is_active() || !settings::notify().calls) {
        show(app);
    }
    changed(app);
}

fn name_of(app: &App, number: &str) -> Option<String> {
    let state = app.state.borrow();
    let data = state.data.as_ref()?;
    let mut names = Directory::new(data.region.clone(), &data.contacts);
    names.learn(&data.calls);
    names.name(number).map(Into::into)
}

/// The call monitor and the phone may write the area code differently.
fn same(a: Option<&str>, b: Option<&str>) -> bool {
    let end = |n: &str| {
        let digits: Vec<char> = n.chars().filter(char::is_ascii_digit).rev().collect();
        digits.into_iter().take(7).collect::<String>()
    };
    match (a, b) {
        (Some(a), Some(b)) => end(a) == end(b),
        (None, None) => true,
        _ => false,
    }
}

/// Whether this call of the call monitor rings here, too. If so, its
/// notification comes from here.
pub fn matches(app: &Rc<App>, ringing: &Ringing) -> bool {
    let found = {
        let mut calls = app.phone.calls.borrow_mut();
        let call = calls.iter_mut().find(|c| {
            !c.outgoing
                && match c.connection {
                    Some(connection) => connection == ringing.connection,
                    None => same(c.number.as_deref(), ringing.number.as_deref()),
                }
        });
        call.map(|call| {
            let old = call.note();
            call.connection = Some(ringing.connection);
            if ringing.name.is_some() {
                call.name.clone_from(&ringing.name);
            }
            if ringing.number.is_some() {
                call.number.clone_from(&ringing.number);
            }
            call.called.clone_from(&ringing.line);
            (call.id, old, call.note())
        })
    };
    let Some((id, old, new)) = found else {
        return false;
    };
    if old != new {
        app.withdraw(&old);
    }
    announce(app, id);
    changed(app);
    true
}

/// The caller turned out as a likely spam caller.
pub fn warn(app: &Rc<App>, same: &dyn Fn(&str) -> bool) {
    let found: Vec<_> = {
        let calls = app.phone.calls.borrow();
        let theirs = calls
            .iter()
            .filter(|c| !c.outgoing && c.name.is_none() && c.number.as_deref().is_some_and(same));
        theirs.map(|c| (c.id, c.connection.is_none())).collect()
    };
    for (id, alone) in &found {
        note_hit(app, *id);
        if *alone {
            announce(app, *id);
        }
    }
    if !found.is_empty() {
        changed(app);
    }
}

fn note_hit(app: &App, id: u32) {
    let who = app.phone.edit(id, |c| (c.number.clone(), c.name.clone()));
    if let Some((number, name)) = who {
        let hit = spam::warning(app, number.as_deref(), name.as_deref());
        app.phone.edit(id, |c| c.hit = hit);
    }
}

fn announce(app: &Rc<App>, id: u32) {
    let busy = app.phone.is_talking();
    note_hit(app, id);
    let Some(call) = app.phone.edit(id, |c| c.clone()).filter(Call::rings) else {
        return;
    };
    // During a talk, nothing else would tell of it.
    if settings::notify().calls || busy {
        let what = busy.then(|| app.phone.must_end(id).is_some());
        app.notify(&call.note(), &notify::ringing_here(&call, what));
    }
}

fn ended(app: &Rc<App>, id: u32, end: End) {
    let phone = &app.phone;
    let Some(call) = phone.edit(id, |c| c.clone()) else {
        return;
    };
    app.withdraw(&call.note());
    if phone.sounding.get() == Some(id) {
        phone.sounding.set(None);
        phone.errors.replace(None);
        phone.job(Job::End);
    }
    let waits = phone.calls.borrow().iter().any(|c| c.id != id && c.held);
    let reason = match end {
        End::Normal | End::Elsewhere => None,
        // One that rang here is reported as missed.
        _ if !call.outgoing => None,
        End::Busy => Some(t("Busy")),
        End::NotFound => Some(t("This number does not exist")),
        End::Declined => Some(t("The call was declined")),
        End::NoAnswer => Some(t("Nobody answers")),
        End::NoCodec => Some(t("The other side has no matching sound")),
        End::Unreachable => Some(t("The connection to the router is gone")),
        End::Failed(code) => Some(fill(&t("The router reports error {}"), &code.to_string())),
    };
    let next = phone
        .calls
        .borrow()
        .iter()
        .any(|c| c.id != id && c.rings() && c.line.is_none());
    if next && call.is_busy() {
        // It only knocked so far.
        phone.job(Job::Tone(Some(if waits {
            Tone::Knock
        } else {
            Tone::Ring
        })));
    } else if !next {
        phone.job(Job::Tone(
            (end == End::Busy && call.outgoing).then_some(Tone::Busy),
        ));
    }
    match reason {
        None => phone.calls.borrow_mut().retain(|c| c.id != id),
        Some(reason) => {
            phone.edit(id, |c| c.stage = Stage::Over(reason));
            let app = app.clone();
            glib::timeout_add_local_once(FAREWELL, move || dismiss(&app, id));
        }
    }
    changed(app);
}

/// Forgets a call that is over.
fn dismiss(app: &Rc<App>, id: u32) {
    let phone = &app.phone;
    let over = phone
        .edit(id, |c| matches!(c.stage, Stage::Over(_)))
        .unwrap_or_default();
    if over {
        phone.calls.borrow_mut().retain(|c| c.id != id);
        if !phone.in_call() {
            phone.job(Job::Tone(None));
        }
        changed(app);
    }
}

pub fn dial(app: &Rc<App>, number: String, name: Option<String>) {
    let phone = &app.phone;
    let id = next_id();
    if phone.must_end(id).is_some() {
        show(app);
        return tell(app, &t("Hang up first"));
    }
    if !phone.is_ready() {
        return app.toast(&t("This computer is not connected as a phone"));
    }
    let line = match Line::open() {
        Ok(line) => line,
        Err(e) => {
            eprintln!("klingeldraht: sound: {e}");
            return app.toast(&t("The sound device does not work"));
        }
    };
    // The last one may still say why it failed.
    phone
        .calls
        .borrow_mut()
        .retain(|c| !matches!(c.stage, Stage::Over(_)));
    phone.job(Job::Tone(None));
    make_wait(phone, id);
    phone.send(Command::Dial {
        id,
        number: number.clone(),
        local: line.local(),
    });
    let name = name.or_else(|| name_of(app, &number));
    phone.calls.borrow_mut().push(Call {
        id,
        number: Some(number),
        name,
        called: String::new(),
        outgoing: true,
        stage: Stage::Dialing,
        muted: false,
        typed: String::new(),
        has_keys: false,
        ignored: false,
        line: Some(line),
        media: None,
        held: false,
        connection: None,
        hit: None,
    });
    show(app);
    changed(app);
}

/// Whoever talks now has to wait for the call with this id.
fn make_wait(phone: &Phone, next: u32) {
    let talks: Vec<u32> = {
        let calls = phone.calls.borrow();
        let talks = calls
            .iter()
            .filter(|c| c.id != next && c.is_talk() && !c.held);
        talks.map(|c| c.id).collect()
    };
    for id in talks {
        phone.hold_call(id, true);
    }
    phone.route();
}

/// Puts the call on hold, or goes back to it.
pub fn toggle_hold(app: &Rc<App>) {
    if let Some(call) = app.phone.current().filter(Call::is_talk) {
        app.phone.hold_call(call.id, !call.held);
        app.phone.route();
        changed(app);
    }
}

/// Goes on with the one who waits.
pub fn switch(app: &Rc<App>) {
    let phone = &app.phone;
    let Some(current) = phone.current().filter(|_| !phone.joining.get()) else {
        return;
    };
    let Some(other) = phone.waiting(&current) else {
        return;
    };
    match current.stage {
        Stage::Talking(_) => phone.hold_call(current.id, true),
        Stage::Over(_) => phone.calls.borrow_mut().retain(|c| c.id != current.id),
        _ => return,
    }
    phone.job(Job::Tone(None));
    phone.hold_call(other.id, false);
    phone.route();
    changed(app);
}

/// Brings the two others together.
pub fn join(app: &Rc<App>) {
    let phone = &app.phone;
    let Some(current) = phone.current().filter(Call::is_talk) else {
        return;
    };
    if let Some(held) = phone.waiting(&current).filter(|_| !phone.joining.get()) {
        phone.joining.set(true);
        phone.send(Command::Join {
            held: held.id,
            other: current.id,
        });
        changed(app);
    }
}

pub fn answer(app: &Rc<App>, id: u32) {
    let phone = &app.phone;
    let line = match Line::open() {
        Ok(line) => line,
        Err(e) => {
            eprintln!("klingeldraht: sound: {e}");
            return app.toast(&t("The sound device does not work"));
        }
    };
    let local = line.local();
    let Some(note) = phone.edit(id, |c| {
        c.line = Some(line);
        c.note()
    }) else {
        return;
    };
    app.withdraw(&note);
    phone.job(Job::Tone(None));
    match phone.must_end(id) {
        Some(other) => phone.send(Command::HangUp(other)),
        None => make_wait(phone, id),
    }
    phone.send(Command::Answer { id, local });
    show(app);
}

/// Silent here, the other phones ring on.
pub fn ignore(app: &Rc<App>, id: u32) {
    let phone = &app.phone;
    if let Some(note) = phone.edit(id, |c| {
        c.ignored = true;
        c.note()
    }) {
        app.withdraw(&note);
        if !phone.calls.borrow().iter().any(Call::rings) {
            phone.job(Job::Tone(None));
        }
        changed(app);
    }
}

pub fn hang_up(app: &Rc<App>) {
    if let Some(call) = app.phone.current().filter(Call::is_busy) {
        app.phone.send(Command::HangUp(call.id));
    }
}

pub fn mute(app: &Rc<App>, on: bool) {
    if let Some(call) = app.phone.current().filter(|c| c.muted != on) {
        app.phone.edit(call.id, |c| c.muted = on);
        app.phone.job(Job::Mute(on));
        changed(app);
    }
}

pub fn press(app: &Rc<App>, key: char) {
    if let Some(call) = app.phone.current().filter(|c| c.has_keys && !c.held) {
        app.phone.edit(call.id, |c| c.typed.push(key));
        app.phone.job(Job::Key(key));
        changed(app);
    }
}

pub fn set_volume(app: &Rc<App>, volume: f64) {
    app.phone.job(Job::Volume(volume));
}

/// Also in the middle of a call.
pub fn use_devices(app: &Rc<App>, choice: Choice) -> Result<(), String> {
    let mut computer = settings::computer();
    computer.microphone.clone_from(&choice.microphone);
    computer.speaker.clone_from(&choice.speaker);
    settings::set_computer(&computer)?;
    app.phone.job(Job::Devices(choice));
    Ok(())
}

fn phone_side(app: &App, call: &Call) -> Side {
    Side {
        waiting: app.phone.waiting(call),
        joining: app.phone.joining.get(),
    }
}

/// The dialog to pick who gets the call belongs to the window of the call.
pub fn parent(app: &App) -> Option<gtk::Widget> {
    let window = app.phone.window.borrow();
    window.as_ref().map(|w| w.widget())
}

/// Brings the window of the call to the front.
pub fn show(app: &Rc<App>) {
    let Some(call) = app.phone.current() else {
        return;
    };
    if app.phone.window.borrow().is_none() {
        app.phone.window.replace(Some(Window::new(app)));
    }
    if let Some(window) = &*app.phone.window.borrow() {
        window.update(&call, phone_side(app, &call));
        window.present();
    }
    app.withdraw(notify::TALK);
}

/// The window was closed by the user.
pub fn closed(app: &Rc<App>) {
    app.phone.window.replace(None);
    let Some(call) = app.phone.current() else {
        return;
    };
    match call.stage {
        Stage::Ringing => ignore(app, call.id),
        Stage::Over(_) => dismiss(app, call.id),
        // Closing a window is not hanging up, so say that it goes on.
        _ => app.notify(notify::TALK, &notify::talking(&call)),
    }
}

/// The calls are different now.
fn changed(app: &Rc<App>) {
    let phone = &app.phone;
    let current = phone.current();
    if phone.is_talking() {
        if phone.hold.borrow().is_none() {
            phone.hold.replace(Some(app.hold()));
        }
    } else {
        phone.hold.replace(None);
        app.withdraw(notify::TALK);
    }
    match current {
        Some(call) => {
            if let Some(window) = &*phone.window.borrow() {
                window.update(&call, phone_side(app, &call));
            }
        }
        None => {
            let window = phone.window.take();
            if let Some(window) = window {
                window.close();
            }
        }
    }
    app.follow_calls();
}

#[cfg(test)]
mod tests {
    use super::same;

    #[test]
    fn numbers_of_both_sources() {
        assert!(same(Some("03023125014"), Some("+493023125014")));
        assert!(same(Some("**620"), Some("**620")));
        assert!(!same(Some("03023125014"), Some("03023125015")));
        assert!(!same(Some("03023125014"), None));
        assert!(same(None, None));
    }
}

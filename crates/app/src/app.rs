//! The process: one background service, and a window when wanted.

mod delete;

pub use delete::Stored;

use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::future::Future;
use std::process::Command as Program;
use std::rc::Rc;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use adw::prelude::*;
use chrono::Local;
use gtk::{gio, glib};
use klingeldraht_core::archive::Archive as CallArchive;
use klingeldraht_core::cache::{Cache, Home, Kept};
use klingeldraht_core::calls::Call;
use klingeldraht_core::config::{Basics, System};
use klingeldraht_core::desk::Desk;
use klingeldraht_core::faxes::{self, Archive, Sent};
use klingeldraht_core::hidden::{self, Hidden};
use klingeldraht_core::hosts::{self, Host};
use klingeldraht_core::internet::{self, Carrier, Internet, Rates, Update};
use klingeldraht_core::known::Known;
use klingeldraht_core::mesh::Mesh;
use klingeldraht_core::messages::Message;
use klingeldraht_core::missed::Missed;
use klingeldraht_core::news::{self, Item, Sources};
use klingeldraht_core::phonebook::Contact;
use klingeldraht_core::record::{self, Change, Record};
use klingeldraht_core::service::{self, Command, Data, Monitor, Notice, Ringing, Talk};
use klingeldraht_core::{Access, Endpoint, Error, Router};
use klingeldraht_fax::Progress;
use tokio::sync::{mpsc, oneshot};

use crate::dial::{self, Dialing};
use crate::duo::Duo;
use crate::fax_send::{self, Draft, News, Order, Preset};
use crate::music::Music;
use crate::phone::{self, Phone};
use crate::preferences::Preferences;
use crate::quiet::Quiet;
use crate::shell::{self, Shell};
use crate::shortcuts;
use crate::spam::{self, Spam};
use crate::text::{self, fill, t};
use crate::usage;
use crate::vpn::{self, Vpn};
use crate::{address_book, books};
use crate::{
    config, contacts, device, fax, fax_test, messages, notify, overview_search, printer, settings,
    setup, wifi,
};

/// Runs network code beside the user interface.
pub fn spawn<F>(future: F) -> tokio::task::JoinHandle<F::Output>
where
    F: Future<Output: Send> + Send + 'static,
{
    runtime().spawn(future)
}

fn runtime() -> &'static tokio::runtime::Runtime {
    static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("threads for the network")
    })
}

/// Only at the end of the process, it stops everything else.
pub fn wait(task: tokio::task::JoinHandle<()>, limit: Duration) {
    let _ = runtime().block_on(async move { tokio::time::timeout(limit, task).await });
}

/// Devices and networks change on their own, so an open page asks again.
const HOME_INTERVAL: Duration = Duration::from_secs(30);
/// Every second time.
const MESH_INTERVAL: Duration = Duration::from_secs(45);

/// Time between two looks for new devices, also without a window.
fn device_interval() -> Duration {
    #[cfg(debug_assertions)]
    if let Some(ms) = std::env::var("KLINGELDRAHT_DEVICES")
        .ok()
        .and_then(|v| v.parse().ok())
    {
        return Duration::from_millis(ms);
    }
    Duration::from_secs(120)
}

/// The folder for what the router said last, among the documents.
pub const CACHE: &str = "router";

/// More new devices than this share one notification.
const SINGLE_DEVICES: usize = 3;

/// Time between two data rates.
pub fn interval() -> Duration {
    // The test does not wait minutes for a curve.
    #[cfg(debug_assertions)]
    if let Some(ms) = std::env::var("KLINGELDRAHT_INTERVAL")
        .ok()
        .and_then(|v| v.parse().ok())
    {
        return Duration::from_millis(ms);
    }
    internet::INTERVAL
}

/// Time between two looks at what is recorded, also without a window.
fn record_interval() -> Duration {
    #[cfg(debug_assertions)]
    if let Some(ms) = std::env::var("KLINGELDRAHT_RECORD")
        .ok()
        .and_then(|v| v.parse().ok())
    {
        return Duration::from_millis(ms);
    }
    Duration::from_secs(60)
}

/// Nobody lets the own phone ring longer than this.
const DIAL_TIMEOUT: Duration = Duration::from_secs(90);

/// GNOME Contacts do not change often.
const NAMES_INTERVAL: Duration = Duration::from_secs(300);

/// Until an installation has surely finished.
const UPDATE_DELAY: Duration = Duration::from_secs(3);

type OnFax = Box<dyn Fn(News)>;

/// The fax on its way, and how to stop it.
struct Sending {
    job: fax::Job,
    cancel: Option<oneshot::Sender<()>>,
    /// The process stays until the fax is through.
    _hold: gio::ApplicationHoldGuard,
}

/// How long the password for all rights is kept.
const UNLOCKED: Duration = Duration::from_secs(600);

/// A login with all rights. Only in memory, never in the keyring.
struct Full {
    access: Access,
    timer: Option<glib::SourceId>,
}

impl Drop for Full {
    fn drop(&mut self) {
        if let Some(timer) = self.timer.take() {
            timer.remove();
        }
    }
}

/// They name an entry of the router by its place in a list. With a list from
/// before, they could hit another one.
const PLACED: [&str; 10] = [
    "edit-contact",
    "delete-contact",
    "import-contacts",
    "delete-book",
    "unblock",
    "play-message",
    "save-message",
    "toggle-message",
    "delete-message",
    "delete-heard",
];

/// What is still from the time before the start.
#[derive(Default)]
pub struct Old {
    data: bool,
    home: bool,
    pub internet: bool,
}

type OnMonitor = Box<dyn Fn(Option<Monitor>)>;

/// What the pages show.
#[derive(Default)]
pub struct State {
    pub host: String,
    pub monitor: Option<Monitor>,
    pub data: Option<Data>,
    pub old: Old,
    /// Calls that only the archive has.
    pub older: Vec<Call>,
    /// Faxes that were deleted from the list of calls, see [`Hidden`].
    unlisted: BTreeSet<String>,
    pub error: Option<Error>,
    /// The home network. Only read while a page shows it.
    pub home: Option<Home>,
    pub home_failed: bool,
    /// The guest access is being switched.
    pub switching: bool,
    /// The settings of the router. Only read while their page is open.
    pub basics: Option<Basics>,
    pub basics_failed: bool,
    pub unlocked: bool,
    pub system: Option<System>,
    pub system_failed: bool,
    /// Whether the router takes faxes from this computer, once asked.
    pub capi: Option<bool>,
    pub internet: Option<Internet>,
    pub internet_failed: bool,
    /// The names of the router in the internet.
    pub outside: Vec<String>,
    pub vpn: Vpn,
    /// Calls going on in the home.
    pub talks: Vec<Talk>,
    /// This computer in the calls going on.
    pub here: Option<u32>,
    /// The phone rings to dial this.
    pub dialing: Option<Dialing>,
    /// The connection of the call dialled from here.
    pub dialed: Option<u32>,
    /// With the time they came in.
    pub rates: VecDeque<(Instant, Rates)>,
}

impl State {
    /// The list of calls, with those that only the archive has at the end.
    pub fn listed(&self) -> impl Iterator<Item = &Call> {
        let calls = self.data.iter().flat_map(|d| &d.calls);
        calls
            .filter(|c| self.unlisted.is_empty() || !self.unlisted.contains(&hidden::key(c)))
            .chain(&self.older)
    }
}

struct Window {
    window: adw::ApplicationWindow,
    toasts: adw::ToastOverlay,
    navigation: adw::NavigationView,
    shell: Shell,
}

pub struct App {
    application: adw::Application,
    pub state: RefCell<State>,
    window: RefCell<Option<Window>>,
    /// Called on every change of the state, while the setup shows it.
    pub on_monitor: RefCell<Option<OnMonitor>>,
    /// Opens the search of the page above the others.
    pub page_search: glib::WeakRef<gtk::ToggleButton>,
    commands: RefCell<Option<mpsc::Sender<Command>>>,
    access: RefCell<Option<Access>>,
    cache: RefCell<Option<Cache>>,
    full: RefCell<Option<Full>>,
    config_turn: Cell<u32>,
    /// Ends the watch over the internet connection when aborted.
    watch: RefCell<Option<glib::JoinHandle<()>>>,
    home_timer: RefCell<Option<glib::SourceId>>,
    known: RefCell<Known>,
    device_timer: RefCell<Option<glib::SourceId>>,
    /// The page of a device, while it is open.
    device: RefCell<Option<Rc<device::Page>>>,
    /// Counts up, so answers from before a change can be told apart.
    home_turn: Cell<u32>,
    /// When the mesh was asked for.
    mesh_at: Cell<Option<Instant>>,
    /// Connections that ring right now.
    ringing: RefCell<HashMap<u32, Ringing>>,
    pub phone: Phone,
    /// Whether a call was missed is still open.
    unclear: Cell<bool>,
    /// Watches the program file for updates.
    program: RefCell<Option<gio::FileMonitor>>,
    /// What to run after the end, to go on as the updated program.
    successor: RefCell<Option<Program>>,
    faxes: RefCell<Archive>,
    /// `None` if the file cannot be read.
    calls: RefCell<Option<CallArchive>>,
    hidden: RefCell<Hidden>,
    /// The same.
    record: RefCell<Option<Record>>,
    record_watch: RefCell<Option<glib::JoinHandle<()>>>,
    /// When GNOME Contacts were asked for names.
    names_at: Cell<Option<Instant>>,
    missed: RefCell<Missed>,
    news: RefCell<news::News>,
    music: Rc<Music>,
    pub quiet: Rc<Quiet>,
    pub spam: Spam,
    dial_turn: Cell<u32>,
    sending: RefCell<Option<Sending>>,
    /// While they are open.
    preferences: RefCell<Option<Preferences>>,
    /// A fax is through, but its call is still open.
    closing: Cell<bool>,
    /// Told about the fax on its way while its dialog is open.
    on_fax: RefCell<Option<OnFax>>,
    /// The printer that listens for jobs.
    printer: RefCell<Option<glib::JoinHandle<()>>>,
    /// Keeps the process running without a window.
    hold: RefCell<Option<gio::ApplicationHoldGuard>>,
    /// The keyring was read, so it is clear whether to show the setup.
    loaded: Cell<bool>,
    wanted: Cell<bool>,
    /// A phone link to open then.
    link: RefCell<Option<String>>,
}

impl App {
    pub fn new(application: &adw::Application) -> Rc<Self> {
        Rc::new(Self {
            application: application.clone(),
            state: RefCell::default(),
            window: RefCell::default(),
            on_monitor: RefCell::default(),
            page_search: glib::WeakRef::default(),
            commands: RefCell::default(),
            access: RefCell::default(),
            cache: RefCell::default(),
            full: RefCell::default(),
            config_turn: Cell::default(),
            watch: RefCell::default(),
            home_timer: RefCell::default(),
            known: RefCell::new(Known::open(&glib::user_data_dir().join("klingeldraht"))),
            device_timer: RefCell::default(),
            device: RefCell::default(),
            home_turn: Cell::default(),
            mesh_at: Cell::default(),
            ringing: RefCell::default(),
            phone: Phone::default(),
            unclear: Cell::default(),
            program: RefCell::default(),
            successor: RefCell::default(),
            faxes: RefCell::new(Archive::open(&glib::user_data_dir().join("klingeldraht"))),
            calls: RefCell::new(
                CallArchive::open(&glib::user_data_dir().join("klingeldraht"))
                    .inspect_err(|e| eprintln!("klingeldraht: archive: {e}"))
                    .ok(),
            ),
            record: RefCell::new(
                Record::open(&glib::user_data_dir().join("klingeldraht"))
                    .inspect_err(|e| eprintln!("klingeldraht: record: {e}"))
                    .ok(),
            ),
            record_watch: RefCell::default(),
            names_at: Cell::default(),
            hidden: RefCell::new(Hidden::open(&glib::user_data_dir().join("klingeldraht"))),
            missed: RefCell::new(Missed::open(&glib::user_data_dir().join("klingeldraht"))),
            news: RefCell::new(news::News::open(
                &glib::user_data_dir().join("klingeldraht"),
                faxes::now(),
            )),
            music: Rc::default(),
            quiet: Rc::default(),
            spam: Spam::open(),
            dial_turn: Cell::default(),
            sending: RefCell::default(),
            preferences: RefCell::default(),
            closing: Cell::default(),
            on_fax: RefCell::default(),
            printer: RefCell::default(),
            hold: RefCell::default(),
            loaded: Cell::new(false),
            wanted: Cell::new(false),
            link: RefCell::default(),
        })
    }

    pub fn startup(self: &Rc<Self>) {
        gtk::Window::set_default_icon_name(crate::APP_ID);
        // Not installed, the icon lies only in the source folder.
        if let Some(display) = gtk::gdk::Display::default() {
            let theme = gtk::IconTheme::for_display(&display);
            if !theme.has_icon(crate::APP_ID) {
                theme.add_search_path(concat!(env!("CARGO_MANIFEST_DIR"), "/../../data/icons"));
            }
        }
        self.add_actions();
        overview_search::offer(self);
        crate::phone_window::style();
        crate::duo::style();
        #[cfg(debug_assertions)]
        {
            shot(&self.application);
            press_row(&self.application);
        }
        self.quiet.recover();
        spam::load(self);
        self.follow_suspend();
        self.follow_updates();
        vpn::follow(self);
        settings::repair_autostart();
        fax::clear_scratch();
        if settings::fax().printer
            && let Err(e) = self.start_printer()
        {
            eprintln!("klingeldraht: printer: {e}");
        }
        self.hold.replace(Some(self.application.hold()));
        let app = self.clone();
        glib::spawn_future_local(async move {
            let access = spawn(Access::load()).await.expect("no panic");
            app.loaded.set(true);
            match access {
                Ok(Some(access)) => app.start(access),
                Ok(None) => {}
                Err(e) => {
                    // The text of the keyring, never the login itself.
                    eprintln!("klingeldraht: {e}");
                    app.state.borrow_mut().error = Some(e);
                }
            }
            if app.wanted.get() {
                app.show();
            }
            if let Some(link) = app.link.take() {
                app.open_link(link);
            }
            app.update_hold();
        });
    }

    fn add_actions(self: &Rc<Self>) {
        let quit = gio::ActionEntry::builder("quit")
            .activate(|a: &adw::Application, _, _| a.quit())
            .build();
        let about = gio::ActionEntry::builder("about")
            .activate({
                let app = self.clone();
                move |_: &adw::Application, _, _| app.about()
            })
            .build();
        let shortcuts = gio::ActionEntry::builder("shortcuts")
            .activate({
                let app = self.clone();
                move |_: &adw::Application, _, _| app.present(shortcuts::dialog().upcast_ref())
            })
            .build();
        let show = gio::ActionEntry::builder("show")
            .activate({
                let app = self.clone();
                move |_: &adw::Application, _, _| app.show()
            })
            .build();
        let copy = gio::ActionEntry::builder("copy-number")
            .parameter_type(Some(glib::VariantTy::STRING))
            .activate({
                let app = self.clone();
                move |_: &adw::Application, _, number| {
                    if let Some(number) = number.and_then(glib::Variant::get::<String>) {
                        app.copy(&number, t("Number copied"));
                    }
                }
            })
            .build();
        let forget = gio::ActionEntry::builder("forget")
            .activate({
                let app = self.clone();
                move |_: &adw::Application, _, _| app.forget()
            })
            .build();
        self.application
            .add_action_entries([quit, about, shortcuts, show, copy, forget]);
        self.add_router_actions();
        #[cfg(debug_assertions)]
        {
            let app = self.clone();
            let backup = gio::ActionEntry::builder("test-backup")
                .parameter_type(Some(glib::VariantTy::new("(ss)").expect("a valid type")))
                .activate(move |_: &adw::Application, _, target| {
                    if let Some((secret, path)) = target.and_then(glib::Variant::get) {
                        config::backup_to(&app, secret, path);
                    }
                })
                .build();
            let app = self.clone();
            let import = gio::ActionEntry::builder("test-import")
                .parameter_type(Some(glib::VariantTy::STRING))
                .activate(move |_: &adw::Application, _, path| {
                    if let Some(path) = path.and_then(glib::Variant::get::<String>) {
                        books::import(&app, path.into());
                    }
                })
                .build();
            self.application.add_action_entries([backup, import]);
        }
        self.application
            .set_accels_for_action("app.refresh", &["F5", "<primary>r"]);
        self.application
            .set_accels_for_action("app.preferences", &["<primary>comma"]);
        self.application
            .set_accels_for_action("app.search", &["<primary>f"]);
        self.application
            .set_accels_for_action("app.shortcuts", &["<primary>question"]);
        self.application
            .set_accels_for_action("app.quit", &["<primary>q"]);
        self.application
            .set_accels_for_action("window.close", &["<primary>w"]);
    }

    /// A suspend leaves a dead connection behind; a changed network may
    /// bring the router back.
    fn follow_suspend(self: &Rc<Self>) {
        let app = self.clone();
        gio::NetworkMonitor::default().connect_network_changed(move |_, available| {
            if available {
                phone::reconnect(&app);
            }
            if available && app.state.borrow().monitor == Some(Monitor::Unreachable) {
                app.reconnect();
            }
        });
        let app = self.clone();
        glib::spawn_future_local(async move {
            let Ok(bus) = gio::bus_get_future(gio::BusType::System).await else {
                return;
            };
            let subscription = bus.subscribe_to_signal(
                Some("org.freedesktop.login1"),
                Some("org.freedesktop.login1.Manager"),
                Some("PrepareForSleep"),
                Some("/org/freedesktop/login1"),
                None,
                gio::DBusSignalFlags::NONE,
                move |signal| {
                    // false: the computer is awake again.
                    if signal.parameters.get::<(bool,)>() == Some((false,)) {
                        app.reconnect();
                        phone::reconnect(&app);
                    }
                },
            );
            // For as long as the process runs.
            std::mem::forget(subscription);
        });
    }

    /// Without a window, nobody notices when the program is replaced.
    fn follow_updates(self: &Rc<Self>) {
        let Ok(program) = settings::program() else {
            return;
        };
        let file = gio::File::for_path(program);
        if let Ok(monitor) =
            file.monitor_file(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE)
        {
            let app = self.clone();
            monitor.connect_changed(move |_, _, _, _| app.renew_soon());
            self.program.replace(Some(monitor));
        }
    }

    /// Waits a moment, for the installation to finish or a call to end.
    fn renew_soon(self: &Rc<Self>) {
        let app = self.clone();
        glib::timeout_add_local_once(UPDATE_DELAY, move || {
            if app.hold.borrow().is_none() || !app.may_renew() {
                if app.in_call() {
                    app.renew_soon();
                }
                return;
            }
            app.end_for(&["--background"], None);
        });
    }

    /// A new start now would lose something.
    fn in_call(&self) -> bool {
        !self.ringing.borrow().is_empty()
            || self.unclear.get()
            || self.fax_running()
            || self.closing.get()
            || self.phone.in_call()
    }

    fn may_renew(&self) -> bool {
        self.window.borrow().is_none()
            && !self.in_call()
            && self.successor.borrow().is_none()
            && settings::updated()
    }

    /// Before opening a window: goes on as the updated program, if there is
    /// one. That opens the window then.
    pub fn renew(&self, token: Option<String>, link: Option<&str>) -> bool {
        let renew = self.may_renew();
        if renew {
            self.end_for(link.as_slice(), token);
        }
        renew
    }

    fn end_for(&self, arguments: &[&str], token: Option<String>) {
        let Ok(program) = settings::program() else {
            return;
        };
        let mut command = Program::new(program);
        command.args(arguments);
        if let Some(token) = token {
            command.env("XDG_ACTIVATION_TOKEN", token);
        }
        self.successor.replace(Some(command));
        self.application.quit();
    }

    pub fn successor(&self) -> Option<Program> {
        self.successor.take()
    }

    pub fn reconnect(&self) {
        if let Some(commands) = &*self.commands.borrow() {
            let _ = commands.try_send(Command::Reconnect);
        }
    }

    /// Forgets what the router said. The way home belongs to the computer.
    fn clear_state(&self, host: String) {
        let vpn = std::mem::take(&mut self.state.borrow_mut().vpn);
        self.state.replace(State {
            host,
            vpn,
            ..State::default()
        });
    }

    /// Starts the service with this login, instead of the one before.
    pub fn start(self: &Rc<Self>, access: Access) {
        self.unclear.set(false);
        self.clear_state(access.host.clone());
        let (commands, receiver) = mpsc::channel(4);
        let (sender, mut notices) = mpsc::channel(32);
        // Dropping the old sender ends the old service.
        self.commands.replace(Some(commands));
        self.access.replace(Some(access.clone()));
        self.recall(&access);
        spawn(service::run(access, receiver, sender));
        let app = self.clone();
        glib::spawn_future_local(async move {
            while let Some(notice) = notices.recv().await {
                app.notice(notice);
            }
        });
        phone::load(self);
        self.load_names();
        self.follow_devices();
        self.follow_record();
        self.update_hold();
        self.refresh(true);
    }

    /// Shows what the router said before the start, until it answers.
    fn recall(&self, access: &Access) {
        let folder = glib::user_cache_dir().join("klingeldraht").join(CACHE);
        let cache = Cache::new(&folder, access);
        {
            let mut state = self.state.borrow_mut();
            state.data = cache.load();
            if let Some(data) = &mut state.data {
                self.hidden.borrow().sift(&mut data.calls);
            }
            state.home = cache.load();
            state.internet = cache.load();
            state.old = Old {
                data: state.data.is_some(),
                home: state.home.is_some(),
                internet: state.internet.is_some(),
            };
        }
        self.cache.replace(Some(cache));
        self.allow_placed();
        self.keep_calls();
    }

    fn remember(&self, content: Option<&impl Kept>) {
        if let (Some(cache), Some(content)) = (&*self.cache.borrow(), content)
            && let Err(e) = cache.save(content)
        {
            eprintln!("klingeldraht: cache: {e}");
        }
    }

    fn allow_placed(&self) {
        let current = !self.state.borrow().old.data;
        for name in PLACED {
            if let Some(action) = self
                .application
                .lookup_action(name)
                .and_downcast::<gio::SimpleAction>()
            {
                action.set_enabled(current);
            }
        }
    }

    /// Reads what the page at this position shows, for as long as it is open.
    pub fn follow(self: &Rc<Self>, position: Option<u32>) {
        let home = matches!(
            position,
            Some(
                shell::OVERVIEW | shell::DEVICES | shell::WIFI | shell::INTERNET | shell::SETTINGS
            )
        );
        if position == Some(shell::SETTINGS) {
            self.load_config();
        }
        self.look_at_calls();
        if position == Some(shell::INTERNET) {
            self.look_at_outages();
        }
        // On every page, so the curve is there when the page is opened.
        if position.is_none() {
            self.lock();
            if let Some(watch) = self.watch.take() {
                watch.abort();
            }
        } else if self.watch.borrow().is_none() {
            self.watch_internet();
        }
        if let Some(timer) = self.home_timer.take() {
            timer.remove();
        }
        if home {
            self.load_home();
            let app = self.clone();
            self.home_timer
                .replace(Some(glib::timeout_add_local(HOME_INTERVAL, move || {
                    app.load_home();
                    glib::ControlFlow::Continue
                })));
        }
    }

    fn watch_internet(self: &Rc<Self>) {
        let Some(endpoint) = self.access.borrow().as_ref().map(Access::endpoint) else {
            return;
        };
        // After a pause, the old values would be out of date.
        self.state.borrow_mut().rates.clear();
        let (sender, mut updates) = mpsc::channel(4);
        spawn(internet::watch(endpoint, interval(), sender));
        let app = self.clone();
        let watch = glib::spawn_future_local(async move {
            while let Some(update) = updates.recv().await {
                let (mut line, mut first) = (false, false);
                {
                    let mut state = app.state.borrow_mut();
                    match update {
                        Update::State(internet) => {
                            let before = state.internet.as_ref().map(|i| i.carrier);
                            first = before.is_none() || state.old.internet;
                            line = before != Some(internet.carrier)
                                && matches!(internet.carrier, Carrier::Fiber | Carrier::Dsl);
                            app.remember(Some(&internet));
                            state.internet = Some(internet);
                            state.old.internet = false;
                            state.internet_failed = false;
                        }
                        Update::Rates(rates) => {
                            if state.rates.len() == crate::internet::HISTORY {
                                state.rates.pop_front();
                            }
                            state.rates.push_back((Instant::now(), rates));
                        }
                        Update::Failed(e) => {
                            eprintln!("klingeldraht: connection: {e}");
                            state.internet = None;
                            state.old.internet = false;
                            state.internet_failed = true;
                            // No line across the gap.
                            state.rates.clear();
                        }
                    }
                }
                app.refresh_network();
                if line {
                    app.load_home();
                }
                if first {
                    app.load_outside();
                }
            }
        });
        self.watch.replace(Some(watch));
    }

    fn load_outside(self: &Rc<Self>) {
        self.request(
            |router| async move { router.outside_names().await },
            |app, names| {
                // Of no use for anything but itself, so nobody is told.
                if let Ok(names) = names {
                    app.state.borrow_mut().outside = names;
                    app.refresh_network();
                }
                vpn::load(app);
            },
        );
    }

    pub fn load_home(self: &Rc<Self>) {
        let turn = self.home_turn.get() + 1;
        self.home_turn.set(turn);
        let carrier = self
            .state
            .borrow()
            .internet
            .as_ref()
            .map(|i| i.carrier)
            .unwrap_or_default();
        self.request(
            move |router| async move {
                let mut hosts = router.hosts().await?;
                // Some routers have no Wi-Fi, and few tell about the line.
                let networks = router.networks().await.unwrap_or_default();
                let _ = router.add_radio(&mut hosts, &networks).await;
                Ok(Home {
                    hosts,
                    mesh: Mesh::default(),
                    networks,
                    line: router.line(carrier).await.ok().flatten(),
                })
            },
            move |app, home| {
                if app.home_turn.get() != turn {
                    return;
                }
                {
                    let mut state = app.state.borrow_mut();
                    state.switching = false;
                    state.home_failed = home.is_err();
                    match home {
                        Ok(mut home) => {
                            app.report_devices(&home.hosts);
                            // The last one, until there is a new one.
                            if let Some(old) = state.home.take() {
                                home.mesh = old.mesh;
                                home.mesh.complete(&mut home.hosts);
                            }
                            app.remember(Some(&home));
                            if let Err(e) = app.news.borrow_mut().tidy(&home.hosts) {
                                eprintln!("klingeldraht: news: {e}");
                            }
                            state.home = Some(home);
                            state.old.home = false;
                        }
                        Err(e) => {
                            eprintln!("klingeldraht: home network: {e}");
                            // Who was connected at the last time helps nobody.
                            if std::mem::take(&mut state.old.home) {
                                state.home = None;
                            }
                        }
                    }
                }
                app.refresh_network();
                let page = app.device.borrow().clone();
                // Not for one that a list covers.
                if let Some(page) = page.filter(|p| p.page.is_mapped()) {
                    page.load(app);
                }
                app.load_mesh();
            },
        );
    }

    /// Takes long, so the devices are shown before.
    fn load_mesh(self: &Rc<Self>) {
        let recent = |at: Instant| at.elapsed() < MESH_INTERVAL;
        if self.state.borrow().home.is_none() || self.mesh_at.get().is_some_and(recent) {
            return;
        }
        let at = Some(Instant::now());
        self.mesh_at.set(at);
        self.request(
            |router| async move { router.mesh().await },
            move |app, mesh| {
                if app.mesh_at.get() != at {
                    return;
                }
                match mesh {
                    Ok(mesh) => {
                        if let Some(home) = &mut app.state.borrow_mut().home {
                            mesh.complete(&mut home.hosts);
                            home.mesh = mesh;
                            app.remember(Some(&*home));
                        }
                    }
                    Err(e) => eprintln!("klingeldraht: mesh: {e}"),
                }
                app.refresh_network();
            },
        );
    }

    /// Looks for new devices in the background, if that is wanted.
    pub fn follow_devices(self: &Rc<Self>) {
        if let Some(timer) = self.device_timer.take() {
            timer.remove();
        }
        if !settings::notify().devices {
            // Switched on again, what has joined meanwhile is no news.
            if let Err(e) = self.missed.borrow_mut().reset() {
                eprintln!("klingeldraht: missed calls: {e}");
            }
            if let Err(e) = self.known.borrow_mut().reset() {
                eprintln!("klingeldraht: known devices: {e}");
            }
            return;
        }
        if self.access.borrow().is_none() {
            return;
        }
        self.look_for_devices();
        let app = self.clone();
        self.device_timer.replace(Some(glib::timeout_add_local(
            device_interval(),
            move || {
                app.look_for_devices();
                glib::ControlFlow::Continue
            },
        )));
    }

    /// Writes down usage and outages, or stops that.
    pub fn follow_record(self: &Rc<Self>) {
        if let Some(watch) = self.record_watch.take() {
            watch.abort();
        }
        if settings::record() && self.record.borrow().is_none() {
            self.toast(&t("The records cannot be read"));
        } else if let Some(endpoint) = self.endpoint().filter(|_| settings::record()) {
            let (sender, mut readings) = mpsc::channel(1);
            spawn(record::watch(endpoint, record_interval(), sender));
            let app = self.clone();
            let watch = glib::spawn_future_local(async move {
                while let Some(reading) = readings.recv().await {
                    app.take_down(&reading);
                }
            });
            self.record_watch.replace(Some(watch));
        }
        self.refresh_record();
    }

    fn take_down(&self, reading: &record::Reading) {
        let change = self.record.borrow_mut().as_mut().map(|r| r.add(reading));
        match change {
            Some(Ok(Some(change))) if settings::notify().outages => match change {
                Change::Down => notify::offline(&self.application),
                Change::Up(time) => notify::online(&self.application, &usage::outage(time)),
            },
            Some(Err(e)) => eprintln!("klingeldraht: record: {e}"),
            _ => {}
        }
        self.refresh_record();
    }

    fn refresh_record(&self) {
        if let Some(window) = &*self.window.borrow() {
            let record = self.record.borrow();
            let filled = record.as_ref().is_some_and(|r| !r.is_empty());
            window.shell.update_record(
                &self.state.borrow(),
                record.as_ref().filter(|_| settings::record()),
                filled,
            );
        }
        self.look_at_outages();
        self.refresh_news();
        self.refresh_stored();
    }

    /// Shows what is new on the overview, and runs `also` with all of it.
    fn with_news<T>(&self, also: impl FnOnce(&mut news::News, &Sources) -> T) -> T {
        let state = self.state.borrow();
        let (faxes, missed, record) = (
            self.faxes.borrow(),
            self.missed.borrow(),
            self.record.borrow(),
        );
        let mut sources = Sources {
            record: record.as_ref().filter(|_| settings::record()),
            hosts: state.home.as_ref().map_or(&[], |h| &h.hosts),
            ..Sources::default()
        };
        if let Some(data) = &state.data {
            sources.region = data.region.clone();
            sources.missed = missed.fresh(&data.calls, &data.region);
            sources.messages = &data.messages;
            sources.faxes = data.calls.iter().filter(|c| faxes.is_new(c)).collect();
        }
        also(&mut self.news.borrow_mut(), &sources)
    }

    fn refresh_news(&self) {
        if let Some(window) = &*self.window.borrow() {
            let items = self.with_news(|news, sources| news.items(sources));
            window.shell.update_news(items);
        }
    }

    /// Everything is known now, though messages and faxes stay new on their
    /// own pages.
    fn dismiss_news(&self) {
        if let Err(e) = self.with_news(|news, sources| news.dismiss(sources, faxes::now())) {
            eprintln!("klingeldraht: news: {e}");
        }
        self.mark_calls_seen();
        self.look_at_calls();
    }

    /// Outages are old once the page with the log was in front of the user.
    fn look_at_outages(&self) {
        let shown = self
            .window
            .borrow()
            .as_ref()
            .is_some_and(|w| w.window.is_active() && w.shell.position() == shell::INTERNET);
        if !shown {
            return;
        }
        let result = self.with_news(|news, sources| {
            let mut items = news.items(sources).into_iter();
            if items.any(|i| matches!(i, Item::Outage { .. })) {
                news.saw_outages(faxes::now())
            } else {
                Ok(())
            }
        });
        if let Err(e) = result {
            eprintln!("klingeldraht: news: {e}");
        }
        self.refresh_news();
    }

    fn export_record(self: &Rc<Self>, title: &str, table: fn(&Record) -> String) {
        let Some(table) = self.record.borrow().as_ref().map(table) else {
            return;
        };
        let name = format!("{title} {}.csv", Local::now().format("%F"));
        self.save_file(&name, table.into_bytes(), t("File saved"));
    }

    fn look_for_devices(self: &Rc<Self>) {
        let host = self.state.borrow().host.clone();
        self.request(
            |router| async move { router.hosts().await },
            move |app, hosts| {
                // In another network there is no router, and that is no error.
                if let Ok(hosts) = hosts
                    && app.access.borrow().is_some()
                    && app.state.borrow().host == host
                {
                    app.report_devices(&hosts);
                }
            },
        );
    }

    fn report_devices(&self, hosts: &[Host]) {
        if !settings::notify().devices {
            return;
        }
        let joined = self.known.borrow_mut().joined(hosts);
        if let Ok(new) = &joined
            && let Err(e) = self.news.borrow_mut().joined(new, faxes::now())
        {
            eprintln!("klingeldraht: news: {e}");
        }
        match joined {
            Ok(new) if new.len() > SINGLE_DEVICES => {
                notify::many_joined(&self.application, new.len());
            }
            Ok(new) => {
                for host in new {
                    notify::joined(&self.application, host);
                }
            }
            Err(e) => eprintln!("klingeldraht: known devices: {e}"),
        }
    }

    fn open_device(self: &Rc<Self>, mac: &str) {
        self.reveal(shell::DEVICES);
        if self.access.borrow().is_none() {
            return;
        }
        let Some(duo) = self.duo(|s| &s.devices.duo) else {
            return;
        };
        if duo.shows(mac) {
            return;
        }
        let page = device::Page::open(self, mac);
        if let Some(window) = &*self.window.borrow() {
            window.navigation.pop_to_page(&window.shell.page);
        }
        duo.open(mac, &page.page);
        self.device.replace(Some(page));
        if let Err(e) = self.news.borrow_mut().met(mac) {
            eprintln!("klingeldraht: news: {e}");
        }
        self.refresh_news();
    }

    fn duo(&self, pick: impl Fn(&Shell) -> &Rc<Duo>) -> Option<Rc<Duo>> {
        self.window
            .borrow()
            .as_ref()
            .map(|w| pick(&w.shell).clone())
    }

    /// Goes to the page, unless a list there opens its first row by itself:
    /// the window must not come up for that.
    fn reveal(self: &Rc<Self>, position: u32) {
        let auto = self
            .window
            .borrow()
            .as_ref()
            .is_some_and(|w| w.shell.duos().iter().any(|d| d.is_auto()));
        if !auto {
            self.show();
            self.open(position);
        }
    }

    pub fn shows_fax(&self, key: &str) -> bool {
        self.duo(|s| &s.faxes.duo).is_some_and(|d| d.shows(key))
    }

    pub fn show_fax(&self, key: &str, page: &adw::NavigationPage) {
        if let Some(duo) = self.duo(|s| &s.faxes.duo) {
            duo.open(key, page);
        }
    }

    /// From the notification, so there may be no window to answer in.
    fn block_device(self: &Rc<Self>, mac: String) {
        let wanted = mac.clone();
        self.request(
            move |router| async move {
                let hosts = router.hosts().await?;
                let host = hosts::find(&hosts, &wanted).ok_or(Error::Changed)?;
                if let Err(e) = router.block_internet(&wanted, true).await {
                    return Ok((host.name.clone(), Some(e)));
                }
                Ok((host.name.clone(), None))
            },
            move |app, result| {
                let (name, failure) = match result {
                    Ok((name, failure)) => (name, failure),
                    Err(e) => (mac.clone(), Some(e)),
                };
                let failure = failure.map(|e| device::error(&e));
                if failure.is_none() {
                    device::set_blocked(&mut app.state.borrow_mut(), &mac, true);
                    app.refresh_network();
                }
                notify::blocked(&app.application, &mac, &name, failure.as_deref());
            },
        );
    }

    fn update_device(self: &Rc<Self>, mac: String, name: String) {
        let app = self.clone();
        self.ask(
            &fill(&t("Update {}?"), &name),
            &t("It restarts for that. Devices connected to it are without a network for a few minutes."),
            Some((&t("Install"), adw::ResponseAppearance::Suggested)),
            move || {
                let (mac, name) = (mac.clone(), name.clone());
                app.request(
                    move |router| async move { router.update_device(&mac).await },
                    move |app, result| {
                        app.toast(&match result {
                            Ok(()) => fill(&t("{} installs its update"), &name),
                            Err(e) => text::error(&e),
                        });
                        app.load_home();
                    },
                );
            },
        );
    }

    pub fn refresh_config(&self) {
        if let Some(window) = &*self.window.borrow() {
            window.shell.update_config(&self.state.borrow());
        }
    }

    pub fn load_config(self: &Rc<Self>) {
        let turn = self.config_turn.get() + 1;
        self.config_turn.set(turn);
        self.request(
            |router| async move { router.basics().await },
            move |app, basics| {
                if app.config_turn.get() != turn {
                    return;
                }
                {
                    let mut state = app.state.borrow_mut();
                    state.basics_failed = basics.is_err();
                    match basics {
                        Ok(basics) => state.basics = Some(basics),
                        Err(e) => {
                            eprintln!("klingeldraht: settings: {e}");
                            state.basics = None;
                        }
                    }
                }
                app.refresh_config();
            },
        );
        if self.full.borrow().is_none() {
            return;
        }
        self.request_full(
            |router| async move { router.system().await },
            move |app, system| {
                if app.config_turn.get() != turn || !app.state.borrow().unlocked {
                    return;
                }
                {
                    let mut state = app.state.borrow_mut();
                    state.system_failed = system.is_err();
                    match system {
                        Ok(system) => state.system = Some(system),
                        Err(e) => {
                            eprintln!("klingeldraht: system: {e}");
                            state.system = None;
                        }
                    }
                }
                app.refresh_config();
            },
        );
    }

    /// For a switch the user has moved: `edit` makes the state match it.
    pub fn change_basics<F, W>(self: &Rc<Self>, edit: impl FnOnce(&mut Basics), work: W)
    where
        F: Future<Output = Result<(), Error>> + Send,
        W: FnOnce(Router) -> F + Send + 'static,
    {
        let before = {
            let mut state = self.state.borrow_mut();
            let before = state.basics.clone();
            if let Some(basics) = &mut state.basics {
                edit(basics);
            }
            before
        };
        // Answers under way still have the old state.
        self.config_turn.set(self.config_turn.get() + 1);
        if let Some(window) = &*self.window.borrow() {
            window.shell.adopt_config(&self.state.borrow());
        }
        self.request(work, move |app, result| {
            if let Err(e) = result {
                app.toast(&text::error(&e));
                app.state.borrow_mut().basics = before;
                app.refresh_config();
            }
            app.load_config();
        });
    }

    /// Changes something with all rights and reads the settings again.
    pub fn change_system<F, W>(self: &Rc<Self>, success: &str, work: W)
    where
        F: Future<Output = Result<(), Error>> + Send,
        W: FnOnce(Router) -> F + Send + 'static,
    {
        let success = success.to_owned();
        self.request_full(work, move |app, result| {
            match result {
                Ok(()) => app.toast(&success),
                Err(e) => {
                    app.toast(&text::error(&e));
                    // The rows go back to what the router says.
                    app.state.borrow_mut().system = None;
                    app.refresh_config();
                }
            }
            app.load_config();
        });
    }

    pub fn endpoint(&self) -> Option<Endpoint> {
        self.access.borrow().as_ref().map(Access::endpoint)
    }

    /// `done` gets the error, if there is one.
    pub fn unlock(
        self: &Rc<Self>,
        user: String,
        password: String,
        done: impl FnOnce(Option<Error>) + 'static,
    ) {
        let Some(access) = self.access.borrow().clone() else {
            return;
        };
        let app = self.clone();
        glib::spawn_future_local(async move {
            let result = spawn(async move { Router::unlock(&access, &user, password).await })
                .await
                .expect("no panic");
            match result {
                // The window may be closed by now.
                Ok(_) if app.window.borrow().is_none() => {}
                Ok(access) => {
                    let this = app.clone();
                    let timer = glib::timeout_add_local_once(UNLOCKED, move || {
                        if let Some(full) = &mut *this.full.borrow_mut() {
                            // It has just run and is gone.
                            full.timer = None;
                        }
                        this.lock();
                    });
                    app.full.replace(Some(Full {
                        access,
                        timer: Some(timer),
                    }));
                    app.state.borrow_mut().unlocked = true;
                    app.refresh_config();
                    app.load_config();
                    done(None);
                }
                Err(e) => done(Some(e)),
            }
        });
    }

    /// Forgets the password for all rights.
    pub fn lock(&self) {
        self.full.replace(None);
        {
            let mut state = self.state.borrow_mut();
            state.unlocked = false;
            state.system = None;
            state.system_failed = false;
        }
        self.refresh_config();
    }

    /// Like [`request`](Self::request), with all rights.
    pub fn request_full<T, F, W>(
        self: &Rc<Self>,
        work: W,
        done: impl FnOnce(&Rc<Self>, Result<T, Error>) + 'static,
    ) where
        T: Send + 'static,
        F: Future<Output = Result<T, Error>> + Send,
        W: FnOnce(Router) -> F + Send + 'static,
    {
        let access = self.full.borrow().as_ref().map(|f| f.access.clone());
        match access {
            Some(access) => self.request_as(access, work, done),
            None => done(self, Err(Error::LoginRequired)),
        }
    }

    pub fn open_router(&self, page: &str) {
        self.open_address(&crate::rows::page_address(&self.state.borrow().host, page));
    }

    pub fn open_address(&self, address: &str) {
        gtk::UriLauncher::new(address).launch(
            self.window().as_ref(),
            gio::Cancellable::NONE,
            |_| {},
        );
    }

    pub fn refresh_network(&self) {
        if let Some(window) = &*self.window.borrow() {
            window.shell.update_network(&self.state.borrow());
        }
        self.refresh_news();
        if let Some(page) = &*self.device.borrow() {
            page.update(&self.state.borrow());
        }
    }

    pub fn switch_guests(self: &Rc<Self>, on: bool) {
        let guest = {
            let mut state = self.state.borrow_mut();
            let guest = state
                .home
                .as_mut()
                .and_then(|h| h.networks.iter_mut().find(|n| n.guest));
            let guest = guest.map(|g| {
                g.enabled = on;
                g.clone()
            });
            state.switching = guest.is_some();
            guest
        };
        let Some(guest) = guest else {
            return;
        };
        // Answers under way still have the old state.
        self.home_turn.set(self.home_turn.get() + 1);
        self.refresh_network();
        self.request(
            move |router| async move { router.switch_network(&guest, on).await },
            move |app, result| {
                match result {
                    Ok(()) if on => app.toast(&t("Guest access is on")),
                    Ok(()) => app.toast(&t("Guest access is off")),
                    Err(e) => app.toast(&text::error(&e)),
                }
                app.load_home();
            },
        );
    }

    pub fn application(&self) -> &adw::Application {
        &self.application
    }

    pub fn access(&self) -> Option<Access> {
        self.access.borrow().clone()
    }

    pub fn hold(&self) -> gio::ApplicationHoldGuard {
        self.application.hold()
    }

    pub fn notify(&self, id: &str, notification: &gio::Notification) {
        self.application.send_notification(Some(id), notification);
    }

    pub fn withdraw(&self, id: &str) {
        self.application.withdraw_notification(id);
    }

    /// The calls that ring in the home.
    pub fn ringing(&self) -> Vec<Ringing> {
        self.ringing.borrow().values().cloned().collect()
    }

    /// The user looks at the window.
    pub fn is_active(&self) -> bool {
        self.window
            .borrow()
            .as_ref()
            .is_some_and(|w| w.window.is_active())
    }

    /// Its login or its calls are different now.
    pub fn phone_changed(self: &Rc<Self>) {
        self.state.borrow_mut().here = self.phone.desk.borrow().as_ref().map(Desk::extension);
        if let Some(preferences) = &*self.preferences.borrow() {
            preferences.update_phone(self);
        }
        self.refresh_talks();
    }

    pub fn present(&self, dialog: &adw::Dialog) {
        if let Some(window) = &*self.window.borrow() {
            dialog.present(Some(&window.window));
        }
    }

    /// The connection home is there, so the router can be asked again.
    pub fn back_home(self: &Rc<Self>) {
        if self.home_timer.borrow().is_some() {
            self.load_home();
        }
    }

    pub fn window(&self) -> Option<adw::ApplicationWindow> {
        self.window.borrow().as_ref().map(|w| w.window.clone())
    }

    fn refresh_faxes(&self) {
        if let Some(window) = &*self.window.borrow() {
            window
                .shell
                .update_faxes(&self.state.borrow(), &self.faxes.borrow());
        }
        self.refresh_news();
        self.refresh_stored();
    }

    /// Asks the router whether it takes faxes from here. Makes no call.
    pub fn check_fax(self: &Rc<Self>) {
        // A fax on its way answers the question, and is not to be disturbed.
        if self.commands.borrow().is_none() || self.fax_running() {
            return;
        }
        let host = self.state.borrow().host.clone();
        let app = self.clone();
        glib::spawn_future_local(async move {
            let asked = host.clone();
            let result = spawn(async move { klingeldraht_fax::check(&asked, capi_port()).await })
                .await
                .expect("no panic");
            if app.state.borrow().host == host {
                app.state.borrow_mut().capi = Some(result.is_ok());
                app.refresh_test_fax();
            }
        });
    }

    /// The test fax can only be chosen when it has a chance.
    fn refresh_test_fax(&self) {
        let ready = fax_test::ready(&self.state.borrow());
        if let Some(action) = self
            .application
            .lookup_action("test-fax")
            .and_downcast::<gio::SimpleAction>()
        {
            action.set_enabled(ready.is_ok());
        }
        if let Some(preferences) = &*self.preferences.borrow() {
            preferences.update_test(&match ready {
                Ok(_) => t("Sends a test page from one of your numbers to the other"),
                Err(reason) => reason,
            });
        }
    }

    fn open_preferences(self: &Rc<Self>) {
        self.show();
        if self.preferences.borrow().is_some() {
            return;
        }
        let preferences = Preferences::new(self);
        let dialog = preferences.dialog.clone();
        self.preferences.replace(Some(preferences));
        dialog.connect_closed({
            let app = Rc::downgrade(self);
            move |_| {
                if let Some(app) = app.upgrade() {
                    app.preferences.replace(None);
                }
            }
        });
        self.refresh_test_fax();
        self.refresh_stored();
        self.check_fax();
        self.present(dialog.upcast_ref());
    }

    fn close_fax_hint(&self) {
        if let Some(calls) = self.state.borrow().data.as_ref().map(|d| &d.calls) {
            let mut faxes = self.faxes.borrow_mut();
            if let Some(call) = faxes.not_kept(calls)
                && let Err(e) = faxes.close_hint(call)
            {
                eprintln!("klingeldraht: list of faxes: {e}");
            }
        }
        self.refresh_faxes();
    }

    pub fn mark_fax(&self, call: &Call, new: bool) {
        if let Err(e) = self.faxes.borrow_mut().mark(call, new) {
            eprintln!("klingeldraht: list of faxes: {e}");
        }
        if !new {
            notify::fax_seen(&self.application, call);
        }
        self.refresh_faxes();
    }

    fn fax_call(&self, target: Option<&glib::Variant>) -> Option<Call> {
        let id = target?.get::<u32>()?;
        let state = self.state.borrow();
        let calls = &state.data.as_ref()?.calls;
        calls.iter().find(|c| c.id == id).cloned()
    }

    fn call_at(&self, target: Option<&glib::Variant>) -> Option<Call> {
        self.call(target?.str()?)
    }

    fn sent_fax(&self, target: Option<&glib::Variant>) -> Option<Sent> {
        let id = target?.get::<u32>()?;
        let faxes = self.faxes.borrow();
        faxes.sent().iter().find(|s| s.id == id).cloned()
    }

    pub fn fax_running(&self) -> bool {
        self.sending.borrow().is_some()
    }

    pub fn cancel_fax(&self) {
        if let Some(cancel) = self
            .sending
            .borrow_mut()
            .as_mut()
            .and_then(|s| s.cancel.take())
        {
            let _ = cancel.send(());
        }
    }

    pub fn watch_fax(&self, callback: Option<OnFax>) {
        self.on_fax.replace(callback);
    }

    /// Opens the dialog for a new fax, but one at a time.
    fn compose(self: &Rc<Self>, open: impl FnOnce(&Rc<Self>)) {
        self.show();
        if self.commands.borrow().is_none() {
            self.toast(&t("Connect to the router first"));
        } else if self.fax_running() {
            self.toast(&t("A fax is still being sent"));
        } else {
            open(self);
        }
    }

    fn resend(self: &Rc<Self>, sent: &Sent) {
        let document = self.faxes.borrow().document(sent.id);
        self.compose(|app| match Draft::new(&document, &sent.title) {
            Ok(draft) => {
                let preset = Preset {
                    number: sent.number.clone(),
                    line: Some(sent.line.clone()),
                    test: false,
                };
                fax_send::open(app, draft, Some(preset));
            }
            Err(_) => app.toast(&t("The document is gone")),
        });
    }

    fn fax_step(&self, step: Progress) {
        if let Some(sending) = &mut *self.sending.borrow_mut() {
            sending.job.step = step;
        }
        let sending = self.sending.borrow();
        let job = sending.as_ref().map(|s| &s.job);
        if let Some(window) = &*self.window.borrow() {
            window.shell.update_fax_job(job);
        }
        if let (Some(job), Some(callback)) = (job, &*self.on_fax.borrow()) {
            callback(News::Step(job));
        }
    }

    pub fn send_fax(self: &Rc<Self>, order: Order) {
        let region = {
            let state = self.state.borrow();
            state
                .data
                .as_ref()
                .map(|d| d.region.clone())
                .unwrap_or_default()
        };
        let ident = fax_send::ident(&order.line, &region);
        let job = klingeldraht_fax::Job {
            host: self.state.borrow().host.clone(),
            port: capi_port(),
            file: order.file.clone(),
            number: order.number.clone(),
            line: order.line.clone(),
            header: format!("{}  {ident}", order.sender).trim().to_owned(),
            ident,
        };
        let (cancel, cancelled) = oneshot::channel();
        self.sending.replace(Some(Sending {
            job: fax::Job {
                to: order.name.clone().unwrap_or_else(|| order.number.clone()),
                pages: order.pages,
                step: Progress::Dialling,
            },
            cancel: Some(cancel),
            _hold: self.application.hold(),
        }));
        self.fax_step(Progress::Dialling);
        let (sender, mut progress) = mpsc::channel(8);
        let task = spawn(async move { klingeldraht_fax::send(&job, sender, cancelled).await });
        let app = self.clone();
        glib::spawn_future_local(async move {
            // Dropping it would cut off the call.
            let mut delivered = None;
            while let Some(step) = progress.recv().await {
                if matches!(step, Progress::Pages(sent) if sent >= order.pages) {
                    // All is confirmed, only the call takes longer to end.
                    delivered = app.sending.take();
                    app.closing.set(true);
                    app.fax_done(&order, None);
                } else if delivered.is_none() {
                    app.fax_step(step);
                }
            }
            let result = task.await.expect("no panic");
            if delivered.is_some() {
                app.closing.set(false);
                // Now the router has it in its list.
                app.reload();
                return;
            }
            if let Err(e) = &result {
                eprintln!("klingeldraht: fax: {e:?}");
            }
            app.fax_done(&order, result.err().map(|e| fax::failure(&e)));
        });
    }

    fn fax_done(self: &Rc<Self>, order: &Order, failure: Option<String>) {
        let sent = Sent {
            id: 0,
            date: faxes::now(),
            number: order.number.clone(),
            name: order.name.clone(),
            line: order.line.clone(),
            title: order.draft.title.clone(),
            pages: order.pages,
            fine: order.fine,
            failure: failure.clone(),
        };
        if let Err(e) = self.faxes.borrow_mut().add(sent, &order.draft.document) {
            eprintln!("klingeldraht: list of faxes: {e}");
        }
        self.sending.replace(None);
        if let Some(window) = &*self.window.borrow() {
            window.shell.update_fax_job(None);
        }
        self.refresh_faxes();
        if let Some(callback) = &*self.on_fax.borrow() {
            callback(News::End(failure.as_deref()));
        } else {
            let to = order.name.as_ref().unwrap_or(&order.number);
            let title = match &failure {
                None => t("Fax delivered"),
                Some(_) => t("Fax not delivered"),
            };
            let body = match &failure {
                None => fill(&t("To {}"), to),
                Some(reason) => format!("{} · {reason}", fill(&t("To {}"), to)),
            };
            notify::fax_sent(&self.application, &title, &body, failure.is_some());
        }
        // The router puts the call into its list.
        self.reload();
    }

    /// Listens for print jobs.
    fn start_printer(self: &Rc<Self>) -> std::io::Result<()> {
        if self.printer.borrow().is_some() {
            return Ok(());
        }
        let folder = fax::scratch("print")?;
        let (sender, mut jobs) = mpsc::channel(4);
        let (failed, failure) = std::sync::mpsc::channel();
        let server = spawn(async move {
            match klingeldraht_fax::printer::listen(printer::port()).await {
                Ok(listener) => {
                    let _ = failed.send(None);
                    let _ = klingeldraht_fax::printer::serve(listener, folder, sender).await;
                }
                Err(e) => drop(failed.send(Some(e))),
            }
        });
        // Binding on this computer takes no time.
        if let Ok(Some(e)) = failure.recv() {
            return Err(e);
        }
        let app = self.clone();
        let task = glib::spawn_future_local(async move {
            struct Stop(tokio::task::JoinHandle<()>);
            impl Drop for Stop {
                fn drop(&mut self) {
                    self.0.abort();
                }
            }
            let _server = Stop(server);
            while let Some(job) = jobs.recv().await {
                let title = if job.title.is_empty() {
                    t("Print Job")
                } else {
                    job.title
                };
                let draft = Draft::new(&job.file, &title);
                let _ = std::fs::remove_file(&job.file);
                app.printed(draft);
            }
        });
        self.printer.replace(Some(task));
        Ok(())
    }

    fn printed(self: &Rc<Self>, draft: std::io::Result<Draft>) {
        match draft {
            Ok(draft) => self.compose(|app| fax_send::open(app, draft, None)),
            Err(e) => eprintln!("klingeldraht: print job: {e}"),
        }
    }

    pub fn switch_printer(self: &Rc<Self>) {
        let on = settings::fax().printer;
        if !on && let Err(e) = self.start_printer() {
            self.toast(&fill(&t("The printer cannot start: {}"), &e.to_string()));
            return;
        }
        let app = self.clone();
        glib::spawn_future_local(async move {
            let result = spawn(async move {
                if on {
                    printer::remove().await
                } else {
                    printer::add().await
                }
            })
            .await
            .expect("no panic");
            let now = match result {
                Ok(printer::Change::Done) => !on,
                Ok(printer::Change::Declined) => on,
                Err(e) => {
                    app.toast(&fill(&t("Not changed: {}"), &e));
                    on
                }
            };
            if now != on {
                let _ = settings::set_fax(&settings::Fax {
                    printer: now,
                    ..settings::fax()
                });
                app.toast(&if now {
                    t("Printer is set up")
                } else {
                    t("Printer removed")
                });
            }
            if !now && let Some(task) = app.printer.take() {
                task.abort();
            }
            if let Some(preferences) = &*app.preferences.borrow() {
                preferences.update_printer(now);
            }
        });
    }

    fn notice(self: &Rc<Self>, notice: Notice) {
        let (mut lists, mut first) = (false, false);
        if let Notice::Talks(talks) = notice {
            return self.set_talks(talks);
        }
        {
            let mut state = self.state.borrow_mut();
            let known = state.data.is_some() && !state.old.data;
            match notice {
                Notice::Talks(_) => {}
                Notice::Monitor(monitor) => {
                    // The end of a call can get lost with the connection.
                    self.ringing.borrow_mut().clear();
                    state.monitor = Some(monitor);
                }
                Notice::Ringing(call) => {
                    self.ringing
                        .borrow_mut()
                        .insert(call.connection, call.clone());
                    drop(state);
                    spam::check(self, call.number.as_deref(), call.name.as_deref());
                    self.announce(&call);
                }
                Notice::Ended(call) => {
                    self.ringing.borrow_mut().remove(&call.connection);
                    notify::ended(&self.application, &call);
                }
                Notice::Unclear(unclear) => self.unclear.set(unclear),
                Notice::Missed(call) => {
                    self.missed.borrow_mut().reported(call.number.as_deref());
                    if settings::notify().missed {
                        drop(state);
                        let hit = spam::warning(self, call.number.as_deref(), call.name.as_deref());
                        notify::missed(&self.application, &call, known, hit.as_ref());
                    }
                }
                Notice::Loaded(mut data) => {
                    let mut hidden = self.hidden.borrow_mut();
                    if let Err(e) = hidden.tidy(&data.calls) {
                        eprintln!("klingeldraht: deleted calls: {e}");
                    }
                    hidden.sift(&mut data.calls);
                    lists = state.data.as_ref() != Some(&data);
                    first = std::mem::take(&mut state.old.data);
                    if lists {
                        self.remember(Some(&data));
                    }
                    state.data = Some(data);
                    state.error = None;
                }
                Notice::Failed(e) => {
                    eprintln!("klingeldraht: {e}");
                    state.error = Some(e);
                }
            }
        }
        if first {
            self.allow_placed();
        }
        if lists || first {
            self.keep_calls();
            self.report_faxes();
            self.report_missed();
        }
        self.refresh(lists);
    }

    /// The phone books were read, so a missing name means something.
    pub fn knows_names(&self) -> bool {
        let state = self.state.borrow();
        state.data.is_some() && !state.old.data
    }

    fn announce(self: &Rc<Self>, call: &Ringing) {
        // Then the notification has buttons to answer it.
        if phone::matches(self, call) || !settings::notify().calls {
            return;
        }
        let hit = spam::warning(self, call.number.as_deref(), call.name.as_deref());
        notify::ringing(
            &self.application,
            call,
            self.knows_names(),
            self.quiet.is_ours(),
            hit.as_ref(),
        );
    }

    /// Somebody who rings turned out as a likely spam caller. Says it again,
    /// in the same notification.
    pub fn warn(self: &Rc<Self>, same: &dyn Fn(&str) -> bool) {
        phone::warn(self, same);
        for call in self.ringing() {
            if call.name.is_none() && call.number.as_deref().is_some_and(same) {
                self.announce(&call);
            }
        }
    }

    /// The account at PhoneBlock or the noted callers are different now.
    pub fn refresh_spam(&self) {
        if let Some(preferences) = &*self.preferences.borrow() {
            preferences.update_spam(self);
        }
        self.refresh_stored();
        self.refresh(true);
    }

    /// Takes the list of the router over into the archive, if wanted.
    fn keep_calls(&self) {
        let mut state = self.state.borrow_mut();
        let state = &mut *state;
        state.older.clear();
        state.unlisted = self.hidden.borrow().unlisted().clone();
        let Some(archive) = &mut *self.calls.borrow_mut() else {
            return;
        };
        if state.data.is_some() && settings::keep_calls() {
            let calls: Vec<_> = state.listed().cloned().collect();
            if let Err(e) = archive.keep(&calls) {
                eprintln!("klingeldraht: archive: {e}");
            }
            state.older = archive.older(&calls);
        }
    }

    /// The archive was switched on or off, or deleted.
    pub fn update_archive(&self) {
        if settings::keep_calls() && self.calls.borrow().is_none() {
            self.toast(&t("The archive cannot be read"));
        }
        self.keep_calls();
        self.refresh(true);
    }

    /// Asks GNOME Contacts for names, or forgets them.
    pub fn load_names(self: &Rc<Self>) {
        let on = settings::gnome_names();
        self.names_at.set(on.then(Instant::now));
        let app = self.clone();
        glib::spawn_future_local(async move {
            let contacts = if on {
                match address_book::contacts().await {
                    Ok(contacts) => contacts,
                    Err(e) => return eprintln!("klingeldraht: address book: {}", e.message()),
                }
            } else {
                Vec::new()
            };
            // Switched meanwhile.
            if settings::gnome_names() == on
                && let Some(commands) = &*app.commands.borrow()
            {
                let _ = commands.try_send(Command::Names(contacts));
            }
        });
    }

    /// The phone book in sight, else the first one.
    pub fn selected_book(&self) -> Option<u32> {
        let window = self.window.borrow();
        window
            .as_ref()
            .and_then(|w| w.shell.contacts.book())
            .or_else(|| Some(self.state.borrow().data.as_ref()?.books.first()?.id))
    }

    /// Asks where to, and writes it there.
    pub fn save_file(self: &Rc<Self>, name: &str, content: Vec<u8>, success: String) {
        let app = self.clone();
        let write = move |file: gio::File| {
            file.replace_contents_async(
                content,
                None,
                false,
                // Names and numbers are only for the user's own eyes.
                gio::FileCreateFlags::PRIVATE,
                gio::Cancellable::NONE,
                move |result| match result {
                    Ok(_) => app.toast(&success),
                    Err((_, e)) => app.toast(&fill(&t("Not saved: {}"), e.message())),
                },
            );
        };
        // For the test, which has no file dialog.
        #[cfg(debug_assertions)]
        if let Some(folder) = std::env::var_os("KLINGELDRAHT_SAVE") {
            return write(gio::File::for_path(folder).child(name));
        }
        let dialog = gtk::FileDialog::builder().initial_name(name).build();
        dialog.save(
            self.window().as_ref(),
            gio::Cancellable::NONE,
            move |file| {
                if let Ok(file) = file {
                    write(file);
                }
            },
        );
    }

    fn save_message(self: &Rc<Self>, message: Message) {
        let name = messages::file_name(&message);
        self.request(
            move |router| async move { router.recording(&message).await },
            move |app, result| match result {
                Ok(wav) => app.save_file(&name, wav, t("Recording saved")),
                Err(e) => app.toast(&text::error(&e)),
            },
        );
    }

    fn report_faxes(&self) {
        let state = self.state.borrow();
        let Some(data) = &state.data else {
            return;
        };
        let mut archive = self.faxes.borrow_mut();
        match archive.unseen(&data.calls) {
            Ok(unseen) => {
                for call in unseen {
                    match archive.report(call) {
                        Ok(true) if settings::notify().faxes => {
                            notify::fax(&self.application, call);
                        }
                        Ok(_) => {}
                        Err(e) => eprintln!("klingeldraht: list of faxes: {e}"),
                    }
                    // Nothing to open that would make it an old one.
                    if faxes::is_lost(call)
                        && let Err(e) = archive.mark(call, false)
                    {
                        eprintln!("klingeldraht: list of faxes: {e}");
                    }
                }
            }
            Err(e) => eprintln!("klingeldraht: list of faxes: {e}"),
        }
    }

    /// `lists` is false if only the state of the connection changed.
    /// Rebuilding the lists would take away the focus.
    fn refresh(&self, lists: bool) {
        let state = self.state.borrow();
        if let Some(window) = &*self.window.borrow() {
            window.shell.update(&state, lists);
            window.shell.update_talks(&state);
            if lists {
                window.shell.update_faxes(&state, &self.faxes.borrow());
            }
        }
        drop(state);
        if lists {
            self.look_at_calls();
            self.refresh_stored();
        }
        let state = self.state.borrow();
        self.refresh_test_fax();
        if let Some(callback) = &*self.on_monitor.borrow() {
            callback(state.monitor);
        }
    }

    /// Without a login or with the background switched off, the process ends
    /// with its window.
    pub fn update_hold(&self) {
        let connected = self.commands.borrow().is_some();
        if let Some(action) = self
            .application
            .lookup_action("forget")
            .and_downcast::<gio::SimpleAction>()
        {
            action.set_enabled(connected);
        }
        if let Some(action) = self
            .application
            .lookup_action("preferences")
            .and_downcast::<gio::SimpleAction>()
        {
            action.set_enabled(connected);
        }
        let wanted = connected && settings::background();
        if !wanted {
            self.hold.replace(None);
        } else if self.hold.borrow().is_none() {
            self.hold.replace(Some(self.application.hold()));
        }
    }

    pub fn show(self: &Rc<Self>) {
        if !self.loaded.get() {
            self.wanted.set(true);
            return;
        }
        if self.window.borrow().is_none() {
            self.build_window();
        }
        if let Some(window) = &*self.window.borrow() {
            window.window.present();
        }
        // Somebody may have been added since.
        if self
            .names_at
            .get()
            .is_some_and(|at| at.elapsed() > NAMES_INTERVAL)
        {
            self.load_names();
        }
    }

    /// Opens a phone link, from a website for example.
    pub fn open_link(self: &Rc<Self>, link: String) {
        if !self.loaded.get() {
            self.link.replace(Some(link));
        } else if self.commands.borrow().is_some() {
            match dial::link_number(&link) {
                Some(number) => dial::open(self, &number, None),
                None => self.toast(&t("This link has no phone number")),
            }
        }
    }

    fn build_window(self: &Rc<Self>) {
        let navigation = adw::NavigationView::new();
        let shell = Shell::new(self);
        let toasts = adw::ToastOverlay::new();
        toasts.set_child(Some(&navigation));
        let window = adw::ApplicationWindow::builder()
            .application(&self.application)
            .title("Klingeldraht")
            .default_width(860)
            .default_height(700)
            .width_request(360)
            .height_request(294)
            .content(&toasts)
            .build();
        let narrow = adw::Breakpoint::new(adw::BreakpointCondition::new_length(
            adw::BreakpointConditionLengthType::MaxWidth,
            600.0,
            adw::LengthUnit::Sp,
        ));
        narrow.add_setter(&shell.split, "collapsed", Some(&true.to_value()));
        window.add_breakpoint(narrow);
        // Room for the sidebar, a list and what is chosen in it.
        let wide = adw::Breakpoint::new(adw::BreakpointCondition::new_length(
            adw::BreakpointConditionLengthType::MinWidth,
            1120.0,
            adw::LengthUnit::Sp,
        ));
        for duo in shell.duos() {
            wide.add_setter(&duo.view, "collapsed", Some(&false.to_value()));
        }
        for (on, signal) in [(true, "apply"), (false, "unapply")] {
            let messages = shell.messages.clone();
            wide.connect_local(signal, false, move |_| {
                let messages = messages.clone();
                // Not while the window hands out its space.
                glib::idle_add_local_once(move || messages.set_wide(on));
                None
            });
        }
        window.add_breakpoint(wide);
        window.connect_is_active_notify({
            let app = self.clone();
            move |_| {
                app.look_at_calls();
                app.look_at_outages();
            }
        });
        window.connect_close_request({
            let app = self.clone();
            move |window| {
                // With a dialog open, only that one closes.
                if window.visible_dialog().is_some() {
                    return glib::Propagation::Proceed;
                }
                app.follow(None);
                if let Some(window) = app.window.replace(None) {
                    window.shell.messages.stop();
                }
                app.on_monitor.replace(None);
                app.device.replace(None);
                app.renew_soon();
                glib::Propagation::Proceed
            }
        });
        self.window.replace(Some(Window {
            window,
            toasts,
            navigation,
            shell,
        }));
        if let Some(window) = &*self.window.borrow() {
            window
                .shell
                .update_fax_job(self.sending.borrow().as_ref().map(|s| &s.job));
        }
        self.refresh_record();
        if self.commands.borrow().is_some() {
            self.go_home();
        } else {
            self.set_up();
        }
    }

    /// Shows the overview, with nothing to go back to.
    pub fn go_home(self: &Rc<Self>) {
        if let Some(window) = &*self.window.borrow() {
            window
                .navigation
                .replace(std::slice::from_ref(&window.shell.page));
        }
        self.on_monitor.replace(None);
        self.refresh(true);
        self.refresh_network();
        let position = self.window.borrow().as_ref().map(|w| w.shell.position());
        self.follow(position);
        // Its switches need the current state, so it is not kept.
        if position != Some(shell::SETTINGS) {
            self.load_config();
        }
    }

    pub fn set_up(self: &Rc<Self>) {
        let page = setup::login(self);
        self.push(&page);
    }

    pub fn push(&self, page: &adw::NavigationPage) {
        if let Some(window) = &*self.window.borrow() {
            window.navigation.push(page);
        }
    }

    pub fn toast(&self, text: &str) {
        // The window is behind it.
        if let Some(preferences) = &*self.preferences.borrow() {
            preferences.dialog.add_toast(adw::Toast::new(text));
            return;
        }
        if let Some(window) = &*self.window.borrow() {
            // The newest one counts, they would queue up otherwise.
            window.toasts.dismiss_all();
            window.toasts.add_toast(adw::Toast::new(text));
        }
    }

    /// On Wayland, only the active window may fill the clipboard. From a
    /// notification, it has to be opened first.
    pub fn copy(self: &Rc<Self>, number: &str, done: String) {
        self.show();
        let Some(window) = self.window.borrow().as_ref().map(|w| w.window.clone()) else {
            return;
        };
        let (app, number) = (self.clone(), number.to_owned());
        glib::spawn_future_local(async move {
            for _ in 0..40 {
                if window.is_active() {
                    window.clipboard().set_text(&number);
                    app.toast(&done);
                    return;
                }
                glib::timeout_future(Duration::from_millis(50)).await;
            }
        });
    }

    pub fn open(&self, position: u32) {
        if let Some(window) = &*self.window.borrow() {
            window.shell.open(position);
        }
    }

    /// Shows what fits in the phone book, which is open already.
    pub fn find_contacts(&self, text: &str) {
        if let Some(window) = &*self.window.borrow() {
            window.shell.contacts.find(text);
        }
    }

    /// A new question takes the place of one that nobody has answered.
    pub fn dismiss_question(&self) {
        if let Some(old) = self
            .window()
            .and_then(|w| w.visible_dialog())
            .and_downcast::<adw::AlertDialog>()
        {
            old.force_close();
        }
    }

    fn add_router_actions(self: &Rc<Self>) {
        let entry = |name: &str, kind: Option<&str>, run: fn(&Rc<Self>, Option<&glib::Variant>)| {
            let app = self.clone();
            gio::ActionEntry::builder(name)
                .parameter_type(kind.map(|k| glib::VariantTy::new(k).expect("a valid type")))
                .activate(move |_: &adw::Application, _, target| run(&app, target))
                .build()
        };
        self.application.add_action_entries([
            entry("new-fax", None, |app, _| app.compose(fax_send::pick)),
            entry("preferences", None, |app, _| app.open_preferences()),
            entry("add-contact", Some("s"), |app, target| {
                // Also a button of the notification.
                app.show();
                if let Some(number) = target.and_then(glib::Variant::get::<String>) {
                    contacts::add(app, &number);
                }
            }),
            entry("edit-contact", Some("(uu)"), |app, target| {
                if let Some(contact) = app.contact(target) {
                    contacts::edit(app, contact);
                }
            }),
            entry("delete-contact", Some("(uu)"), |app, target| {
                if let Some(contact) = app.contact(target) {
                    app.delete_contact(contact);
                }
            }),
            entry("import-contacts", None, |app, _| books::choose_file(app)),
            entry("export-contacts", None, |app, _| books::export(app)),
            entry("new-book", None, |app, _| books::add(app)),
            entry("delete-book", None, |app, _| books::delete(app)),
            entry("export-calls", None, |app, _| {
                let table = match &*app.window.borrow() {
                    Some(window) => window.shell.calls.table(),
                    None => return,
                };
                let name = format!("{} {}.csv", t("Calls"), Local::now().format("%F"));
                app.save_file(&name, table.into_bytes(), t("Calls saved"));
            }),
            entry("export-usage", None, |app, _| {
                app.export_record(&t("Data Usage"), usage::volume_table);
            }),
            entry("export-connection", None, |app, _| {
                app.export_record(&t("Connection Log"), usage::log_table);
            }),
            entry("delete-record", None, |app, _| app.delete_record()),
            entry("delete-spam", None, |app, _| app.delete_spam()),
            entry("show-internet", None, |app, _| {
                app.show();
                app.open(shell::INTERNET);
            }),
            entry("delete-call", Some("s"), |app, target| {
                if let Some(call) = app.call_at(target) {
                    app.delete_call(call);
                }
            }),
            entry("delete-received-fax", Some("s"), |app, target| {
                if let Some(call) = app.call_at(target) {
                    app.delete_received_fax(call);
                }
            }),
            entry("delete-calls", None, |app, _| app.delete_calls()),
            entry("delete-calls-of", Some("(ss)"), |app, target| {
                if let Some((number, name)) =
                    target.and_then(glib::Variant::get::<(String, String)>)
                {
                    app.delete_calls_of(&number, &name);
                }
            }),
            entry("delete-received", None, |app, _| {
                app.delete_faxes(true, false)
            }),
            entry("delete-sent", None, |app, _| app.delete_faxes(false, true)),
            entry("delete-faxes", None, |app, _| app.delete_faxes(true, true)),
            entry("delete-heard", None, |app, _| app.delete_heard()),
            entry("delete-stored", None, |app, _| app.delete_stored()),
            entry("delete-archive", None, |app, _| app.delete_archive()),
            entry("save-message", Some("(uu)"), |app, target| {
                if let Some(message) = app.message(target) {
                    app.save_message(message);
                }
            }),
            entry("join-by-button", None, |app, _| wifi::join_by_button(app)),
            entry("test-fax", None, |app, _| app.compose(fax_test::open)),
            // For scripts, and for programs that hand over a file.
            entry("send-file", Some("s"), |app, target| {
                if let Some(path) = target.and_then(glib::Variant::get::<String>) {
                    app.compose(|app| fax_send::file_chosen(app, path.as_ref()));
                }
            }),
            entry("show-faxes", None, |app, _| {
                app.show();
                app.open(shell::FAX);
            }),
            entry("open-fax", Some("u"), |app, target| {
                app.reveal(shell::FAX);
                if let Some(call) = app.fax_call(target).filter(|c| c.path.is_some()) {
                    fax::read(app, call);
                }
            }),
            entry("unread-fax", Some("u"), |app, target| {
                if let Some(call) = app.fax_call(target) {
                    app.mark_fax(&call, true);
                    app.toast(&t("Marked as new"));
                }
            }),
            entry("open-sent-fax", Some("u"), |app, target| {
                if let Some(sent) = app.sent_fax(target) {
                    let document = app.faxes.borrow().document(sent.id);
                    fax::read_sent(app, &sent, document);
                }
            }),
            entry("resend-fax", Some("u"), |app, target| {
                if let Some(sent) = app.sent_fax(target) {
                    app.resend(&sent);
                }
            }),
            entry("delete-fax", Some("u"), |app, target| {
                if let Some(sent) = app.sent_fax(target) {
                    app.delete_fax(&sent);
                }
            }),
            entry("close-fax-hint", None, |app, _| app.close_fax_hint()),
            entry("cancel-fax", None, |app, _| app.cancel_fax()),
            entry("open-router", Some("s"), |app, target| {
                if let Some(page) = target.and_then(|t| t.str()) {
                    app.open_router(page);
                }
            }),
            entry("rename-device", Some("(ss)"), |app, target| {
                if let Some((mac, name)) = target.and_then(glib::Variant::get::<(String, String)>) {
                    config::rename_device(app, mac, &name);
                }
            }),
            entry("refresh", None, |app, _| {
                app.reload();
                app.load_home();
                app.load_config();
            }),
            entry("copy-text", Some("s"), |app, target| {
                if let Some(text) = target.and_then(glib::Variant::get::<String>) {
                    app.copy(&text, t("Copied"));
                }
            }),
            entry("show-devices", None, |app, _| {
                app.show();
                app.open(shell::DEVICES);
            }),
            entry("device", Some("s"), |app, target| {
                if let Some(mac) = target.and_then(|t| t.str()) {
                    app.open_device(mac);
                }
            }),
            entry("block-device", Some("s"), |app, target| {
                if let Some(mac) = target.and_then(glib::Variant::get::<String>) {
                    app.block_device(mac);
                }
            }),
            entry("update-device", Some("(ss)"), |app, target| {
                if let Some((mac, name)) = target.and_then(glib::Variant::get) {
                    app.update_device(mac, name);
                }
            }),
            entry("ticket", None, |app, _| device::ticket(app)),
            entry("wake", Some("(ss)"), |app, target| {
                if let Some((mac, name)) = target.and_then(glib::Variant::get::<(String, String)>) {
                    app.request(
                        move |router| async move { router.wake(&mac).await },
                        move |app, result| match result {
                            Ok(_) => app.toast(&fill(&t("Wake-up call sent to {}"), &name)),
                            Err(e) => app.toast(&text::error(&e)),
                        },
                    );
                }
            }),
            entry("search", None, |app, _| {
                if let Some(button) = app.page_search.upgrade().filter(|b| b.is_mapped()) {
                    button.set_active(true);
                } else if let Some(window) = &*app.window.borrow()
                    && window.navigation.visible_page().as_ref() == Some(&window.shell.page)
                {
                    window.shell.search();
                }
            }),
            entry("dial", Some("(ss)"), |app, target| {
                if let Some((number, name)) = target.and_then(glib::Variant::get) {
                    dial::ask(app, number, name);
                }
            }),
            entry("dial-number", None, |app, _| dial::open(app, "", None)),
            entry("hang-up", None, |app, _| app.hang_up()),
            entry("phone-answer", Some("u"), |app, target| {
                if let Some(id) = target.and_then(glib::Variant::get) {
                    phone::answer(app, id);
                }
            }),
            entry("phone-ignore", Some("u"), |app, target| {
                if let Some(id) = target.and_then(glib::Variant::get) {
                    phone::ignore(app, id);
                }
            }),
            entry("phone-hang-up", None, |app, _| phone::hang_up(app)),
            entry("phone-show", None, |app, _| phone::show(app)),
            entry("dismiss-news", None, |app, _| app.dismiss_news()),
            entry("show-messages", None, |app, _| {
                app.show();
                app.open(shell::MESSAGES);
            }),
            entry("show-calls", None, |app, _| {
                app.show();
                app.open(shell::CALLS);
            }),
            entry("block", Some("(ss)"), |app, target| {
                app.show();
                if let Some((number, name)) = target.and_then(glib::Variant::get) {
                    app.block(number, name);
                }
            }),
            entry("report-spam", Some("s"), |app, target| {
                if let Some(number) = target.and_then(glib::Variant::get::<String>) {
                    spam::report(app, number);
                }
            }),
            entry("unblock", Some("u"), |app, target| {
                if let Some(id) = target.and_then(glib::Variant::get::<u32>) {
                    app.change(t("Number unblocked"), move |r| async move {
                        r.unblock(id).await
                    });
                }
            }),
            entry("play-message", Some("(uu)"), |app, target| {
                let Some(message) = app.message(target) else {
                    return;
                };
                app.open(shell::MESSAGES);
                let page = app
                    .window
                    .borrow()
                    .as_ref()
                    .map(|w| w.shell.messages.clone());
                if let Some(page) = page {
                    page.play(app, message);
                }
            }),
            entry("toggle-message", Some("(uu)"), |app, target| {
                if let Some(message) = app.message(target) {
                    let new = !message.new;
                    app.mark(message, new);
                }
            }),
            entry("delete-message", Some("(uu)"), |app, target| {
                if let Some(message) = app.message(target) {
                    app.delete_message(message);
                }
            }),
        ]);
    }

    pub fn reload(&self) {
        if let Some(commands) = &*self.commands.borrow() {
            let _ = commands.try_send(Command::Refresh);
        }
    }

    fn contact(&self, target: Option<&glib::Variant>) -> Option<Contact> {
        let (book, id) = target?.get::<(u32, u32)>()?;
        let state = self.state.borrow();
        let contacts = &state.data.as_ref()?.contacts;
        contacts
            .iter()
            .find(|c| (c.book, c.id) == (Some(book), Some(id)))
            .cloned()
    }

    fn delete_contact(self: &Rc<Self>, contact: Contact) {
        let app = self.clone();
        self.ask(
            &t("Delete Contact?"),
            &fill(
                &t("{} is removed from the phone book of the router, and with it from all phones that use it."),
                &contact.name,
            ),
            Some((&t("Delete"), adw::ResponseAppearance::Destructive)),
            move || {
                let contact = contact.clone();
                app.change(t("Contact deleted"), move |r| async move {
                    r.delete_contact(&contact).await
                });
            },
        );
    }

    fn message(&self, target: Option<&glib::Variant>) -> Option<Message> {
        let (machine, index) = target?.get::<(u32, u32)>()?;
        let state = self.state.borrow();
        let messages = &state.data.as_ref()?.messages;
        messages
            .iter()
            .find(|m| (m.machine, m.index) == (machine, index))
            .cloned()
    }

    /// Asks the router for something, with a login of its own.
    pub fn request<T, F, W>(
        self: &Rc<Self>,
        work: W,
        done: impl FnOnce(&Rc<Self>, Result<T, Error>) + 'static,
    ) where
        T: Send + 'static,
        F: Future<Output = Result<T, Error>> + Send,
        W: FnOnce(Router) -> F + Send + 'static,
    {
        let access = self.access.borrow().clone();
        if let Some(access) = access {
            self.request_as(access, work, done);
        }
    }

    fn request_as<T, F, W>(
        self: &Rc<Self>,
        access: Access,
        work: W,
        done: impl FnOnce(&Rc<Self>, Result<T, Error>) + 'static,
    ) where
        T: Send + 'static,
        F: Future<Output = Result<T, Error>> + Send,
        W: FnOnce(Router) -> F + Send + 'static,
    {
        let app = self.clone();
        glib::spawn_future_local(async move {
            let result = spawn(async move { work(Router::open(&access).await?).await })
                .await
                .expect("no panic");
            done(&app, result);
        });
    }

    /// Changes something on the router and reads everything again.
    pub fn change<F, W>(self: &Rc<Self>, success: String, work: W)
    where
        F: Future<Output = Result<(), Error>> + Send,
        W: FnOnce(Router) -> F + Send + 'static,
    {
        self.request(work, move |app, result| {
            match result {
                Ok(()) if success.is_empty() => {}
                Ok(()) => app.toast(&success),
                Err(e) => app.toast(&text::error(&e)),
            }
            app.reload();
        });
    }

    pub fn mark(self: &Rc<Self>, message: Message, new: bool) {
        self.change(String::new(), move |r| async move {
            r.mark_message(&message, new).await
        });
    }

    pub fn ask(
        &self,
        heading: &str,
        body: &str,
        yes: Option<(&str, adw::ResponseAppearance)>,
        run: impl Fn() + 'static,
    ) -> adw::AlertDialog {
        self.question(heading, body, yes, run, "cancel")
    }

    /// Like [`ask`](Self::ask), for something harmless that Return may start.
    pub fn offer(&self, heading: &str, body: &str, yes: &str, run: impl Fn() + 'static) {
        let yes = Some((yes, adw::ResponseAppearance::Suggested));
        self.question(heading, body, yes, run, "yes");
    }

    fn question(
        &self,
        heading: &str,
        body: &str,
        yes: Option<(&str, adw::ResponseAppearance)>,
        run: impl Fn() + 'static,
        default: &str,
    ) -> adw::AlertDialog {
        let mut taken = Vec::new();
        let dialog = adw::AlertDialog::new(Some(heading), Some(body));
        if let Some((label, appearance)) = yes {
            dialog.add_response("cancel", &text::with_key(&t("Cancel"), &mut taken));
            dialog.add_response("yes", &text::with_key(label, &mut taken));
            dialog.set_response_appearance("yes", appearance);
            dialog.connect_response(Some("yes"), move |_, _| run());
        } else {
            dialog.add_response("cancel", &text::with_key(&t("Close"), &mut taken));
        }
        dialog.set_close_response("cancel");
        dialog.set_default_response(Some(default));
        // In a narrow window, libadwaita gives the focus to the last button. Return
        // would then delete.
        dialog.connect_map(|dialog| {
            let dialog = dialog.downgrade();
            glib::idle_add_local_once(move || {
                if let Some(button) = dialog.upgrade().and_then(|d| d.default_widget()) {
                    button.grab_focus();
                }
            });
        });
        let window = self.window.borrow().as_ref().map(|w| w.window.clone());
        // What was pressed may have nothing left to do and not take the focus
        // back. Without it, the preferences would not hear the keyboard.
        if let Some(preferences) = &*self.preferences.borrow() {
            let below = preferences.dialog.downgrade();
            dialog.connect_closed(move |_| {
                let below = below.clone();
                glib::idle_add_local_once(move || {
                    let Some(below) = below.upgrade() else {
                        return;
                    };
                    let focus = below.root().and_then(|r| r.focus());
                    if !focus.is_some_and(|f| f.is_sensitive() && f.is_ancestor(&below)) {
                        below.child_focus(gtk::DirectionType::TabForward);
                    }
                });
            });
        }
        dialog.present(window.as_ref());
        dialog
    }

    fn block(self: &Rc<Self>, number: String, name: String) {
        let app = self.clone();
        self.ask(
            &t("Block Number?"),
            &fill(
                &t("The router then rejects all calls from {}. You can undo this in the phone book under “Blocked”."),
                &number,
            ),
            Some((&t("Block"), adw::ResponseAppearance::Destructive)),
            move || {
                let (number, name) = (number.clone(), name.clone());
                app.change(t("Number blocked"), move |r| async move {
                    r.block(&number, &name).await
                });
            },
        );
    }

    /// Lets the phone ring that dials the number. `change`: it is another one
    /// than before.
    pub fn place_call(
        self: &Rc<Self>,
        call: Dialing,
        change: bool,
        done: impl FnOnce(&Rc<Self>, Result<(), Error>) + 'static,
    ) {
        let (phone, number) = (call.phone.clone(), call.number.clone());
        self.request(
            move |router| async move {
                if change {
                    router.set_dialling_phone(&phone).await?;
                }
                router.dial(&number).await
            },
            move |app, result| {
                if result.is_ok() {
                    app.state.borrow_mut().dialing = Some(call);
                    app.refresh_talks();
                    let turn = app.dial_turn.get() + 1;
                    app.dial_turn.set(turn);
                    let this = app.clone();
                    glib::timeout_add_local_once(DIAL_TIMEOUT, move || {
                        if this.dial_turn.get() == turn {
                            this.state.borrow_mut().dialing = None;
                            this.refresh_talks();
                        }
                    });
                }
                done(app, result);
            },
        );
    }

    fn hang_up(self: &Rc<Self>) {
        self.request(
            |router| async move { router.stop_dialling().await },
            |app, result| match result {
                // Its end comes from the call monitor.
                Ok(()) => {
                    app.state.borrow_mut().dialing = None;
                    app.picked_up();
                    app.refresh_talks();
                }
                Err(e) => app.toast(&text::error(&e)),
            },
        );
    }

    /// The hint to pick up is out of date.
    fn picked_up(&self) {
        if let Some(window) = &*self.window.borrow() {
            window.toasts.dismiss_all();
        }
    }

    fn set_talks(&self, talks: Vec<Talk>) {
        let dialing = self.state.borrow().dialing.is_some();
        {
            let mut state = self.state.borrow_mut();
            // The phone was picked up.
            if state.dialing.is_some()
                && let Some(new) = talks.iter().find(|t| {
                    t.outgoing && !state.talks.iter().any(|o| o.connection == t.connection)
                })
            {
                state.dialed = Some(new.connection);
                state.dialing = None;
            }
            if !talks.iter().any(|t| Some(t.connection) == state.dialed) {
                state.dialed = None;
            }
            state.talks = talks;
        }
        if dialing && self.state.borrow().dialing.is_none() {
            self.picked_up();
        }
        self.follow_calls();
        self.refresh_talks();
    }

    fn refresh_talks(&self) {
        if let Some(window) = &*self.window.borrow() {
            window.shell.update_talks(&self.state.borrow());
        }
    }

    pub fn follow_calls(&self) {
        let talks = !self.state.borrow().talks.is_empty() || self.phone.is_talking();
        if talks && settings::pause_music() {
            self.music.pause();
        } else {
            self.music.resume();
        }
        if talks && settings::quiet() {
            self.quiet.start();
        } else {
            self.quiet.end();
        }
    }

    /// Tells of calls that came while the app was not running.
    fn report_missed(&self) {
        {
            let state = self.state.borrow();
            let Some(data) = &state.data else {
                return;
            };
            match self.missed.borrow_mut().untold(&data.calls, &data.region) {
                Ok(calls) if settings::notify().missed => {
                    notify::missed_before(&self.application, &calls);
                }
                Ok(_) => {}
                Err(e) => eprintln!("klingeldraht: missed calls: {e}"),
            }
        }
        self.look_at_calls();
    }

    /// Missed calls are old once the list was in front of the user.
    fn look_at_calls(&self) {
        let shown = self
            .window
            .borrow()
            .as_ref()
            .is_some_and(|w| w.window.is_active() && w.shell.position() == shell::CALLS);
        if shown {
            self.mark_calls_seen();
        }
        if let (Some(window), Some(data)) = (&*self.window.borrow(), &self.state.borrow().data) {
            let missed = self.missed.borrow();
            window
                .shell
                .update_missed(missed.fresh(&data.calls, &data.region).len());
        }
        self.refresh_news();
    }

    fn mark_calls_seen(&self) {
        let state = self.state.borrow();
        let Some(data) = state.data.as_ref().filter(|_| !state.old.data) else {
            return;
        };
        match self.missed.borrow_mut().look(&data.calls) {
            Ok(true) => notify::missed_seen(&self.application),
            Ok(false) => {}
            Err(e) => eprintln!("klingeldraht: missed calls: {e}"),
        }
    }

    fn forget(self: &Rc<Self>) {
        let app = self.clone();
        let wipe = gtk::CheckButton::builder()
            .label(t(
                "Also delete the archive of calls, sent faxes and records on this computer",
            ))
            .build();
        if let Some(label) = wipe.last_child().and_downcast::<gtk::Label>() {
            label.set_wrap(true);
            label.set_margin_start(6);
        }
        let extra = wipe.clone();
        let dialog = self.ask(
            &t("Disconnect from Router?"),
            &t("Klingeldraht forgets its login and no longer reports calls. The router keeps its entry for the app until you remove it there, under “Apps” with the users."),
            Some((&t("Disconnect"), adw::ResponseAppearance::Destructive)),
            move || {
                let (app, wipe) = (app.clone(), wipe.is_active());
                let (desk, access) = (app.phone.desk.borrow().clone(), app.access());
                glib::spawn_future_local(async move {
                    if let (Some(desk), Some(access)) = (desk, access) {
                        // The router may be gone for good, so this may fail.
                        let result = spawn(async move {
                            let gone = async { Router::open(&access).await?.delete_phone(&desk).await };
                            let gone = gone.await;
                            Desk::forget().await?;
                            gone
                        })
                        .await
                        .expect("no panic");
                        if let Err(e) = result {
                            eprintln!("klingeldraht: phone: {e}");
                        }
                    }
                    match spawn(Access::forget()).await.expect("no panic") {
                        Ok(()) => {
                            let host = app.state.borrow().host.clone();
                            if wipe && let Err(e) = app.wipe_all() {
                                eprintln!("klingeldraht: not deleted: {e}");
                            }
                            app.disconnect();
                            app.offer_removal(crate::rows::page_address(&host, "users/apps"));
                        }
                        Err(e) => app.toast(&text::error(&e)),
                    }
                });
            },
        );
        dialog.set_extra_child(Some(&extra));
    }

    /// The entry of the app stays on the router, only the user can remove it.
    fn offer_removal(self: &Rc<Self>, address: String) {
        let toast = adw::Toast::builder()
            .title(t("The entry on the router is still there"))
            .button_label(t("Open Router"))
            .timeout(0)
            .build();
        let app = self.clone();
        toast.connect_button_clicked(move |_| app.open_address(&address));
        if let Some(window) = &*self.window.borrow() {
            window.toasts.dismiss_all();
            window.toasts.add_toast(toast);
        }
    }

    /// Back to the setup, as on the first start.
    fn disconnect(self: &Rc<Self>) {
        self.follow(None);
        // Answers still on their way are out of date.
        self.home_turn.set(self.home_turn.get() + 1);
        self.commands.replace(None);
        self.access.replace(None);
        if let Some(Err(e)) = self.cache.take().map(|c| c.delete()) {
            eprintln!("klingeldraht: cache: {e}");
        }
        self.phone.desk.replace(None);
        phone::restart(self);
        self.device.replace(None);
        if let Err(e) = self.news.borrow_mut().reset(faxes::now()) {
            eprintln!("klingeldraht: news: {e}");
        }
        // Those of another router would all be new.
        if let Err(e) = self.known.borrow_mut().reset() {
            eprintln!("klingeldraht: known devices: {e}");
        }
        self.follow_devices();
        if let Some(Err(e)) = self.record.borrow_mut().as_mut().map(Record::release) {
            eprintln!("klingeldraht: record: {e}");
        }
        self.follow_record();
        self.unclear.set(false);
        self.ringing.borrow_mut().clear();
        self.music.resume();
        self.quiet.end();
        self.mesh_at.set(None);
        self.clear_state(String::new());
        vpn::forget(self);
        settings::no_autostart();
        self.update_hold();
        self.refresh(true);
        if let Some(window) = &*self.window.borrow() {
            window.shell.messages.stop();
            window.shell.close();
            window.navigation.replace(&[setup::login(self)]);
        }
    }

    fn about(&self) {
        let about = adw::AboutDialog::builder()
            .application_name("Klingeldraht")
            .application_icon(crate::APP_ID)
            .version(env!("CARGO_PKG_VERSION"))
            .developer_name("Christoph Langner")
            .website("https://github.com/freiversum/klingeldraht")
            .issue_url("https://github.com/freiversum/klingeldraht/issues")
            .license_type(gtk::License::Gpl30)
            .comments(t(
                "Reports calls from your FRITZ!Box. Unofficial, not connected to the maker of the router.",
            ))
            .build();
        if klingeldraht_core::spam::is_available() {
            about.add_legal_section(
                "PhoneBlock",
                Some(&t("Reports about spam callers come from PhoneBlock, phoneblock.net, under CC BY-NC-SA.")),
                gtk::License::Custom,
                None,
            );
        }
        let window = self.window.borrow().as_ref().map(|w| w.window.clone());
        about.present(window.as_ref());
    }
}

fn capi_port() -> u16 {
    #[cfg(debug_assertions)]
    if let Some(port) = std::env::var("KLINGELDRAHT_CAPI")
        .ok()
        .and_then(|v| v.parse().ok())
    {
        return port;
    }
    klingeldraht_fax::CONTROLLER_PORT
}

/// For the test: the action `shot` writes the window as an image to the file
/// it is given.
#[cfg(debug_assertions)]
fn shot(application: &adw::Application) {
    let action = gio::ActionEntry::builder("shot")
        .parameter_type(Some(glib::VariantTy::STRING))
        .activate(|a: &adw::Application, _, file| {
            let (Some(window), Some(file)) = (
                a.active_window(),
                file.and_then(glib::Variant::get::<String>),
            ) else {
                return;
            };
            // A dialog can have a window of its own.
            let over = gtk::Window::list_toplevels()
                .into_iter()
                .filter_map(|w| w.downcast::<gtk::Window>().ok())
                .find(|w| w.is_visible() && w.transient_for().as_ref() == Some(&window));
            let window = over.unwrap_or(window);
            glib::spawn_future_local(async move {
                // Between a change and the next frame, there is nothing to draw.
                for _ in 0..50 {
                    let (width, height) = (f64::from(window.width()), f64::from(window.height()));
                    let snapshot = gtk::Snapshot::new();
                    gtk::WidgetPaintable::new(Some(&window)).snapshot(&snapshot, width, height);
                    if let (Some(node), Some(renderer)) = (snapshot.to_node(), window.renderer()) {
                        let _ = renderer.render_texture(&node, None).save_to_png(&file);
                        return;
                    }
                    glib::timeout_future(Duration::from_millis(15)).await;
                }
            });
        })
        .build();
    let maximize = gio::ActionEntry::builder("maximize")
        .parameter_type(Some(glib::VariantTy::BOOLEAN))
        .activate(|a: &adw::Application, _, on| {
            if let Some(window) = a.active_window() {
                window.set_maximized(on.and_then(glib::Variant::get) == Some(true));
            }
        })
        .build();
    application.add_action_entries([action, maximize]);
}

/// For the test: rows of a list have no action that assistive technology
/// could trigger.
#[cfg(debug_assertions)]
fn press_row(application: &adw::Application) {
    fn find(widget: &gtk::Widget, title: &str) -> Option<gtk::Widget> {
        if let Some(row) = widget.downcast_ref::<adw::PreferencesRow>()
            && row.is_mapped()
            && row.title() == title
        {
            return Some(widget.clone());
        }
        let mut child = widget.first_child();
        while let Some(widget) = child {
            if let Some(found) = find(&widget, title) {
                return Some(found);
            }
            child = widget.next_sibling();
        }
        None
    }
    let action = gio::ActionEntry::builder("press-row")
        .parameter_type(Some(glib::VariantTy::STRING))
        .activate(|a: &adw::Application, _, title| {
            let title = title.and_then(glib::Variant::get::<String>);
            let window = a.active_window();
            let row = window
                .zip(title)
                .and_then(|(w, t)| find(w.upcast_ref(), &t));
            match row {
                Some(row) => {
                    if let Some(row) = row.downcast_ref::<adw::ExpanderRow>() {
                        row.set_expanded(true);
                    } else {
                        row.activate();
                    }
                }
                None => eprintln!("klingeldraht: no such row"),
            }
        })
        .build();
    application.add_action_entries([action]);
}

//! The way home from elsewhere: one switch, and the steps to get there.
//! The router creates the access, NetworkManager keeps it.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, SystemTime};

use adw::prelude::*;
use chrono::{DateTime, Local};
use gtk::{gio, glib};
use klingeldraht_core::vpn::{Config, MAX_SIZE, Outside};

use crate::app::App;
use crate::text::{self, fill, t};
use crate::{nm, rows, settings};

/// Opens the form for a new connection right away.
const NEW_ACCESS: &str = "access/vpn/new";
const MYFRITZ: &str = "myfritz";
/// Between two looks whether the router got a name.
const AGAIN: Duration = Duration::from_secs(4);
/// NetworkManager tells about each step of a change on its own.
const SETTLE: Duration = Duration::from_millis(200);

/// What there is to show.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Vpn {
    /// There is no NetworkManager.
    #[default]
    Unavailable,
    Missing,
    Ready(nm::Vpn),
    /// Somebody else has made it, so it is not changed here.
    Found(nm::Vpn),
}

impl Vpn {
    pub fn connection(&self) -> Option<&nm::Vpn> {
        match self {
            Self::Ready(vpn) | Self::Found(vpn) => Some(vpn),
            Self::Unavailable | Self::Missing => None,
        }
    }
}

/// The one made here comes first, then one that leads to the same router.
async fn current(home: Outside) -> Result<Vpn, glib::Error> {
    if let Some(id) = settings::vpn()
        && let Some(vpn) = nm::state(&id).await?
    {
        return Ok(Vpn::Ready(vpn));
    }
    if !nm::available().await {
        return Ok(Vpn::Unavailable);
    }
    if let Some(id) = settings::found_vpn()
        && let Some(vpn) = nm::state(&id).await?
    {
        return Ok(Vpn::Found(vpn));
    }
    let found = nm::search(&home).await?;
    if let Err(e) = settings::set_found_vpn(found.as_deref()) {
        eprintln!("klingeldraht: vpn: {e}");
    }
    Ok(match found {
        Some(id) => nm::state(&id).await?.map_or(Vpn::Missing, Vpn::Found),
        None => Vpn::Missing,
    })
}

/// Another router may come next, and that one leads elsewhere.
pub fn forget(app: &Rc<App>) {
    if let Err(e) = settings::set_found_vpn(None) {
        eprintln!("klingeldraht: vpn: {e}");
    }
    load(app);
}

/// Follows the connection for as long as the process runs.
pub fn follow(app: &Rc<App>) {
    let app = app.clone();
    glib::spawn_future_local(async move {
        let turn = Rc::new(Cell::new(0_u32));
        let changed = {
            let app = app.clone();
            move || {
                let mine = turn.get().wrapping_add(1);
                turn.set(mine);
                let (app, turn) = (app.clone(), turn.clone());
                glib::timeout_add_local_once(SETTLE, move || {
                    if turn.get() == mine {
                        load(&app);
                    }
                });
            }
        };
        if let Err(e) = nm::watch(changed).await {
            eprintln!("klingeldraht: vpn: {}", e.message());
        }
        load(&app);
    });
}

/// Looks for the connection. Again once the router has told its names.
pub fn load(app: &Rc<App>) {
    let app = app.clone();
    let home = {
        let state = app.state.borrow();
        let internet = state.internet.as_ref().filter(|_| !state.old.internet);
        Outside {
            names: state.outside.clone(),
            ipv4: internet.and_then(|i| i.ipv4.clone()),
            ipv6: internet.and_then(|i| i.ipv6.clone()),
            prefix: internet.and_then(|i| i.prefix.clone()),
        }
    };
    glib::spawn_future_local(async move {
        let vpn = current(home).await.unwrap_or_else(|e| {
            eprintln!("klingeldraht: vpn: {}", e.message());
            Vpn::Unavailable
        });
        let active = |v: &Vpn| v.connection().is_some_and(|v| v.active);
        let connected = active(&vpn) && !active(&app.state.borrow().vpn);
        app.state.borrow_mut().vpn = vpn;
        app.refresh_network();
        if connected {
            app.back_home();
        }
    });
}

/// Does something with the connection and tells if it went wrong.
fn work<F>(app: &Rc<App>, work: impl FnOnce(String) -> F + 'static)
where
    F: Future<Output = Result<(), glib::Error>> + 'static,
{
    let id = app.state.borrow().vpn.connection().map(|v| v.id.clone());
    let Some(id) = id else {
        return;
    };
    let app = app.clone();
    glib::spawn_future_local(async move {
        if let Err(e) = work(id).await {
            app.toast(&reason(e));
        }
        // Puts the switch back, too.
        load(&app);
    });
}

fn reason(mut error: glib::Error) -> String {
    gio::DBusError::strip_remote_error(&mut error);
    fill(&t("NetworkManager refuses: {}"), error.message())
}

/// Switches the connection, on two pages.
pub struct Switch {
    pub row: adw::SwitchRow,
    icon: gtk::Image,
    quiet: Rc<Cell<bool>>,
}

impl Switch {
    pub fn new(app: &Rc<App>) -> Self {
        let quiet = Rc::new(Cell::new(false));
        let row = adw::SwitchRow::builder()
            .title(t("VPN to Home"))
            .visible(false)
            .use_markup(false)
            .build();
        let icon = gtk::Image::new();
        row.add_prefix(&icon);
        row.connect_active_notify({
            let (app, quiet) = (app.clone(), quiet.clone());
            move |row| {
                let on = row.is_active();
                if !quiet.get() {
                    work(&app, move |id| async move { nm::switch(&id, on).await });
                }
            }
        });
        Self { row, icon, quiet }
    }

    pub fn update(&self, vpn: &Vpn) {
        let own = matches!(vpn, Vpn::Ready(_));
        self.row.set_visible(vpn.connection().is_some());
        let Some(vpn) = vpn.connection() else {
            return;
        };
        self.quiet.set(true);
        self.row.set_active(vpn.active);
        self.quiet.set(false);
        let state = if vpn.active {
            t("Switched on")
        } else {
            t("Switched off")
        };
        self.row.set_subtitle(&if own {
            state
        } else {
            rows::join(&[vpn.name.clone(), state])
        });
        self.icon.set_icon_name(Some(if vpn.active {
            "network-vpn-symbolic"
        } else {
            "network-vpn-disabled-symbolic"
        }));
        if vpn.active {
            self.icon.add_css_class("success");
        } else {
            self.icon.remove_css_class("success");
        }
    }
}

/// The rows on the page of the internet connection.
pub struct Group {
    pub group: adw::PreferencesGroup,
    setup: adw::ActionRow,
    switch: Switch,
    scope: adw::ComboRow,
    remove: adw::ButtonRow,
    /// The rows are being set, the user does nothing.
    quiet: Rc<Cell<bool>>,
}

impl Group {
    pub fn new(app: &Rc<App>) -> Self {
        let quiet = Rc::new(Cell::new(false));
        let group = adw::PreferencesGroup::builder()
            .title(t("On the Way"))
            .visible(false)
            .build();

        let setup = adw::ActionRow::builder()
            .title(t("VPN to Home"))
            .subtitle(t("Reach your home network from anywhere"))
            .build();
        setup.add_prefix(&gtk::Image::from_icon_name("network-vpn-disabled-symbolic"));
        let button = gtk::Button::builder()
            .label(t("Set Up…"))
            .valign(gtk::Align::Center)
            .build();
        setup.add_suffix(&button);
        setup.set_activatable_widget(Some(&button));
        button.connect_clicked({
            let app = app.clone();
            move |_| Setup::open(&app)
        });

        let switch = Switch::new(app);

        let scope = adw::ComboRow::builder()
            .title(t("What Goes Through It"))
            // Next to it, there is no room in a narrow window.
            .use_subtitle(true)
            .model(&gtk::StringList::new(&[
                &t("Only the home network"),
                &t("Everything"),
            ]))
            .build();
        scope.connect_selected_notify({
            let (app, quiet) = (app.clone(), quiet.clone());
            move |row| {
                let all = row.selected() == 1;
                if !quiet.get() {
                    work(&app, move |id| async move { nm::choose(&id, all).await });
                }
            }
        });

        let remove = adw::ButtonRow::builder().title(t("Remove VPN…")).build();
        // Setting all classes would drop the ones of the row itself.
        remove.add_css_class("destructive-action");
        remove.connect_activated({
            let app = app.clone();
            move |_| ask_to_remove(&app)
        });

        group.add(&setup);
        group.add(&switch.row);
        group.add(&scope);
        group.add(&remove);
        Self {
            group,
            setup,
            switch,
            scope,
            remove,
            quiet,
        }
    }

    pub fn update(&self, vpn: &Vpn) {
        self.group.set_visible(*vpn != Vpn::Unavailable);
        let ready = vpn.connection();
        let own = matches!(vpn, Vpn::Ready(_));
        self.setup.set_visible(ready.is_none());
        self.switch.update(vpn);
        self.scope.set_visible(own);
        self.remove.set_visible(own);
        let Some(vpn) = ready else {
            return;
        };
        self.quiet.set(true);
        self.scope.set_selected(vpn.everything.into());
        self.quiet.set(false);
    }
}

fn scope_details(everything: bool) -> String {
    if everything {
        t("Safer in Wi-Fi networks of others, often slower")
    } else {
        t("Websites take the direct way")
    }
}

fn ask_to_remove(app: &Rc<App>) {
    let run = {
        let app = app.clone();
        move || {
            work(&app, |id| async move {
                nm::remove(&id).await?;
                settings::set_vpn(None).map_err(|e| glib::Error::new(gio::IOErrorEnum::Failed, &e))
            });
        }
    };
    app.ask(
        &t("Remove VPN?"),
        &t(
            "This computer can no longer reach the home network from elsewhere. To switch it on again, you need a new file from the router. The access on the router stays until you delete it there.",
        ),
        Some((&t("Remove"), adw::ResponseAppearance::Destructive)),
        run,
    );
}

/// A file from the router.
struct Found {
    path: PathBuf,
    config: Config,
    written: SystemTime,
}

fn read(path: &Path) -> Option<Found> {
    let about = std::fs::metadata(path).ok()?;
    if !about.is_file() || about.len() > MAX_SIZE {
        return None;
    }
    Some(Found {
        config: Config::parse(&std::fs::read_to_string(path).ok()?)?,
        path: path.to_owned(),
        written: about.modified().ok()?,
    })
}

/// The newest one since then.
fn look(folder: &Path, since: SystemTime) -> Option<Found> {
    std::fs::read_dir(folder)
        .ok()?
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "conf"))
        .filter(|e| {
            e.metadata()
                .and_then(|m| m.modified())
                .is_ok_and(|m| m >= since)
        })
        .filter_map(|e| read(&e.path()))
        .max_by_key(|f| f.written)
}

/// The dialog to set it up.
struct Setup {
    app: Rc<App>,
    dialog: adw::Dialog,
    toasts: adw::ToastOverlay,
    navigation: adw::NavigationView,
    stack: gtk::Stack,
    reachable: adw::ActionRow,
    names: RefCell<Vec<String>>,
    folder: Option<PathBuf>,
    since: Cell<SystemTime>,
    closed: Cell<bool>,
}

/// The top of a page: what this is about.
pub fn hero(icon: &str, title: &str, description: &str) -> adw::PreferencesGroup {
    let content = gtk::Box::new(gtk::Orientation::Vertical, 6);
    content.append(
        &gtk::Image::builder()
            .icon_name(icon)
            .pixel_size(48)
            .margin_bottom(6)
            .build(),
    );
    for (text, class) in [(title, "title-2"), (description, "dimmed")] {
        content.append(
            &gtk::Label::builder()
                .label(text)
                .wrap(true)
                .justify(gtk::Justification::Center)
                .css_classes([class])
                .build(),
        );
    }
    let group = adw::PreferencesGroup::new();
    group.add(&content);
    group
}

pub fn page(
    title: &str,
    header: &adw::HeaderBar,
    content: &impl IsA<gtk::Widget>,
) -> adw::NavigationPage {
    let view = adw::ToolbarView::new();
    view.add_top_bar(header);
    view.set_content(Some(content));
    adw::NavigationPage::new(&view, title)
}

pub fn main_button(label: &str) -> gtk::Button {
    gtk::Button::builder()
        .label(label)
        .halign(gtk::Align::Center)
        .css_classes(["pill", "suggested-action"])
        .build()
}

impl Setup {
    fn open(app: &Rc<App>) {
        let stack = gtk::Stack::new();
        let reachable = adw::ActionRow::builder()
            .title(t("Reachable from outside"))
            .subtitle(t("Checking…"))
            .use_markup(false)
            .build();
        let navigation = adw::NavigationView::new();
        let toasts = adw::ToastOverlay::new();
        toasts.set_child(Some(&navigation));
        let dialog = adw::Dialog::builder()
            .title(t("Set Up VPN"))
            .content_width(460)
            .content_height(660)
            .child(&toasts)
            .build();
        let this = Rc::new(Self {
            app: app.clone(),
            dialog,
            toasts,
            navigation,
            stack,
            reachable,
            names: RefCell::default(),
            folder: glib::user_special_dir(glib::UserDirectory::Downloads),
            since: Cell::new(SystemTime::now()),
            closed: Cell::new(false),
        });
        this.stack.add_named(&this.steps(), Some("steps"));
        this.stack
            .add_named(&this.unreachable(), Some("unreachable"));

        let (cancel, _) = rows::cancel_and("");
        cancel.connect_clicked({
            let dialog = this.dialog.downgrade();
            move |_| {
                if let Some(dialog) = dialog.upgrade() {
                    dialog.close();
                }
            }
        });
        let header = adw::HeaderBar::builder()
            .show_start_title_buttons(false)
            .show_end_title_buttons(false)
            .build();
        header.pack_start(&cancel);
        this.navigation
            .add(&page(&t("Set Up VPN"), &header, &this.stack));

        app.present(&this.dialog);
        this.check();
        let watch = this.watch();
        this.dialog.connect_closed({
            // Keeps it for as long as the dialog is there.
            let keep = RefCell::new(Some(this.clone()));
            move |_| {
                if let Some(this) = keep.take() {
                    this.closed.set(true);
                }
                if let Some(watch) = &watch {
                    watch.cancel();
                }
            }
        });
    }

    fn steps(self: &Rc<Self>) -> adw::PreferencesPage {
        let content = adw::PreferencesPage::new();
        content.add(&hero(
            "network-vpn-symbolic",
            &t("Create the Access on the Router"),
            &t("Only the web pages of the router can do that"),
        ));
        let state = adw::PreferencesGroup::new();
        state.add(&self.reachable);
        content.add(&state);

        let steps = adw::PreferencesGroup::builder()
            .title(t("On the Router"))
            .build();
        for step in [
            t("1. Choose “Connect a single device”"),
            t("2. Give it a name and confirm"),
            t("3. Download the settings"),
        ] {
            steps.add(&adw::ActionRow::builder().title(step).build());
        }
        content.add(&steps);

        let open = main_button(&t("Open Router"));
        open.connect_clicked({
            let app = self.app.clone();
            move |_| app.open_router(NEW_ACCESS)
        });
        let choose = gtk::Button::builder()
            .label(t("Choose File…"))
            .valign(gtk::Align::Center)
            .build();
        choose.connect_clicked({
            let this = Rc::downgrade(self);
            move |_| {
                if let Some(this) = this.upgrade() {
                    this.choose();
                }
            }
        });
        let wait = adw::ActionRow::builder()
            .title(t("Waiting for the file"))
            .use_markup(false)
            .build();
        if let Some(name) = self.folder.as_ref().and_then(|f| f.file_name()) {
            wait.set_subtitle(&fill(&t("In the folder “{}”"), &name.to_string_lossy()));
        }
        wait.add_suffix(&choose);
        for widget in [open.upcast_ref::<gtk::Widget>(), wait.upcast_ref()] {
            let group = adw::PreferencesGroup::new();
            group.add(widget);
            content.add(&group);
        }
        content
    }

    fn unreachable(&self) -> adw::StatusPage {
        let button = main_button(&t("Set Up MyFRITZ!"));
        button.connect_clicked({
            let app = self.app.clone();
            move |_| app.open_router(MYFRITZ)
        });
        adw::StatusPage::builder()
            .icon_name("network-vpn-no-route-symbolic")
            .title(t("Not Reachable From Outside"))
            .description(t(
                "Your router has no fixed address in the internet. The free MyFRITZ! account gives it one.",
            ))
            .child(&button)
            .build()
    }

    /// Asks the router for its names, again and again while there are none.
    fn check(self: &Rc<Self>) {
        if self.closed.get() {
            return;
        }
        let this = self.clone();
        self.app.request(
            |router| async move { router.outside_names().await },
            move |app, names| {
                let known = match names {
                    Ok(names) if names.is_empty() => {
                        this.stack.set_visible_child_name("unreachable");
                        false
                    }
                    Ok(names) => {
                        this.reachable.set_subtitle(&names.join(", "));
                        this.reachable.add_prefix(
                            &gtk::Image::builder()
                                .icon_name("object-select-symbolic")
                                .css_classes(["success"])
                                .build(),
                        );
                        this.stack.set_visible_child_name("steps");
                        this.names.replace(names.clone());
                        app.state.borrow_mut().outside = names;
                        app.refresh_network();
                        true
                    }
                    Err(e) => {
                        this.reachable.set_subtitle(&text::error(&e));
                        false
                    }
                };
                if !known {
                    glib::timeout_add_local_once(AGAIN, move || this.check());
                }
            },
        );
    }

    fn watch(self: &Rc<Self>) -> Option<gio::FileMonitor> {
        let folder = self.folder.clone()?;
        let monitor = gio::File::for_path(&folder)
            .monitor_directory(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE)
            .ok()?;
        let this = Rc::downgrade(self);
        monitor.connect_changed(move |_, _, _, _| {
            let Some(this) = this.upgrade().filter(|t| !t.closed.get()) else {
                return;
            };
            // Only while the first page waits for it.
            if this.navigation.navigation_stack().n_items() == 1
                && let Some(found) = look(&folder, this.since.get())
            {
                this.since.set(found.written + Duration::from_millis(1));
                this.show(found);
            }
        });
        Some(monitor)
    }

    fn choose(self: &Rc<Self>) {
        let chooser = gtk::FileDialog::builder()
            .title(t("File From the Router"))
            .build();
        if let Some(folder) = &self.folder {
            chooser.set_initial_folder(Some(&gio::File::for_path(folder)));
        }
        let this = self.clone();
        chooser.open(
            self.app.window().as_ref(),
            gio::Cancellable::NONE,
            move |file| {
                let Some(path) = file.ok().and_then(|f| f.path()) else {
                    return;
                };
                match read(&path) {
                    Some(found) => this.show(found),
                    None => this.complain(&t("This is not a WireGuard file from the router")),
                }
            },
        );
    }

    fn complain(&self, text: &str) {
        self.toasts.dismiss_all();
        self.toasts.add_toast(adw::Toast::new(text));
    }

    /// The second page: the file is there.
    fn show(self: &Rc<Self>, found: Found) {
        let name = found
            .path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let written = DateTime::<Local>::from(found.written).naive_local();
        let fits = found.config.leads_to(&self.names.borrow());
        let mut about = format!("{name}, {}.", rows::when(written));
        if fits {
            about = format!("{about} {}", t("It belongs to your router."));
        }
        let content = adw::PreferencesPage::new();
        content.add(&hero("folder-download-symbolic", &t("File Found"), &about));
        if !fits && !self.names.borrow().is_empty() {
            let group = adw::PreferencesGroup::new();
            let row = adw::ActionRow::builder()
                .title(t("Leads to another address"))
                .subtitle(&found.config.endpoint)
                .use_markup(false)
                .build();
            row.add_prefix(
                &gtk::Image::builder()
                    .icon_name("dialog-warning-symbolic")
                    .css_classes(["warning"])
                    .build(),
            );
            group.add(&row);
            content.add(&group);
        }

        let title = adw::EntryRow::builder()
            .title(t("Name in the System"))
            .text(t("My Home"))
            .activates_default(true)
            .build();
        let group = adw::PreferencesGroup::new();
        group.add(&title);
        content.add(&group);

        let scope = adw::PreferencesGroup::builder()
            .title(t("What Goes Through It"))
            .build();
        let home = gtk::CheckButton::builder()
            .valign(gtk::Align::Center)
            .build();
        let all = gtk::CheckButton::builder()
            .valign(gtk::Align::Center)
            .group(&home)
            .build();
        for (check, title, everything) in [
            (&home, t("Only the home network"), false),
            (&all, t("Everything"), true),
        ] {
            let row = adw::ActionRow::builder()
                .title(title)
                .subtitle(scope_details(everything))
                .activatable_widget(check)
                .build();
            row.add_prefix(check);
            scope.add(&row);
        }
        // Some files know no home network of their own.
        let has_home = found.config.home().next().is_some();
        home.set_active(has_home);
        all.set_active(!has_home);
        home.set_sensitive(has_home);
        content.add(&scope);

        let delete = adw::SwitchRow::builder()
            .title(t("Delete the File Afterwards"))
            .subtitle(t("Who has it gets into your home network"))
            .active(true)
            .build();
        let group = adw::PreferencesGroup::new();
        group.add(&delete);
        content.add(&group);

        let (_, save) = rows::cancel_and(&t("Set Up"));
        title
            .bind_property("text", &save, "sensitive")
            .transform_to(|_, text: &str| Some(!text.trim().is_empty()))
            .sync_create()
            .build();
        let header = adw::HeaderBar::builder()
            .show_start_title_buttons(false)
            .show_end_title_buttons(false)
            .build();
        header.pack_end(&save);
        let found = Rc::new(found);
        save.connect_clicked({
            let this = Rc::downgrade(self);
            let page = content.clone();
            move |save| {
                let Some(this) = this.upgrade() else {
                    return;
                };
                let (save, page, found) = (save.clone(), page.clone(), found.clone());
                let name = title.text().trim().to_owned();
                let (all, delete) = (all.is_active(), delete.is_active());
                save.set_sensitive(false);
                page.set_sensitive(false);
                glib::spawn_future_local(async move {
                    if let Err(e) = this.finish(&found, &name, all, delete).await {
                        this.complain(&e);
                        save.set_sensitive(true);
                        page.set_sensitive(true);
                    }
                });
            }
        });
        self.dialog.set_default_widget(Some(&save));
        self.navigation
            .push(&page(&t("Set Up VPN"), &header, &content));
    }

    async fn finish(
        &self,
        found: &Found,
        name: &str,
        all: bool,
        delete: bool,
    ) -> Result<(), String> {
        let user = glib::user_name();
        let id = nm::add(&found.config, name, user.to_str(), all)
            .await
            .map_err(reason)?;
        if let Err(e) = settings::set_vpn(Some(&id)) {
            // Nobody would find it again.
            let _ = nm::remove(&id).await;
            return Err(e);
        }
        load(&self.app);
        self.dialog.close();
        // Not into the trash, the key would stay there.
        let kept = delete && std::fs::remove_file(&found.path).is_err();
        self.app.toast(&if kept {
            t("VPN is set up, but the file could not be deleted")
        } else {
            t("VPN is set up")
        });
        Ok(())
    }
}

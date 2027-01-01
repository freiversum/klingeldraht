//! Faxes: the list of received and sent ones, and a page to read one.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, gio, glib};
use klingeldraht_core::calls::Call;
use klingeldraht_core::faxes::{self, Archive, Sent};
use klingeldraht_fax::document::{self, Unreadable};
use klingeldraht_fax::{Failure, Progress};

use crate::app::{App, spawn};
use crate::duo::{self, Duo};
use crate::pane::Pane;
use crate::rows;
use crate::text::{self, fill, t};

/// A fax that is being sent.
pub struct Job {
    /// Name or number of the receiver.
    pub to: String,
    pub pages: u32,
    pub step: Progress,
}

impl Job {
    pub fn state(&self) -> String {
        match self.step {
            Progress::Dialling => t("Dialing…"),
            Progress::Connected => t("Connecting…"),
            Progress::Page { page, .. } => self.page(page),
            Progress::Pages(sent) => self.page((sent + 1).min(self.pages)),
        }
    }

    fn page(&self, page: u32) -> String {
        fill(
            &fill(&t("Page {} of {}"), &page.to_string()),
            &self.pages.to_string(),
        )
    }

    pub fn fraction(&self) -> f64 {
        /// Calling and finding a common speed take their time, too.
        const START: f64 = 0.05;
        let sent = match self.step {
            Progress::Dialling => return 0.0,
            Progress::Connected => 0.0,
            Progress::Page { page, percent } => f64::from(page - 1) + f64::from(percent) / 100.0,
            Progress::Pages(sent) => f64::from(sent),
        };
        START + (1.0 - START) * (sent / f64::from(self.pages.max(1))).min(1.0)
    }
}

pub fn who(call: &Call) -> String {
    call.name
        .clone()
        .or_else(|| call.number.clone())
        .unwrap_or_else(|| t("Withheld number"))
}

pub fn receiver(sent: &Sent) -> String {
    sent.name.clone().unwrap_or_else(|| sent.number.clone())
}

pub fn failure(failure: &Failure) -> String {
    match failure {
        Failure::NoCapi => t(
            "The router takes no faxes from this computer. Dial #96*3* on a phone at the router to allow it.",
        ),
        Failure::Busy => t("Busy"),
        Failure::NoAnswer => t("No answer"),
        Failure::WrongNumber => t("The number is not in use"),
        Failure::NoFax => t("No fax machine answers"),
        Failure::Cancelled => t("Cancelled"),
        Failure::Transfer(_) => t("The transfer broke off"),
        Failure::Refused(_) | Failure::Disconnected(_) => t("The call was cut off"),
        Failure::File(_) => t("The document cannot be read"),
    }
}

pub fn unreadable(error: &Unreadable) -> String {
    match error {
        Unreadable::NoGhostscript => t("Ghostscript is missing, faxes need it"),
        Unreadable::Document(e) => {
            eprintln!("klingeldraht: document: {e}");
            t("The document cannot be read")
        }
    }
}

pub fn pages(count: u32) -> String {
    fill(
        &gettextrs::ngettext("{} page", "{} pages", count),
        &count.to_string(),
    )
}

pub struct Faxes {
    pub duo: Rc<Duo>,
    content: adw::PreferencesPage,
    job: adw::PreferencesGroup,
    job_row: adw::ActionRow,
    bar: gtk::ProgressBar,
    groups: RefCell<Vec<adw::PreferencesGroup>>,
    pane: Pane,
    /// Before, the list is not known.
    known: Cell<bool>,
}

impl Faxes {
    pub fn new() -> Self {
        let header = adw::HeaderBar::new();
        header.pack_start(
            &gtk::Button::builder()
                .icon_name("document-send-symbolic")
                .tooltip_text(t("Send Fax…"))
                .action_name("app.new-fax")
                .build(),
        );
        let menu = gio::Menu::new();
        menu.append(Some(&t("Delete Received…")), Some("app.delete-received"));
        menu.append(Some(&t("Delete Sent…")), Some("app.delete-sent"));
        let section = gio::Menu::new();
        section.append(Some(&t("Delete All Faxes…")), Some("app.delete-faxes"));
        menu.append_section(None, &section);
        header.pack_end(&rows::page_menu(&menu));
        let content = adw::PreferencesPage::new();
        let job = adw::PreferencesGroup::builder().visible(false).build();
        let job_row = adw::ActionRow::builder().use_markup(false).build();
        job_row.add_prefix(&gtk::Image::from_icon_name("document-send-symbolic"));
        let bar = gtk::ProgressBar::builder()
            .valign(gtk::Align::Center)
            .width_request(80)
            .build();
        job_row.add_suffix(&bar);
        job_row.add_suffix(
            &gtk::Button::builder()
                .icon_name("process-stop-symbolic")
                .tooltip_text(t("Cancel"))
                .valign(gtk::Align::Center)
                .css_classes(["flat"])
                .action_name("app.cancel-fax")
                .build(),
        );
        job.add(&job_row);
        content.add(&job);

        let view = adw::ToolbarView::new();
        view.add_top_bar(&header);
        let pane = Pane::new(&content);
        view.set_content(Some(&pane.view));
        pane.loading();
        let duo = Duo::new(&t("Fax"), &view, "printer-symbolic", &t("No Fax Selected"));
        Self {
            duo,
            content,
            job,
            job_row,
            bar,
            groups: RefCell::default(),
            pane,
            known: Cell::default(),
        }
    }

    fn choose(&self) {
        if self.job.is_visible() || !self.groups.borrow().is_empty() {
            self.pane.content();
        } else if self.known.get() {
            self.pane.empty(
                "printer-symbolic",
                &t("No Faxes"),
                &t("Received and sent faxes appear here"),
                Some(
                    &gtk::Button::builder()
                        .label(t("Send Fax…"))
                        .action_name("app.new-fax")
                        .build(),
                ),
            );
        }
    }

    pub fn update_job(&self, job: Option<&Job>) {
        self.job.set_visible(job.is_some());
        if let Some(job) = job {
            self.job_row.set_title(&fill(&t("To {}"), &job.to));
            self.job_row.set_subtitle(&job.state());
            self.bar.set_fraction(job.fraction());
        }
        self.choose();
    }

    fn show(&self, groups: Vec<adw::PreferencesGroup>) {
        self.duo.refill(|| {
            rows::clear(&self.content, self.groups.take());
            for group in &groups {
                self.content.add(group);
            }
        });
        self.groups.replace(groups);
    }

    pub fn update(&self, calls: Option<&[Call]>, archive: &Archive) {
        let Some(calls) = calls else {
            return;
        };
        let received: Vec<_> = calls.iter().filter(|c| faxes::is_received(c)).collect();
        let mut groups = Vec::new();
        if archive.not_kept(calls).is_some() {
            let hint = adw::ActionRow::builder()
                .title(t("The router did not keep the last fax"))
                .subtitle(t(
                    "Let its fax function store them internally. The next fax shows if it works.",
                ))
                .build();
            hint.add_prefix(&gtk::Image::from_icon_name("dialog-information-symbolic"));
            hint.add_suffix(
                &gtk::Button::builder()
                    .icon_name("window-close-symbolic")
                    .tooltip_text(t("Close Hint"))
                    .valign(gtk::Align::Center)
                    .css_classes(["flat", "circular"])
                    .action_name("app.close-fax-hint")
                    .build(),
            );
            let group = list("", vec![hint]);
            // Below, a narrow window has no room for both.
            group.add(
                &adw::ButtonRow::builder()
                    .title(t("Open Router"))
                    .end_icon_name("adw-external-link-symbolic")
                    .action_name("app.open-router")
                    .action_target(&"fax/settings".to_variant())
                    .build(),
            );
            groups.push(group);
        }
        let list_received: Vec<_> = received
            .iter()
            .map(|c| received_row(c, archive.is_new(c)))
            .collect();
        if !list_received.is_empty() {
            groups.push(list(&t("Received"), list_received));
        }

        let mut sent: Vec<_> = archive
            .sent()
            .iter()
            .map(|s| (Some(s.date), sent_row(s)))
            .chain(
                archive
                    .sent_elsewhere(calls)
                    .into_iter()
                    .map(|c| (c.date, elsewhere_row(c))),
            )
            .collect();
        sent.sort_by_key(|(date, _)| std::cmp::Reverse(*date));
        if !sent.is_empty() {
            let sent = sent.into_iter().map(|(_, row)| row).collect();
            groups.push(list(&t("Sent"), sent));
        }
        self.show(groups);
        self.known.set(true);
        self.choose();
    }
}

fn list(title: &str, rows: Vec<adw::ActionRow>) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder().title(title).build();
    for row in &rows {
        group.add(row);
    }
    group
}

fn row(icon: &str, title: &str, details: &[String]) -> adw::ActionRow {
    let row = adw::ActionRow::builder()
        .title(title)
        .subtitle(rows::join(details))
        .use_markup(false)
        .build();
    row.add_prefix(&gtk::Image::from_icon_name(icon));
    row
}

/// Finds the row of a fax again.
fn key(action: &str, id: u32) -> String {
    format!("{action} {id}")
}

fn open(row: &adw::ActionRow, action: &str, id: u32) {
    duo::set_key(row, &key(action, id));
    row.add_suffix(&duo::arrow());
    row.set_activatable(true);
    row.set_action_name(Some(action));
    row.set_action_target_value(Some(&id.to_variant()));
}

fn received_row(call: &Call, new: bool) -> adw::ActionRow {
    let mut details: Vec<_> = call.date.map(rows::when).into_iter().collect();
    if call.name.is_some() {
        details.extend(call.number.clone());
    }
    if call.path.is_none() {
        details.push(t("not kept"));
    }
    let icon = if new {
        "mail-unread-symbolic"
    } else {
        "printer-symbolic"
    };
    let row = row(icon, &who(call), &details);
    if new {
        row.add_css_class(duo::UNREAD);
        row.add_suffix(
            &gtk::Label::builder()
                .label(t("New"))
                .css_classes(["accent", "heading"])
                .build(),
        );
    }
    add_menu(&row, &delete_item(call));
    if call.path.is_some() {
        open(&row, "app.open-fax", call.id);
    } else {
        leave_room(&row);
    }
    row
}

/// Nothing to open, but the menus stand in one line.
fn leave_room(row: &adw::ActionRow) {
    let arrow = duo::arrow();
    arrow.set_opacity(0.0);
    row.add_suffix(&arrow);
}

fn add_menu(row: &adw::ActionRow, item: &gio::MenuItem) {
    let menu = gio::Menu::new();
    menu.append_item(item);
    row.add_suffix(&rows::menu_button(&menu));
}

/// For one the router has. Nothing is lost, so nobody is asked.
fn delete_item(call: &Call) -> gio::MenuItem {
    let target = rows::call_target(call);
    rows::item(&t("Delete"), "app.delete-received-fax", &target)
}

fn sent_row(sent: &Sent) -> adw::ActionRow {
    let mut details = vec![rows::when(sent.date), pages(sent.pages)];
    details.push(sent.failure.clone().unwrap_or_else(|| t("Delivered")));
    let icon = if sent.failure.is_some() {
        "dialog-warning-symbolic"
    } else {
        "object-select-symbolic"
    };
    let row = row(icon, &receiver(sent), &details);
    if sent.failure.is_some() {
        row.add_suffix(
            &gtk::Button::builder()
                .label(t("Send Again…"))
                .valign(gtk::Align::Center)
                .action_name("app.resend-fax")
                .action_target(&sent.id.to_variant())
                .build(),
        );
    }
    let id = sent.id.to_variant();
    add_menu(&row, &rows::item(&t("Delete…"), "app.delete-fax", &id));
    open(&row, "app.open-sent-fax", sent.id);
    row
}

fn elsewhere_row(call: &Call) -> adw::ActionRow {
    let mut details: Vec<_> = call.date.map(rows::when).into_iter().collect();
    if call.name.is_some() {
        details.extend(call.number.clone());
    }
    let row = row("document-send-symbolic", &who(call), &details);
    add_menu(&row, &delete_item(call));
    if call.path.is_some() {
        open(&row, "app.open-fax", call.id);
    } else {
        leave_room(&row);
    }
    row
}

/// A file in a folder from [`scratch`], which goes with it.
struct Document(PathBuf);

impl Drop for Document {
    fn drop(&mut self) {
        if let Some(folder) = self.0.parent() {
            let _ = std::fs::remove_dir_all(folder);
        }
    }
}

/// A page that shows a document. It starts out empty.
pub struct Reader {
    pub page: adw::NavigationPage,
    stack: gtk::Stack,
    pages: gtk::Box,
    error: adw::StatusPage,
    save: gtk::Button,
    file: Rc<RefCell<Option<Document>>>,
    shown: Cell<bool>,
}

/// Where documents lie while they are shown or prepared.
pub fn scratch(name: &str) -> std::io::Result<PathBuf> {
    static COUNT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let count = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let folder = glib::user_cache_dir().join(format!(
        "klingeldraht/{name}-{}-{count}",
        std::process::id()
    ));
    std::fs::create_dir_all(&folder)?;
    Ok(folder)
}

/// A crash may have left documents behind.
pub fn clear_scratch() {
    let folder = glib::user_cache_dir().join("klingeldraht");
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        if entry.file_name() != crate::app::CACHE {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

impl Reader {
    /// `name` is what the file is called when it is saved.
    pub fn new(
        app: &Rc<App>,
        title: &str,
        details: &str,
        name: &str,
        menu: &gio::Menu,
    ) -> Rc<Self> {
        let save = gtk::Button::builder()
            .icon_name("document-save-symbolic")
            .tooltip_text(t("Save…"))
            .sensitive(false)
            .build();
        let open = gio::Menu::new();
        open.append(Some(&t("Open With…")), Some("fax.open"));
        menu.append_section(None, &open);
        let header = adw::HeaderBar::new();
        header.pack_end(&rows::menu_button(menu));
        header.pack_end(&save);
        header.set_title_widget(Some(&adw::WindowTitle::new(title, details)));

        let pages = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .margin_top(12)
            .margin_bottom(24)
            .margin_start(12)
            .margin_end(12)
            .build();
        let scroll = gtk::ScrolledWindow::builder()
            .child(
                &adw::Clamp::builder()
                    .maximum_size(680)
                    .child(&pages)
                    .build(),
            )
            .build();
        let error = adw::StatusPage::builder()
            .icon_name("dialog-warning-symbolic")
            .build();
        let stack = gtk::Stack::new();
        stack.add_named(&adw::Spinner::new(), Some("wait"));
        stack.add_named(&scroll, Some("pages"));
        stack.add_named(&error, Some("error"));
        let view = adw::ToolbarView::new();
        view.add_top_bar(&header);
        view.set_content(Some(&stack));
        let page = adw::NavigationPage::new(&view, title);
        let file = Rc::<RefCell<Option<Document>>>::default();

        let actions = gio::SimpleActionGroup::new();
        let action = gio::SimpleAction::new("open", None);
        action.set_enabled(false);
        actions.add_action(&action);
        view.insert_action_group("fax", Some(&actions));
        save.bind_property("sensitive", &action, "enabled").build();
        action.connect_activate({
            let (file, app) = (file.clone(), app.clone());
            move |_, _| {
                if let Some(file) = &*file.borrow() {
                    let launcher = gtk::FileLauncher::new(Some(&gio::File::for_path(&file.0)));
                    launcher.set_always_ask(true);
                    launcher.launch(app.window().as_ref(), gio::Cancellable::NONE, |_| {});
                }
            }
        });
        save.connect_clicked({
            let (file, app, name) = (file.clone(), app.clone(), name.to_owned());
            move |_| {
                if let Some(file) = &*file.borrow() {
                    save_as(&app, file.0.clone(), &name);
                }
            }
        });
        Rc::new(Self {
            page,
            stack,
            pages,
            error,
            save,
            file,
            shown: Cell::new(false),
        })
    }

    pub fn fail(&self, text: &str) {
        self.page.set_tag(Some(duo::FAILED));
        self.error.set_title(text);
        self.stack.set_visible_child_name("error");
    }

    /// Whether the document can be read, once that is known.
    pub fn shown(&self) -> bool {
        self.shown.get()
    }

    /// Shows this document; `file` lies in a folder of its own from
    /// [`scratch`] that goes with the page.
    pub async fn load(&self, file: PathBuf) {
        self.file.replace(Some(Document(file.clone())));
        // Saving works even if it cannot be shown.
        self.save.set_sensitive(true);
        let folder = file.parent().expect("a folder").to_owned();
        let pictures = spawn(async move { document::pictures(&file, &folder).await })
            .await
            .expect("no panic");
        let pictures = match pictures {
            Ok(pictures) => pictures,
            Err(e) => return self.fail(&unreadable(&e)),
        };
        let count = pictures.len();
        for (i, picture) in pictures.iter().enumerate() {
            let Ok(texture) = gdk::Texture::from_filename(picture) else {
                continue;
            };
            let number = fill(
                &fill(&t("Page {} of {}"), &(i + 1).to_string()),
                &count.to_string(),
            );
            let view = gtk::Picture::builder()
                .paintable(&texture)
                .css_classes(["card"])
                .overflow(gtk::Overflow::Hidden)
                .build();
            view.update_property(&[gtk::accessible::Property::Label(&number)]);
            self.pages.append(&view);
            if count > 1 {
                self.pages.append(
                    &gtk::Label::builder()
                        .label(&number)
                        .css_classes(["dimmed", "caption"])
                        .margin_bottom(12)
                        .build(),
                );
            }
        }
        self.stack.set_visible_child_name("pages");
        self.shown.set(true);
    }
}

fn save_as(app: &Rc<App>, file: PathBuf, name: &str) {
    let dialog = gtk::FileDialog::builder().initial_name(name).build();
    let app = app.clone();
    dialog.save(app.window().as_ref(), gio::Cancellable::NONE, {
        let app = app.clone();
        move |target| {
            let Ok(target) = target else {
                return;
            };
            let app = app.clone();
            gio::File::for_path(file).copy_async(
                &target,
                gio::FileCopyFlags::OVERWRITE,
                glib::Priority::DEFAULT,
                gio::Cancellable::NONE,
                None,
                move |result| match result {
                    Ok(()) => app.toast(&t("Fax saved")),
                    Err(e) => app.toast(&fill(&t("Not saved: {}"), e.message())),
                },
            );
        }
    });
}

/// `Fax 2026-12-28 Praxis Dr. Lindner.pdf`
pub fn file_name(date: Option<chrono::NaiveDateTime>, who: &str) -> String {
    let date = date
        .map(|d| d.format(" %F").to_string())
        .unwrap_or_default();
    format!("Fax{date} {}.pdf", who.replace(['/', '\0'], "-"))
}

/// Opens a received fax: fetches it from the router and marks it as seen.
pub fn read(app: &Rc<App>, call: Call) {
    let key = key("app.open-fax", call.id);
    if app.shows_fax(&key) {
        // Marked as new, and now read again.
        app.mark_fax(&call, false);
        return;
    }
    let who = who(&call);
    let details: Vec<_> = call.date.map(rows::when).into_iter().collect();
    let menu = gio::Menu::new();
    if let Some(number) = &call.number {
        let section = gio::Menu::new();
        section.append_item(&rows::item(
            &t("Call Back"),
            "app.dial",
            &(number.as_str(), who.as_str()).to_variant(),
        ));
        section.append_item(&rows::item(
            &t("Copy Number"),
            "app.copy-number",
            &number.to_variant(),
        ));
        menu.append_section(None, &section);
    }
    if faxes::is_received(&call) {
        let section = gio::Menu::new();
        section.append_item(&rows::item(
            &t("Mark as New"),
            "app.unread-fax",
            &call.id.to_variant(),
        ));
        menu.append_section(None, &section);
    }
    let section = gio::Menu::new();
    section.append_item(&delete_item(&call));
    menu.append_section(None, &section);
    let name = file_name(call.date, &who);
    let reader = Reader::new(app, &who, &rows::join(&details), &name, &menu);
    app.show_fax(&key, &reader.page);
    let wanted = call.clone();
    app.request(
        move |router| async move { router.fax(&wanted).await },
        move |app, result| {
            let file = result.map_err(|e| text::error(&e)).and_then(|content| {
                let write = || {
                    let file = scratch("fax")?.join("fax.pdf");
                    std::fs::write(&file, content)?;
                    Ok(file)
                };
                write().map_err(|e: std::io::Error| e.to_string())
            });
            match file {
                Err(e) => reader.fail(&e),
                Ok(file) => {
                    let app = app.clone();
                    glib::spawn_future_local(async move {
                        reader.load(file).await;
                        if reader.shown() {
                            app.mark_fax(&call, false);
                        }
                    });
                }
            }
        },
    );
}

/// Opens a fax that was sent from here.
pub fn read_sent(app: &Rc<App>, sent: &Sent, document: PathBuf) {
    let key = key("app.open-sent-fax", sent.id);
    if app.shows_fax(&key) {
        return;
    }
    let details = [
        rows::when(sent.date),
        sent.failure.clone().unwrap_or_else(|| t("Delivered")),
    ];
    let menu = gio::Menu::new();
    let section = gio::Menu::new();
    let id = sent.id.to_variant();
    section.append_item(&rows::item(&t("Send Again…"), "app.resend-fax", &id));
    section.append_item(&rows::item(&t("Delete…"), "app.delete-fax", &id));
    menu.append_section(None, &section);
    let who = receiver(sent);
    let name = file_name(Some(sent.date), &who);
    let reader = Reader::new(app, &who, &rows::join(&details), &name, &menu);
    app.show_fax(&key, &reader.page);
    let copy = || {
        let file = scratch("fax")?.join("fax.pdf");
        std::fs::copy(document, &file)?;
        Ok::<_, std::io::Error>(file)
    };
    match copy() {
        Ok(file) => drop(glib::spawn_future_local(
            async move { reader.load(file).await },
        )),
        Err(_) => reader.fail(&t("The document is gone")),
    }
}

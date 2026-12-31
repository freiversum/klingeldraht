//! The dialog that sends a fax: whom to, then how far it is.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, gio, glib};
use klingeldraht_core::number::Region;
use klingeldraht_core::phonebook::Contact;
use klingeldraht_fax::document;

use crate::app::{App, spawn};
use crate::fax::{self, Job};
use crate::text::{fill, t};
use crate::{rows, settings};

/// A document in a folder of its own that goes when all is done.
pub struct Draft {
    pub folder: PathBuf,
    pub document: PathBuf,
    pub title: String,
}

impl Draft {
    /// Copies the document, so later changes to it do no harm.
    pub fn new(source: &std::path::Path, title: &str) -> std::io::Result<Self> {
        let draft = Self::empty(title)?;
        std::fs::copy(source, &draft.document)?;
        Ok(draft)
    }

    pub fn from_bytes(document: &[u8], title: &str) -> std::io::Result<Self> {
        let draft = Self::empty(title)?;
        std::fs::write(&draft.document, document)?;
        Ok(draft)
    }

    fn empty(title: &str) -> std::io::Result<Self> {
        let folder = fax::scratch("send")?;
        Ok(Self {
            document: folder.join("document.pdf"),
            folder,
            title: title.to_owned(),
        })
    }
}

impl Drop for Draft {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

/// All that is needed to send.
pub struct Order {
    pub draft: Rc<Draft>,
    pub file: PathBuf,
    pub pages: u32,
    pub number: String,
    pub name: Option<String>,
    pub line: String,
    pub sender: String,
    pub fine: bool,
}

/// What a number looks like for the router: no spaces or brackets.
pub fn dialled(number: &str) -> Option<String> {
    let number = number.trim();
    // "+49 (0)30": the zero is only for calls within the country.
    let number = if number.starts_with('+') || number.starts_with("00") {
        number.replace("(0)", "")
    } else {
        number.to_owned()
    };
    let mut out = String::new();
    for (i, c) in number.chars().enumerate() {
        match c {
            '+' if i == 0 => out.push_str("00"),
            '0'..='9' | '*' | '#' => out.push(c),
            ' ' | '\u{a0}' | '-' | '–' | '/' | '(' | ')' | '.' => {}
            _ => return None,
        }
    }
    (out.len() >= 2).then_some(out)
}

/// The own number in full, for the top of the page.
pub fn ident(line: &str, region: &Region) -> String {
    match region
        .normalize(line)
        .as_deref()
        .map(|n| n.trim_start_matches("00"))
    {
        Some(number) => format!("+{number}"),
        None => line.to_owned(),
    }
}

/// Shows what becomes of the fax while the dialog is open.
pub enum News<'a> {
    Step(&'a Job),
    /// With the reason if it failed.
    End(Option<&'a str>),
}

struct Compose {
    dialog: adw::Dialog,
    stack: gtk::Stack,
    send: gtk::Button,
    cancel: gtk::Button,
    preview: gtk::Picture,
    busy: gtk::Stack,
    about: gtk::Label,
    to: adw::EntryRow,
    from: adw::ComboRow,
    sender: adw::EntryRow,
    fine: adw::SwitchRow,
    draft: Rc<Draft>,
    lines: Vec<String>,
    contacts: Vec<Contact>,
    test: bool,
    /// The pages as they will arrive, and how many.
    ready: RefCell<Option<(PathBuf, u32)>>,
    /// Counts up, so an old answer can be told apart.
    turn: Cell<u32>,
    progress: adw::StatusPage,
    bar: gtk::ProgressBar,
    stop: gtk::Button,
}

pub struct Preset {
    pub number: String,
    pub line: Option<String>,
    /// To oneself: the choices are not for the next fax.
    pub test: bool,
}

pub fn open(app: &Rc<App>, draft: Draft, preset: Option<Preset>) {
    let (lines, contacts) = {
        let state = app.state.borrow();
        let data = state.data.as_ref();
        (
            data.map(|d| d.numbers.clone()).unwrap_or_default(),
            data.map(|d| d.contacts.clone()).unwrap_or_default(),
        )
    };
    let saved = settings::fax();

    let cancel = gtk::Button::with_label(&t("Cancel"));
    let send = gtk::Button::builder()
        .label(t("Send"))
        .css_classes(["suggested-action"])
        .sensitive(false)
        .build();
    let header = adw::HeaderBar::builder()
        .show_start_title_buttons(false)
        .show_end_title_buttons(false)
        .build();
    header.pack_start(&cancel);
    header.pack_end(&send);

    let preview = gtk::Picture::builder()
        .width_request(127)
        .height_request(180)
        .content_fit(gtk::ContentFit::Fill)
        .can_shrink(true)
        .css_classes(["card"])
        .overflow(gtk::Overflow::Hidden)
        .build();
    preview.update_property(&[gtk::accessible::Property::Label(&t("First page"))]);
    let busy = gtk::Stack::builder().halign(gtk::Align::Center).build();
    busy.add_named(
        &adw::Spinner::builder()
            .width_request(32)
            .height_request(32)
            .valign(gtk::Align::Center)
            .build(),
        Some("wait"),
    );
    busy.add_named(&preview, Some("page"));
    busy.set_visible_child_name("wait");
    let about = gtk::Label::builder()
        .css_classes(["dim-label"])
        .label(&draft.title)
        .ellipsize(gtk::pango::EllipsizeMode::Middle)
        .margin_top(12)
        .build();
    let top = gtk::Box::new(gtk::Orientation::Vertical, 0);
    top.append(&busy);
    top.append(&about);
    let first = adw::PreferencesGroup::new();
    first.add(&top);

    let to = adw::EntryRow::builder()
        .title(t("To"))
        .input_purpose(gtk::InputPurpose::Phone)
        .build();
    let from = adw::ComboRow::builder()
        .title(t("From"))
        .use_subtitle(true)
        .model(&gtk::StringList::new(
            &lines.iter().map(String::as_str).collect::<Vec<_>>(),
        ))
        .visible(lines.len() > 1)
        .build();
    let line = preset
        .as_ref()
        .and_then(|p| p.line.clone())
        .unwrap_or(saved.line);
    if let Some(at) = lines.iter().position(|l| *l == line) {
        from.set_selected(at as u32);
    }
    let sender = adw::EntryRow::builder()
        .title(t("Sender Name"))
        .text(&saved.sender)
        .build();
    let test = preset.as_ref().is_some_and(|p| p.test);
    let people = adw::PreferencesGroup::new();
    if test {
        people.set_description(Some(&t(
            "The fax leaves on one of your numbers and comes back on the other. It is a normal phone call and may cost money.",
        )));
    }
    people.add(&to);
    people.add(&from);
    people.add(&sender);
    let fine = adw::SwitchRow::builder()
        .title(t("Fine Resolution"))
        .subtitle(t("Easier to read, takes longer"))
        .active(!saved.coarse)
        .build();
    let quality = adw::PreferencesGroup::new();
    quality.add(&fine);
    let page = adw::PreferencesPage::new();
    for group in [&first, &people, &quality] {
        page.add(group);
    }
    let form = adw::ToolbarView::new();
    form.add_top_bar(&header);
    form.set_content(Some(&page));

    let bar = gtk::ProgressBar::new();
    let stop = gtk::Button::builder()
        .label(t("Cancel"))
        .halign(gtk::Align::Center)
        .css_classes(["pill"])
        .build();
    let below = gtk::Box::new(gtk::Orientation::Vertical, 24);
    below.append(&bar);
    below.append(&stop);
    let progress = adw::StatusPage::builder()
        .icon_name("document-send-symbolic")
        .child(
            &adw::Clamp::builder()
                .maximum_size(300)
                .child(&below)
                .build(),
        )
        .build();
    let running = adw::ToolbarView::new();
    running.add_top_bar(&adw::HeaderBar::new());
    running.set_content(Some(&progress));

    let stack = gtk::Stack::new();
    stack.add_named(&form, Some("form"));
    stack.add_named(&running, Some("progress"));
    let dialog = adw::Dialog::builder()
        .title(if test {
            t("Send Test Fax")
        } else {
            t("Send Fax")
        })
        .content_width(420)
        .content_height(640)
        .child(&stack)
        .build();
    dialog.set_default_widget(Some(&send));

    let this = Rc::new(Compose {
        dialog,
        stack,
        send,
        cancel,
        preview,
        busy,
        about,
        to,
        from,
        sender,
        fine,
        draft: Rc::new(draft),
        lines,
        contacts,
        test,
        ready: RefCell::default(),
        turn: Cell::default(),
        progress,
        bar,
        stop,
    });
    this.connect(app);
    if let Some(preset) = preset {
        this.to.set_text(&preset.number);
    }
    this.prepare();
    app.present(&this.dialog);
    if !test {
        this.to.grab_focus();
    }
}

impl Compose {
    fn connect(self: &Rc<Self>, app: &Rc<App>) {
        self.to.add_suffix(&self.picker());
        self.to.connect_changed({
            let this = Rc::downgrade(self);
            move |_| {
                if let Some(this) = this.upgrade() {
                    this.check();
                }
            }
        });
        self.fine.connect_active_notify({
            let this = Rc::downgrade(self);
            move |_| {
                if let Some(this) = this.upgrade() {
                    this.prepare();
                }
            }
        });
        self.cancel.connect_clicked({
            let dialog = self.dialog.downgrade();
            move |_| {
                if let Some(dialog) = dialog.upgrade() {
                    dialog.close();
                }
            }
        });
        self.send.connect_clicked({
            // The button holds the dialog together until it closes.
            let (this, app) = (self.clone(), app.clone());
            move |_| this.start(&app)
        });
        self.stop.connect_clicked({
            let (app, dialog) = (app.clone(), self.dialog.downgrade());
            move |_| {
                if app.fax_running() {
                    app.cancel_fax();
                } else if let Some(dialog) = dialog.upgrade() {
                    dialog.close();
                }
            }
        });
        self.dialog.connect_closed({
            let (app, this) = (app.clone(), RefCell::new(Some(self.clone())));
            move |_| {
                app.watch_fax(None);
                // Breaks the circle through the button.
                if let Some(this) = this.take() {
                    this.stack
                        .remove(&this.stack.first_child().expect("a page"));
                }
            }
        });
    }

    /// Contacts to pick from, fax numbers first.
    fn picker(self: &Rc<Self>) -> gtk::MenuButton {
        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["navigation-sidebar"])
            .build();
        let mut entries: Vec<(bool, &Contact, &str)> = self
            .contacts
            .iter()
            .flat_map(|c| c.numbers.iter().map(move |n| (c, n)))
            .filter(|(_, n)| n.kind != "intern")
            .map(|(c, n)| (!n.kind.starts_with("fax"), c, n.number.as_str()))
            .collect();
        entries.sort_by_cached_key(|(other, c, _)| {
            (
                *other,
                glib::FilenameCollationKey::from(c.name.to_lowercase()),
            )
        });
        let numbers: Vec<String> = entries.iter().map(|e| e.2.to_owned()).collect();
        let names: Vec<String> = entries.iter().map(|e| e.1.name.clone()).collect();
        for (_, contact, number) in &entries {
            let entry = gtk::Box::builder()
                .orientation(gtk::Orientation::Vertical)
                .margin_top(6)
                .margin_bottom(6)
                .build();
            for (text, class) in [(contact.name.as_str(), None), (*number, Some("dim-label"))] {
                let label = gtk::Label::builder()
                    .label(text)
                    .xalign(0.0)
                    .ellipsize(gtk::pango::EllipsizeMode::End)
                    .build();
                if let Some(class) = class {
                    label.add_css_class(class);
                    label.add_css_class("caption");
                }
                entry.append(&label);
            }
            list.append(&entry);
        }
        let search = gtk::SearchEntry::builder()
            .placeholder_text(t("Name or number"))
            .margin_top(6)
            .margin_bottom(6)
            .margin_start(6)
            .margin_end(6)
            .build();
        list.set_filter_func({
            let (search, numbers) = (search.clone(), numbers.clone());
            move |row| {
                let at = row.index() as usize;
                rows::matches(
                    &search.text(),
                    names.get(at).map(String::as_str),
                    numbers.get(at).map(String::as_str),
                )
            }
        });
        search.connect_search_changed({
            let list = list.clone();
            move |_| list.invalidate_filter()
        });
        let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
        content.append(&search);
        content.append(
            &gtk::ScrolledWindow::builder()
                .hscrollbar_policy(gtk::PolicyType::Never)
                .min_content_height(240)
                .child(&list)
                .build(),
        );
        let popover = gtk::Popover::builder()
            .child(&content)
            .width_request(260)
            .build();
        list.connect_row_activated({
            let (to, popover) = (self.to.downgrade(), popover.downgrade());
            move |_, row| {
                if let (Some(to), Some(number)) = (to.upgrade(), numbers.get(row.index() as usize))
                {
                    to.set_text(number);
                }
                if let Some(popover) = popover.upgrade() {
                    popover.popdown();
                }
            }
        });
        gtk::MenuButton::builder()
            .icon_name("x-office-address-book-symbolic")
            .tooltip_text(t("Phone Book"))
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .popover(&popover)
            .visible(!entries.is_empty())
            .build()
    }

    fn contact(&self) -> Option<String> {
        let number = dialled(&self.to.text())?;
        self.contacts
            .iter()
            .find(|c| {
                c.numbers
                    .iter()
                    .any(|n| dialled(&n.number).as_deref() == Some(&number))
            })
            .map(|c| c.name.clone())
    }

    fn check(&self) {
        let number = dialled(&self.to.text());
        self.to.set_title(&match self.contact() {
            // The title is read as markup.
            Some(name) => fill(&t("To {}"), &glib::markup_escape_text(&name)),
            None => t("To"),
        });
        self.send
            .set_sensitive(number.is_some() && self.ready.borrow().is_some());
    }

    /// Makes the pages as the other side will see them.
    fn prepare(self: &Rc<Self>) {
        let turn = self.turn.get() + 1;
        self.turn.set(turn);
        self.ready.replace(None);
        self.busy.set_visible_child_name("wait");
        self.check();
        let (document, fine) = (self.draft.document.clone(), self.fine.is_active());
        let file = self.draft.folder.join(format!("pages-{turn}.tif"));
        let this = self.clone();
        glib::spawn_future_local(async move {
            let target = file.clone();
            let result = spawn(async move { document::fax(&document, fine, &target).await })
                .await
                .expect("no panic");
            if this.turn.get() != turn {
                return;
            }
            match result {
                Ok(pages) => {
                    this.about
                        .set_label(&rows::join(&[this.draft.title.clone(), fax::pages(pages)]));
                    if let Ok(texture) = gdk::Texture::from_filename(&file) {
                        this.preview.set_paintable(Some(&texture));
                    }
                    this.busy.set_visible_child_name("page");
                    this.ready.replace(Some((file, pages)));
                }
                Err(e) => {
                    this.busy.set_visible(false);
                    this.about.set_label(&fax::unreadable(&e));
                    this.about.set_wrap(true);
                }
            }
            this.check();
        });
    }

    fn start(self: &Rc<Self>, app: &Rc<App>) {
        let (Some(number), Some((file, pages))) =
            (dialled(&self.to.text()), self.ready.borrow().clone())
        else {
            return;
        };
        let line = self
            .lines
            .get(self.from.selected() as usize)
            .cloned()
            .unwrap_or_default();
        let order = Order {
            draft: self.draft.clone(),
            file,
            pages,
            name: self.contact(),
            number,
            line,
            sender: self.sender.text().trim().to_owned(),
            fine: self.fine.is_active(),
        };
        if !self.test {
            let _ = settings::set_fax(&settings::Fax {
                line: order.line.clone(),
                sender: order.sender.clone(),
                coarse: !order.fine,
                ..settings::fax()
            });
        }
        let this = Rc::downgrade(self);
        app.watch_fax(Some(Box::new(move |news| {
            if let Some(this) = this.upgrade() {
                this.news(&news);
            }
        })));
        self.stack.set_visible_child_name("progress");
        app.send_fax(order);
    }

    fn news(&self, news: &News) {
        match news {
            News::Step(job) => {
                self.progress.set_title(&job.state());
                self.progress.set_description(Some(&format!(
                    "{}\n\n{}",
                    fill(&t("To {}"), &glib::markup_escape_text(&job.to)),
                    t("You can close this window, Klingeldraht reports how it went.")
                )));
                self.bar.set_fraction(job.fraction());
            }
            News::End(failure) => {
                self.bar.set_visible(false);
                self.stop.set_label(&t("Close"));
                match failure {
                    None => {
                        self.progress.set_icon_name(Some("object-select-symbolic"));
                        self.progress.set_title(&t("Fax delivered"));
                        self.progress.set_description(None);
                    }
                    Some(reason) => {
                        self.progress.set_icon_name(Some("dialog-warning-symbolic"));
                        self.progress.set_title(&t("Fax not delivered"));
                        self.progress.set_description(Some(reason));
                    }
                }
            }
        }
    }
}

/// Asks for a document, then opens the dialog.
pub fn pick(app: &Rc<App>) {
    let filter = gtk::FileFilter::new();
    filter.set_name(Some(&t("PDF Documents")));
    filter.add_mime_type("application/pdf");
    let filters = gio::ListStore::new::<gtk::FileFilter>();
    filters.append(&filter);
    let dialog = gtk::FileDialog::builder()
        .title(t("Document to Send"))
        .filters(&filters)
        .build();
    let app = app.clone();
    dialog.open(app.window().as_ref(), gio::Cancellable::NONE, {
        let app = app.clone();
        move |file| {
            if let Some(path) = file.ok().and_then(|f| f.path()) {
                file_chosen(&app, &path);
            }
        }
    });
}

pub fn file_chosen(app: &Rc<App>, path: &std::path::Path) {
    let title = path.file_name().unwrap_or_default().to_string_lossy();
    match Draft::new(path, &title) {
        Ok(draft) => open(app, draft, None),
        Err(e) => {
            eprintln!("klingeldraht: document: {e}");
            app.toast(&t("The document cannot be read"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers() {
        for (typed, wanted) in [
            ("030 23125-014", Some("03023125014")),
            ("+49 (0)30/23125014", Some("00493023125014")),
            ("(030) 23125014", Some("03023125014")),
            ("**51", Some("**51")),
            ("", None),
            ("1", None),
            ("Praxis", None),
            ("030+4", None),
        ] {
            assert_eq!(dialled(typed).as_deref(), wanted, "{typed}");
        }
        let berlin = Region {
            country: "49".into(),
            area: "30".into(),
        };
        assert_eq!(ident("23125014", &berlin), "+493023125014");
        assert_eq!(ident("03023125014", &berlin), "+493023125014");
    }
}

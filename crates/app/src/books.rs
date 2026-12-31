//! Phone books: files with contacts, new books and deleting them.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};
use klingeldraht_core::phonebook::{Book, Contact, missing};
use klingeldraht_core::vcard;
use tokio::sync::mpsc;

use crate::app::App;
use crate::config::{self, Form};
use crate::text::{self, fill, nt, t};

/// More would be no list of contacts.
const LARGEST: u64 = 50_000_000;

pub fn books(app: &App) -> Vec<Book> {
    let state = app.state.borrow();
    let data = state.data.as_ref();
    data.map(|d| d.books.clone()).unwrap_or_default()
}

fn contacts(app: &App, book: u32) -> Vec<Contact> {
    let state = app.state.borrow();
    let contacts = state.data.as_ref().map_or(&[][..], |d| &d.contacts);
    contacts
        .iter()
        .filter(|c| c.book == Some(book))
        .cloned()
        .collect()
}

/// Which phone book, hidden if there is only one.
pub fn book_row(title: &str, books: &[Book], current: Option<u32>) -> adw::ComboRow {
    let names: Vec<_> = books.iter().map(|b| b.name.as_str()).collect();
    let row = adw::ComboRow::builder()
        .title(title)
        .model(&gtk::StringList::new(&names))
        .visible(books.len() > 1)
        .build();
    if let Some(at) = books.iter().position(|b| Some(b.id) == current) {
        row.set_selected(at as u32);
    }
    row
}

pub fn choose_file(app: &Rc<App>) {
    let filter = gtk::FileFilter::new();
    filter.set_name(Some(&t("Contacts (vCard)")));
    filter.add_suffix("vcf");
    filter.add_mime_type("text/vcard");
    let filters = gio::ListStore::new::<gtk::FileFilter>();
    filters.append(&filter);
    let chooser = gtk::FileDialog::builder()
        .title(t("Import Contacts"))
        .filters(&filters)
        .build();
    let this = app.clone();
    chooser.open(app.window().as_ref(), gio::Cancellable::NONE, move |file| {
        if let Some(path) = file.ok().and_then(|f| f.path()) {
            import(&this, path);
        }
    });
}

fn read(path: &Path) -> std::io::Result<Vec<Contact>> {
    if std::fs::metadata(path)?.len() > LARGEST {
        return Ok(Vec::new());
    }
    std::fs::read(path).map(|file| vcard::parse(&file))
}

pub fn import(app: &Rc<App>, path: PathBuf) {
    let app = app.clone();
    glib::spawn_future_local(async move {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let result = gio::spawn_blocking(move || read(&path)).await;
        match result.unwrap_or_else(|_| Ok(Vec::new())) {
            Ok(list) if list.is_empty() => app.toast(&fill(&t("No contacts found in {}"), &name)),
            Ok(list) => ask(&app, &name, list),
            Err(e) => app.toast(&fill(&t("Not read: {}"), &e.to_string())),
        }
    });
}

/// Shows what is in the file before anything changes.
fn ask(app: &Rc<App>, file: &str, found: Vec<Contact>) {
    let books = books(app);
    let region = {
        let state = app.state.borrow();
        let data = state.data.as_ref();
        data.map(|d| d.region.clone()).unwrap_or_default()
    };
    let total = found.len();
    let usable: Vec<Contact> = found
        .into_iter()
        .filter(|c| !c.numbers.is_empty())
        .collect();
    let without = total - usable.len();
    let target = book_row(&t("To Phone Book"), &books, app.selected_book());
    let summary = adw::ActionRow::builder().use_markup(false).build();
    summary.add_prefix(&gtk::Image::from_icon_name(
        "x-office-address-book-symbolic",
    ));
    let progress = gtk::ProgressBar::builder()
        .valign(gtk::Align::Center)
        .visible(false)
        .margin_top(12)
        .margin_start(12)
        .margin_end(12)
        .build();
    let rows = config::group("", &[summary.upcast_ref(), target.upcast_ref()]);
    let below = adw::PreferencesGroup::new();
    below.add(&progress);
    let form = Form::new(&t("Import Contacts"), &t("Import"), &[&rows, &below]);

    // What is new depends on the phone book.
    let news = {
        let (app, books) = (app.clone(), books.clone());
        move |at: u32| -> Option<(u32, Vec<Contact>)> {
            let book = books.get(at as usize)?.id;
            Some((book, missing(&region, &contacts(&app, book), &usable)))
        }
    };
    let news = Rc::new(news);
    let count = total - without;
    let show = {
        let (news, file, form) = (news.clone(), file.to_owned(), Rc::downgrade(&form));
        move |row: &adw::ComboRow| {
            let Some((_, new)) = news(row.selected()) else {
                return;
            };
            let new = new.len();
            summary.set_title(&fill(
                &nt("{} new contact", "{} new contacts", new),
                &new.to_string(),
            ));
            let mut details = vec![fill(&t("From {}."), &file)];
            let known = count - new;
            if known > 0 {
                details.push(fill(
                    &nt(
                        "{} is already in the phone book and is left out.",
                        "{} are already in the phone book and are left out.",
                        known,
                    ),
                    &known.to_string(),
                ));
            }
            if without > 0 {
                details.push(fill(
                    &nt(
                        "{} has no phone number.",
                        "{} have no phone number.",
                        without,
                    ),
                    &without.to_string(),
                ));
            }
            summary.set_subtitle(&details.join(" "));
            if let Some(form) = form.upgrade() {
                form.allow(new > 0);
            }
        }
    };
    show(&target);
    target.connect_selected_notify(show);

    form.open(app, move |app, form| {
        let Some((book, new)) = news(target.selected()) else {
            return;
        };
        form.busy(true);
        progress.set_visible(true);
        let total = new.len();
        let (sender, mut steps) = mpsc::unbounded_channel::<usize>();
        let (bar, open) = (progress.clone(), Rc::downgrade(&form));
        glib::spawn_future_local(async move {
            while let Some(done) = steps.recv().await {
                // Cancelled: without a listener, the rest is left out.
                if !open.upgrade().is_some_and(|f| f.is_open()) {
                    break;
                }
                bar.set_fraction(done as f64 / total as f64);
            }
        });
        let progress = progress.clone();
        app.request(
            move |router| async move {
                let mut done = 0;
                let mut result = Ok(());
                for contact in &new {
                    result = router
                        .add_contact(book, &contact.name, &contact.numbers)
                        .await;
                    if result.is_err() {
                        break;
                    }
                    done += 1;
                    if sender.send(done).is_err() {
                        break;
                    }
                }
                Ok((done, result))
            },
            move |app, result| {
                progress.set_visible(false);
                let (done, result) = result.unwrap_or_else(|e| (0, Err(e)));
                let success = fill(
                    &nt("{} contact imported", "{} contacts imported", done),
                    &done.to_string(),
                );
                match result {
                    Err(e) if done > 0 => {
                        form.busy(false);
                        form.complain(&format!("{success}. {}", text::error(&e)));
                    }
                    result if form.is_open() => form.done(app, result, &success),
                    _ => app.toast(&success),
                }
                app.reload();
            },
        );
    });
}

pub fn export(app: &Rc<App>) {
    let Some(book) = selected(app) else {
        return;
    };
    let file = vcard::write(&contacts(app, book.id));
    let name = format!("{}.vcf", book.name.replace(['/', '\0'], "-"));
    app.save_file(&name, file.into_bytes(), t("Contacts saved"));
}

fn selected(app: &App) -> Option<Book> {
    let id = app.selected_book()?;
    books(app).into_iter().find(|b| b.id == id)
}

pub fn add(app: &Rc<App>) {
    let name = config::entry(&t("Name"), "");
    let form = Form::new(
        &t("New Phone Book"),
        &t("Create"),
        &[&config::group(
            &t("Which phones show it is set on the router."),
            &[name.upcast_ref()],
        )],
    );
    let field = name.clone();
    form.open(app, move |app, form| {
        let name = name.text().trim().to_owned();
        if name.is_empty() {
            return form.complain(&t("Enter a name."));
        }
        form.busy(true);
        app.request(
            move |router| async move { router.add_book(&name).await },
            move |app, result| {
                form.done(app, result, &t("Phone book created"));
                app.reload();
            },
        );
    });
    field.grab_focus();
}

pub fn delete(app: &Rc<App>) {
    let Some(book) = selected(app).filter(|b| b.id != 0) else {
        return;
    };
    let count = contacts(app, book.id).len();
    let body = if count == 0 {
        t("It is empty.")
    } else {
        fill(
            &nt(
                "{} contact in it is deleted, too. This cannot be undone.",
                "{} contacts in it are deleted, too. This cannot be undone.",
                count,
            ),
            &count.to_string(),
        )
    };
    let this = app.clone();
    app.ask(
        &fill(&t("Delete “{}”?"), &book.name),
        &body,
        Some((&t("Delete"), adw::ResponseAppearance::Destructive)),
        move || {
            let book = book.clone();
            this.change(t("Phone book deleted"), move |router| async move {
                router.delete_book(&book).await
            });
        },
    );
}

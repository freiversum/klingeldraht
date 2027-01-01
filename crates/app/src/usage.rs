//! How much data went through the connection, and when it was down.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use chrono::{Datelike, Days, Local, NaiveDate, NaiveDateTime, TimeDelta};
use gtk::gio;
use klingeldraht_core::record::{Event, Record, Volume};

use crate::rows;
use crate::text::{self, fill, nt, t};

/// Bars in the chart.
const DAYS: usize = 30;
/// Entries of the log at first, and more at a time.
const STEP: usize = 6;
const GAP: f64 = 3.0;

pub struct Usage {
    pub volume: adw::PreferencesGroup,
    pub log: adw::PreferencesGroup,
    pub menu: gtk::MenuButton,
    today: gtk::Label,
    yesterday: gtk::Label,
    week: gtk::Label,
    month: gtk::Label,
    bars: Rc<Bars>,
    rows: RefCell<Vec<gtk::Widget>>,
    shown: RefCell<Option<Shown>>,
    limit: Cell<usize>,
}

/// What the log shows, to leave the rows alone when nothing has changed.
#[derive(Clone, PartialEq)]
struct Shown {
    day: NaiveDate,
    since: Option<NaiveDateTime>,
    events: Vec<Event>,
}

pub fn outage(time: TimeDelta) -> String {
    let count = |n: i64| usize::try_from(n).unwrap_or(0);
    let minutes = count((time.num_seconds() + 30) / 60);
    let (text, number) = match minutes {
        0 => return t("Outage of less than a minute"),
        1..120 => (
            nt("Outage of {} minute", "Outage of {} minutes", minutes),
            minutes,
        ),
        120..2880 => {
            let hours = minutes / 60;
            (nt("Outage of {} hour", "Outage of {} hours", hours), hours)
        }
        _ => {
            let days = minutes / 1440;
            (nt("Outage of {} day", "Outage of {} days", days), days)
        }
    };
    fill(&text, &number.to_string())
}

/// Title, details, icon.
fn describe(event: &Event) -> (String, String, &'static str) {
    match event {
        Event::Address { at, address } => (
            fill(&t("New Address {}"), address),
            rows::when(*at),
            "view-refresh-symbolic",
        ),
        Event::Outage {
            from: Some(from),
            to: Some(to),
        } => {
            let end = if from.date() == to.date() {
                to.format("%H:%M").to_string()
            } else {
                rows::when(*to)
            };
            (
                outage(*to - *from),
                // TRANSLATORS: from one time to another
                fill(&fill(&t("{} to {}"), &rows::when(*from)), &end),
                "network-offline-symbolic",
            )
        }
        Event::Outage { from: None, to } => (
            t("Connected Anew"),
            rows::join(&[
                to.map(rows::when).unwrap_or_default(),
                t("Length of the outage unknown"),
            ]),
            "network-offline-symbolic",
        ),
        Event::Outage {
            from: Some(from),
            to: None,
        } => (
            t("No Connection"),
            fill(&t("Since {}"), &rows::when(*from)),
            "network-offline-symbolic",
        ),
    }
}

pub fn volume_table(record: &Record) -> String {
    let head = vec![t("Date"), t("Received Bytes"), t("Sent Bytes")];
    let lines = record
        .days()
        .map(|(day, v)| vec![day.to_string(), v.down.to_string(), v.up.to_string()]);
    text::csv(std::iter::once(head).chain(lines))
}

pub fn log_table(record: &Record) -> String {
    let head = vec![t("Kind"), t("From"), t("To"), t("Minutes"), t("Address")];
    let time = |at: &Option<NaiveDateTime>| {
        at.map(|a| a.format("%F %H:%M").to_string())
            .unwrap_or_default()
    };
    let lines = record.events().map(|event| match event {
        Event::Outage { from, to } => {
            let length = from.zip(*to).map(|(from, to)| (to - from).num_minutes());
            vec![
                t("Outage"),
                time(from),
                time(to),
                length.map(|l| l.to_string()).unwrap_or_default(),
                String::new(),
            ]
        }
        Event::Address { at, address } => vec![
            t("New Address"),
            time(&Some(*at)),
            String::new(),
            String::new(),
            address.clone(),
        ],
    });
    text::csv(std::iter::once(head).chain(lines))
}

fn sum(title: &str, place: &gtk::Box) -> gtk::Label {
    let value = gtk::Label::builder()
        .xalign(0.0)
        .css_classes(["title-4", "numeric"])
        .build();
    let name = gtk::Label::builder()
        .label(title)
        .xalign(0.0)
        .css_classes(["dimmed", "caption"])
        .build();
    let cell = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(3)
        .build();
    cell.append(&name);
    cell.append(&value);
    place.append(&cell);
    value
}

impl Usage {
    pub fn new() -> Rc<Self> {
        // Two and two, below each other in a narrow window.
        let sums = adw::WrapBox::builder()
            .child_spacing(12)
            .line_spacing(12)
            .justify(adw::JustifyMode::Fill)
            .justify_last_line(true)
            .line_homogeneous(true)
            .build();
        let pair = || {
            let pair = gtk::Box::builder().spacing(12).homogeneous(true).build();
            sums.append(&pair);
            pair
        };
        let (days, longer) = (pair(), pair());
        let today = sum(&t("Today"), &days);
        let yesterday = sum(&t("Yesterday"), &days);
        let week = sum(&t("This Week"), &longer);
        let month = sum(&t("This Month"), &longer);
        let bars = Bars::new();
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .margin_top(12)
            .margin_bottom(12)
            .margin_start(12)
            .margin_end(12)
            .build();
        content.append(&sums);
        content.append(&bars.area);
        content.append(&bars.axis);
        let volume = adw::PreferencesGroup::builder()
            .title(t("Data Usage"))
            .visible(false)
            .build();
        volume.add(
            &adw::PreferencesRow::builder()
                .activatable(false)
                .focusable(false)
                .child(&content)
                .build(),
        );
        Rc::new(Self {
            volume,
            log: adw::PreferencesGroup::builder()
                .title(t("Connection Log"))
                .visible(false)
                .build(),
            menu: gtk::MenuButton::builder()
                .icon_name("view-more-symbolic")
                .tooltip_text(t("More Options"))
                .visible(false)
                .build(),
            today,
            yesterday,
            week,
            month,
            bars,
            rows: RefCell::default(),
            shown: RefCell::default(),
            limit: Cell::new(STEP),
        })
    }

    /// `record` is `None` while nothing is recorded, though there may be
    /// something from before to delete.
    pub fn update(self: &Rc<Self>, record: Option<&Record>, filled: bool) {
        self.volume.set_visible(record.is_some());
        self.log.set_visible(record.is_some());
        if self.menu.is_visible() != filled || self.menu.menu_model().is_none() {
            self.menu.set_visible(filled);
        }
        self.update_menu(record.is_some());
        let Some(record) = record else {
            return;
        };
        let today = Local::now().date_naive();
        let back = |days| today.checked_sub_days(Days::new(days)).unwrap_or(today);
        let show = |label: &gtk::Label, volume: Volume| {
            label.set_label(&text::bytes(volume.sum()));
            label.set_tooltip_text(Some(&both(volume)));
        };
        show(&self.today, record.day(today));
        show(&self.yesterday, record.day(back(1)));
        show(
            &self.week,
            record.from(back(today.weekday().num_days_from_monday().into())),
        );
        show(&self.month, record.from(today.with_day(1).unwrap_or(today)));
        let days = (0..DAYS as u64)
            .rev()
            .map(|d| (back(d), record.day(back(d))))
            .collect();
        self.bars.show(days);
        // Otherwise empty days would look as if nobody was online.
        let first = record.first_day().unwrap_or(today);
        let text = if first > back(DAYS as u64 - 1) {
            fill(&t("Recorded since {}"), &rows::day(first))
        } else {
            String::new()
        };
        self.volume
            .set_description(Some(text.as_str()).filter(|t| !t.is_empty()));

        let shown = Shown {
            day: today,
            since: record.since(),
            events: record.events().cloned().collect(),
        };
        if self.shown.borrow().as_ref() != Some(&shown) {
            self.shown.replace(Some(shown));
            self.fill();
        }
    }

    fn update_menu(&self, on: bool) {
        let items = if on { 2 } else { 1 };
        if self.menu.menu_model().is_some_and(|m| m.n_items() == items) {
            return;
        }
        let menu = gio::Menu::new();
        if on {
            let section = gio::Menu::new();
            section.append(Some(&t("Export Data Usage…")), Some("app.export-usage"));
            section.append(
                Some(&t("Export Connection Log…")),
                Some("app.export-connection"),
            );
            menu.append_section(None, &section);
        }
        let section = gio::Menu::new();
        section.append(Some(&t("Delete Records…")), Some("app.delete-record"));
        menu.append_section(None, &section);
        rows::add_keys(&menu);
        self.menu.set_menu_model(Some(&menu));
    }

    fn fill(self: &Rc<Self>) {
        let mut rows = self.rows.borrow_mut();
        for row in rows.drain(..) {
            self.log.remove(&row);
        }
        let shown = self.shown.borrow();
        let Some(shown) = &*shown else {
            return;
        };
        let mut add = |title: &str, subtitle: &str, icon: &str| {
            let row = adw::ActionRow::builder()
                .title(title)
                .subtitle(subtitle)
                .use_markup(false)
                .build();
            row.add_prefix(&gtk::Image::from_icon_name(icon));
            self.log.add(&row);
            rows.push(row.upcast());
        };
        if let Some(since) = shown.since {
            add(
                &t("Connected"),
                &fill(&t("Since {}"), &rows::when(since)),
                "network-transmit-receive-symbolic",
            );
        } else if shown.events.is_empty() {
            add(
                &t("Nothing noted so far"),
                "",
                "network-transmit-receive-symbolic",
            );
        }
        for event in shown.events.iter().take(self.limit.get()) {
            let (title, subtitle, icon) = describe(event);
            add(&title, &subtitle, icon);
        }
        if shown.events.len() > self.limit.get() {
            let more = adw::ButtonRow::builder()
                .title(t("Show Older Entries"))
                .build();
            let weak = Rc::downgrade(self);
            more.connect_activated(move |_| {
                let weak = weak.clone();
                // The row is gone afterwards.
                gtk::glib::idle_add_local_once(move || {
                    if let Some(this) = weak.upgrade() {
                        this.limit.set(this.limit.get() + 5 * STEP);
                        this.fill();
                    }
                });
            });
            self.log.add(&more);
            rows.push(more.upcast());
        }
    }
}

fn both(volume: Volume) -> String {
    format!(
        "↓ {} · ↑ {}",
        text::bytes(volume.down),
        text::bytes(volume.up)
    )
}

/// One bar for each day.
struct Bars {
    area: gtk::DrawingArea,
    axis: gtk::CenterBox,
    first: gtk::Label,
    peak: gtk::Label,
    days: RefCell<Vec<(NaiveDate, Volume)>>,
}

impl Bars {
    fn new() -> Rc<Self> {
        let label = || {
            gtk::Label::builder()
                .css_classes(["dimmed", "caption", "numeric"])
                .build()
        };
        let (first, peak, last) = (label(), label(), label());
        last.set_label(&t("Today"));
        let axis = gtk::CenterBox::builder()
            .start_widget(&first)
            .center_widget(&peak)
            .end_widget(&last)
            .build();
        let this = Rc::new(Self {
            area: gtk::DrawingArea::builder()
                .content_height(90)
                .hexpand(true)
                .has_tooltip(true)
                .accessible_role(gtk::AccessibleRole::Img)
                .build(),
            axis,
            first,
            peak,
            days: RefCell::default(),
        });
        let weak = Rc::downgrade(&this);
        this.area.set_draw_func(move |area, cairo, width, height| {
            if let Some(this) = weak.upgrade() {
                this.draw(area, cairo, width.into(), height.into());
            }
        });
        let weak = Rc::downgrade(&this);
        this.area.connect_query_tooltip(move |area, x, _, _, tip| {
            let Some(this) = weak.upgrade() else {
                return false;
            };
            let days = this.days.borrow();
            let at = f64::from(x) / f64::from(area.width().max(1)) * days.len() as f64;
            let Some((day, volume)) = days.get(at as usize) else {
                return false;
            };
            tip.set_text(Some(&format!("{}\n{}", rows::day(*day), both(*volume))));
            true
        });
        this
    }

    fn show(&self, days: Vec<(NaiveDate, Volume)>) {
        if *self.days.borrow() == days {
            return;
        }
        if let Some((first, _)) = days.first() {
            self.first.set_label(&rows::day(*first));
        }
        let peak = days.iter().map(|(_, v)| v.sum()).max().unwrap_or(0);
        let text = fill(&t("Peak {}"), &text::bytes(peak));
        self.peak.set_label(&text);
        self.area
            .update_property(&[gtk::accessible::Property::Label(&format!(
                "{}, {text}",
                t("Data usage of the last 30 days")
            ))]);
        self.days.replace(days);
        self.area.queue_draw();
    }

    fn draw(&self, area: &gtk::DrawingArea, cairo: &gtk::cairo::Context, width: f64, height: f64) {
        let days = self.days.borrow();
        let peak = days.iter().map(|(_, v)| v.sum()).max().unwrap_or(0).max(1) as f64;
        let accent = adw::StyleManager::default().accent_color_rgba();
        let text = area.color();
        let slot = (width + GAP) / days.len().max(1) as f64;
        for (i, (_, volume)) in days.iter().enumerate() {
            let sum = volume.sum();
            let (color, alpha) = match sum {
                0 => (text, 0.15),
                _ if i + 1 == days.len() => (accent, 1.0),
                _ => (accent, 0.5),
            };
            cairo.set_source_rgba(
                color.red().into(),
                color.green().into(),
                color.blue().into(),
                alpha,
            );
            let size = (sum as f64 / peak * height).max(2.0);
            let (x, y, wide) = (i as f64 * slot, height - size, slot - GAP);
            let round = (wide / 2.0).min(3.0).min(size);
            cairo.new_path();
            cairo.move_to(x, height);
            cairo.arc(
                x + round,
                y + round,
                round,
                std::f64::consts::PI,
                1.5 * std::f64::consts::PI,
            );
            cairo.arc(
                x + wide - round,
                y + round,
                round,
                1.5 * std::f64::consts::PI,
                0.0,
            );
            cairo.line_to(x + wide, height);
            let _ = cairo.fill();
        }
    }
}

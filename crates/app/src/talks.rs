//! The calls that are going on, on top of a page.

use std::cell::RefCell;
use std::time::Duration;

use adw::prelude::*;
use gtk::glib;
use klingeldraht_core::service::Talk;
use tokio::time::Instant;

use crate::app::State;
use crate::dial::{Dialing, phone_name};
use crate::rows;
use crate::text::{fill, t};

/// The calls, the one that waits for a phone, the one dialled, and this
/// computer.
type Shown = (Vec<Talk>, Option<Dialing>, Option<u32>, Option<u32>);

pub struct Talks {
    pub group: adw::PreferencesGroup,
    rows: RefCell<Vec<adw::ActionRow>>,
    /// What the rows show, to leave them alone without a change.
    shown: RefCell<Shown>,
    timer: RefCell<Option<glib::SourceId>>,
}

impl Drop for Talks {
    fn drop(&mut self) {
        self.stop();
    }
}

pub fn clock(since: Instant) -> String {
    let seconds = since.elapsed().as_secs();
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes:02}:{seconds:02}")
    }
}

fn hang_up(action: &str) -> gtk::Button {
    gtk::Button::builder()
        .icon_name("call-stop-symbolic")
        .tooltip_text(t("Hang Up"))
        .valign(gtk::Align::Center)
        .css_classes(["flat", "error"])
        .action_name(action)
        .build()
}

fn row(title: &str, details: &[String], icon: &str) -> adw::ActionRow {
    let row = adw::ActionRow::builder()
        .title(title)
        .subtitle(rows::join(details))
        .use_markup(false)
        .build();
    row.add_prefix(
        &gtk::Image::builder()
            .icon_name(icon)
            .css_classes(["success"])
            .build(),
    );
    row
}

impl Talks {
    pub fn new() -> Self {
        Self {
            group: adw::PreferencesGroup::builder().visible(false).build(),
            rows: RefCell::default(),
            shown: RefCell::default(),
            timer: RefCell::default(),
        }
    }

    fn stop(&self) {
        if let Some(timer) = self.timer.take() {
            timer.remove();
        }
    }

    pub fn update(&self, state: &State) {
        let wanted = (
            state.talks.clone(),
            state.dialing.clone(),
            state.dialed,
            state.here,
        );
        if *self.shown.borrow() == wanted {
            return;
        }
        self.stop();
        for row in self.rows.take() {
            self.group.remove(&row);
        }
        let mut rows = Vec::new();
        let mut times = Vec::new();
        if let Some(call) = &state.dialing {
            let row = row(
                call.name.as_ref().unwrap_or(&call.number),
                &[fill(&t("Pick up “{}”"), phone_name(&call.phone))],
                "call-outgoing-symbolic",
            );
            row.add_suffix(&hang_up("app.hang-up"));
            rows.push(row);
        }
        let ours = state
            .talks
            .iter()
            .filter(|t| state.here == Some(t.extension))
            .count();
        for talk in &state.talks {
            let mut details = vec![if talk.outgoing {
                t("Outgoing")
            } else {
                t("Incoming")
            }];
            if talk.name.is_some() {
                details.extend(talk.number.clone());
            }
            let here = state.here == Some(talk.extension);
            if here {
                details.push(t("This Computer"));
            } else {
                details.extend(talk.device.clone());
            }
            let title = talk
                .name
                .clone()
                .or_else(|| talk.number.clone())
                .unwrap_or_else(|| t("Withheld number"));
            let row = row(&title, &details, "call-start-symbolic");
            let label = gtk::Label::builder().valign(gtk::Align::Center).build();
            if let Some(since) = talk.since {
                label.add_css_class("numeric");
                label.set_label(&clock(since));
                times.push((label.clone(), since));
            } else {
                label.add_css_class("dimmed");
                label.set_label(&t("Dialing…"));
            }
            row.add_suffix(&label);
            if here {
                row.set_action_name(Some("app.phone-show"));
                row.set_activatable(true);
                // With two, its window shows which one is meant.
                if ours == 1 {
                    row.add_suffix(&hang_up("app.phone-hang-up"));
                }
            } else if talk.since.is_none() && state.dialed == Some(talk.connection) {
                row.add_suffix(&hang_up("app.hang-up"));
            }
            rows.push(row);
        }
        self.group.set_title(&if rows.len() > 1 {
            t("Current Calls")
        } else {
            t("Current Call")
        });
        self.group.set_visible(!rows.is_empty());
        for row in &rows {
            self.group.add(row);
        }
        self.rows.replace(rows);
        if !times.is_empty() {
            self.timer.replace(Some(glib::timeout_add_local(
                Duration::from_millis(500),
                move || {
                    for (label, since) in &times {
                        label.set_label(&clock(*since));
                    }
                    glib::ControlFlow::Continue
                },
            )));
        }
        self.shown.replace(wanted);
    }
}

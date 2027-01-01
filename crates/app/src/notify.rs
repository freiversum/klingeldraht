//! Notifications for calls and faxes.

use gtk::prelude::*;
use gtk::{gio, glib};
use klingeldraht_core::calls::Call;
use klingeldraht_core::hosts::Host;
use klingeldraht_core::service::Ringing;
use klingeldraht_core::spam::Hit;

use crate::spam;
use crate::text::{fill, t};

pub fn ringing_id(connection: u32) -> String {
    format!("ringing-{connection}")
}

/// A call on this computer that goes on without its window.
pub const TALK: &str = "talk";

fn who(call: &Ringing) -> String {
    call.name
        .clone()
        .or_else(|| call.number.clone())
        .unwrap_or_else(|| t("Withheld number"))
}

fn calling(who: &str, hit: Option<&Hit>) -> String {
    match hit {
        Some(hit) => format!("{}: {who}", spam::title(hit)),
        None => fill(&t("{} is calling"), who),
    }
}

/// `known`: the phone book was read, so a missing name means something.
fn build(
    title: &str,
    icon: &str,
    call: &Ringing,
    known: bool,
    hit: Option<&Hit>,
) -> gio::Notification {
    let notification = gio::Notification::new(title);
    // Without a name, the number is already in the title.
    let mut body = Vec::new();
    if call.name.is_some() {
        body.extend(call.number.clone());
    }
    let stranger = call
        .number
        .as_ref()
        .filter(|_| known && call.name.is_none());
    if let Some(hit) = hit {
        body.push(spam::reports(hit));
    } else if stranger.is_some() {
        body.push(t("Not in the phone book"));
    }
    if !call.line.is_empty() {
        body.push(fill(&t("on {}"), &call.line));
    }
    notification.set_body(Some(&body.join(" · ")));
    notification.set_icon(&gio::ThemedIcon::new(if hit.is_some() {
        "dialog-warning-symbolic"
    } else {
        icon
    }));
    notification.set_default_action("app.show");
    if let Some(number) = &call.number {
        notification.add_button_with_target_value(
            &t("Copy Number"),
            "app.copy-number",
            Some(&number.to_variant()),
        );
    }
    if let Some(number) = stranger {
        if hit.is_none() {
            notification.add_button_with_target_value(
                &t("Save…"),
                "app.add-contact",
                Some(&number.to_variant()),
            );
        }
        notification.add_button_with_target_value(
            &t("Block…"),
            "app.block",
            Some(&(number, number).to_variant()),
        );
    }
    notification
}

/// `urgent`: the app has switched on Do Not Disturb, but not against this.
pub fn ringing(
    application: &adw::Application,
    call: &Ringing,
    known: bool,
    urgent: bool,
    hit: Option<&Hit>,
) {
    let notification = build(
        &calling(&who(call), hit),
        "call-incoming-symbolic",
        call,
        known,
        hit,
    );
    notification.set_priority(if urgent {
        gio::NotificationPriority::Urgent
    } else {
        gio::NotificationPriority::High
    });
    application.send_notification(Some(&ringing_id(call.connection)), &notification);
}

/// A call that can be answered here. `busy`: somebody talks already.
/// `busy` is for during another call, and whether it has to end for this one.
pub fn ringing_here(call: &crate::phone::Call, busy: Option<bool>) -> gio::Notification {
    let notification = gio::Notification::new(&calling(&call.who(), call.hit.as_ref()));
    let mut body = Vec::new();
    if call.name.is_some() {
        body.extend(call.number.clone());
    }
    body.extend(call.hit.as_ref().map(spam::reports));
    if let Some(ends) = busy {
        body.push(if ends {
            t("Answering ends the current call")
        } else {
            t("Answering puts the current call on hold")
        });
    } else if !call.called.is_empty() {
        body.push(fill(&t("on {}"), &call.called));
    }
    notification.set_body(Some(&body.join(" · ")));
    notification.set_icon(&gio::ThemedIcon::new(if call.hit.is_some() {
        "dialog-warning-symbolic"
    } else {
        "call-incoming-symbolic"
    }));
    notification.set_priority(gio::NotificationPriority::Urgent);
    notification.set_default_action("app.phone-show");
    let id = call.id.to_variant();
    notification.add_button_with_target_value(&t("Ignore"), "app.phone-ignore", Some(&id));
    notification.add_button_with_target_value(&t("Answer"), "app.phone-answer", Some(&id));
    notification
}

pub fn talking(call: &crate::phone::Call) -> gio::Notification {
    let notification = gio::Notification::new(&t("The call goes on"));
    notification.set_body(Some(&call.who()));
    notification.set_icon(&gio::ThemedIcon::new("call-start-symbolic"));
    notification.set_default_action("app.phone-show");
    notification.add_button(&t("Show"), "app.phone-show");
    notification.add_button(&t("Hang Up"), "app.phone-hang-up");
    notification
}

pub fn ended(application: &adw::Application, call: &Ringing) {
    application.withdraw_notification(&ringing_id(call.connection));
}

/// Unlike the one for ringing, this one stays.
pub fn missed(application: &adw::Application, call: &Ringing, known: bool, hit: Option<&Hit>) {
    let notification = build(
        &fill(&t("Missed call from {}"), &who(call)),
        "call-missed-symbolic",
        call,
        known,
        hit,
    );
    notification.set_default_action("app.show-calls");
    let now = glib::real_time();
    application.send_notification(Some(&format!("missed-{now}")), &notification);
}

/// The names of the missed calls that fit into a notification.
const NAMES: usize = 4;

/// Calls from while the app was not running, in one notification.
pub fn missed_before(application: &adw::Application, calls: &[&Call]) {
    let who = |c: &Call| {
        c.name
            .clone()
            .or_else(|| c.number.clone())
            .unwrap_or_else(|| t("Withheld number"))
    };
    let (title, body) = match calls {
        [] => return,
        [call] => (
            fill(&t("Missed call from {}"), &who(call)),
            call.date.map(crate::rows::when).unwrap_or_default(),
        ),
        calls => {
            let mut names: Vec<_> = Vec::new();
            for name in calls.iter().map(|c| who(c)) {
                if !names.contains(&name) {
                    names.push(name);
                }
            }
            if names.len() > NAMES {
                names.truncate(NAMES);
                names.push("…".into());
            }
            (
                fill(&t("{} missed calls"), &calls.len().to_string()),
                names.join(", "),
            )
        }
    };
    let notification = gio::Notification::new(&title);
    notification.set_body(Some(&body));
    notification.set_icon(&gio::ThemedIcon::new("call-missed-symbolic"));
    notification.set_default_action("app.show-calls");
    application.send_notification(Some("missed-before"), &notification);
}

/// The user has seen the list.
pub fn missed_seen(application: &adw::Application) {
    application.withdraw_notification("missed-before");
}

fn device_id(mac: &str) -> String {
    format!("device-{mac}")
}

/// A device that was never in the home network before.
pub fn joined(application: &adw::Application, host: &Host) {
    let Some(mac) = &host.mac else {
        return;
    };
    let notification = gio::Notification::new(&if host.guest {
        t("New device in the guest network")
    } else {
        t("New device in the home network")
    });
    let mut body = vec![host.name.clone()];
    body.extend(crate::devices::link(host));
    notification.set_body(Some(&body.join(" · ")));
    notification.set_icon(&gio::ThemedIcon::new(crate::devices::icon(host)));
    let target = mac.to_variant();
    notification.set_default_action_and_target_value("app.device", Some(&target));
    notification.add_button_with_target_value(&t("Show"), "app.device", Some(&target));
    if !host.own
        && host
            .internet
            .as_ref()
            .is_some_and(|i| i.editable && !i.blocked)
    {
        notification.add_button_with_target_value(
            &t("Block Internet"),
            "app.block-device",
            Some(&target),
        );
    }
    application.send_notification(Some(&device_id(mac)), &notification);
}

/// Many at once are mostly one event, like a router that was set up anew.
pub fn many_joined(application: &adw::Application, count: usize) {
    let notification = gio::Notification::new(&fill(
        &t("{} new devices in the home network"),
        &count.to_string(),
    ));
    notification.set_icon(&gio::ThemedIcon::new("network-workgroup-symbolic"));
    notification.set_default_action("app.show-devices");
    application.send_notification(Some("devices"), &notification);
}

const INTERNET: &str = "internet";

pub fn offline(application: &adw::Application) {
    let notification = gio::Notification::new(&t("The internet connection is down"));
    notification.set_body(Some(&t("The router is there, but has no connection")));
    notification.set_icon(&gio::ThemedIcon::new("network-offline-symbolic"));
    notification.set_default_action("app.show-internet");
    application.send_notification(Some(INTERNET), &notification);
}

/// Takes the place of the one before.
pub fn online(application: &adw::Application, outage: &str) {
    let notification = gio::Notification::new(&t("The internet connection is back"));
    notification.set_body(Some(outage));
    notification.set_icon(&gio::ThemedIcon::new("network-transmit-receive-symbolic"));
    notification.set_default_action("app.show-internet");
    application.send_notification(Some(INTERNET), &notification);
}

/// Takes the place of the one with the button.
pub fn blocked(application: &adw::Application, mac: &str, name: &str, failure: Option<&str>) {
    let notification = gio::Notification::new(&fill(
        &match failure {
            None => t("Internet blocked for {}"),
            Some(_) => t("Internet not blocked for {}"),
        },
        name,
    ));
    if failure.is_some() {
        notification.set_body(failure);
    }
    notification.set_icon(&gio::ThemedIcon::new(if failure.is_some() {
        "dialog-warning-symbolic"
    } else {
        "network-workgroup-symbolic"
    }));
    notification.set_default_action_and_target_value("app.device", Some(&mac.to_variant()));
    application.send_notification(Some(&device_id(mac)), &notification);
}

fn fax_id(call: &Call) -> String {
    format!("fax-{}", call.id)
}

pub fn fax(application: &adw::Application, call: &Call) {
    let notification = gio::Notification::new(&fill(&t("Fax from {}"), &crate::fax::who(call)));
    let mut body = Vec::new();
    if call.name.is_some() {
        body.extend(call.number.clone());
    }
    if call.path.is_none() {
        body.push(t("The router did not keep it"));
    }
    notification.set_body(Some(&body.join(" · ")));
    notification.set_icon(&gio::ThemedIcon::new("printer-symbolic"));
    notification.set_default_action_and_target_value("app.open-fax", Some(&call.id.to_variant()));
    application.send_notification(Some(&fax_id(call)), &notification);
}

pub fn fax_seen(application: &adw::Application, call: &Call) {
    application.withdraw_notification(&fax_id(call));
}

/// The end of a fax that was sent, for when nobody watches.
pub fn fax_sent(application: &adw::Application, title: &str, body: &str, failed: bool) {
    let notification = gio::Notification::new(title);
    notification.set_body(Some(body));
    notification.set_icon(&gio::ThemedIcon::new(if failed {
        "dialog-warning-symbolic"
    } else {
        "document-send-symbolic"
    }));
    notification.set_default_action("app.show-faxes");
    application.send_notification(Some("fax-sent"), &notification);
}

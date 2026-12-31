//! Pauses music players while somebody is on the phone, over MPRIS.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::glib::prelude::*;
use gtk::{gio, glib};

const PREFIX: &str = "org.mpris.MediaPlayer2.";
const PATH: &str = "/org/mpris/MediaPlayer2";
const PLAYER: &str = "org.mpris.MediaPlayer2.Player";

#[derive(Default)]
pub struct Music {
    wanted: Cell<bool>,
    /// The players this app has paused. Others were quiet already.
    paused: RefCell<Vec<String>>,
}

async fn call(
    bus: &gio::DBusConnection,
    (name, path, interface): (&str, &str, &str),
    method: &str,
    arguments: Option<glib::Variant>,
) -> Result<glib::Variant, glib::Error> {
    bus.call_future(
        Some(name),
        path,
        interface,
        method,
        arguments.as_ref(),
        None,
        // A player that is gone need not be started for this.
        gio::DBusCallFlags::NO_AUTO_START,
        2000,
    )
    .await
}

async fn status(bus: &gio::DBusConnection, player: &str) -> Option<String> {
    let place = (player, PATH, "org.freedesktop.DBus.Properties");
    let arguments = (PLAYER, "PlaybackStatus").to_variant();
    let answer = call(bus, place, "Get", Some(arguments)).await.ok()?;
    answer.child_value(0).as_variant()?.get()
}

impl Music {
    pub fn pause(self: &Rc<Self>) {
        if self.wanted.replace(true) {
            return;
        }
        let this = self.clone();
        glib::spawn_future_local(async move {
            let Ok(bus) = gio::bus_get_future(gio::BusType::Session).await else {
                return;
            };
            let place = (
                "org.freedesktop.DBus",
                "/org/freedesktop/DBus",
                "org.freedesktop.DBus",
            );
            let names = call(&bus, place, "ListNames", None)
                .await
                .ok()
                .and_then(|a| a.get::<(Vec<String>,)>())
                .unwrap_or_default();
            for player in names.0.into_iter().filter(|n| n.starts_with(PREFIX)) {
                if status(&bus, &player).await.as_deref() == Some("Playing")
                    && call(&bus, (&player, PATH, PLAYER), "Pause", None)
                        .await
                        .is_ok()
                {
                    this.paused.borrow_mut().push(player);
                }
            }
            // A very short call is over by now.
            if !this.wanted.get() {
                this.play().await;
            }
        });
    }

    pub fn resume(self: &Rc<Self>) {
        if self.wanted.replace(false) {
            let this = self.clone();
            glib::spawn_future_local(async move { this.play().await });
        }
    }

    async fn play(&self) {
        let Ok(bus) = gio::bus_get_future(gio::BusType::Session).await else {
            return;
        };
        for player in self.paused.take() {
            // Someone may have stopped it meanwhile, or closed it.
            if status(&bus, &player).await.as_deref() == Some("Paused") {
                let _ = call(&bus, (&player, PATH, PLAYER), "Play", None).await;
            }
        }
    }
}

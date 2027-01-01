//! Deletes calls, faxes, messages and what is kept on this computer. The
//! router cannot delete calls and faxes for an app, so those only leave the
//! lists here, and the dialogs say so.

use std::cmp::Reverse;
use std::io;
use std::rc::Rc;

use klingeldraht_core::archive::Archive as CallArchive;
use klingeldraht_core::calls::{Call, Kind};
use klingeldraht_core::faxes::{self, Archive, Sent};
use klingeldraht_core::hidden;
use klingeldraht_core::messages::Message;
use klingeldraht_core::record::Record;

use super::App;
use crate::text::{fill, nt, t};
use crate::{messages, notify, rows};

/// What is kept on this computer.
pub struct Stored {
    pub calls: usize,
    pub faxes: usize,
    /// Bytes of their documents.
    pub size: u64,
    pub record: bool,
    pub since: Option<chrono::NaiveDate>,
    /// Likely spam callers that are noted.
    pub spam: usize,
}

const DELETE: adw::ResponseAppearance = adw::ResponseAppearance::Destructive;

impl App {
    /// A call in the list or in the archive.
    pub(super) fn call(&self, key: &str) -> Option<Call> {
        let state = self.state.borrow();
        let calls = state.data.iter().flat_map(|d| &d.calls);
        let mut calls = calls.chain(&state.older);
        calls.find(|c| hidden::key(c) == key).cloned()
    }

    /// Without `faxes`, a fax only leaves the list of calls.
    fn remove_calls(&self, calls: &[Call], faxes: bool) -> io::Result<()> {
        self.hidden.borrow_mut().hide(calls, faxes)?;
        if let Some(archive) = &mut *self.calls.borrow_mut() {
            archive.remove(calls)?;
        }
        if faxes {
            for call in calls.iter().filter(|c| faxes::is_received(c)) {
                notify::fax_seen(&self.application, call);
            }
        }
        let mut archive = self.faxes.borrow_mut();
        self.edit_calls(|calls, hidden| {
            let told = archive.not_kept(calls).is_some();
            hidden.sift(calls);
            // An older fax is the newest now, which says nothing about how the
            // router is set up.
            match archive.not_kept(calls).cloned() {
                Some(call) if !told => archive.close_hint(&call),
                _ => Ok(()),
            }
        })?;
        drop(archive);
        self.keep_calls();
        self.refresh(true);
        let state = self.state.borrow();
        if let Some(data) = &state.data
            && self
                .missed
                .borrow()
                .fresh(&data.calls, &data.region)
                .is_empty()
        {
            notify::missed_seen(&self.application);
        }
        Ok(())
    }

    /// Also for what shows at the next start before the router answers.
    fn edit_calls(
        &self,
        edit: impl FnOnce(&mut Vec<Call>, &hidden::Hidden) -> io::Result<()>,
    ) -> io::Result<()> {
        if let Some(data) = &mut self.state.borrow_mut().data {
            edit(&mut data.calls, &self.hidden.borrow())?;
            self.remember(Some(&*data));
        }
        Ok(())
    }

    fn restore_calls(&self, calls: &[Call], older: &[Call], seen: &[Call]) -> io::Result<()> {
        self.hidden.borrow_mut().restore(calls)?;
        if let Some(archive) = &mut *self.calls.borrow_mut() {
            archive.restore(older)?;
        }
        // They were forgotten together with the fax.
        let mut archive = self.faxes.borrow_mut();
        for call in calls.iter().filter(|c| faxes::is_received(c)) {
            archive.report(call)?;
        }
        for call in seen {
            archive.mark(call, false)?;
        }
        drop(archive);
        self.edit_calls(|list, _| {
            let missing = calls
                .iter()
                .filter(|c| !older.contains(c) && !list.contains(c));
            let missing: Vec<_> = missing.cloned().collect();
            list.extend(missing);
            list.sort_by_key(|c| Reverse((c.date, c.id)));
            Ok(())
        })?;
        self.keep_calls();
        self.refresh(true);
        Ok(())
    }

    fn not_deleted(&self, error: &io::Error) {
        self.toast(&fill(&t("Not deleted: {}"), &error.to_string()));
    }

    /// Nobody is asked, because it can be undone.
    fn remove_call(self: &Rc<Self>, call: Call, faxes: bool, done: &str) {
        let older = {
            let state = self.state.borrow();
            let older = state.older.iter().filter(|c| **c == call);
            older.cloned().collect::<Vec<_>>()
        };
        let calls = vec![call];
        let seen: Vec<_> = {
            let archive = self.faxes.borrow();
            let received = calls.iter().filter(|c| faxes::is_received(c));
            received.filter(|c| !archive.is_new(c)).cloned().collect()
        };
        if let Err(e) = self.remove_calls(&calls, faxes) {
            return self.not_deleted(&e);
        }
        let toast = adw::Toast::builder()
            .title(done)
            .button_label(t("Undo"))
            .build();
        let app = self.clone();
        toast.connect_button_clicked(move |_| {
            if let Err(e) = app.restore_calls(&calls, &older, &seen) {
                app.toast(&text_of(&e));
            }
        });
        self.add_toast(toast);
    }

    fn add_toast(&self, toast: adw::Toast) {
        if let Some(window) = &*self.window.borrow() {
            window.toasts.dismiss_all();
            window.toasts.add_toast(toast);
        }
    }

    pub(super) fn delete_call(self: &Rc<Self>, call: Call) {
        self.remove_call(call, false, &t("Call deleted"));
    }

    pub(super) fn delete_received_fax(self: &Rc<Self>, call: Call) {
        self.close_fax(&format!("app.open-fax {}", call.id));
        self.remove_call(call, true, &t("Fax deleted"));
    }

    /// Goes back to the list, unless another fax is open next to it.
    fn close_fax(&self, key: &str) {
        if let Some(duo) = self.duo(|s| &s.faxes.duo)
            && (!duo.is_wide() || duo.shows(key))
        {
            duo.close();
        }
    }

    /// Asks, and points to the router, which still has its list.
    fn ask_calls(self: &Rc<Self>, heading: &str, calls: Vec<Call>) {
        if calls.is_empty() {
            return self.toast(&t("No calls yet"));
        }
        let mut body = t(
            "They disappear from Klingeldraht, also from its archive on this computer. The router and your phones keep them until you delete them there.",
        );
        if calls.iter().any(faxes::is_received) {
            body = format!("{body} {}", t("Received faxes stay on the page “Fax”."));
        }
        let app = self.clone();
        self.ask(
            heading,
            &body,
            Some((&t("Delete"), DELETE)),
            move || match app.remove_calls(&calls, false) {
                Ok(()) => app.offer_router(&t("Calls deleted")),
                Err(e) => app.not_deleted(&e),
            },
        );
    }

    fn offer_router(self: &Rc<Self>, done: &str) {
        let toast = adw::Toast::builder()
            .title(done)
            .button_label(t("Open Router"))
            .build();
        let app = self.clone();
        toast.connect_button_clicked(move |_| {
            let address = rows::page_address(&app.state.borrow().host, "");
            app.open_address(&address);
        });
        self.add_toast(toast);
    }

    /// All there are, whatever search and filter show.
    fn listed(&self, wanted: impl Fn(&Call) -> bool) -> Vec<Call> {
        let over = |c: &&Call| !matches!(c.kind, Kind::ActiveIncoming | Kind::ActiveOutgoing);
        let state = self.state.borrow();
        let calls = state.listed().filter(over).filter(|c| wanted(c));
        calls.cloned().collect()
    }

    pub(super) fn delete_calls(self: &Rc<Self>) {
        let calls = self.listed(|_| true);
        let heading = nt("Delete {} Call?", "Delete All {} Calls?", calls.len());
        self.ask_calls(&fill(&heading, &calls.len().to_string()), calls);
    }

    pub(super) fn delete_calls_of(self: &Rc<Self>, number: &str, name: &str) {
        let region = match &self.state.borrow().data {
            Some(data) => data.region.clone(),
            None => return,
        };
        let same = |n: &str| region.normalize(n).unwrap_or_else(|| n.to_owned());
        let wanted = same(number);
        let calls = self.listed(|c| c.number.as_deref().is_some_and(|n| same(n) == wanted));
        let heading = nt(
            "Delete {} Call With %s?",
            "Delete {} Calls With %s?",
            calls.len(),
        );
        let heading = fill(&heading, &calls.len().to_string()).replace("%s", name);
        self.ask_calls(&heading, calls);
    }

    pub(super) fn delete_fax(self: &Rc<Self>, sent: &Sent) {
        let (app, sent) = (self.clone(), sent.clone());
        self.ask(
            &t("Delete Fax?"),
            &t("The fax and its document are removed from the list on this computer."),
            Some((&t("Delete"), DELETE)),
            move || {
                app.close_fax(&format!("app.open-sent-fax {}", sent.id));
                let calls: Vec<Call> = {
                    let state = app.state.borrow();
                    let all = state
                        .data
                        .iter()
                        .flat_map(|d| Archive::calls_of(&sent, &d.calls));
                    all.cloned().collect()
                };
                let result = app.faxes.borrow_mut().remove(sent.id);
                match result.and_then(|()| app.remove_calls(&calls, true)) {
                    Ok(()) => app.toast(&t("Fax deleted")),
                    Err(e) => app.not_deleted(&e),
                }
            },
        );
    }

    pub(super) fn delete_faxes(self: &Rc<Self>, received: bool, sent: bool) {
        let calls: Vec<Call> = {
            let state = self.state.borrow();
            let all = state.data.iter().flat_map(|d| &d.calls);
            all.filter(|c| received && faxes::is_received(c) || sent && faxes::is_sent(c))
                .cloned()
                .collect()
        };
        let own = sent && !self.faxes.borrow().sent().is_empty();
        if calls.is_empty() && !own {
            return self.toast(&t("No Faxes"));
        }
        let heading = match (received, sent) {
            (true, true) => t("Delete All Faxes?"),
            (true, false) => t("Delete All Received Faxes?"),
            _ => t("Delete All Sent Faxes?"),
        };
        let mut body = Vec::new();
        if received {
            body.push(t("Received faxes disappear from Klingeldraht. The router keeps them until you delete them there."));
        }
        if sent {
            body.push(t("Sent faxes and their documents are gone for good."));
        }
        let app = self.clone();
        let yes = t("Delete");
        self.ask(&heading, &body.join(" "), Some((&yes, DELETE)), move || {
            if let Some(duo) = app.duo(|s| &s.faxes.duo) {
                duo.close();
            }
            let result = if sent {
                app.faxes.borrow_mut().clear()
            } else {
                Ok(())
            };
            match result.and_then(|()| app.remove_calls(&calls, true)) {
                Ok(()) if received => app.offer_router(&t("Faxes deleted")),
                Ok(()) => app.toast(&t("Faxes deleted")),
                Err(e) => app.not_deleted(&e),
            }
        });
    }

    fn stop_player(&self) {
        if let Some(window) = &*self.window.borrow() {
            window.shell.messages.stop();
        }
    }

    pub(super) fn delete_message(self: &Rc<Self>, message: Message) {
        let app = self.clone();
        self.ask(
            &t("Delete Message?"),
            &fill(
                &t("The message from {} is deleted on the router and cannot be restored."),
                &messages::title(&message),
            ),
            Some((&t("Delete"), DELETE)),
            move || {
                app.stop_player();
                let message = message.clone();
                app.change(t("Message deleted"), move |r| async move {
                    r.delete_message(&message).await
                });
            },
        );
    }

    pub(super) fn delete_heard(self: &Rc<Self>) {
        let mut heard: Vec<Message> = {
            let state = self.state.borrow();
            let all = state.data.iter().flat_map(|d| &d.messages);
            all.filter(|m| !m.new).cloned().collect()
        };
        if heard.is_empty() {
            return self.toast(&t("No heard messages"));
        }
        // From the end, so the places of the others stay as they are.
        heard.sort_by_key(|m| (m.machine, Reverse(m.index)));
        let heading = nt(
            "Delete {} Heard Message?",
            "Delete {} Heard Messages?",
            heard.len(),
        );
        let app = self.clone();
        self.ask(
            &fill(&heading, &heard.len().to_string()),
            &t("They are deleted on the router and cannot be restored. New messages stay."),
            Some((&t("Delete"), DELETE)),
            move || {
                app.stop_player();
                let heard = heard.clone();
                app.change(t("Messages deleted"), move |r| async move {
                    for message in &heard {
                        r.delete_message(message).await?;
                    }
                    Ok(())
                });
            },
        );
    }

    pub(super) fn delete_archive(self: &Rc<Self>) {
        let app = self.clone();
        self.ask(
            &t("Delete Archive?"),
            &t("Calls that the router no longer has are gone for good. Its own list stays."),
            Some((&t("Delete"), DELETE)),
            move || {
                let result = app.calls.borrow_mut().as_mut().map(CallArchive::delete);
                match result {
                    Some(Err(e)) => app.not_deleted(&e),
                    _ => app.toast(&t("Archive deleted")),
                }
                app.update_archive();
            },
        );
    }

    pub(super) fn delete_record(self: &Rc<Self>) {
        let app = self.clone();
        self.ask(
            &t("Delete Records?"),
            &t("Data usage and the connection log of this computer are gone for good."),
            Some((&t("Delete"), DELETE)),
            move || {
                let result = app.record.borrow_mut().as_mut().map(Record::delete);
                match result {
                    Some(Err(e)) => app.not_deleted(&e),
                    _ => app.toast(&t("Records deleted")),
                }
                app.refresh_record();
            },
        );
    }

    pub(super) fn delete_spam(self: &Rc<Self>) {
        let app = self.clone();
        self.ask(
            &t("Forget Spam Callers?"),
            &t("The list of calls no longer marks them. When they call again, Klingeldraht looks them up again."),
            Some((&t("Delete"), DELETE)),
            move || {
                match app.spam.wipe() {
                    Ok(()) => app.toast(&t("Spam callers deleted")),
                    Err(e) => app.not_deleted(&e),
                }
                app.refresh_spam();
            },
        );
    }

    /// Archive, sent faxes, records and spam callers.
    pub(super) fn wipe(&self) -> io::Result<()> {
        if let Some(archive) = &mut *self.calls.borrow_mut() {
            archive.delete()?;
        }
        self.faxes.borrow_mut().clear()?;
        if let Some(record) = &mut *self.record.borrow_mut() {
            record.delete()?;
        }
        self.spam.wipe()
    }

    /// Before another router may come. The list of what was deleted is of no
    /// use without the router.
    pub(super) fn wipe_all(&self) -> io::Result<()> {
        self.hidden.borrow_mut().clear()?;
        self.wipe()
    }

    pub(super) fn delete_stored(self: &Rc<Self>) {
        let app = self.clone();
        self.ask(
            &t("Delete All Data?"),
            &t("The archive of calls, sent faxes with their documents, data usage, the connection log and noted spam callers are gone for good. The router is not changed."),
            Some((&t("Delete"), DELETE)),
            move || {
                match app.wipe() {
                    Ok(()) => app.toast(&t("Data deleted")),
                    Err(e) => app.not_deleted(&e),
                }
                if let Some(duo) = app.duo(|s| &s.faxes.duo) {
                    duo.close();
                }
                app.update_archive();
                app.refresh_record();
            },
        );
    }

    pub fn stored(&self) -> Stored {
        let (faxes, record) = (self.faxes.borrow(), self.record.borrow());
        let state = self.state.borrow();
        let calls = match &*self.calls.borrow() {
            // The router still has the others, and they come back at once.
            Some(_) if crate::settings::keep_calls() => state.older.len(),
            Some(archive) => archive.len(),
            None => 0,
        };
        Stored {
            calls,
            faxes: faxes.sent().len(),
            size: faxes.size(),
            record: record.as_ref().is_some_and(|r| !r.is_empty()),
            since: record.as_ref().and_then(Record::first_day),
            spam: self.spam.len(),
        }
    }

    pub(super) fn refresh_stored(&self) {
        if let Some(preferences) = &*self.preferences.borrow() {
            preferences.update_stored(&self.stored());
        }
    }
}

fn text_of(error: &io::Error) -> String {
    fill(&t("Not restored: {}"), &error.to_string())
}

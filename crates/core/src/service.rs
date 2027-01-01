//! What runs in the background: follows the call monitor and puts names to
//! the numbers.

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::mpsc;
use tokio::time::Instant;

use crate::calls::{Call, Kind, Medium};
use crate::messages::{Machine, Message};
use crate::monitor::{self, Event, Update};
use crate::number::Region;
use crate::phonebook::{Book, Contact, Directory};
use crate::{Access, Error, Router};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Monitor {
    Waiting,
    /// Switched off on the router.
    Off,
    Unreachable,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ringing {
    /// Tells calls apart that ring at the same time.
    pub connection: u32,
    /// `None` if withheld.
    pub number: Option<String>,
    pub name: Option<String>,
    /// The own number that is called.
    pub line: String,
}

/// A call that someone in the home makes or has taken.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Talk {
    pub connection: u32,
    pub number: Option<String>,
    pub name: Option<String>,
    pub outgoing: bool,
    /// The number of the phone within the router.
    pub extension: u32,
    /// The phone, once a call with it is in the list.
    pub device: Option<String>,
    /// `None` until the other side has taken it.
    pub since: Option<Instant>,
}

#[derive(Debug)]
pub enum Notice {
    /// All calls that are going on, on every change.
    Talks(Vec<Talk>),
    Monitor(Monitor),
    /// Comes again for the same call when its name is found late.
    Ringing(Ringing),
    /// It rings no more, for whatever reason.
    Ended(Ringing),
    /// Nobody took it, or only the answering machine. Comes after `Ended`,
    /// once it is clear that the call was no fax.
    Missed(Ringing),
    /// Whether there are calls that may yet turn out as missed.
    Unclear(bool),
    /// The login works.
    Loaded(Data),
    /// Reading failed. See [`needs_setup`] for what that means.
    Failed(Error),
}

/// What was read from the router.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Data {
    pub model: String,
    /// Newest first.
    pub calls: Vec<Call>,
    pub machines: Vec<Machine>,
    /// Newest first.
    pub messages: Vec<Message>,
    pub books: Vec<Book>,
    pub contacts: Vec<Contact>,
    pub blocked: Vec<Contact>,
    /// The own numbers.
    pub numbers: Vec<String>,
    pub region: Region,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// Contacts from elsewhere, for numbers the router has no name for.
    Names(Vec<Contact>),
    /// Read everything again, after a change on the router.
    Refresh,
    /// Connect again at once, for example after a suspend.
    Reconnect,
}

/// The stored login is of no use any more; only setting up again helps.
pub fn needs_setup(error: &Error) -> bool {
    matches!(
        error,
        Error::WrongCredentials | Error::CertificateChanged { .. }
    )
}

/// The router needs a moment to put a finished call into its list.
const LIST_DELAY: Duration = Duration::from_secs(2);
/// And longer to store a fax.
const FAX_DELAY: Duration = Duration::from_secs(20);
/// The fax function takes calls as this extension.
const FAX: u32 = 5;

/// A long fax takes this time. If the list still says nothing then, the call
/// counts as missed.
const LIST_TIMEOUT: Duration = Duration::from_secs(600);

/// A call that ended before anyone took it. That is all the call monitor
/// tells about a missed call, but about a fax, too: it ends for the monitor
/// after two seconds, goes on behind that, and gets into the call list only
/// when it is through.
struct Unclear {
    call: Ringing,
    since: Instant,
    /// Calls that were in the list before.
    known: HashSet<u32>,
}

impl Unclear {
    /// The entry of this call in the list, if it is there by now.
    fn entry<'a>(&self, calls: &'a [Call], region: &Region) -> Option<&'a Call> {
        // The monitor leaves out the country code, the list does not.
        let number = |n: &Option<String>| {
            n.as_deref()
                .map(|n| region.normalize(n).unwrap_or_else(|| n.to_owned()))
        };
        calls.iter().find(|c| {
            !c.kind.is_outgoing()
                && c.kind != Kind::ActiveIncoming
                && !self.known.contains(&c.id)
                && number(&c.number) == number(&self.call.number)
        })
    }
}

struct Loaded {
    data: Data,
    names: Directory,
}

async fn load(access: &Access, delay: Duration, others: &[Contact]) -> Result<Loaded, Error> {
    tokio::time::sleep(delay).await;
    let router = Router::open(access).await?;
    let mut calls = router.calls().await?;
    // The rest is a bonus: some routers have no answering machine, and the
    // call list is of use without names, too.
    let region = router.region().await.unwrap_or_default();
    let (books, contacts) = router.phone_books().await.unwrap_or_default();
    let mut names = Directory::new(region.clone(), contacts.iter().chain(others));
    names.learn(&calls);
    for call in calls.iter_mut().filter(|c| c.name.is_none()) {
        call.name = call
            .number
            .as_deref()
            .and_then(|n| names.name(n))
            .map(Into::into);
    }
    let machines = router.machines().await.unwrap_or_default();
    let mut messages = Vec::new();
    for machine in &machines {
        messages.extend(router.messages(machine.index).await.unwrap_or_default());
    }
    for message in messages.iter_mut().filter(|m| m.name.is_none()) {
        message.name = message
            .number
            .as_deref()
            .and_then(|n| names.name(n))
            .map(Into::into);
    }
    messages.sort_by_key(|m| std::cmp::Reverse(m.date));
    Ok(Loaded {
        data: Data {
            model: router.model().to_owned(),
            calls,
            machines,
            messages,
            books,
            contacts,
            blocked: router.blocked().await.unwrap_or_default(),
            numbers: router.numbers().await.unwrap_or_default(),
            region,
        },
        names,
    })
}

/// Runs until `commands` or `notices` is closed.
pub async fn run(
    access: Access,
    mut commands: mpsc::Receiver<Command>,
    notices: mpsc::Sender<Notice>,
) {
    let watch = || {
        let (sender, updates) = mpsc::channel(16);
        tokio::spawn(monitor::watch(
            access.host.clone(),
            access.monitor_port,
            sender,
        ));
        updates
    };
    let (loaded_sender, mut loaded) = mpsc::channel(4);
    let mut loading = 0u32;
    let others = Mutex::new(Arc::<[Contact]>::from([]));
    let reload = |delay, loading: &mut u32| {
        *loading += 1;
        let (access, sender) = (access.clone(), loaded_sender.clone());
        let others = others.lock().expect("no panic").clone();
        tokio::spawn(async move {
            let _ = sender.send(load(&access, delay, &others).await).await;
        });
    };

    let mut updates = watch();
    let mut names = Directory::default();
    let mut ringing: HashMap<u32, Ringing> = HashMap::new();
    let mut faxes = HashSet::new();
    let mut unclear: Vec<Unclear> = Vec::new();
    let mut talks: Vec<Talk> = Vec::new();
    let mut shown: Vec<Talk> = Vec::new();
    let mut devices: HashMap<u32, String> = HashMap::new();
    let mut told = false;
    // The calls in the last list.
    let mut known: Option<HashSet<u32>> = None;
    // Set once the login is refused. Asking again would only lock us out for
    // longer, and with another certificate the calls may not even be ours.
    let mut blocked = false;
    reload(Duration::ZERO, &mut loading);

    loop {
        let mut out = Vec::new();
        tokio::select! {
            command = commands.recv() => match command {
                None => return,
                Some(Command::Names(contacts)) => {
                    let new = {
                        let mut others = others.lock().expect("no panic");
                        let new = **others != *contacts;
                        *others = contacts.into();
                        new
                    };
                    if new && !blocked {
                        reload(Duration::ZERO, &mut loading);
                    }
                }
                Some(Command::Refresh) => {
                    if !blocked {
                        reload(Duration::ZERO, &mut loading);
                    }
                }
                Some(Command::Reconnect) => {
                    out.extend(ringing.drain().map(|(_, r)| Notice::Ended(r)));
                    talks.clear();
                    updates = watch();
                    // Perhaps back in the own network, or allowed again.
                    blocked = false;
                }
            },
            Some(result) = loaded.recv() => { loading -= 1; match result {
                Ok(l) => {
                    names = l.names;
                    for call in ringing.values_mut().filter(|c| c.name.is_none()) {
                        call.name = call.number.as_deref().and_then(|n| names.name(n)).map(Into::into);
                        if call.name.is_some() {
                            out.push(Notice::Ringing(call.clone()));
                        }
                    }
                    for call in talks.iter_mut().filter(|c| c.name.is_none()) {
                        call.name = call.number.as_deref().and_then(|n| names.name(n)).map(Into::into);
                    }
                    // The newest entry has the current name of the phone.
                    devices = l.data.calls.iter().rev()
                        .filter_map(|c| Some((c.port, c.device.clone()?)))
                        .collect();
                    let mut found = HashSet::new();
                    for mut open in std::mem::take(&mut unclear) {
                        open.known.extend(&found);
                        match open.entry(&l.data.calls, &l.data.region) {
                            Some(entry) => {
                                found.insert(entry.id);
                                if entry.medium == Medium::Fax {
                                    if entry.path.is_none() {
                                        reload(FAX_DELAY, &mut loading);
                                    }
                                } else if entry.kind != Kind::Incoming
                                    || entry.medium == Medium::AnsweringMachine
                                {
                                    out.push(Notice::Missed(open.call));
                                }
                            }
                            None => unclear.push(open),
                        }
                    }
                    known = Some(l.data.calls.iter().map(|c| c.id).collect());
                    out.push(Notice::Loaded(l.data));
                }
                Err(e) => {
                    if needs_setup(&e) {
                        blocked = true;
                        talks.clear();
                        out.extend(ringing.drain().map(|(_, r)| Notice::Ended(r)));
                    }
                    out.push(Notice::Failed(e));
                }
            }
                let (late, waiting) = std::mem::take(&mut unclear)
                    .into_iter()
                    .partition(|u| blocked || u.since.elapsed() > LIST_TIMEOUT);
                unclear = waiting;
                out.extend(Vec::into_iter(late).map(|u| Notice::Missed(u.call)));
                if let Some(last) = unclear.last() && loading == 0 {
                    // Asks less often the longer it takes.
                    let delay = last.since.elapsed().clamp(LIST_DELAY, FAX_DELAY);
                    reload(delay, &mut loading);
                }
            },
            Some(update) = updates.recv() => match update {
                Update::Connected => {
                    out.push(Notice::Monitor(Monitor::Waiting));
                    if !blocked && loading == 0 {
                        reload(Duration::ZERO, &mut loading);
                    }
                }
                Update::Disconnected { refused } => {
                    out.extend(ringing.drain().map(|(_, r)| Notice::Ended(r)));
                    talks.clear();
                    out.push(Notice::Monitor(if refused { Monitor::Off } else { Monitor::Unreachable }));
                }
                Update::Call(_) if blocked => {}
                Update::Call(Event::Ring { connection, caller, line }) => {
                    let call = Ringing {
                        connection,
                        name: caller.as_deref().and_then(|n| names.name(n)).map(Into::into),
                        number: caller,
                        line,
                    };
                    ringing.insert(connection, call.clone());
                    out.push(Notice::Ringing(call));
                }
                Update::Call(Event::Dial { connection, extension, called, .. }) => {
                    talks.retain(|t| t.connection != connection);
                    if extension != FAX {
                        talks.push(Talk {
                            connection,
                            name: names.name(&called).map(Into::into),
                            number: Some(called).filter(|n| !n.is_empty()),
                            outgoing: true,
                            extension,
                            device: devices.get(&extension).cloned(),
                            since: None,
                        });
                    }
                }
                Update::Call(Event::Connect { connection, extension }) => {
                    if extension == FAX {
                        faxes.insert(connection);
                    }
                    if let Some(talk) = talks.iter_mut().find(|t| t.connection == connection) {
                        talk.since = Some(Instant::now());
                    }
                    if let Some(call) = ringing.remove(&connection) {
                        let machine = (40..=49).contains(&extension);
                        out.push(Notice::Ended(call.clone()));
                        if machine {
                            out.push(Notice::Missed(call));
                        } else if extension != FAX {
                            talks.push(Talk {
                                connection,
                                name: call.name,
                                number: call.number,
                                outgoing: false,
                                extension,
                                device: devices.get(&extension).cloned(),
                                since: Some(Instant::now()),
                            });
                        }
                    }
                }
                Update::Call(Event::Disconnect { connection, .. }) => {
                    talks.retain(|t| t.connection != connection);
                    if let Some(call) = ringing.remove(&connection) {
                        out.push(Notice::Ended(call.clone()));
                        match &known {
                            Some(known) => unclear.push(Unclear {
                                call,
                                since: Instant::now(),
                                known: known.clone(),
                            }),
                            None => out.push(Notice::Missed(call)),
                        }
                    }
                    reload(LIST_DELAY, &mut loading);
                    if faxes.remove(&connection) {
                        reload(FAX_DELAY, &mut loading);
                    }
                }
            },
        }
        if shown != talks {
            shown.clone_from(&talks);
            out.push(Notice::Talks(talks.clone()));
        }
        if told == unclear.is_empty() {
            told = !told;
            // First when it begins, last when it is over: never a gap.
            let at = if told { 0 } else { out.len() };
            out.insert(at, Notice::Unclear(told));
        }
        for notice in out {
            if notices.send(notice).await.is_err() {
                return;
            }
        }
    }
}

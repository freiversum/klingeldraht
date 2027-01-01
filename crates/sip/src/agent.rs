//! Stays registered with the router and handles the calls.

use std::collections::{HashMap, VecDeque};
use std::net::IpAddr;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use tokio::net::UdpSocket;
use tokio::sync::mpsc;
use tokio::time::Instant;

use crate::digest::Challenge;
use crate::message::{self, Message, Start};
use crate::sdp::{self, Codec, Local, Media};
use crate::token;

/// The login of the phone. `Debug` leaves out the password.
#[derive(Clone, PartialEq, Eq)]
pub struct Account {
    pub host: String,
    pub port: u16,
    pub username: String,
    pub password: String,
}

impl std::fmt::Debug for Account {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Account")
            .field("host", &self.host)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Connecting,
    Registered,
    /// The router no longer knows this phone. Trying again would not help.
    Rejected,
    Unreachable,
}

/// How a call has ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    Normal,
    /// Someone took it at another phone.
    Elsewhere,
    Busy,
    NotFound,
    Declined,
    NoAnswer,
    /// No way to talk that both sides know.
    NoCodec,
    Unreachable,
    Failed(u16),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// `id` comes from [`next_id`].
    Dial {
        id: u32,
        number: String,
        local: Local,
    },
    Answer {
        id: u32,
        local: Local,
    },
    /// Whatever state it is in.
    HangUp(u32),
    /// Or takes it back.
    Hold {
        id: u32,
        on: bool,
    },
    /// Brings the two at the other ends together and leaves. `held` is the
    /// one that was there first.
    Join {
        held: u32,
        other: u32,
    },
    /// Start over, after a suspend or in another network.
    Reconnect,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    State(State),
    Incoming {
        id: u32,
        /// `None` if withheld.
        number: Option<String>,
        name: Option<String>,
    },
    /// The phone at the other end rings.
    Ringing(u32),
    /// Where the sound goes from now on. Comes before `Answered` if the
    /// router has something to say.
    Media {
        id: u32,
        media: Media,
    },
    Answered(u32),
    /// If the router does not want to know about it, this counts nevertheless:
    /// then it is only silent.
    Held {
        id: u32,
        on: bool,
    },
    /// Whether the two talk to each other now. If not, both calls are as they
    /// were before.
    Joined(bool),
    Ended {
        id: u32,
        end: End,
    },
}

/// Tells calls apart.
pub fn next_id() -> u32 {
    static NEXT: AtomicU32 = AtomicU32::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// The timers of the standard.
const T1: Duration = Duration::from_millis(500);
const T2: Duration = Duration::from_secs(4);
const GIVE_UP: Duration = Duration::from_secs(16);
/// Longer than any phone rings.
const RING: Duration = Duration::from_secs(300);
/// What to ask for. The router may grant less.
const EXPIRES: u32 = 600;
const RETRY_MIN: Duration = Duration::from_secs(4);
const RETRY_MAX: Duration = Duration::from_secs(60);
/// The router may need a while to bring two calls together.
const JOIN: Duration = Duration::from_secs(10);
/// It has said no, but routers were seen that do it nevertheless.
const DOUBT: Duration = Duration::from_secs(3);
const ALLOW: &str = "INVITE, ACK, CANCEL, BYE, OPTIONS, UPDATE, INFO, NOTIFY";
/// Old answers, in case a request comes again.
const ANSWERS: usize = 32;
const MAX_PACKET: usize = 65_535;

/// What a request is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Purpose {
    Register,
    Unregister,
    Invite(u32),
    /// A call goes on hold, or back.
    Hold(u32, bool),
    Join,
    /// Nothing depends on its answer.
    Rest,
}

/// A request without a final answer.
struct Pending {
    request: Message,
    purpose: Purpose,
    /// `None` once there is a provisional answer.
    again: Option<Instant>,
    interval: Duration,
    deadline: Instant,
    /// Logged in already, a second refusal is one.
    authorized: bool,
}

/// An answer to an INVITE that waits for its ACK.
struct Unconfirmed {
    bytes: Vec<u8>,
    again: Instant,
    interval: Duration,
    deadline: Instant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    /// Ours, no answer yet.
    Dialling,
    /// Theirs, rings here.
    Ringing,
    Talking,
    /// Hung up here before it began.
    Stopping,
}

struct Call {
    stage: Stage,
    call_id: String,
    /// The header values, with the tags.
    here: String,
    there: String,
    /// Where requests go.
    target: String,
    route: Vec<String>,
    sequence: u32,
    /// The INVITE that rings here.
    invite: Option<Message>,
    local: Option<Local>,
    media: Option<Media>,
    unconfirmed: Option<Unconfirmed>,
    /// Who of both has made up the id of the call.
    ours: bool,
    /// Counts the descriptions of the sound from here.
    version: u32,
    held: bool,
    /// To try later, when both sides wanted to change something at once.
    hold_at: Option<(Instant, bool)>,
}

/// Two calls that are about to become one.
struct Join {
    calls: [u32; 2],
    deadline: Instant,
    /// The router says it worked.
    done: bool,
}

struct Agent {
    account: Account,
    socket: UdpSocket,
    here: IpAddr,
    contact: String,
    events: mpsc::Sender<Event>,
    out: Vec<Event>,
    state: Option<State>,
    /// One dialog for all registrations.
    register_id: String,
    register_tag: String,
    register_sequence: u32,
    challenge: Option<(Challenge, u32)>,
    pending: HashMap<String, Pending>,
    calls: HashMap<u32, Call>,
    join: Option<Join>,
    answers: VecDeque<(String, Vec<u8>)>,
    renew: Option<Instant>,
    delay: Duration,
}

fn bracketed(host: &str) -> String {
    if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]")
    } else {
        host.to_owned()
    }
}

/// Only what can be dialled, and safe to put into an address.
fn dialled(number: &str) -> String {
    number
        .chars()
        .filter(|c| c.is_ascii_digit() || "+*#".contains(*c))
        .collect::<String>()
        .replace('#', "%23")
}

/// Waits until this time, or forever.
async fn until(time: Option<Instant>) {
    match time {
        Some(time) => tokio::time::sleep_until(time).await,
        None => std::future::pending().await,
    }
}

async fn connect(account: &Account) -> std::io::Result<UdpSocket> {
    let mut last = std::io::Error::other("no address");
    for address in tokio::net::lookup_host((account.host.as_str(), account.port)).await? {
        let any: IpAddr = if address.is_ipv6() {
            std::net::Ipv6Addr::UNSPECIFIED.into()
        } else {
            std::net::Ipv4Addr::UNSPECIFIED.into()
        };
        let socket = UdpSocket::bind((any, 0)).await?;
        // From now on, only the router gets through to it.
        match socket.connect(address).await {
            Ok(()) => return Ok(socket),
            Err(e) => last = e,
        }
    }
    Err(last)
}

/// Runs until `commands` is closed. Then it hangs up and logs off.
pub async fn run(
    account: Account,
    mut commands: mpsc::Receiver<Command>,
    events: mpsc::Sender<Event>,
) {
    if events.send(Event::State(State::Connecting)).await.is_err() {
        return;
    }
    let mut delay = RETRY_MIN;
    let mut told = false;
    loop {
        let socket = match connect(&account).await {
            Ok(socket) => socket,
            Err(_) => {
                if !std::mem::replace(&mut told, true)
                    && events.send(Event::State(State::Unreachable)).await.is_err()
                {
                    return;
                }
                let retry = Instant::now() + delay;
                delay = (delay * 2).min(RETRY_MAX);
                loop {
                    tokio::select! {
                        () = tokio::time::sleep_until(retry) => break,
                        command = commands.recv() => match command {
                            None => return,
                            Some(Command::Reconnect) => break,
                            Some(Command::Dial { id, .. }) => {
                                let end = End::Unreachable;
                                let _ = events.send(Event::Ended { id, end }).await;
                            }
                            Some(_) => {}
                        },
                    }
                }
                continue;
            }
        };
        let Ok(address) = socket.local_addr() else {
            return;
        };
        let mut agent = Agent {
            contact: format!(
                "<sip:{}@{}:{}>",
                account.username,
                bracketed(&address.ip().to_string()),
                address.port()
            ),
            here: address.ip(),
            account: account.clone(),
            socket,
            events: events.clone(),
            out: Vec::new(),
            // Said once per outage, whoever noticed it.
            state: told.then_some(State::Unreachable),
            register_id: token(),
            register_tag: token(),
            register_sequence: 0,
            challenge: None,
            pending: HashMap::new(),
            calls: HashMap::new(),
            join: None,
            answers: VecDeque::new(),
            renew: None,
            delay,
        };
        if !agent.work(&mut commands).await {
            return;
        }
        told = agent.state == Some(State::Unreachable);
        delay = agent.delay;
    }
}

impl Agent {
    /// Whether to start over with a new socket.
    async fn work(&mut self, commands: &mut mpsc::Receiver<Command>) -> bool {
        let mut buffer = vec![0; MAX_PACKET];
        self.register(EXPIRES).await;
        loop {
            for event in std::mem::take(&mut self.out) {
                if self.events.send(event).await.is_err() {
                    self.log_off().await;
                    return false;
                }
            }
            let next = self.next_timer();
            tokio::select! {
                received = self.socket.recv(&mut buffer) => match received {
                    Ok(length) => {
                        if let Some(message) = Message::parse(&buffer[..length]) {
                            self.received(message).await;
                        }
                    }
                    // Nobody listens there. The timers deal with that.
                    Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
                },
                command = commands.recv() => match command {
                    None => {
                        self.log_off().await;
                        return false;
                    }
                    Some(Command::Reconnect) => {
                        self.drop_calls(End::Unreachable).await;
                        self.log_off().await;
                        self.delay = RETRY_MIN;
                        self.flush().await;
                        return true;
                    }
                    Some(command) => self.command(command).await,
                },
                () = until(next) => {
                    if self.timer().await {
                        self.flush().await;
                        return true;
                    }
                }
            }
        }
    }

    async fn flush(&mut self) {
        for event in std::mem::take(&mut self.out) {
            let _ = self.events.send(event).await;
        }
    }

    fn set_state(&mut self, state: State) {
        if self.state != Some(state) {
            self.state = Some(state);
            self.out.push(Event::State(state));
        }
    }

    async fn send(&self, bytes: &[u8]) {
        // A lost packet and one that could not be sent are the same.
        let _ = self.socket.send(bytes).await;
    }

    fn address(&self) -> String {
        format!(
            "sip:{}@{}",
            self.account.username,
            bracketed(&self.account.host)
        )
    }

    /// Sends a request and waits for its answer. `Via` is added here.
    async fn request(&mut self, mut request: Message, purpose: Purpose, authorized: bool) {
        let method = request.method().unwrap_or_default().to_owned();
        let branch = format!("z9hG4bK{}", token());
        let port = self.socket.local_addr().map_or(0, |a| a.port());
        request
            .set(
                "Via",
                format!(
                    "SIP/2.0/UDP {}:{port};branch={branch};rport",
                    bracketed(&self.here.to_string())
                ),
            )
            .set("Max-Forwards", "70")
            .set(
                "User-Agent",
                concat!("Klingeldraht/", env!("CARGO_PKG_VERSION")),
            );
        if let Some((challenge, count)) = &mut self.challenge {
            let Start::Request { uri, .. } = &request.start else {
                return;
            };
            *count += 1;
            let answer = challenge.answer(
                &self.account.username,
                &self.account.password,
                &method,
                uri,
                *count,
            );
            request.set("Authorization", answer);
        }
        self.send(&request.bytes()).await;
        let now = Instant::now();
        self.pending.insert(
            branch,
            Pending {
                request,
                purpose,
                again: Some(now + T1),
                interval: T1,
                deadline: now + GIVE_UP,
                authorized,
            },
        );
    }

    async fn register(&mut self, expires: u32) {
        self.renew = None;
        self.register_sequence += 1;
        let host = bracketed(&self.account.host);
        let mut request = Message::request("REGISTER", &format!("sip:{host}"));
        request
            .add(
                "From",
                format!("<{}>;tag={}", self.address(), self.register_tag),
            )
            .add("To", format!("<{}>", self.address()))
            .add("Call-ID", self.register_id.clone())
            .add("CSeq", format!("{} REGISTER", self.register_sequence))
            .add("Contact", self.contact.clone())
            .add("Expires", expires.to_string())
            .add("Allow", ALLOW);
        let purpose = if expires == 0 {
            Purpose::Unregister
        } else {
            Purpose::Register
        };
        self.request(request, purpose, false).await;
    }

    /// A moment for the router to hear that we are gone. Else it would let
    /// the phone ring on until the login has run out.
    async fn log_off(&mut self) {
        self.hang_up_all().await;
        if self.state != Some(State::Registered) {
            return;
        }
        self.pending
            .retain(|_, p| !matches!(p.purpose, Purpose::Register));
        self.register(0).await;
        let mut buffer = vec![0; MAX_PACKET];
        let end = Instant::now() + Duration::from_secs(1);
        while self
            .pending
            .values()
            .any(|p| p.purpose == Purpose::Unregister)
        {
            tokio::select! {
                received = self.socket.recv(&mut buffer) => {
                    let Ok(length) = received else { return };
                    if let Some(message) = Message::parse(&buffer[..length]) {
                        self.received(message).await;
                    }
                }
                () = tokio::time::sleep_until(end) => return,
            }
        }
    }

    async fn hang_up_all(&mut self) {
        let ids: Vec<u32> = self.calls.keys().copied().collect();
        for id in ids {
            self.hang_up(id).await;
        }
    }

    async fn drop_calls(&mut self, end: End) {
        self.hang_up_all().await;
        // Those that still wait for something.
        for (id, _) in self.calls.drain() {
            self.out.push(Event::Ended { id, end });
        }
    }

    fn end(&mut self, id: u32, end: End) {
        if self.calls.remove(&id).is_none() {
            return;
        }
        self.out.push(Event::Ended { id, end });
        let over = self
            .join
            .as_ref()
            .is_some_and(|j| !j.calls.iter().any(|c| self.calls.contains_key(c)));
        if over {
            self.join = None;
            self.out.push(Event::Joined(true));
        }
    }

    async fn command(&mut self, command: Command) {
        match command {
            Command::Dial { id, number, local } => {
                let number = dialled(&number);
                if number.is_empty() || self.state != Some(State::Registered) {
                    let end = if number.is_empty() {
                        End::NotFound
                    } else {
                        End::Unreachable
                    };
                    self.out.push(Event::Ended { id, end });
                    return;
                }
                let target = format!("sip:{number}@{}", bracketed(&self.account.host));
                self.calls.insert(
                    id,
                    Call {
                        stage: Stage::Dialling,
                        call_id: token(),
                        here: format!("<{}>;tag={}", self.address(), token()),
                        there: format!("<{target}>"),
                        target,
                        route: Vec::new(),
                        sequence: 0,
                        invite: None,
                        local: Some(local),
                        media: None,
                        unconfirmed: None,
                        ours: true,
                        version: 1,
                        held: false,
                        hold_at: None,
                    },
                );
                self.invite(id, false).await;
            }
            Command::Answer { id, local } => self.answer_call(id, local).await,
            Command::HangUp(id) => {
                // Else it would look as if the two were together now.
                self.join = None;
                self.hang_up(id).await;
            }
            Command::Hold { id, on } => self.hold(id, on, false).await,
            Command::Join { held, other } => self.join(held, other).await,
            Command::Reconnect => {}
        }
    }

    async fn invite(&mut self, id: u32, authorized: bool) {
        let here = self.here;
        let Some(mut request) = self.in_call(id, "INVITE") else {
            return;
        };
        let Some(local) = self.calls.get(&id).and_then(|c| c.local.as_ref()) else {
            return;
        };
        request
            .add("Contact", self.contact.clone())
            .add("Allow", ALLOW)
            .with_body("application/sdp", sdp::offer(here, local, 1, false));
        self.request(request, Purpose::Invite(id), authorized).await;
    }

    async fn hold(&mut self, id: u32, on: bool, authorized: bool) {
        let asked = self
            .pending
            .values()
            .any(|p| matches!(p.purpose, Purpose::Hold(of, _) if of == id));
        let here = self.here;
        let Some(call) = self
            .calls
            .get_mut(&id)
            .filter(|c| c.stage == Stage::Talking)
        else {
            return;
        };
        // One change after the other.
        if asked || call.unconfirmed.is_some() {
            call.hold_at = Some((Instant::now() + T1, on));
            return;
        }
        call.hold_at = None;
        if call.held == on {
            self.out.push(Event::Held { id, on });
            return;
        }
        let (Some(local), Some(media)) = (&call.local, &call.media) else {
            return;
        };
        call.version += 1;
        // No reason to talk about the codec again.
        let local = Local {
            port: local.port,
            codecs: vec![media.codec],
        };
        let body = sdp::offer(here, &local, call.version, on);
        let Some(mut request) = self.in_call(id, "INVITE") else {
            return;
        };
        request
            .add("Contact", self.contact.clone())
            .add("Allow", ALLOW)
            .with_body("application/sdp", body);
        self.request(request, Purpose::Hold(id, on), authorized)
            .await;
    }

    /// The router has answered.
    async fn holds(&mut self, id: u32, on: bool, answer: &Message, code: u16) {
        let Some(call) = self.calls.get_mut(&id) else {
            return;
        };
        match code {
            200..300 => {
                let codecs = call.local.as_ref().map_or(&[][..], |l| &l.codecs);
                if let Some(media) = sdp::read(&answer.body, codecs)
                    && call.media.as_ref() != Some(&media)
                {
                    call.media = Some(media.clone());
                    self.out.push(Event::Media { id, media });
                }
                call.held = on;
                self.confirm(id).await;
            }
            // Who made the call waits longer, so that only one tries again.
            491 => {
                let wait = Duration::from_millis(if call.ours { 2500 } else { 1000 });
                let wanted = call.hold_at.map_or(on, |(_, wanted)| wanted);
                call.hold_at = Some((Instant::now() + wait, wanted));
                return;
            }
            408 | 481 => {
                self.bye(id).await;
                return self.end(id, End::Unreachable);
            }
            _ => call.held = on,
        }
        self.out.push(Event::Held { id, on });
    }

    /// Asks the router to put the one on hold in our place in the other call
    /// (RFC 3515 and 3891).
    async fn join(&mut self, held: u32, other: u32) {
        let talks = |id| {
            self.calls
                .get(&id)
                .filter(|c| c.stage == Stage::Talking && self.join.is_none())
        };
        let (Some(_), Some(target)) = (talks(held), talks(other)) else {
            self.out.push(Event::Joined(false));
            return;
        };
        let part = |value: &str| {
            let mut text = String::new();
            for byte in value.bytes() {
                match byte {
                    b'0'..=b'9' | b'A'..=b'Z' | b'a'..=b'z' | b'-' | b'.' | b'_' => {
                        text.push(char::from(byte));
                    }
                    byte => text.push_str(&format!("%{byte:02X}")),
                }
            }
            text
        };
        let tag = |value| message::parameter(value, "tag").unwrap_or_default();
        let replaces = format!(
            "{};to-tag={};from-tag={}",
            target.call_id,
            tag(&target.there),
            tag(&target.here)
        );
        let to = format!(
            "<{}?Replaces={}>",
            message::uri(&target.there),
            part(&replaces)
        );
        let from = format!("<{}>", self.address());
        let contact = self.contact.clone();
        let Some(mut request) = self.in_call(held, "REFER") else {
            return;
        };
        request
            .add("Contact", contact)
            .add("Refer-To", to)
            .add("Referred-By", from);
        self.join = Some(Join {
            calls: [held, other],
            deadline: Instant::now() + JOIN,
            done: false,
        });
        self.request(request, Purpose::Join, false).await;
    }

    /// What counts is whether the calls end. Some routers say no and do it.
    fn join_within(&mut self, time: Duration, done: bool) {
        if let Some(join) = &mut self.join {
            join.deadline = join.deadline.min(Instant::now() + time);
            join.done |= done;
        }
    }

    /// How the router got on with it, as the first line of an answer.
    fn join_news(&mut self, news: &str) {
        let code = news
            .strip_prefix("SIP/2.0 ")
            .and_then(|n| n.get(..3))
            .and_then(|c| c.parse().ok());
        match code {
            Some(200..300) => self.join_within(DOUBT, true),
            Some(300..) => self.join_within(DOUBT, false),
            _ => {}
        }
    }

    /// A request that belongs to this call.
    fn in_call(&mut self, id: u32, method: &str) -> Option<Message> {
        let call = self.calls.get_mut(&id)?;
        call.sequence += 1;
        let mut request = Message::request(method, &call.target);
        request
            .add("From", call.here.clone())
            .add("To", call.there.clone())
            .add("Call-ID", call.call_id.clone())
            .add("CSeq", format!("{} {method}", call.sequence));
        for route in &call.route {
            request.add("Route", route.clone());
        }
        Some(request)
    }

    async fn hang_up(&mut self, id: u32) {
        let Some(call) = self.calls.get_mut(&id) else {
            return;
        };
        match call.stage {
            Stage::Dialling => {
                call.stage = Stage::Stopping;
                self.cancel(id).await;
            }
            Stage::Ringing => {
                if let Some(invite) = call.invite.take() {
                    self.refuse(&invite, 486, "Busy Here").await;
                }
                self.end(id, End::Normal);
            }
            Stage::Talking => {
                self.bye(id).await;
                self.end(id, End::Normal);
            }
            Stage::Stopping => {}
        }
    }

    async fn bye(&mut self, id: u32) {
        if let Some(request) = self.in_call(id, "BYE") {
            self.request(request, Purpose::Rest, false).await;
        }
    }

    /// Only allowed after the first sign from the other side. Before that,
    /// this does nothing and is called again then.
    async fn cancel(&mut self, id: u32) {
        let Some(pending) = self
            .pending
            .values_mut()
            .find(|p| p.purpose == Purpose::Invite(id) && p.again.is_none())
        else {
            return;
        };
        // The INVITE itself gets its answer now, or never.
        pending.deadline = Instant::now() + GIVE_UP;
        let invite = pending.request.clone();
        let Start::Request { uri, .. } = &invite.start else {
            return;
        };
        let mut cancel = Message::request("CANCEL", uri);
        for name in ["Via", "Max-Forwards", "From", "To", "Call-ID", "Route"] {
            for value in invite.all(name) {
                cancel.add(name, value);
            }
        }
        let number = invite.sequence().map_or(0, |(n, _)| n);
        cancel.add("CSeq", format!("{number} CANCEL"));
        self.send(&cancel.bytes()).await;
        // It shares the branch with the INVITE.
        let branch = format!("{}/CANCEL", invite.branch().unwrap_or_default());
        let now = Instant::now();
        self.pending.insert(
            branch,
            Pending {
                request: cancel,
                purpose: Purpose::Rest,
                again: Some(now + T1),
                interval: T1,
                deadline: now + GIVE_UP,
                authorized: true,
            },
        );
    }

    /// Answers a request and keeps the answer in case it comes again.
    async fn reply(&mut self, request: &Message, answer: &Message) {
        let bytes = answer.bytes();
        self.send(&bytes).await;
        self.remember(request, bytes);
    }

    fn remember(&mut self, request: &Message, bytes: Vec<u8>) {
        let key = key(request);
        self.answers.retain(|(k, _)| *k != key);
        if self.answers.len() == ANSWERS {
            self.answers.pop_front();
        }
        self.answers.push_back((key, bytes));
    }

    async fn refuse(&mut self, request: &Message, code: u16, reason: &str) {
        let mut answer = Message::answer(request, code, reason);
        tag(&mut answer, &token());
        self.reply(request, &answer).await;
    }

    async fn answer_call(&mut self, id: u32, local: Local) {
        let (here, contact) = (self.here, self.contact.clone());
        let Some(call) = self
            .calls
            .get_mut(&id)
            .filter(|c| c.stage == Stage::Ringing)
        else {
            return;
        };
        let Some(invite) = call.invite.take() else {
            return;
        };
        let media = sdp::read(&invite.body, &local.codecs);
        let Some(media) = media else {
            self.refuse(&invite, 488, "Not Acceptable Here").await;
            return self.end(id, End::NoCodec);
        };
        let mut answer = Message::answer(&invite, 200, "OK");
        answer
            .set("To", call.here.clone())
            .add("Contact", contact)
            .add("Allow", ALLOW)
            .with_body("application/sdp", sdp::answer(here, &local, &media, 1));
        call.stage = Stage::Talking;
        call.local = Some(local);
        call.media = Some(media.clone());
        call.unconfirmed = Some(unconfirmed(answer.bytes()));
        self.reply(&invite, &answer).await;
        self.out.push(Event::Media { id, media });
        self.out.push(Event::Answered(id));
    }

    fn next_timer(&self) -> Option<Instant> {
        let pending = self
            .pending
            .values()
            .flat_map(|p| [Some(p.deadline), p.again])
            .flatten();
        let unconfirmed = self
            .calls
            .values()
            .filter_map(|c| c.unconfirmed.as_ref())
            .map(|u| u.again.min(u.deadline));
        let holds = self
            .calls
            .values()
            .filter_map(|c| c.hold_at)
            .map(|(at, _)| at);
        let join = self.join.as_ref().map(|j| j.deadline);
        pending
            .chain(unconfirmed)
            .chain(holds)
            .chain(join)
            .chain(self.renew)
            .min()
    }

    /// Whether to start over with a new socket.
    async fn timer(&mut self) -> bool {
        let now = Instant::now();
        let mut again = Vec::new();
        let mut late = Vec::new();
        for (branch, pending) in &mut self.pending {
            if pending.deadline <= now {
                late.push(branch.clone());
            } else if pending.again.is_some_and(|a| a <= now) {
                pending.interval = (pending.interval * 2).min(T2);
                pending.again = Some(now + pending.interval);
                again.push(pending.request.bytes());
            }
        }
        let mut lost = Vec::new();
        for (id, call) in &mut self.calls {
            if let Some(open) = &mut call.unconfirmed {
                if open.deadline <= now {
                    lost.push(*id);
                } else if open.again <= now {
                    open.interval = (open.interval * 2).min(T2);
                    open.again = now + open.interval;
                    again.push(open.bytes.clone());
                }
            }
        }
        for bytes in again {
            self.send(&bytes).await;
        }
        for id in lost {
            self.bye(id).await;
            self.end(id, End::Unreachable);
        }
        for branch in late {
            let Some(pending) = self.pending.remove(&branch) else {
                continue;
            };
            match pending.purpose {
                Purpose::Register => {
                    self.set_state(State::Unreachable);
                    // The address may be another one by now.
                    if self.calls.is_empty() {
                        self.renew = Some(now + self.delay);
                        self.delay = (self.delay * 2).min(RETRY_MAX);
                    } else {
                        self.renew = Some(now + RETRY_MIN);
                    }
                }
                Purpose::Invite(id) => self.end(id, End::Unreachable),
                Purpose::Hold(id, _) => {
                    self.bye(id).await;
                    self.end(id, End::Unreachable);
                }
                Purpose::Unregister | Purpose::Join | Purpose::Rest => {}
            }
        }
        let holds: Vec<_> = self
            .calls
            .iter()
            .filter_map(|(id, c)| {
                c.hold_at
                    .filter(|(at, _)| *at <= now)
                    .map(|(_, on)| (*id, on))
            })
            .collect();
        for (id, on) in holds {
            self.hold(id, on, false).await;
        }
        if let Some(join) = self.join.take_if(|j| j.deadline <= now) {
            if join.done {
                // It is up to us to leave.
                for id in join.calls {
                    self.hang_up(id).await;
                }
            }
            self.out.push(Event::Joined(join.done));
        }
        if self.renew.is_some_and(|r| r <= now) {
            if self.state == Some(State::Unreachable) && self.calls.is_empty() {
                return true;
            }
            self.register(EXPIRES).await;
        }
        false
    }

    async fn received(&mut self, message: Message) {
        match message.start.clone() {
            Start::Response { code, .. } => self.response(message, code).await,
            Start::Request { method, .. } => self.incoming(message, &method).await,
        }
    }

    async fn response(&mut self, answer: Message, code: u16) {
        let Some(branch) = answer.branch().map(ToOwned::to_owned) else {
            return;
        };
        let Some((_, method)) = answer.sequence() else {
            return;
        };
        let method = method.to_owned();
        let key = if method == "CANCEL" {
            format!("{branch}/CANCEL")
        } else {
            branch
        };
        let Some(pending) = self.pending.get_mut(&key) else {
            // A 200 comes again when our ACK was lost.
            if method == "INVITE" && code == 200 {
                self.confirm_again(&answer).await;
            }
            return;
        };
        if code < 200 {
            pending.again = None;
            if let Purpose::Invite(id) = pending.purpose {
                pending.deadline = Instant::now() + RING;
                self.progress(id, &answer, code).await;
            } else {
                // Still without a final answer, but it is there.
                pending.deadline = Instant::now() + GIVE_UP;
            }
            return;
        }
        let Some(pending) = self.pending.remove(&key) else {
            return;
        };
        if method == "INVITE" && code >= 300 {
            self.confirm_refusal(&pending.request, &answer).await;
        }
        if matches!(code, 401 | 407) {
            let header = if code == 401 {
                "WWW-Authenticate"
            } else {
                "Proxy-Authenticate"
            };
            let challenge = answer.all(header).find_map(Challenge::parse);
            if let Some(challenge) = challenge
                && (!pending.authorized || challenge.stale)
            {
                self.challenge = Some((challenge, 0));
                return self.repeat(pending).await;
            }
        }
        match pending.purpose {
            Purpose::Register => self.registered(&answer, code),
            Purpose::Invite(id) if code < 300 => self.accepted(id, &answer).await,
            Purpose::Invite(id) => {
                let stopped = self
                    .calls
                    .get(&id)
                    .is_some_and(|c| c.stage == Stage::Stopping);
                let end = match code {
                    _ if stopped => End::Normal,
                    486 | 600 => End::Busy,
                    404 | 484 | 604 => End::NotFound,
                    603 | 403 => End::Declined,
                    408 | 480 | 487 => End::NoAnswer,
                    488 | 606 => End::NoCodec,
                    code => End::Failed(code),
                };
                self.end(id, end);
            }
            Purpose::Hold(id, on) => self.holds(id, on, &answer, code).await,
            Purpose::Join if code >= 300 => self.join_within(DOUBT, false),
            Purpose::Unregister | Purpose::Join | Purpose::Rest => {}
        }
    }

    /// The same request again, with the login.
    async fn repeat(&mut self, pending: Pending) {
        match pending.purpose {
            Purpose::Invite(id) => {
                let stopped = self
                    .calls
                    .get(&id)
                    .is_none_or(|c| c.stage == Stage::Stopping);
                if stopped {
                    return self.end(id, End::Normal);
                }
                self.invite(id, true).await;
            }
            Purpose::Hold(id, on) => self.hold(id, on, true).await,
            purpose => {
                let mut request = pending.request;
                let Some((number, method)) = request.sequence().map(|(n, m)| (n + 1, m.to_owned()))
                else {
                    return;
                };
                if matches!(purpose, Purpose::Register | Purpose::Unregister) {
                    self.register_sequence = number;
                }
                if let Some(call) = self.find(&request).and_then(|id| self.calls.get_mut(&id)) {
                    call.sequence = number;
                }
                request.set("CSeq", format!("{number} {method}"));
                self.request(request, purpose, true).await;
            }
        }
    }

    fn registered(&mut self, answer: &Message, code: u16) {
        let now = Instant::now();
        match code {
            200..300 => {
                self.delay = RETRY_MIN;
                let own = message::uri(&self.contact).to_owned();
                let granted = answer
                    .all("Contact")
                    .flat_map(|c| c.split(','))
                    .find(|c| message::uri(c).starts_with(own.as_str()))
                    .and_then(|c| message::parameter(c, "expires"))
                    .or_else(|| answer.get("Expires"))
                    .and_then(|e| e.trim().parse::<u32>().ok())
                    .unwrap_or(EXPIRES)
                    .clamp(30, EXPIRES);
                self.renew = Some(now + Duration::from_secs(u64::from(granted / 2)));
                self.set_state(State::Registered);
            }
            // Wrong login, or the phone was deleted on the router.
            401 | 403 | 404 | 407 => self.set_state(State::Rejected),
            _ => {
                self.renew = Some(now + self.delay);
                self.delay = (self.delay * 2).min(RETRY_MAX);
                self.set_state(State::Unreachable);
            }
        }
    }

    /// ACK for a refusal. It belongs to the same step as the INVITE.
    async fn confirm_refusal(&mut self, invite: &Message, answer: &Message) {
        let Start::Request { uri, .. } = &invite.start else {
            return;
        };
        let mut ack = Message::request("ACK", uri);
        for name in ["Via", "Max-Forwards", "From", "Call-ID", "Route"] {
            for value in invite.all(name) {
                ack.add(name, value);
            }
        }
        let number = invite.sequence().map_or(0, |(n, _)| n);
        ack.add("To", answer.get("To").unwrap_or_default())
            .add("CSeq", format!("{number} ACK"));
        self.send(&ack.bytes()).await;
    }

    async fn progress(&mut self, id: u32, answer: &Message, code: u16) {
        let Some(call) = self.calls.get_mut(&id) else {
            return;
        };
        if call.stage == Stage::Stopping {
            // Hung up before the first sign from the router.
            let key = format!("{}/CANCEL", answer.branch().unwrap_or_default());
            if !self.pending.contains_key(&key) {
                self.cancel(id).await;
            }
            return;
        }
        if code > 100 {
            let codecs = call.local.as_ref().map_or(&[][..], |l| &l.codecs);
            if let Some(media) = sdp::read(&answer.body, codecs)
                && call.media.as_ref() != Some(&media)
            {
                call.media = Some(media.clone());
                self.out.push(Event::Media { id, media });
            }
        }
        if code == 180 {
            self.out.push(Event::Ringing(id));
        }
    }

    async fn accepted(&mut self, id: u32, answer: &Message) {
        let Some(call) = self.calls.get_mut(&id) else {
            return;
        };
        call.there = answer.get("To").unwrap_or_default().to_owned();
        if let Some(contact) = answer.get("Contact") {
            call.target = message::uri(contact).to_owned();
        }
        call.route = answer.all("Record-Route").map(Into::into).collect();
        call.route.reverse();
        let codecs = call
            .local
            .as_ref()
            .map_or_else(Vec::new, |l| l.codecs.clone());
        let media = sdp::read(&answer.body, &codecs);
        let stopping = call.stage == Stage::Stopping;
        call.stage = Stage::Talking;
        let known = call.media.clone();
        self.confirm(id).await;
        if stopping {
            // It was taken at the same moment.
            self.bye(id).await;
            return self.end(id, End::Normal);
        }
        let Some(media) = media.or_else(|| known.clone()) else {
            self.bye(id).await;
            return self.end(id, End::NoCodec);
        };
        if known.as_ref() != Some(&media) {
            if let Some(call) = self.calls.get_mut(&id) {
                call.media = Some(media.clone());
            }
            self.out.push(Event::Media { id, media });
        }
        self.out.push(Event::Answered(id));
    }

    /// ACK for a call that was taken. It is a step of its own, but has the
    /// number of the INVITE.
    async fn confirm(&mut self, id: u32) {
        let Some(mut ack) = self.in_call(id, "ACK") else {
            return;
        };
        if let Some(call) = self.calls.get_mut(&id) {
            call.sequence -= 1;
            ack.set("CSeq", format!("{} ACK", call.sequence));
        }
        let port = self.socket.local_addr().map_or(0, |a| a.port());
        ack.add(
            "Via",
            format!(
                "SIP/2.0/UDP {}:{port};branch=z9hG4bK{};rport",
                bracketed(&self.here.to_string()),
                token()
            ),
        )
        .add("Max-Forwards", "70");
        self.send(&ack.bytes()).await;
    }

    async fn confirm_again(&mut self, answer: &Message) {
        let id = self.find(answer);
        if let Some(id) = id {
            self.confirm(id).await;
        }
    }

    fn find(&self, message: &Message) -> Option<u32> {
        let call_id = message.get("Call-ID")?;
        self.calls
            .iter()
            .find(|(_, c)| c.call_id == call_id)
            .map(|(id, _)| *id)
    }

    async fn incoming(&mut self, request: Message, method: &str) {
        if request.branch().is_none() || request.sequence().is_none() {
            return;
        }
        if method != "ACK"
            && let Some((_, bytes)) = self.answers.iter().find(|(k, _)| *k == key(&request))
        {
            // Our answer was lost.
            self.send(&bytes.clone()).await;
            return;
        }
        let call = self.find(&request);
        match (method, call) {
            ("ACK", Some(id)) => {
                if let Some(call) = self.calls.get_mut(&id) {
                    call.unconfirmed = None;
                }
            }
            ("ACK", None) => {}
            ("INVITE", None) => self.rings(request).await,
            ("INVITE" | "UPDATE", Some(id)) => self.changed(id, request, method).await,
            ("CANCEL", Some(id)) => {
                let ok = Message::answer(&request, 200, "OK");
                self.reply(&request, &ok).await;
                let ringing = self
                    .calls
                    .get_mut(&id)
                    .filter(|c| c.stage == Stage::Ringing)
                    .and_then(|c| c.invite.take());
                if let Some(invite) = ringing {
                    self.refuse(&invite, 487, "Request Terminated").await;
                    let elsewhere = request.get("Reason").is_some_and(|r| {
                        r.contains("cause=200") || r.to_ascii_lowercase().contains("elsewhere")
                    });
                    self.end(
                        id,
                        if elsewhere {
                            End::Elsewhere
                        } else {
                            End::NoAnswer
                        },
                    );
                }
            }
            ("BYE", Some(id)) => {
                let ok = Message::answer(&request, 200, "OK");
                self.reply(&request, &ok).await;
                self.end(id, End::Normal);
            }
            ("BYE" | "CANCEL" | "UPDATE", None) => {
                self.refuse(&request, 481, "Call Does Not Exist").await;
            }
            ("OPTIONS" | "INFO" | "NOTIFY", _) => {
                if method == "NOTIFY"
                    && request.get("Event").is_some_and(|e| e.starts_with("refer"))
                {
                    self.join_news(&request.body);
                }
                let mut ok = Message::answer(&request, 200, "OK");
                ok.add("Allow", ALLOW);
                if call.is_none() {
                    tag(&mut ok, &token());
                }
                self.reply(&request, &ok).await;
            }
            _ => {
                let mut no = Message::answer(&request, 405, "Method Not Allowed");
                no.add("Allow", ALLOW);
                tag(&mut no, &token());
                self.reply(&request, &no).await;
            }
        }
    }

    async fn rings(&mut self, invite: Message) {
        let from = invite.get("From").unwrap_or_default().to_owned();
        let all = [Codec::G722, Codec::Alaw, Codec::Ulaw];
        if sdp::read(&invite.body, &all).is_none() {
            return self.refuse(&invite, 488, "Not Acceptable Here").await;
        }
        let (Some(call_id), Some(to)) = (invite.get("Call-ID"), invite.get("To")) else {
            return;
        };
        let id = next_id();
        let here = format!("{to};tag={}", token());
        let mut ringing = Message::answer(&invite, 180, "Ringing");
        ringing
            .set("To", here.clone())
            .add("Contact", self.contact.clone());
        let call = Call {
            stage: Stage::Ringing,
            call_id: call_id.to_owned(),
            here,
            there: from.clone(),
            target: message::uri(invite.get("Contact").unwrap_or(&from)).to_owned(),
            route: invite.all("Record-Route").map(Into::into).collect(),
            sequence: 0,
            invite: Some(invite.clone()),
            local: None,
            media: None,
            unconfirmed: None,
            ours: false,
            version: 1,
            held: false,
            hold_at: None,
        };
        self.calls.insert(id, call);
        self.reply(&invite, &ringing).await;
        let number =
            message::user(message::uri(&from)).filter(|u| !u.eq_ignore_ascii_case("anonymous"));
        let name =
            message::display_name(&from).filter(|n| number.is_some() && Some(n) != number.as_ref());
        self.out.push(Event::Incoming { id, number, name });
    }

    /// The other side changes something in a call: on hold, another codec, or
    /// just a sign that it is still there.
    async fn changed(&mut self, id: u32, request: Message, method: &str) {
        let (here, contact) = (self.here, self.contact.clone());
        let asked = self
            .pending
            .values()
            .any(|p| matches!(p.purpose, Purpose::Hold(of, _) if of == id));
        let Some(call) = self.calls.get_mut(&id) else {
            return;
        };
        if (call.stage != Stage::Talking || asked) && method == "INVITE" {
            return self.refuse(&request, 491, "Request Pending").await;
        }
        if let Some(contact) = request.get("Contact") {
            call.target = message::uri(contact).to_owned();
        }
        let mut answer = Message::answer(&request, 200, "OK");
        answer.add("Contact", contact);
        if let Some(local) = &call.local {
            if request.body.is_empty() && method == "INVITE" {
                call.version += 1;
                let offer = sdp::offer(here, local, call.version, call.held);
                answer.with_body("application/sdp", offer);
            } else if !request.body.is_empty() {
                let Some(mut media) = sdp::read(&request.body, &local.codecs) else {
                    return self.refuse(&request, 488, "Not Acceptable Here").await;
                };
                call.version += 1;
                // On hold, it stays silent here.
                media.receive &= !call.held;
                let body = sdp::answer(here, local, &media, call.version);
                answer.with_body("application/sdp", body);
                if call.media.as_ref() != Some(&media) {
                    call.media = Some(media.clone());
                    self.out.push(Event::Media { id, media });
                }
            }
        }
        if method == "INVITE" {
            call.unconfirmed = Some(unconfirmed(answer.bytes()));
        }
        self.reply(&request, &answer).await;
    }
}

fn unconfirmed(bytes: Vec<u8>) -> Unconfirmed {
    let now = Instant::now();
    Unconfirmed {
        bytes,
        again: now + T1,
        interval: T1,
        deadline: now + GIVE_UP,
    }
}

/// The same for a request that comes again.
fn key(request: &Message) -> String {
    format!(
        "{} {}",
        request.branch().unwrap_or_default(),
        request.method().unwrap_or_default()
    )
}

/// An answer outside of a call needs a tag as well.
fn tag(answer: &mut Message, tag: &str) {
    if let Some(to) = answer.get("To").map(ToOwned::to_owned)
        && message::parameter(&to, "tag").is_none()
    {
        answer.set("To", format!("{to};tag={tag}"));
    }
}

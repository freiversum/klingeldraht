//! The IP phones of the router: creating them, their login, and calls with
//! an echo at the other end.

use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::atomic::Ordering::Relaxed;
use std::time::Duration;

use klingeldraht_sip::digest;
use klingeldraht_sip::message::{self, Message, Start};
use klingeldraht_sip::sdp::{self, Codec, Local};
use tokio::net::UdpSocket;
use tokio::sync::mpsc;

use crate::{Shared, escape, md5, monitor_line, random};

/// Always busy.
pub const BUSY: &str = "03023125999";
const REALM: &str = "fritz.box";
/// The call monitor counts IP phones from here.
const EXTENSION: u32 = 20;
const CODECS: [Codec; 3] = [Codec::G722, Codec::Alaw, Codec::Ulaw];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Phone {
    pub index: u32,
    pub username: String,
    pub password: String,
    pub name: String,
    pub id: String,
    pub outgoing: String,
    /// The numbers it rings for. Empty means all.
    pub incoming: Vec<String>,
    /// The app login that made it.
    pub owner: String,
}

impl Phone {
    pub fn internal(&self) -> String {
        (620 + self.index).to_string()
    }

    pub(crate) fn xml(&self) -> String {
        let numbers: String = self
            .incoming
            .iter()
            .map(|n| format!("<Item><Number>{n}</Number><Type>eVoIP</Type><Index>0</Index></Item>"))
            .collect();
        format!(
            "<Item><X_AVM-DE_ClientIndex>{}</X_AVM-DE_ClientIndex><X_AVM-DE_ClientUsername>{}</X_AVM-DE_ClientUsername>\
             <X_AVM-DE_ClientRegistrar>127.0.0.1</X_AVM-DE_ClientRegistrar><X_AVM-DE_PhoneName>{}</X_AVM-DE_PhoneName>\
             <X_AVM-DE_ClientId>{}</X_AVM-DE_ClientId><X_AVM-DE_OutGoingNumber>{}</X_AVM-DE_OutGoingNumber>\
             <X_AVM-DE_InComingNumbers>{numbers}</X_AVM-DE_InComingNumbers>\
             <X_AVM-DE_InternalNumber>{}</X_AVM-DE_InternalNumber></Item>",
            self.index,
            self.username,
            escape(&self.name),
            escape(&self.id),
            self.outgoing,
            self.internal()
        )
    }
}

/// The confirmation at the router.
#[derive(Debug, Default)]
pub(crate) struct Confirmation {
    pub required: bool,
    pub token: Option<String>,
    pub done: bool,
}

#[derive(Debug)]
pub(crate) enum Order {
    Ring(String),
    /// Someone takes it at another phone.
    Taken,
    /// The caller gives up, or whoever talks hangs up.
    Stop,
    /// The number that was dialled picks up.
    Answer,
    /// Only whoever came last hangs up.
    StopLast,
    /// Puts the call on hold, or takes it back.
    Hold(bool),
    /// Forgets who is logged in, as after a restart.
    Restart,
}

/// What the router makes of a request to bring two calls together.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Joining {
    #[default]
    Works,
    /// It says no, but does it.
    Odd,
    Refused,
    /// Says that it worked and leaves hanging up to the phone.
    Lazy,
}

/// Calls on hold, and how the router behaves about them.
#[derive(Debug, Default)]
pub(crate) struct Holding {
    /// The ids of the calls.
    pub held: Vec<String>,
    /// The versions of what the phone said about its sound.
    pub versions: Vec<String>,
    pub refuse: bool,
    pub joining: Joining,
    /// The pairs that were brought together.
    pub joined: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    Ringing,
    Talking,
}

struct Call {
    /// Seen from the home.
    outgoing: bool,
    stage: Stage,
    address: SocketAddr,
    call_id: String,
    /// The router and the phone, as they stand in the headers.
    here: String,
    there: String,
    target: String,
    sequence: u32,
    /// The INVITE of this call.
    invite: Message,
    /// The last number of a request from the phone.
    theirs: u32,
    /// What the call monitor calls it.
    connection: u32,
    echo: Option<tokio::task::JoinHandle<()>>,
    port: u16,
}

impl Drop for Call {
    fn drop(&mut self) {
        if let Some(echo) = &self.echo {
            echo.abort();
        }
    }
}

struct Exchange {
    socket: UdpSocket,
    port: u16,
    state: Shared,
    nonce: String,
    /// Where each phone is, by its user name.
    logins: HashMap<String, (SocketAddr, String)>,
    calls: Vec<Call>,
}

pub(crate) async fn serve(
    socket: UdpSocket,
    state: Shared,
    mut orders: mpsc::UnboundedReceiver<Order>,
) {
    let port = socket.local_addr().map_or(0, |a| a.port());
    let mut exchange = Exchange {
        socket,
        port,
        state,
        nonce: random(),
        logins: HashMap::new(),
        calls: Vec::new(),
    };
    let mut buffer = vec![0; 65_535];
    loop {
        tokio::select! {
            received = exchange.socket.recv_from(&mut buffer) => {
                if let Ok((length, from)) = received
                    && let Some(message) = Message::parse(&buffer[..length])
                {
                    exchange.received(message, from).await;
                }
            }
            order = orders.recv() => match order {
                Some(order) => exchange.order(order).await,
                None => return,
            },
        }
    }
}

/// Sends every packet back, and notes the keys.
async fn echo(socket: UdpSocket, state: Shared) {
    let mut buffer = [0; 2048];
    let mut last = None;
    while let Ok((length, from)) = socket.recv_from(&mut buffer).await {
        let packet = &buffer[..length];
        if length > 12 && packet[1] & 0x7f == 101 {
            // The end of a key comes three times with the same time.
            let time = [packet[4], packet[5], packet[6], packet[7]];
            if packet[13] & 0x80 != 0 && last != Some(time) {
                last = Some(time);
                let key = b"0123456789*#"[usize::from(packet[12]).min(11)];
                state.keys.lock().unwrap().push(char::from(key));
            }
            continue;
        }
        *state.sound.lock().unwrap() += 1;
        let _ = socket.send_to(packet, from).await;
    }
}

impl Exchange {
    async fn send(&self, message: &Message, to: SocketAddr) {
        let _ = self.socket.send_to(&message.bytes(), to).await;
    }

    fn via(&self) -> String {
        format!(
            "SIP/2.0/UDP 127.0.0.1:{};branch=z9hG4bK{}",
            self.port,
            random()
        )
    }

    fn contact(&self) -> String {
        format!("<sip:router@127.0.0.1:{}>", self.port)
    }

    fn extension(&self, address: SocketAddr) -> u32 {
        let phones = self.state.phones.lock().unwrap();
        self.logins
            .iter()
            .find(|(_, (a, _))| *a == address)
            .and_then(|(name, _)| phones.iter().find(|p| p.username == *name))
            .map_or(EXTENSION, |p| EXTENSION + p.index)
    }

    async fn sound(&self) -> (UdpSocket, u16) {
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .expect("a free port");
        let port = socket.local_addr().expect("an address").port();
        (socket, port)
    }

    async fn order(&mut self, order: Order) {
        match order {
            Order::Restart => self.logins.clear(),
            Order::Ring(caller) => {
                let phones = self.state.phones.lock().unwrap().clone();
                for phone in phones {
                    let rings =
                        phone.incoming.is_empty() || phone.incoming.contains(&"4711".into());
                    let Some((address, contact)) =
                        self.logins.get(&phone.username).filter(|_| rings).cloned()
                    else {
                        continue;
                    };
                    let from = if caller.is_empty() {
                        "\"Anonym\" <sip:anonymous@fritz.box>".to_owned()
                    } else {
                        format!("\"{caller}\" <sip:{caller}@fritz.box>")
                    };
                    let here = format!("{from};tag={}", random());
                    let there = format!("<sip:{}@fritz.box>", phone.username);
                    let (socket, port) = self.sound().await;
                    let local = Local {
                        port,
                        codecs: CODECS.into(),
                    };
                    let mut invite = Message::request("INVITE", &contact);
                    invite
                        .add("Via", self.via())
                        .add("From", here.clone())
                        .add("To", there.clone())
                        .add("Call-ID", random())
                        .add("CSeq", "11 INVITE")
                        .add("Contact", self.contact())
                        .with_body(
                            "application/sdp",
                            sdp::offer(Ipv4Addr::LOCALHOST.into(), &local, 1, false),
                        );
                    self.send(&invite, address).await;
                    self.calls.push(Call {
                        outgoing: false,
                        stage: Stage::Ringing,
                        address,
                        call_id: invite.get("Call-ID").unwrap_or_default().to_owned(),
                        here,
                        there,
                        target: contact,
                        sequence: 11,
                        invite,
                        theirs: 0,
                        connection: self.state.connection.load(Relaxed),
                        echo: Some(tokio::spawn(echo(socket, self.state.clone()))),
                        port,
                    });
                }
            }
            Order::Taken | Order::Stop => {
                let mut kept = Vec::new();
                for mut call in std::mem::take(&mut self.calls) {
                    let taken = matches!(order, Order::Taken);
                    match (call.outgoing, call.stage) {
                        (false, Stage::Ringing) => self.cancel(&call, taken).await,
                        _ if taken => kept.push(call),
                        (true, Stage::Ringing) => {
                            let mut no = Message::answer(&call.invite, 480, "Unavailable");
                            no.set("To", call.here.clone());
                            self.send(&no, call.address).await;
                            monitor_line(&self.state, "DISCONNECT", "2;0;");
                        }
                        (_, Stage::Talking) => {
                            self.within(&mut call, "BYE", None).await;
                            self.over(&call);
                        }
                    }
                }
                self.calls = kept;
            }
            Order::StopLast => {
                if let Some(at) = self.calls.iter().rposition(|c| c.stage == Stage::Talking) {
                    let mut call = self.calls.remove(at);
                    self.within(&mut call, "BYE", None).await;
                    self.over(&call);
                }
            }
            Order::Answer => {
                let (contact, state) = (self.contact(), self.state.clone());
                let mut answered = None;
                for call in &mut self.calls {
                    if call.outgoing && call.stage == Stage::Ringing {
                        call.stage = Stage::Talking;
                        let media = sdp::read(&call.invite.body, &CODECS).expect("checked before");
                        let local = Local {
                            port: call.port,
                            codecs: CODECS.into(),
                        };
                        let mut ok = Message::answer(&call.invite, 200, "OK");
                        ok.set("To", call.here.clone())
                            .add("Contact", contact.clone())
                            .with_body(
                                "application/sdp",
                                sdp::answer(Ipv4Addr::LOCALHOST.into(), &local, &media, 1),
                            );
                        answered = Some((ok, call.address));
                    }
                }
                if let Some((ok, address)) = answered {
                    self.send(&ok, address).await;
                    let extension = self.extension(address);
                    monitor_line(&state, "CONNECT", &format!("2;{extension};04066969118;"));
                }
            }
            Order::Hold(hold) => {
                let mut calls = std::mem::take(&mut self.calls);
                for call in calls.iter_mut().filter(|c| c.stage == Stage::Talking) {
                    let local = Local {
                        port: call.port,
                        codecs: CODECS.into(),
                    };
                    let mut offer = sdp::offer(Ipv4Addr::LOCALHOST.into(), &local, 1, false);
                    if hold {
                        offer = offer.replace("a=sendrecv", "a=sendonly");
                    }
                    self.within(call, "INVITE", Some(offer)).await;
                }
                self.calls = calls;
            }
        }
    }

    fn over(&self, call: &Call) {
        let mut holding = self.state.holding.lock().unwrap();
        holding.held.retain(|id| *id != call.call_id);
        drop(holding);
        if !call.outgoing {
            let others = self
                .calls
                .iter()
                .any(|c| !c.outgoing && c.stage == Stage::Talking);
            self.state.busy.store(others, Relaxed);
        }
        let line = format!("{};5;", call.connection);
        monitor_line(&self.state, "DISCONNECT", &line);
    }

    async fn cancel(&self, call: &Call, taken: bool) {
        let Start::Request { uri, .. } = &call.invite.start else {
            return;
        };
        let mut cancel = Message::request("CANCEL", uri);
        for name in ["Via", "From", "To", "Call-ID"] {
            cancel.add(name, call.invite.get(name).unwrap_or_default());
        }
        cancel.add("CSeq", "11 CANCEL");
        if taken {
            cancel.add("Reason", "SIP;cause=200;text=\"Call completed elsewhere\"");
        }
        self.send(&cancel, call.address).await;
    }

    async fn within(&self, call: &mut Call, method: &str, offer: Option<String>) {
        call.sequence += 1;
        let mut request = Message::request(method, &call.target);
        request
            .add("Via", self.via())
            .add("From", call.here.clone())
            .add("To", call.there.clone())
            .add("Call-ID", call.call_id.clone())
            .add("CSeq", format!("{} {method}", call.sequence))
            .add("Contact", self.contact());
        if let Some(offer) = offer {
            request.with_body("application/sdp", offer);
        }
        self.send(&request, call.address).await;
    }

    /// The phone behind a request, or `None` after it was sent away.
    async fn login(&self, request: &Message, from: SocketAddr) -> Option<String> {
        let (method, uri) = match &request.start {
            Start::Request { method, uri } => (method, uri),
            Start::Response { .. } => return None,
        };
        let fields: HashMap<String, String> = request
            .get("Authorization")
            .map(|h| digest::fields(h).into_iter().collect())
            .unwrap_or_default();
        let get = |name: &str| fields.get(name).map(String::as_str).unwrap_or_default();
        let phone = self
            .state
            .phones
            .lock()
            .unwrap()
            .iter()
            .find(|p| p.username == get("username"))
            .cloned();
        if let Some(phone) = &phone {
            let a1 = md5(&format!("{}:{REALM}:{}", phone.username, phone.password));
            let a2 = md5(&format!("{method}:{uri}"));
            let response = md5(&format!("{a1}:{}:{a2}", self.nonce));
            if get("response") == response && get("nonce") == self.nonce {
                return Some(phone.username.clone());
            }
            *self.state.rejected.lock().unwrap() += 1;
        }
        let mut no = Message::answer(request, 401, "Unauthorized");
        tagged(&mut no);
        no.add(
            "WWW-Authenticate",
            format!("Digest realm=\"{REALM}\", nonce=\"{}\"", self.nonce),
        );
        self.send(&no, from).await;
        None
    }

    async fn received(&mut self, message: Message, from: SocketAddr) {
        let at = self
            .calls
            .iter()
            .position(|c| Some(c.call_id.as_str()) == message.get("Call-ID"));
        let method = match &message.start {
            Start::Response { code, .. } => {
                let (Some(at), Some((number, "INVITE"))) = (at, message.sequence()) else {
                    return;
                };
                return self.answered(at, *code, number, &message).await;
            }
            Start::Request { method, .. } => method.clone(),
        };
        match (method.as_str(), at) {
            ("REGISTER", _) => {
                let Some(name) = self.login(&message, from).await else {
                    return;
                };
                let contact = message::uri(message.get("Contact").unwrap_or_default()).to_owned();
                let mut ok = Message::answer(&message, 200, "OK");
                tagged(&mut ok);
                if message.get("Expires") == Some("0") {
                    self.logins.remove(&name);
                } else {
                    ok.add("Contact", format!("<{contact}>;expires=300"));
                    self.logins.insert(name, (from, contact));
                }
                *self.state.logged_in.lock().unwrap() = self.logins.len();
                self.send(&ok, from).await;
            }
            ("INVITE", Some(at))
                if self.calls[at].stage == Stage::Talking
                    && message
                        .sequence()
                        .is_some_and(|(n, _)| n > self.calls[at].theirs) =>
            {
                self.calls[at].theirs = message.sequence().map_or(0, |(n, _)| n);
                self.phone_holds(at, &message, from).await;
            }
            ("REFER", Some(at)) => self.join(at, &message, from).await,
            // Sent again, the answer is under way.
            ("INVITE", Some(_)) if !message.all("Authorization").any(|_| true) => {}
            ("INVITE", None) => self.dialled(message, from).await,
            ("CANCEL", Some(at)) => {
                self.send(&Message::answer(&message, 200, "OK"), from).await;
                if self.calls[at].stage == Stage::Ringing {
                    let call = self.calls.remove(at);
                    let mut no = Message::answer(&call.invite, 487, "Request Terminated");
                    no.set("To", call.here.clone());
                    self.send(&no, from).await;
                    monitor_line(&self.state, "DISCONNECT", "2;0;");
                }
            }
            ("BYE", Some(at)) => {
                self.send(&Message::answer(&message, 200, "OK"), from).await;
                let call = self.calls.remove(at);
                self.over(&call);
            }
            ("BYE" | "CANCEL", None) => {
                self.send(&Message::answer(&message, 481, "No Such Call"), from)
                    .await;
            }
            _ => {}
        }
    }

    /// The phone puts a call on hold, or takes it back.
    async fn phone_holds(&mut self, at: usize, message: &Message, from: SocketAddr) {
        let answer = self.answer_to_hold(at, message);
        self.send(&answer, from).await;
    }

    fn answer_to_hold(&self, at: usize, message: &Message) -> Message {
        let call = &self.calls[at];
        let media = sdp::read(&message.body, &CODECS);
        let mut holding = self.state.holding.lock().unwrap();
        let version = message
            .body
            .lines()
            .find_map(|l| l.strip_prefix("o=- 1 ")?.split(' ').next());
        holding.versions.extend(version.map(Into::into));
        match media.filter(|_| !holding.refuse) {
            Some(media) => {
                holding.held.retain(|id| *id != call.call_id);
                if !media.send {
                    holding.held.push(call.call_id.clone());
                }
                let local = Local {
                    port: call.port,
                    codecs: CODECS.into(),
                };
                let mut ok = Message::answer(message, 200, "OK");
                ok.add("Contact", self.contact()).with_body(
                    "application/sdp",
                    sdp::answer(Ipv4Addr::LOCALHOST.into(), &local, &media, 2),
                );
                ok
            }
            None => Message::answer(message, 488, "Not Acceptable Here"),
        }
    }

    async fn join(&mut self, at: usize, message: &Message, from: SocketAddr) {
        // `<sip:…?Replaces=id%3Bto-tag%3D…%3Bfrom-tag%3D…>`
        let replaces = message
            .get("Refer-To")
            .and_then(|r| r.split_once("?Replaces="))
            .map(|(_, r)| {
                r.replace("%3B", ";")
                    .replace("%3D", "=")
                    .replace("%40", "@")
            })
            .unwrap_or_default();
        let replaces = replaces.trim_end_matches('>');
        let tag = |v| message::parameter(v, "tag").map(ToOwned::to_owned);
        let other = self.calls.iter().position(|c| {
            replaces.split(';').next() == Some(&c.call_id)
                && message::parameter(replaces, "to-tag").map(Into::into) == tag(&c.here)
                && message::parameter(replaces, "from-tag").map(Into::into) == tag(&c.there)
        });
        let joining = self.state.holding.lock().unwrap().joining;
        let other = other.filter(|o| *o != at && joining != Joining::Refused);
        let Some(other) = other else {
            let no = Message::answer(message, 603, "Decline");
            return self.send(&no, from).await;
        };
        self.state.holding.lock().unwrap().joined += 1;
        let answer = if joining == Joining::Odd {
            Message::answer(message, 501, "Not Implemented")
        } else {
            Message::answer(message, 202, "Accepted")
        };
        self.send(&answer, from).await;
        if joining != Joining::Odd {
            let call = &mut self.calls[at];
            call.sequence += 1;
            let mut news = Message::request("NOTIFY", &call.target);
            news.add("Via", "placeholder")
                .add("From", call.here.clone())
                .add("To", call.there.clone())
                .add("Call-ID", call.call_id.clone())
                .add("CSeq", format!("{} NOTIFY", call.sequence))
                .add("Event", "refer")
                .with_body("message/sipfrag", "SIP/2.0 200 OK\r\n".into());
            news.set("Via", self.via());
            self.send(&news, from).await;
        }
        if joining != Joining::Lazy {
            for at in [at.max(other), at.min(other)] {
                let mut call = self.calls.remove(at);
                self.within(&mut call, "BYE", None).await;
                self.over(&call);
            }
        }
    }

    async fn answered(&mut self, at: usize, code: u16, number: u32, answer: &Message) {
        if code < 200 {
            return;
        }
        let first = number == 11;
        let (address, target) = (self.calls[at].address, self.calls[at].target.clone());
        let mut ack = Message::request("ACK", &target);
        for name in ["From", "Call-ID"] {
            ack.add(name, answer.get(name).unwrap_or_default());
        }
        ack.add("Via", self.via())
            .add("To", answer.get("To").unwrap_or_default())
            .add("CSeq", format!("{number} ACK"));
        self.send(&ack, address).await;
        if !first {
            return;
        }
        if code >= 300 {
            self.calls.remove(at);
            return;
        }
        if self.calls[at].stage == Stage::Talking {
            return;
        }
        self.calls[at].stage = Stage::Talking;
        self.calls[at].there = answer.get("To").unwrap_or_default().to_owned();
        self.state.ringing.lock().unwrap().take();
        self.state.busy.store(true, Relaxed);
        let line = format!(
            "{};{};03023125014;",
            self.calls[at].connection,
            self.extension(address)
        );
        monitor_line(&self.state, "CONNECT", &line);
        // It stops ringing at the others.
        let mut kept = Vec::new();
        for call in std::mem::take(&mut self.calls) {
            if !call.outgoing && call.stage == Stage::Ringing {
                self.cancel(&call, true).await;
            } else {
                kept.push(call);
            }
        }
        self.calls = kept;
    }

    async fn dialled(&mut self, invite: Message, from: SocketAddr) {
        if self.login(&invite, from).await.is_none() {
            return;
        }
        let Start::Request { uri, .. } = &invite.start else {
            return;
        };
        let number = message::user(uri).unwrap_or_default();
        self.send(&Message::answer(&invite, 100, "Trying"), from)
            .await;
        let to = format!("{};tag={}", invite.get("To").unwrap_or_default(), random());
        if number == BUSY || sdp::read(&invite.body, &CODECS).is_none() {
            let mut no = Message::answer(&invite, 486, "Busy Here");
            no.set("To", to);
            self.send(&no, from).await;
            return;
        }
        let extension = self.extension(from);
        monitor_line(
            &self.state,
            "CALL",
            &format!("2;{extension};4711;{number};SIP0;"),
        );
        self.state.dialled.lock().unwrap().push(number);
        tokio::time::sleep(Duration::from_millis(20)).await;
        let mut ringing = Message::answer(&invite, 180, "Ringing");
        ringing.set("To", to.clone()).add("Contact", self.contact());
        self.send(&ringing, from).await;
        let (socket, port) = self.sound().await;
        self.calls.push(Call {
            outgoing: true,
            stage: Stage::Ringing,
            address: from,
            call_id: invite.get("Call-ID").unwrap_or_default().to_owned(),
            here: to,
            there: invite.get("From").unwrap_or_default().to_owned(),
            target: message::uri(invite.get("Contact").unwrap_or_default()).to_owned(),
            sequence: 0,
            theirs: invite.sequence().map_or(0, |(n, _)| n),
            invite,
            connection: 2,
            echo: Some(tokio::spawn(echo(socket, self.state.clone()))),
            port,
        });
    }
}

fn tagged(answer: &mut Message) {
    if let Some(to) = answer.get("To").map(ToOwned::to_owned) {
        answer.set("To", format!("{to};tag={}", random()));
    }
}

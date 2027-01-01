//! A pretend router: TR-064 over HTTP and HTTPS with Digest login, the
//! general UPnP service, and the call monitor.
//!
//! Users are `jonas` with all rights and `gast` with none. The password of
//! both is [`PASSWORD`].

pub mod capi;
mod config;
mod data;
pub mod phoneblock;
pub mod sip;

use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Bytes;
use axum::extract::{OriginalUri, State};
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use md5::{Digest, Md5};
use tokio::io::AsyncWriteExt;
use tokio::net::TcpListener;
use tokio::sync::{broadcast, mpsc};

pub use config::{Config, Forwarding};

pub const PASSWORD: &str = "Beispiel-1";
const REALM: &str = "F!Box SOAP-Auth";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rights {
    pub config: bool,
    pub app: bool,
    pub phone: bool,
}

#[derive(Debug, Clone)]
struct User {
    password: String,
    rights: Rights,
    /// The id of the app, if this is an app login.
    app: Option<String>,
}

#[derive(Debug)]
struct Inner {
    users: Mutex<HashMap<String, User>>,
    nonce: String,
    sid: String,
    ports: Mutex<(u16, u16)>,
    sip_port: u16,
    calls: broadcast::Sender<String>,
    /// Wrong passwords so far.
    rejected: Mutex<u32>,
    registrations: Mutex<Vec<HashMap<String, String>>>,
    second_factor: Mutex<bool>,
    /// Index and whether it is new.
    messages: Mutex<Vec<(u32, bool)>>,
    /// Id, name and number.
    contacts: Mutex<Vec<data::Entry>>,
    books: Mutex<Vec<(u32, String)>>,
    blocked: Mutex<Vec<(u32, String, String)>>,
    dialled: Mutex<Vec<String>>,
    /// The phone of the dialling help, empty if it is off.
    phone: Mutex<String>,
    /// Someone here has a call that was dialled.
    calling: Mutex<bool>,
    guest_network: Mutex<bool>,
    config: Mutex<Config>,
    line: Mutex<Line>,
    woken: Mutex<Vec<String>>,
    polls: Mutex<usize>,
    faxes: Mutex<Vec<capi::Fax>>,
    new_fax: Mutex<bool>,
    /// The caller while it rings and nobody has taken it.
    ringing: Mutex<Option<String>>,
    /// What the call monitor calls the last one that rang.
    connection: AtomicU32,
    /// An IP phone talks to somebody who called.
    busy: AtomicBool,
    /// A phone that was never there before is in the home network.
    joined: Mutex<bool>,
    /// Callers nobody answered, oldest first.
    missed: Mutex<Vec<String>>,
    /// The list of calls was deleted.
    forgotten: Mutex<bool>,
    phones: Mutex<Vec<sip::Phone>>,
    /// How many of them are logged in.
    logged_in: Mutex<usize>,
    confirmation: Mutex<sip::Confirmation>,
    orders: mpsc::UnboundedSender<sip::Order>,
    /// What was typed during calls, and how many packets of sound came in.
    keys: Mutex<String>,
    sound: Mutex<usize>,
    /// Nothing is answered while this is set.
    paused: AtomicBool,
    phoneblock: Mutex<phoneblock::PhoneBlock>,
    holding: Mutex<sip::Holding>,
    /// Added to each piece of sound of a fax.
    pace: std::time::Duration,
}

/// The connection to the internet.
#[derive(Debug)]
struct Line {
    connected: bool,
    /// Seconds before `since`.
    age: u64,
    since: std::time::Instant,
    address: &'static str,
    /// Bytes since the start.
    total: u64,
}

type Shared = Arc<Inner>;

/// A running router. It stops when dropped.
#[derive(Debug)]
pub struct FakeBox {
    pub http_port: u16,
    pub https_port: u16,
    pub monitor_port: u16,
    pub capi_port: u16,
    pub sip_port: u16,
    state: Shared,
    tasks: Vec<tokio::task::JoinHandle<()>>,
}

impl Drop for FakeBox {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}

async fn pause(
    State(state): State<Shared>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    while state.paused.load(Relaxed) {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    next.run(request).await
}

impl FakeBox {
    /// Starts on free ports of the loopback interface.
    pub async fn start() -> std::io::Result<Self> {
        Self::start_on(0, 0, 0, 0, 0, 0).await
    }

    /// `pace` is a delay in milliseconds, to have time for looking at a fax
    /// while it is sent.
    pub async fn start_on(
        http: u16,
        https: u16,
        monitor: u16,
        capi: u16,
        sip: u16,
        pace: u64,
    ) -> std::io::Result<Self> {
        let all = Rights {
            config: true,
            app: true,
            phone: true,
        };
        let none = Rights {
            config: false,
            app: false,
            phone: false,
        };
        let user = |rights| User {
            password: PASSWORD.into(),
            rights,
            app: None,
        };
        let (orders, received) = mpsc::unbounded_channel();
        let sip = tokio::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, sip)).await?;
        let sip_port = sip.local_addr()?.port();
        let state = Arc::new(Inner {
            users: Mutex::new([("jonas".into(), user(all)), ("gast".into(), user(none))].into()),
            nonce: random(),
            sid: random(),
            ports: Mutex::new((0, 0)),
            sip_port,
            calls: broadcast::channel(16).0,
            rejected: Mutex::new(0),
            registrations: Mutex::default(),
            second_factor: Mutex::new(false),
            messages: Mutex::new(data::MESSAGES.to_vec()),
            contacts: Mutex::new(data::contacts()),
            books: Mutex::new(vec![(0, "Familie".into()), (1, "Verein".into())]),
            blocked: Mutex::default(),
            dialled: Mutex::default(),
            phone: Mutex::new(data::PHONES[0].to_owned()),
            calling: Mutex::default(),
            guest_network: Mutex::default(),
            config: Mutex::default(),
            line: Mutex::new(Line {
                connected: true,
                age: 1_051_200,
                since: std::time::Instant::now(),
                address: "203.0.113.42",
                total: 1 << 33,
            }),
            woken: Mutex::default(),
            polls: Mutex::default(),
            faxes: Mutex::default(),
            new_fax: Mutex::default(),
            ringing: Mutex::default(),
            connection: AtomicU32::default(),
            busy: AtomicBool::default(),
            joined: Mutex::default(),
            missed: Mutex::default(),
            forgotten: Mutex::default(),
            phones: Mutex::default(),
            logged_in: Mutex::default(),
            confirmation: Mutex::default(),
            orders,
            keys: Mutex::default(),
            sound: Mutex::default(),
            paused: AtomicBool::default(),
            phoneblock: Mutex::default(),
            holding: Mutex::default(),
            pace: std::time::Duration::from_millis(pace),
        });
        let app = Router::new()
            .route("/tr64desc.xml", get(description))
            .route("/igddesc.xml", get(igd_description))
            .route("/upnp/control/{service}", post(control))
            .route("/igdupnp/control/{service}", post(igd_control))
            .route("/config.export", get(backup))
            .route("/{list}", get(list))
            .route("/phoneblock/api/link/start", post(phoneblock::start))
            .route("/phoneblock/api/link/poll", post(phoneblock::poll))
            .route("/phoneblock/api/check-prefix", get(phoneblock::check))
            .route(
                "/phoneblock/api/report-call/{phone}",
                post(phoneblock::called),
            )
            .route("/phoneblock/api/rate", post(phoneblock::rate))
            .layer(axum::middleware::from_fn_with_state(state.clone(), pause))
            .with_state(state.clone());

        let bind =
            |port| std::net::TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, port)));
        let (http, https) = (bind(http)?, bind(https)?);
        http.set_nonblocking(true)?;
        https.set_nonblocking(true)?;
        let monitor = TcpListener::bind((Ipv4Addr::LOCALHOST, monitor)).await?;
        let capi = TcpListener::bind((Ipv4Addr::LOCALHOST, capi)).await?;
        let capi_port = capi.local_addr()?.port();
        let ports = (http.local_addr()?.port(), https.local_addr()?.port());
        let monitor_port = monitor.local_addr()?.port();
        *state.ports.lock().unwrap() = ports;

        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        let cert = rcgen::generate_simple_self_signed(vec!["fritz.box".into()])
            .map_err(std::io::Error::other)?;
        let tls = axum_server::tls_rustls::RustlsConfig::from_der(
            vec![cert.cert.der().to_vec()],
            cert.signing_key.serialize_der(),
        )
        .await?;

        let plain = axum_server::from_tcp(http)?.serve(app.clone().into_make_service());
        let secure = axum_server::from_tcp_rustls(https, tls)?.serve(app.into_make_service());
        let tasks = vec![
            tokio::spawn(async move { drop(plain.await) }),
            tokio::spawn(async move { drop(secure.await) }),
            tokio::spawn(serve_monitor(monitor, state.clone())),
            tokio::spawn(capi::serve(capi, state.clone())),
            tokio::spawn(sip::serve(sip, state.clone(), received)),
        ];
        Ok(Self {
            http_port: ports.0,
            https_port: ports.1,
            monitor_port,
            capi_port,
            sip_port,
            state,
            tasks,
        })
    }

    /// Lets the phone ring. Returns how many listeners were told.
    pub fn ring(&self, caller: &str) -> usize {
        *self.state.ringing.lock().unwrap() = Some(caller.to_owned());
        let connection = match (self.state.busy.load(Relaxed), self.connection()) {
            (false, _) => 0,
            (true, last) => last.max(2) + 1,
        };
        self.state.connection.store(connection, Relaxed);
        self.order(sip::Order::Ring(caller.to_owned()));
        self.monitor_line("RING", &format!("{connection};{caller};4711;SIP0;"))
    }

    /// Someone takes the call; 40 is the answering machine.
    pub fn take(&self, extension: u32) -> usize {
        self.state.ringing.lock().unwrap().take();
        self.order(sip::Order::Taken);
        self.monitor_line(
            "CONNECT",
            &format!("{};{extension};03023125014;", self.connection()),
        )
    }

    /// The phone that rings for the dialling help is picked up.
    pub fn pick_up(&self) -> usize {
        let Some(number) = self.state.dialled.lock().unwrap().last().cloned() else {
            return 0;
        };
        *self.state.calling.lock().unwrap() = true;
        self.monitor_line("CALL", &format!("1;10;4711;{number};SIP0;"))
    }

    /// The other side takes the call.
    pub fn answer(&self) -> usize {
        if !*self.state.calling.lock().unwrap() {
            self.order(sip::Order::Answer);
            return 0;
        }
        self.monitor_line("CONNECT", "1;10;04066969118;")
    }

    pub fn hang_up_dialled(&self) -> usize {
        hang_up_dialled(&self.state)
    }

    /// Lets all questions wait, like a slow router.
    pub fn pause(&self, pause: bool) {
        self.state.paused.store(pause, Relaxed);
    }

    /// Somebody deletes the list of calls.
    pub fn forget(&self) {
        *self.state.forgotten.lock().unwrap() = true;
    }

    /// The internet fails, or is there again with another address.
    pub fn set_online(&self, on: bool) {
        let mut line = self.state.line.lock().unwrap();
        line.connected = on;
        line.age = 0;
        line.since = std::time::Instant::now();
        line.address = "203.0.113.77";
    }

    pub fn add_traffic(&self, bytes: u64) {
        self.state.line.lock().unwrap().total += bytes;
    }

    /// Someone calls in vain while nobody listens to the call monitor.
    pub fn miss(&self, caller: &str) {
        self.state.missed.lock().unwrap().push(caller.to_owned());
    }

    /// Whether the router has a name in the internet.
    pub fn set_name(&self, name: &str) {
        name.clone_into(&mut self.state.config.lock().unwrap().outside);
    }

    /// A fax comes in and is kept. As with the real one, the call monitor
    /// tells of no one who takes it and of an early end, and the list has it
    /// only when it is through.
    pub fn receive_fax(&self) -> usize {
        self.ring("04066969118");
        self.state.ringing.lock().unwrap().take();
        let state = self.state.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(3)).await;
            *state.new_fax.lock().unwrap() = true;
        });
        self.hang_up()
    }

    /// The fax is there, without a call before.
    pub fn store_fax(&self) {
        *self.state.new_fax.lock().unwrap() = true;
    }

    /// A new device joins the home network.
    pub fn join(&self) {
        *self.state.joined.lock().unwrap() = true;
    }

    pub fn hang_up(&self) -> usize {
        if let Some(caller) = self.state.ringing.lock().unwrap().take() {
            self.state.missed.lock().unwrap().push(caller);
        }
        self.order(sip::Order::Stop);
        self.monitor_line("DISCONNECT", &format!("{};0;", self.connection()))
    }

    fn connection(&self) -> u32 {
        self.state.connection.load(Relaxed)
    }

    fn order(&self, order: sip::Order) {
        let _ = self.state.orders.send(order);
    }

    /// The other end of a call with an IP phone hangs up.
    pub fn end_talk(&self) {
        self.order(sip::Order::Stop);
    }

    /// Only whoever came last hangs up.
    pub fn end_last(&self) {
        self.order(sip::Order::StopLast);
    }

    /// How many calls the IP phone has put on hold.
    pub fn held(&self) -> usize {
        self.state.holding.lock().unwrap().held.len()
    }

    /// The versions of its descriptions, they have to grow.
    pub fn hold_versions(&self) -> Vec<String> {
        self.state.holding.lock().unwrap().versions.clone()
    }

    pub fn refuse_hold(&self, refuse: bool) {
        self.state.holding.lock().unwrap().refuse = refuse;
    }

    pub fn set_joining(&self, joining: sip::Joining) {
        self.state.holding.lock().unwrap().joining = joining;
    }

    /// How many pairs of calls were brought together.
    pub fn joined(&self) -> u32 {
        self.state.holding.lock().unwrap().joined
    }

    pub fn hold(&self, hold: bool) {
        self.order(sip::Order::Hold(hold));
    }

    /// The IP phones have to log in again.
    pub fn forget_logins(&self) {
        self.order(sip::Order::Restart);
    }

    /// The IP phones that were created.
    pub fn ip_phones(&self) -> Vec<sip::Phone> {
        self.state.phones.lock().unwrap().clone()
    }

    pub fn add_ip_phone(&self, phone: sip::Phone) {
        self.state.phones.lock().unwrap().push(phone);
    }

    pub fn remove_ip_phones(&self) {
        self.state.phones.lock().unwrap().clear();
    }

    pub fn logged_in(&self) -> usize {
        *self.state.logged_in.lock().unwrap()
    }

    /// The keys that were pressed during calls.
    pub fn keys(&self) -> String {
        self.state.keys.lock().unwrap().clone()
    }

    /// Packets of sound that came in.
    pub fn sound(&self) -> usize {
        *self.state.sound.lock().unwrap()
    }

    /// Creating an IP phone has to be confirmed from now on.
    pub fn require_confirmation(&self) {
        self.state.confirmation.lock().unwrap().required = true;
    }

    /// A button on the router is pressed.
    /// What the user says on the website of the pretend PhoneBlock.
    pub fn decide_link(&self, yes: bool) {
        self.state.phoneblock.lock().unwrap().decision = Some(yes);
    }

    /// The user takes the access back there.
    pub fn unlink(&self) {
        self.state.phoneblock.lock().unwrap().linked = false;
    }

    /// Starts of checksums PhoneBlock was asked for.
    pub fn asked(&self) -> Vec<String> {
        self.state.phoneblock.lock().unwrap().asked.clone()
    }

    /// Numbers that were reported there, with what they were about.
    pub fn reports(&self) -> Vec<(String, Option<String>)> {
        self.state.phoneblock.lock().unwrap().reports.clone()
    }

    pub fn confirm(&self) {
        let mut confirmation = self.state.confirmation.lock().unwrap();
        confirmation.done = confirmation.token.is_some();
    }

    /// Whether the router waits for that.
    pub fn is_confirming(&self) -> bool {
        let confirmation = self.state.confirmation.lock().unwrap();
        confirmation.token.is_some() && !confirmation.done
    }

    fn monitor_line(&self, kind: &str, rest: &str) -> usize {
        monitor_line(&self.state, kind, rest)
    }

    pub fn rejected_logins(&self) -> u32 {
        *self.state.rejected.lock().unwrap()
    }

    /// The arguments of every `RegisterApp` so far.
    pub fn registrations(&self) -> Vec<HashMap<String, String>> {
        self.state.registrations.lock().unwrap().clone()
    }

    pub fn app_logins(&self) -> usize {
        self.state
            .users
            .lock()
            .unwrap()
            .values()
            .filter(|u| u.app.is_some())
            .count()
    }

    /// The faxes that came in over CAPI.
    pub fn faxes(&self) -> Vec<capi::Fax> {
        self.state.faxes.lock().unwrap().clone()
    }

    pub fn config(&self) -> Config {
        self.state.config.lock().unwrap().clone()
    }

    pub fn guest_network(&self) -> bool {
        *self.state.guest_network.lock().unwrap()
    }

    pub fn woken(&self) -> Vec<String> {
        self.state.woken.lock().unwrap().clone()
    }

    pub fn dialling_phone(&self) -> String {
        self.state.phone.lock().unwrap().clone()
    }

    pub fn dialled(&self) -> Vec<String> {
        self.state.dialled.lock().unwrap().clone()
    }

    /// Asks for confirmation before an app may register.
    pub fn require_second_factor(&self) {
        *self.state.second_factor.lock().unwrap() = true;
    }
}

fn random() -> String {
    let mut bytes = [0; 8];
    getrandom::fill(&mut bytes).expect("the system has a random source");
    hex(&bytes)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn md5(text: &str) -> String {
    hex(&Md5::digest(text.as_bytes()))
}

async fn serve_monitor(listener: TcpListener, state: Shared) {
    while let Ok((mut stream, _)) = listener.accept().await {
        let mut calls = state.calls.subscribe();
        tokio::spawn(async move {
            while let Ok(line) = calls.recv().await {
                if stream.write_all(line.as_bytes()).await.is_err() {
                    break;
                }
            }
        });
    }
}

// (service, id, version suffix, control path)
const SERVICES: [(&str, &str, &str); 16] = [
    ("X_AVM-DE_Auth", "X_AVM-DE_Auth", "x_auth"),
    ("X_AVM-DE_HostFilter", "X_AVM-DE_HostFilter", "x_hostfilter"),
    ("DeviceInfo", "DeviceInfo", "deviceinfo"),
    (
        "LANConfigSecurity",
        "LANConfigSecurity",
        "lanconfigsecurity",
    ),
    ("Hosts", "LanDeviceHosts", "hosts"),
    ("X_VoIP", "X_VoIP", "x_voip"),
    ("X_AVM-DE_OnTel", "X_AVM-DE_OnTel", "x_contact"),
    ("X_AVM-DE_TAM", "X_AVM-DE_TAM", "x_tam"),
    ("DeviceConfig", "DeviceConfig", "deviceconfig"),
    ("UserInterface", "UserInterface", "userif"),
    ("Time", "Time", "time"),
    ("LANHostConfigManagement", "LANHCfgMgm", "lanhostconfigmgm"),
    ("WANIPConnection", "WANIPConnection", "wanipconnection1"),
    ("X_AVM-DE_Storage", "X_AVM-DE_Storage", "x_storage"),
    ("X_AVM-DE_MyFritz", "X_AVM-DE_MyFritz", "x_myfritz"),
    ("X_AVM-DE_RemoteAccess", "X_AVM-DE_RemoteAccess", "x_remote"),
];

fn describe(services: &str) -> Response {
    xml(format!(
        "<?xml version=\"1.0\"?><root xmlns=\"urn:dslforum-org:device-1-0\"><device>\
         <deviceType>urn:dslforum-org:device:InternetGatewayDevice:1</deviceType>\
         <UDN>uuid:00000000-0000-0000-0000-000000000000</UDN>\
         <friendlyName>Attrappe</friendlyName><modelName>FRITZ!Box 0000 (Attrappe)</modelName>\
         <serviceList>{services}</serviceList></device></root>"
    ))
}

fn service(kind: &str, id: &str, control: &str) -> String {
    format!(
        "<service><serviceType>{kind}:1</serviceType><serviceId>{id}</serviceId>\
         <controlURL>{control}</controlURL><SCPDURL>/scpd.xml</SCPDURL></service>"
    )
}

async fn description() -> Response {
    let mut services: String = SERVICES
        .iter()
        .map(|(name, id, path)| {
            // The id of Hosts differs from its type on the real router, too.
            let last = if *name == "Hosts" { "Hosts" } else { name };
            service(
                &format!("urn:dslforum-org:service:{name}"),
                &format!("urn:{id}-com:serviceId:{last}1"),
                &format!("/upnp/control/{path}"),
            )
        })
        .collect();
    for i in 1..=3 {
        services += &service(
            "urn:dslforum-org:service:WLANConfiguration",
            &format!("urn:WLANConfiguration-com:serviceId:WLANConfiguration{i}"),
            &format!("/upnp/control/wlanconfig{i}"),
        )
        .replace(":1</serviceType>", &format!(":{i}</serviceType>"));
    }
    services += &service(
        "urn:dslforum-org:service:X_AVM-DE_WANFiber",
        "urn:X_AVM-DE_WANFiber-com:serviceId:X_AVM-DE_WANFiber1",
        "/upnp/control/x_wanfiber",
    );
    services += &service(
        "urn:dslforum-org:service:X_AVM-DE_AppSetup",
        "urn:X_AVM-DE_AppSetup-com:serviceId:X_AVM-DE_AppSetup1",
        "/upnp/control/x_appsetup",
    );
    describe(&services)
}

async fn igd_description() -> Response {
    describe(
        &[
            ("WANCommonInterfaceConfig", "WANCommonIFC1"),
            ("WANIPConnection", "WANIPConn1"),
        ]
        .map(|(name, path)| {
            service(
                &format!("urn:schemas-upnp-org:service:{name}"),
                &format!("urn:upnp-org:serviceId:{path}"),
                &format!("/igdupnp/control/{path}"),
            )
        })
        .concat(),
    )
}

fn xml(body: String) -> Response {
    (
        [(header::CONTENT_TYPE, "text/xml; charset=\"utf-8\"")],
        body,
    )
        .into_response()
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn answer(kind: &str, action: &str, values: &[(&str, &str)]) -> Response {
    let values: String = values
        .iter()
        .map(|(n, v)| format!("<{n}>{}</{n}>", escape(v)))
        .collect();
    xml(format!(
        "<?xml version=\"1.0\"?><s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\" \
         s:encodingStyle=\"http://schemas.xmlsoap.org/soap/encoding/\"><s:Body>\
         <u:{action}Response xmlns:u=\"{kind}\">{values}</u:{action}Response></s:Body></s:Envelope>"
    ))
}

fn fault(code: u16) -> Response {
    let body = format!(
        "<?xml version=\"1.0\"?><s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\"><s:Body><s:Fault>\
         <faultcode>s:Client</faultcode><faultstring>UPnPError</faultstring><detail>\
         <UPnPError xmlns=\"urn:dslforum-org:control-1-0\"><errorCode>{code}</errorCode>\
         <errorDescription>Error</errorDescription></UPnPError></detail></s:Fault></s:Body></s:Envelope>"
    );
    (StatusCode::INTERNAL_SERVER_ERROR, xml(body)).into_response()
}

/// Splits `Digest a="b", c=d`.
fn digest_fields(header: &str) -> HashMap<String, String> {
    let mut fields = HashMap::new();
    let mut rest = header.trim_start_matches("Digest").trim_start();
    while let Some((name, after)) = rest.split_once('=') {
        let (value, after) = match after.strip_prefix('"') {
            Some(quoted) => quoted.split_once('"').unwrap_or((quoted, "")),
            None => after.split_once(',').map_or((after, ""), |(v, a)| (v, a)),
        };
        fields.insert(name.trim().to_owned(), value.trim().to_owned());
        rest = after.trim_start_matches([',', ' ']);
    }
    fields
}

/// The user of the request, or `None` if it has to log in first.
fn authenticate(
    state: &Inner,
    method: &Method,
    uri: &str,
    headers: &HeaderMap,
) -> Option<(String, User)> {
    let fields = digest_fields(headers.get(header::AUTHORIZATION)?.to_str().ok()?);
    let field = |name: &str| fields.get(name).cloned().unwrap_or_default();
    let name = field("username");
    let user = state.users.lock().unwrap().get(&name).cloned();
    let expected = user.as_ref().map(|user| {
        let a1 = md5(&format!("{name}:{REALM}:{}", user.password));
        let a2 = md5(&format!("{method}:{uri}"));
        md5(&format!(
            "{a1}:{}:{}:{}:{}:{a2}",
            state.nonce,
            field("nc"),
            field("cnonce"),
            field("qop")
        ))
    });
    if field("nonce") == state.nonce && field("uri") == uri && expected == Some(field("response")) {
        return Some((name, user?));
    }
    *state.rejected.lock().unwrap() += 1;
    None
}

fn unauthorized(state: &Inner) -> Response {
    let challenge = format!(
        "Digest realm=\"{REALM}\", nonce=\"{}\", algorithm=MD5, qop=\"auth\"",
        state.nonce
    );
    (
        StatusCode::UNAUTHORIZED,
        [(header::WWW_AUTHENTICATE, challenge)],
    )
        .into_response()
}

/// Service type, action and arguments of a call.
fn parse_call(
    headers: &HeaderMap,
    body: &str,
) -> Option<(String, String, HashMap<String, String>)> {
    let action = headers.get("SOAPAction")?.to_str().ok()?.trim_matches('"');
    let (kind, action) = action.split_once('#')?;
    let document = roxmltree::Document::parse(body).ok()?;
    let call = document
        .descendants()
        .find(|n| n.has_tag_name((kind, action)))?;
    let arguments = call
        .children()
        .filter(roxmltree::Node::is_element)
        .map(|n| {
            (
                n.tag_name().name().to_owned(),
                n.text().unwrap_or_default().to_owned(),
            )
        })
        .collect();
    Some((kind.to_owned(), action.to_owned(), arguments))
}

/// The one that comes with a confirmation, from the head of the envelope.
fn token(body: &str) -> Option<String> {
    let document = roxmltree::Document::parse(body).ok()?;
    let token = document
        .descendants()
        .find(|n| n.has_tag_name(("avm.de", "token")))?;
    let head = token.parent()?;
    (head.tag_name().name() == "Header")
        .then(|| token.text().map(Into::into))
        .flatten()
}

async fn control(
    State(state): State<Shared>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let body = String::from_utf8_lossy(&body);
    let Some((kind, action, arguments)) = parse_call(&headers, &body) else {
        return fault(402);
    };
    let reply = |values: &[(&str, &str)]| answer(&kind, &action, values);
    let argument = |name: &str| arguments.get(name).map(String::as_str).unwrap_or_default();

    // Without a login.
    match action.as_str() {
        "GetSecurityPort" => {
            let port = state.ports.lock().unwrap().1.to_string();
            return reply(&[("NewSecurityPort", &port)]);
        }
        "X_AVM-DE_GetUserList" => {
            return reply(&[(
                "NewX_AVM-DE_UserList",
                "<List><Username last_user=\"1\">jonas</Username><Username last_user=\"0\">gast</Username></List>",
            )]);
        }
        _ => {}
    }

    let Some((name, user)) = authenticate(&state, &Method::POST, uri.path(), &headers) else {
        return unauthorized(&state);
    };
    let Rights { config, app, phone } = user.rights;
    let allowed = match action.as_str() {
        "X_AVM-DE_GetCurrentUser" => true,
        "X_AVM-DE_GetHostListPath" | "X_AVM-DE_GetMeshListPath" => app || phone,
        _ if config::for_apps(&action) || kind.contains("HostFilter") => app,
        "SetSSID" => config,
        "GetDDNSInfo" => app || phone,
        "GetInfo" if kind.contains("X_AVM-DE_MyFritz") => app || phone,
        _ if config::is_system(&kind) => config,
        "GetInfo" if kind.contains("X_AVM-DE_TAM") => phone,
        _ if kind.contains(":WLANConfiguration:") || kind.contains("WANFiber") => {
            app || phone && action == "GetInfo"
        }
        // App logins only have the restricted configuration right.
        "GetInfo" | "GetDeviceLog" | "X_AVM-DE_WakeOnLANByMACAddress" => config,
        // An app cannot register further apps.
        "RegisterApp" => user.app.is_none() && (config || phone),
        _ => phone,
    };
    if !allowed {
        return fault(606);
    }
    let link = |list: &str, query: &str| {
        // The real router names itself by address and plain port.
        let port = state.ports.lock().unwrap().0;
        format!(
            "http://127.0.0.1:{port}/{list}.lua?sid={}{query}",
            state.sid
        )
    };
    if kind.contains("X_AVM-DE_Auth") {
        let mut confirmation = state.confirmation.lock().unwrap();
        let known = confirmation.token.is_some() && token(&body) == confirmation.token;
        return match action.as_str() {
            "GetInfo" => reply(&[("NewEnabled", if confirmation.required { "1" } else { "0" })]),
            "GetState" => reply(&[(
                "NewState",
                match (known, confirmation.done) {
                    (true, true) => "authenticated",
                    (true, false) => "waitingforauth",
                    (false, _) => "stopped",
                },
            )]),
            "SetConfig" if argument("NewAction") == "start" => {
                let new = format!("{}-{}", random(), random());
                confirmation.token = Some(new.clone());
                confirmation.done = false;
                reply(&[
                    ("NewState", "waitingforauth"),
                    ("NewToken", &new),
                    ("NewMethods", "button,dtmf;*14711"),
                ])
            }
            "SetConfig" if argument("NewAction") == "stop" => {
                confirmation.token = None;
                confirmation.done = false;
                reply(&[
                    ("NewState", "stopped"),
                    ("NewToken", ""),
                    ("NewMethods", ""),
                ])
            }
            _ => fault(402),
        };
    }
    let https = state.ports.lock().unwrap().1;
    let owned = |name: &str| argument(name).to_owned();
    if let Some(result) = config::answer(
        &mut state.config.lock().unwrap(),
        &kind,
        &action,
        &owned,
        https,
    ) {
        return match result {
            Err(code) => fault(code),
            Ok(values) => {
                let values: Vec<_> = values.iter().map(|(n, v)| (*n, v.as_str())).collect();
                reply(&values)
            }
        };
    }
    let settings = state.config.lock().unwrap().clone();
    if let Some((_, index)) = kind.split_once(":WLANConfiguration:") {
        let guest = index == "3";
        let on = settings.wifi && (!guest || *state.guest_network.lock().unwrap());
        return match action.as_str() {
            "GetInfo" => reply(&[
                ("NewEnable", if on { "1" } else { "0" }),
                ("NewStatus", if on { "Up" } else { "Disabled" }),
                (
                    "NewSSID",
                    if guest {
                        &settings.guest_name
                    } else {
                        "Heimathafen"
                    },
                ),
                ("NewBeaconType", "11iandWPA3"),
                (
                    "NewX_AVM-DE_WLANGlobalEnable",
                    if settings.wifi { "1" } else { "0" },
                ),
                ("NewChannel", if index == "2" { "36" } else { "6" }),
                (
                    "NewX_AVM-DE_FrequencyBand",
                    if index == "2" { "5000" } else { "2400" },
                ),
            ]),
            "X_AVM-DE_GetWLANExtInfo" => {
                reply(&[("NewX_AVM-DE_APType", if guest { "guest" } else { "normal" })])
            }
            "X_AVM-DE_GetWLANDeviceListPath" => reply(&[(
                "NewX_AVM-DE_WLANDeviceListPath",
                &format!("/wlandevicelist.lua?sid={}", state.sid),
            )]),
            "GetSecurityKeys" => reply(&[(
                "NewKeyPassphrase",
                if guest {
                    &settings.guest_password
                } else {
                    "Beispiel-Heim-2026"
                },
            )]),
            "SetEnable" if guest => {
                *state.guest_network.lock().unwrap() = argument("NewEnable") == "1";
                reply(&[])
            }
            _ => fault(401),
        };
    }
    if kind.contains("WANFiber") {
        return reply(&[
            ("NewOpticalSignalLevel", "-18420"),
            ("NewTransmitOpticalLevel", "2310"),
        ]);
    }
    match action.as_str() {
        "GetInfo" => reply(&[
            ("NewModelName", "FRITZ!Box 0000 (Attrappe)"),
            ("NewSoftwareVersion", "000.08.54"),
        ]),
        "X_AVM-DE_GetCurrentUser" => reply(&[
            ("NewX_AVM-DE_CurrentUsername", &name),
            (
                "NewX_AVM-DE_CurrentUserRights",
                if config {
                    "<rights>all</rights>"
                } else {
                    "<rights>app</rights>"
                },
            ),
        ]),
        "GetCallList" => reply(&[("NewCallListURL", &link("calllist", ""))]),
        "GetPhonebookList" => {
            let books = state.books.lock().unwrap();
            let ids: Vec<_> = books.iter().map(|b| b.0.to_string()).collect();
            reply(&[("NewPhonebookList", &ids.join(","))])
        }
        "AddPhonebook" => {
            let mut books = state.books.lock().unwrap();
            let id = books.iter().map(|b| b.0).max().unwrap_or(0) + 1;
            books.push((id, argument("NewPhonebookName").to_owned()));
            reply(&[])
        }
        "DeletePhonebook" => {
            let id = argument("NewPhonebookID").parse().unwrap_or(0);
            if id == 0 {
                return fault(713);
            }
            state.books.lock().unwrap().retain(|b| b.0 != id);
            state.contacts.lock().unwrap().retain(|c| c.0 != id);
            reply(&[])
        }
        "GetPhonebook" => {
            let id = argument("NewPhonebookID");
            let books = state.books.lock().unwrap();
            let Some((_, name)) = books.iter().find(|b| b.0.to_string() == *id) else {
                return fault(713);
            };
            reply(&[
                ("NewPhonebookName", name),
                ("NewPhonebookExtraID", ""),
                (
                    "NewPhonebookURL",
                    &link("phonebook", &format!("&pbid={id}")),
                ),
            ])
        }
        "X_AVM-DE_GetVoIPCommonCountryCode" => {
            reply(&[("NewX_AVM-DE_LKZ", "49"), ("NewX_AVM-DE_LKZPrefix", "00")])
        }
        "X_AVM-DE_GetVoIPCommonAreaCode" => {
            reply(&[("NewX_AVM-DE_OKZ", "30"), ("NewX_AVM-DE_OKZPrefix", "0")])
        }
        "X_AVM-DE_GetNumbers" => reply(&[(
            "NewNumberList",
            "<List><Item><Number>4711</Number><Type>eVoIP</Type><Index>0</Index><Name>Internet</Name></Item>\
             <Item><Number>4712</Number><Type>eVoIP</Type><Index>1</Index><Name>Fax</Name></Item></List>",
        )]),
        "GetList" => reply(&[(
            "NewTAMList",
            &if settings.machine {
                data::MACHINES.to_owned()
            } else {
                data::MACHINES.replacen("<Enable>1", "<Enable>0", 1)
            },
        )]),
        "GetMessageList" if argument("NewIndex") == "0" => {
            reply(&[("NewURL", &link("tamcalllist", ""))])
        }
        "GetMessageList" => fault(713),
        "MarkMessage" | "DeleteMessage" => {
            let mut messages = state.messages.lock().unwrap();
            let index: Option<u32> = argument("NewMessageIndex").parse().ok();
            let Some(at) = messages.iter().position(|(i, _)| Some(*i) == index) else {
                return fault(713);
            };
            if action == "DeleteMessage" {
                messages.remove(at);
            } else {
                messages[at].1 = argument("NewMarkedAsRead") == "0";
            }
            reply(&[])
        }
        "X_AVM-DE_GetClients" => {
            let phones = state.phones.lock().unwrap();
            let list: String = phones.iter().map(sip::Phone::xml).collect();
            reply(&[(
                "NewX_AVM-DE_ClientList",
                &format!("<X_AVM-DE_ClientList><List>{list}</List></X_AVM-DE_ClientList>"),
            )])
        }
        "X_AVM-DE_GetClient3" => {
            let phones = state.phones.lock().unwrap();
            let wanted = argument("NewX_AVM-DE_ClientIndex");
            match phones.iter().find(|p| p.index.to_string() == wanted) {
                Some(phone) => reply(&[
                    ("NewX_AVM-DE_ClientUsername", &phone.username),
                    ("NewX_AVM-DE_ClientRegistrar", "127.0.0.1"),
                    (
                        "NewX_AVM-DE_ClientRegistrarPort",
                        &state.sip_port.to_string(),
                    ),
                    ("NewX_AVM-DE_PhoneName", &phone.name),
                    ("NewX_AVM-DE_InternalNumber", &phone.internal()),
                ]),
                None => fault(713),
            }
        }
        "X_AVM-DE_SetClient4" => {
            {
                let mut confirmation = state.confirmation.lock().unwrap();
                if confirmation.required
                    && !(confirmation.done && token(&body) == confirmation.token)
                {
                    return fault(866);
                }
                confirmation.token = None;
                confirmation.done = false;
            }
            let plain = |text: &str| {
                text.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-._".contains(&b))
            };
            let (username, password) = (
                argument("NewX_AVM-DE_ClientUsername"),
                argument("NewX_AVM-DE_ClientPassword"),
            );
            let index: Option<u32> = argument("NewX_AVM-DE_ClientIndex").parse().ok();
            let Some(index) = index.filter(|i| *i < 10) else {
                return fault(402);
            };
            let mut phones = state.phones.lock().unwrap();
            if !(4..=64).contains(&username.len())
                || !(8..=64).contains(&password.len())
                || !plain(username)
                || !plain(password)
                || phones
                    .iter()
                    .any(|p| p.username == username && p.index != index)
            {
                return fault(402);
            }
            let incoming = argument("NewX_AVM-DE_InComingNumbers");
            let incoming = if incoming.is_empty() {
                Vec::new()
            } else {
                let Ok(list) = roxmltree::Document::parse(incoming) else {
                    return fault(402);
                };
                list.descendants()
                    .filter(|n| n.has_tag_name("Number"))
                    .filter_map(|n| n.text().map(Into::into))
                    .collect()
            };
            let phone = sip::Phone {
                index,
                username: username.to_owned(),
                password: password.to_owned(),
                name: argument("NewX_AVM-DE_PhoneName").to_owned(),
                id: argument("NewX_AVM-DE_ClientId").to_owned(),
                outgoing: argument("NewX_AVM-DE_OutGoingNumber").to_owned(),
                incoming,
                owner: name.clone(),
            };
            phones.retain(|p| p.index != index);
            let internal = phone.internal();
            phones.push(phone);
            reply(&[("NewX_AVM-DE_InternalNumber", &internal)])
        }
        "X_AVM-DE_DeleteClient" => {
            let wanted = argument("NewX_AVM-DE_ClientIndex");
            state
                .phones
                .lock()
                .unwrap()
                .retain(|p| p.index.to_string() != wanted);
            reply(&[])
        }
        "X_AVM-DE_DialGetConfig" => reply(&[(
            "NewX_AVM-DE_PhoneName",
            state.phone.lock().unwrap().as_str(),
        )]),
        "X_AVM-DE_DialSetConfig" => {
            let phone = argument("NewX_AVM-DE_PhoneName");
            if !phone.is_empty() && !data::PHONES.contains(&phone) {
                return fault(402);
            }
            phone.clone_into(&mut state.phone.lock().unwrap());
            reply(&[])
        }
        "X_AVM-DE_GetPhonePort" => match argument("NewIndex")
            .parse::<usize>()
            .ok()
            .and_then(|i| data::PHONES.get(i.checked_sub(1)?))
        {
            Some(phone) => reply(&[("NewX_AVM-DE_PhoneName", phone)]),
            None => fault(713),
        },
        "X_AVM-DE_DialHangup" => {
            hang_up_dialled(&state);
            reply(&[])
        }
        "X_AVM-DE_DialNumber" => {
            let number = argument("NewX_AVM-DE_PhoneNumber").to_owned();
            state.dialled.lock().unwrap().push(number);
            reply(&[])
        }
        "GetPhonebookEntryUID" => {
            let place = (
                argument("NewPhonebookID").parse(),
                argument("NewPhonebookEntryUniqueID").parse(),
            );
            let contacts = state.contacts.lock().unwrap();
            match contacts
                .iter()
                .find(|c| (Ok(c.0), Ok(c.1)) == (place.0.clone(), place.1.clone()))
            {
                Some((_, _, entry)) => reply(&[("NewPhonebookEntryData", entry)]),
                None => fault(713),
            }
        }
        "SetPhonebookEntryUID" => {
            let Ok(book) = argument("NewPhonebookID").parse() else {
                return fault(402);
            };
            let Some(entry) = argument("NewPhonebookEntryData")
                .find("<contact>")
                .map(|at| argument("NewPhonebookEntryData")[at..].to_owned())
                .filter(|e| roxmltree::Document::parse(e).is_ok())
            else {
                return fault(402);
            };
            let known = entry
                .split_once("<uniqueid>")
                .and_then(|(_, rest)| rest.split_once('<'))
                .and_then(|(id, _)| id.parse::<u32>().ok());
            let mut contacts = state.contacts.lock().unwrap();
            let id = known.unwrap_or_else(|| contacts.iter().map(|c| c.1).max().unwrap_or(0) + 1);
            let entry = if known.is_some() {
                entry
            } else {
                entry.replace(
                    "</contact>",
                    &format!("<uniqueid>{id}</uniqueid></contact>"),
                )
            };
            contacts.retain(|c| c.1 != id);
            contacts.push((book, id, entry));
            reply(&[("NewPhonebookEntryUniqueID", &id.to_string())])
        }
        "DeletePhonebookEntryUID" => {
            let id = argument("NewPhonebookEntryUniqueID").parse().ok();
            state.contacts.lock().unwrap().retain(|c| Some(c.1) != id);
            reply(&[])
        }
        "GetCallBarringList" => reply(&[("NewPhonebookURL", &link("phonebook", "&pbid=258"))]),
        "SetCallBarringEntry" => {
            let entry = argument("NewPhonebookEntryData");
            let Ok(entry) = roxmltree::Document::parse(entry) else {
                return fault(402);
            };
            let text = |tag: &str| {
                entry
                    .descendants()
                    .find(|n| n.has_tag_name(tag))
                    .and_then(|n| n.text())
                    .unwrap_or_default()
                    .to_owned()
            };
            let mut blocked = state.blocked.lock().unwrap();
            let id = blocked.iter().map(|b| b.0).max().unwrap_or(0) + 1;
            blocked.push((id, text("realName"), text("number")));
            reply(&[("NewPhonebookEntryUniqueID", &id.to_string())])
        }
        "DeleteCallBarringEntryUID" => {
            let id = argument("NewPhonebookEntryUniqueID").parse().ok();
            state.blocked.lock().unwrap().retain(|b| Some(b.0) != id);
            reply(&[])
        }
        // This one comes without a host.
        "X_AVM-DE_GetHostListPath" => reply(&[(
            "NewX_AVM-DE_HostListPath",
            &format!("/devicehostlist.lua?sid={}", state.sid),
        )]),
        "X_AVM-DE_GetMeshListPath" => reply(&[(
            "NewX_AVM-DE_MeshListPath",
            &format!("/meshlist.lua?sid={}", state.sid),
        )]),
        "X_AVM-DE_WakeOnLANByMACAddress" => {
            let mac = argument("NewMACAddress").to_owned();
            state.woken.lock().unwrap().push(mac);
            reply(&[])
        }
        "RegisterApp" => {
            if *state.second_factor.lock().unwrap() {
                return fault(866);
            }
            let (username, password) = (argument("NewAppUsername"), argument("NewAppPassword"));
            if !(1..=32).contains(&username.len())
                || !username.starts_with(|c: char| c.is_ascii_alphabetic())
            {
                return fault(830);
            }
            if !(8..=32).contains(&password.len()) {
                return fault(832);
            }
            let id = argument("NewAppId");
            let mut users = state.users.lock().unwrap();
            if users.keys().any(|u| u.eq_ignore_ascii_case(username)) {
                return fault(831);
            }
            users.retain(|_, u| u.app.as_deref() != Some(id));
            let granted = |name| matches!(argument(name), "RO" | "RW");
            users.insert(
                username.to_owned(),
                User {
                    password: password.to_owned(),
                    rights: Rights {
                        config: false,
                        app: app && granted("NewAppRight"),
                        phone: phone && granted("NewPhoneRight"),
                    },
                    app: Some(id.to_owned()),
                },
            );
            state.registrations.lock().unwrap().push(arguments.clone());
            reply(&[])
        }
        _ => fault(401),
    }
}

async fn igd_control(State(state): State<Shared>, headers: HeaderMap, body: Bytes) -> Response {
    let Some((kind, action, _)) = parse_call(&headers, &String::from_utf8_lossy(&body)) else {
        return fault(402);
    };
    let (connected, uptime, address, total) = {
        let line = state.line.lock().unwrap();
        let uptime = line.age + line.since.elapsed().as_secs();
        (line.connected, uptime, line.address, line.total)
    };
    match action.as_str() {
        "GetStatusInfo" => answer(
            &kind,
            &action,
            &[
                (
                    "NewConnectionStatus",
                    if connected {
                        "Connected"
                    } else {
                        "Disconnected"
                    },
                ),
                ("NewLastConnectionError", "ERROR_NONE"),
                ("NewUptime", &if connected { uptime } else { 0 }.to_string()),
            ],
        ),
        "GetAddonInfos" => answer(
            &kind,
            &action,
            &[
                ("NewByteSendRate", &data::rate(&state.polls, 762_500, 5)),
                (
                    "NewByteReceiveRate",
                    &data::rate(&state.polls, 10_525_000, 0),
                ),
                ("NewX_AVM_DE_TotalBytesReceived64", &total.to_string()),
                ("NewX_AVM_DE_TotalBytesSent64", &(total / 8).to_string()),
            ],
        ),
        "GetCommonLinkProperties" => answer(
            &kind,
            &action,
            &[
                ("NewWANAccessType", "X_AVM-DE_Fiber"),
                ("NewLayer1UpstreamMaxBitRate", "500000000"),
                ("NewLayer1DownstreamMaxBitRate", "1000000000"),
                ("NewPhysicalLinkStatus", "Up"),
            ],
        ),
        "GetExternalIPAddress" => {
            let address = if connected { address } else { "0.0.0.0" };
            answer(&kind, &action, &[("NewExternalIPAddress", address)])
        }
        "X_AVM_DE_GetExternalIPv6Address" => answer(
            &kind,
            &action,
            &[
                ("NewExternalIPv6Address", "2001:db8:42:1::1"),
                ("NewPrefixLength", "64"),
            ],
        ),
        "X_AVM_DE_GetIPv6Prefix" => answer(
            &kind,
            &action,
            &[
                ("NewIPv6Prefix", "2001:db8:42:100::"),
                ("NewPrefixLength", "56"),
            ],
        ),
        _ => fault(401),
    }
}

/// The lists, protected by the session id in the link.
async fn list(State(state): State<Shared>, OriginalUri(uri): OriginalUri) -> Response {
    let query: HashMap<&str, &str> = uri
        .query()
        .unwrap_or_default()
        .split('&')
        .filter_map(|p| p.split_once('='))
        .collect();
    if query.get("sid") != Some(&state.sid.as_str()) {
        return StatusCode::FORBIDDEN.into_response();
    }
    match uri.path() {
        "/calllist.lua" => xml(data::calls(
            *state.new_fax.lock().unwrap(),
            &state.missed.lock().unwrap(),
            *state.forgotten.lock().unwrap(),
        )),
        "/phonebook.lua" if query.get("pbid") == Some(&"258") => {
            xml(data::blocked(&state.blocked.lock().unwrap()))
        }
        "/download.lua" => {
            let path = query.get("path").copied().unwrap_or_default();
            if path.replace("%2F", "/").starts_with("/data/tam/rec/rec.0.") {
                ([(header::CONTENT_TYPE, "audio/x-wav")], data::recording()).into_response()
            } else if path.replace("%2F", "/") == "/data/faxbox/fax.pdf" {
                ([(header::CONTENT_TYPE, "application/pdf")], data::fax()).into_response()
            } else {
                StatusCode::NOT_FOUND.into_response()
            }
        }
        "/phonebook.lua" => data::phonebook(
            &state.contacts.lock().unwrap(),
            query.get("pbid").copied().unwrap_or_default(),
        )
        .map_or_else(|| StatusCode::NOT_FOUND.into_response(), xml),
        "/tamcalllist.lua" => xml(data::messages(&state.messages.lock().unwrap())),
        "/devicehostlist.lua" => xml(data::hosts(
            &state.config.lock().unwrap(),
            *state.joined.lock().unwrap(),
        )),
        "/meshlist.lua" => data::mesh(*state.joined.lock().unwrap()).into_response(),
        "/wlandevicelist.lua" => xml(data::RADIO.to_owned()),
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}

/// Needs the login, as the real one does.
async fn backup(
    State(state): State<Shared>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
) -> Response {
    match authenticate(&state, &Method::GET, uri.path(), &headers) {
        Some((_, user)) if user.rights.config => {
            "**** FRITZ!Box CONFIGURATION EXPORT\nPassword=$$$$BEISPIEL\n**** END OF EXPORT 0000 ****\n"
                .into_response()
        }
        _ => unauthorized(&state),
    }
}

fn monitor_line(state: &Inner, kind: &str, rest: &str) -> usize {
    let now = chrono::Local::now().format("%d.%m.%y %H:%M:%S");
    state
        .calls
        .send(format!("{now};{kind};{rest}\r\n"))
        .unwrap_or(0)
}

fn hang_up_dialled(state: &Inner) -> usize {
    if std::mem::take(&mut *state.calling.lock().unwrap()) {
        monitor_line(state, "DISCONNECT", "1;0;")
    } else {
        0
    }
}

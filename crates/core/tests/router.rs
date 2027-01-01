//! The core against the pretend router.

use std::time::Duration;

use fake_box::{FakeBox, PASSWORD};
use klingeldraht_core::calls::{Kind, Medium};
use klingeldraht_core::config::{Forwarding, From, Storage, Updates};
use klingeldraht_core::family;
use klingeldraht_core::hosts::{self, Link};
use klingeldraht_core::internet::{self, Carrier, Line};
use klingeldraht_core::monitor::{self, Event, Update};
use klingeldraht_core::phonebook::{Book, Number};
use klingeldraht_core::router::Woken;
use klingeldraht_core::wlan::{Band, Wps};
use klingeldraht_core::{Access, Endpoint, Error, Fingerprint, Router};

fn endpoint(fake: &FakeBox) -> Endpoint {
    Endpoint {
        host: "127.0.0.1".into(),
        http_port: fake.http_port,
        monitor_port: fake.monitor_port,
    }
}

async fn login(fake: &FakeBox, user: &str, password: &str) -> Result<Router, Error> {
    let router = Router::connect(&endpoint(fake)).await?;
    let fingerprint = router.fetch_fingerprint().await?;
    router
        .login(user, password.to_owned().into(), fingerprint)
        .await
}

async fn app(fake: &FakeBox) -> (Access, Router) {
    let access = login(fake, "jonas", PASSWORD)
        .await
        .unwrap()
        .register("klingeldrahttest", "Klingeldraht")
        .await
        .unwrap();
    let router = Router::open(&access).await.unwrap();
    (access, router)
}

#[tokio::test]
async fn without_login() {
    let fake = FakeBox::start().await.unwrap();
    let router = Router::connect(&endpoint(&fake)).await.unwrap();
    let gateway = router.gateway().await.unwrap();
    let state = gateway.state().await.unwrap();
    assert!(state.connected);
    assert_eq!(state.uptime.as_secs(), 1_051_200);
    assert_eq!(state.carrier, Carrier::Fiber);
    assert_eq!((state.max_down, state.max_up), (1_000_000_000, 500_000_000));
    assert_eq!(state.ipv4.as_deref(), Some("203.0.113.42"));
    assert_eq!(state.ipv6.as_deref(), Some("2001:db8:42:1::1"));
    assert_eq!(state.prefix.as_deref(), Some("2001:db8:42:100::/56"));
    let rates = gateway.rates().await.unwrap();
    assert_eq!((rates.down, rates.up), (10_525_000, 762_500));
    let users = router.users().await.unwrap();
    assert_eq!(users.len(), 2);
    assert!(users[0].name == "jonas" && users[0].last && !users[1].last);
    assert!(matches!(router.calls().await, Err(Error::LoginRequired)));
}

#[tokio::test]
async fn wrong_password_is_sent_once() {
    let fake = FakeBox::start().await.unwrap();
    assert!(matches!(
        login(&fake, "jonas", "falsch").await,
        Err(Error::WrongCredentials)
    ));
    assert_eq!(fake.rejected_logins(), 1);
}

#[tokio::test]
async fn other_certificate_gets_no_password() {
    let fake = FakeBox::start().await.unwrap();
    let router = Router::connect(&endpoint(&fake)).await.unwrap();
    let result = router
        .login(
            "jonas",
            PASSWORD.to_owned().into(),
            Fingerprint::of(b"other"),
        )
        .await;
    assert!(
        matches!(result, Err(Error::CertificateChanged { .. })),
        "{result:?}"
    );
    assert_eq!(fake.rejected_logins(), 0);
}

#[tokio::test]
async fn app_login_has_few_rights() {
    let fake = FakeBox::start().await.unwrap();
    let (access, router) = app(&fake).await;
    assert_eq!(router.current_user().await.unwrap().0, access.username);
    assert_eq!(router.calls().await.unwrap().len(), 8);
    let sent = &fake.registrations()[0];
    for (name, value) in [
        ("NewNasRight", "NO"),
        ("NewHomeautoRight", "NO"),
        ("NewAppInternetRights", "0"),
    ] {
        assert_eq!(sent[name], value, "{name}");
    }
    assert!(matches!(
        router.register("x", "x").await,
        Err(Error::NotPermitted)
    ));
}

#[tokio::test]
async fn second_setup_replaces_the_first() {
    let fake = FakeBox::start().await.unwrap();
    let (first, _) = app(&fake).await;
    let (second, _) = app(&fake).await;
    assert_ne!(first.username, second.username);
    assert_eq!(fake.app_logins(), 1);
    assert!(matches!(
        Router::open(&first).await,
        Err(Error::WrongCredentials)
    ));
}

#[tokio::test]
async fn missing_rights_and_confirmation() {
    let fake = FakeBox::start().await.unwrap();
    // Logs in, but may do nothing.
    let guest = login(&fake, "gast", PASSWORD).await.unwrap();
    assert!(matches!(guest.calls().await, Err(Error::NotPermitted)));
    fake.require_second_factor();
    let user = login(&fake, "jonas", PASSWORD).await.unwrap();
    assert!(matches!(
        user.register("x", "x").await,
        Err(Error::SecondFactorRequired)
    ));
}

#[tokio::test]
async fn calls() {
    let fake = FakeBox::start().await.unwrap();
    let calls = app(&fake).await.1.calls().await.unwrap();
    assert_eq!(calls[0].kind, Kind::Missed);
    assert_eq!(calls[1].medium, Medium::AnsweringMachine);
    assert!(calls[1].path.is_some());
    assert_eq!(calls[3].kind, Kind::Outgoing);
    assert_eq!(calls[3].number.as_deref(), Some("04066969118"));
    assert_eq!(calls[3].line.as_deref(), Some("4711"));
    assert_eq!(calls[3].minutes, 12);
    assert_eq!(
        (calls[5].kind, calls[5].number.as_deref()),
        (Kind::Rejected, None)
    );
    assert!(calls.iter().all(|c| c.date.is_some()));
}

#[tokio::test]
async fn names_from_all_phone_books() {
    let fake = FakeBox::start().await.unwrap();
    let directory = app(&fake).await.1.directory().await.unwrap();
    for (number, name) in [
        ("03023125014", "Praxis Dr. Lindner"),
        ("01713920021", "Jonas Albrecht"),
        ("004917139200 21", "Jonas Albrecht"),
        ("03023125077", "Jonas Albrecht"),
        ("04066969118", "Marlene Vogt"),
    ] {
        assert_eq!(directory.name(number), Some(name), "{number}");
    }
    assert_eq!(directory.name("02214710233"), None);
}

#[tokio::test]
async fn messages_and_hosts() {
    let fake = FakeBox::start().await.unwrap();
    let router = app(&fake).await.1;
    let machines = router.machines().await.unwrap();
    assert_eq!(machines.len(), 1, "hidden machines are left out");
    let messages = router.messages(machines[0].index).await.unwrap();
    assert_eq!(
        messages
            .iter()
            .map(|m| (m.index, m.new))
            .collect::<Vec<_>>(),
        [(3, true), (2, false), (1, false)]
    );
    assert!(matches!(
        router.messages(4).await,
        Err(Error::Router { code: 713 })
    ));

    let hosts = router.hosts().await.unwrap();
    assert_eq!(hosts[0].name, "Notebook Küche");
    assert_eq!(
        (hosts[1].link, hosts[1].speed, hosts[1].port),
        (Link::Ethernet, 2500, 1)
    );
    assert!(hosts[2].guest && !hosts[3].active);
}

#[tokio::test]
async fn internet_of_a_device() {
    let fake = FakeBox::start().await.unwrap();
    let router = app(&fake).await.1;
    let mac = "02:00:5E:10:00:36";
    let networks = router.networks().await.unwrap();
    let mut hosts = router.hosts().await.unwrap();
    router.add_radio(&mut hosts, &networks).await.unwrap();
    let mesh = router.mesh().await.unwrap();
    mesh.complete(&mut hosts);
    let stations: Vec<_> = mesh
        .stations
        .iter()
        .map(|s| (s.name.as_str(), s.version.as_deref(), s.uplink.is_some()))
        .collect();
    assert_eq!(
        stations,
        [
            ("fritz.box", Some("8.54"), false),
            ("Repeater Flur", Some("8.54"), true),
            ("Repeater Garten", Some("8.54"), false)
        ]
    );
    let place = |mac| mesh.place(hosts::find(&hosts, mac).unwrap());
    assert_eq!([place(mac), place("02:00:5E:10:00:05")], [Some(1), Some(0)]);
    assert_eq!(place("02:00:5E:10:00:30"), None, "offline");
    let via = |mac| hosts::find(&hosts, mac).unwrap().via.as_deref();
    assert_eq!(
        [via(mac), via("02:00:5E:10:00:21")],
        [Some("Repeater Flur"), None]
    );
    let radio = |mac| hosts::find(&hosts, mac).unwrap().radio.unwrap();
    assert_eq!((radio(mac).band, radio(mac).signal), (Band::Ghz5, 71));
    assert_eq!(radio("02:00:5E:10:00:34").band, Band::Ghz2);
    assert!(hosts[0].own && !hosts[1].own && hosts[1].radio.is_none());

    let internet = async || {
        let hosts = router.hosts().await.unwrap();
        hosts::find(&hosts, mac).unwrap().internet.clone().unwrap()
    };
    assert_eq!(
        (internet().await.blocked, internet().await.granted),
        (false, Some(true))
    );
    // The change is through when this returns, though the router takes a while.
    router.block_internet(mac, true).await.unwrap();
    assert_eq!(
        (internet().await.blocked, internet().await.granted),
        (true, Some(false))
    );
    router.block_internet(mac, false).await.unwrap();
    assert!(!internet().await.blocked);

    let device = router.device(mac).await.unwrap();
    let own = device
        .profiles
        .iter()
        .find(|p| p.id == device.profile)
        .unwrap();
    assert_eq!((own.name.as_str(), own.limited), ("Kinder & Co", true));
    let standard = &device.profiles[1];
    assert!(standard.name.is_empty() && standard.kind == family::Kind::Standard);
    assert_eq!(device.times.budget, Some(Duration::from_secs(7200)));
    assert_eq!(device.times.used, Duration::from_secs(5040));
    router.add_time(mac).await.unwrap();
    router.add_time(mac).await.unwrap();
    let times = router.device(mac).await.unwrap().times;
    assert_eq!((times.extra, times.waiting), (Duration::from_secs(2700), 1));
    router.set_profile(mac, &standard.id).await.unwrap();
    assert_eq!(router.device(mac).await.unwrap().profile, standard.id);

    // The repeater is not to be cut off.
    let repeater = "02:00:5E:10:00:02";
    let hosts = router.hosts().await.unwrap();
    let access = hosts::find(&hosts, repeater).unwrap().internet.as_ref();
    assert!(!access.unwrap().editable);
    assert!(matches!(
        router.block_internet(repeater, true).await,
        Err(Error::Router { code: 880 })
    ));

    assert!(hosts::find(&hosts, repeater).unwrap().update);
    router.update_device(repeater).await.unwrap();
    let hosts = router.hosts().await.unwrap();
    assert!(!hosts::find(&hosts, repeater).unwrap().update);

    assert!(!router.wakes_on_access(mac).await.unwrap());
    router.set_wakes_on_access(mac, true).await.unwrap();
    assert!(router.wakes_on_access(mac).await.unwrap());

    let guest = login(&fake, "gast", PASSWORD).await.unwrap();
    assert!(matches!(guest.profiles().await, Err(Error::NotPermitted)));
}

#[tokio::test]
async fn tickets_run_out() {
    let fake = FakeBox::start().await.unwrap();
    let router = app(&fake).await.1;
    for _ in 0..12 {
        assert_eq!(router.ticket().await.unwrap().unwrap().len(), 6);
    }
    assert_eq!(router.ticket().await.unwrap(), None);
    router.discard_tickets().await.unwrap();
    assert!(router.ticket().await.unwrap().is_some());
}

#[tokio::test]
async fn wake_with_full_rights() {
    let fake = FakeBox::start().await.unwrap();
    let user = login(&fake, "jonas", PASSWORD).await.unwrap();
    assert_eq!(
        user.wake("02:00:5E:10:00:30").await.unwrap(),
        Woken::ByRouter
    );
    assert!(user.wake("Unsinn").await.is_err());
}

#[tokio::test]
async fn ring_and_reconnect() {
    let fake = FakeBox::start().await.unwrap();
    let ports = (fake.http_port, fake.https_port, fake.monitor_port);
    let (sender, mut updates) = tokio::sync::mpsc::channel(8);
    let watcher = tokio::spawn(monitor::watch(
        "127.0.0.1".into(),
        fake.monitor_port,
        sender,
    ));
    let mut next = async || {
        tokio::time::timeout(Duration::from_secs(10), updates.recv())
            .await
            .unwrap()
            .unwrap()
    };
    assert_eq!(next().await, Update::Connected);
    while fake.ring("03023125014") == 0 {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let ring = Event::Ring {
        connection: 0,
        caller: Some("03023125014".into()),
        line: "4711".into(),
    };
    assert_eq!(next().await, Update::Call(ring));

    // The router restarts. The connection has to come back by itself.
    drop(fake);
    assert!(matches!(next().await, Update::Disconnected { .. }));
    let _fake = FakeBox::start_on(ports.0, ports.1, ports.2, 0, 0, 0)
        .await
        .unwrap();
    loop {
        if next().await == Update::Connected {
            break;
        }
    }
    drop(updates);
    tokio::time::timeout(Duration::from_secs(5), watcher)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn recordings() {
    let fake = FakeBox::start().await.unwrap();
    let router = app(&fake).await.1;
    let messages = router.messages(0).await.unwrap();
    let wav = router.recording(&messages[0]).await.unwrap();
    assert!(wav.starts_with(b"RIFF") && wav.len() > 10_000);
    router.mark_message(&messages[0], false).await.unwrap();
    router.delete_message(&messages[1]).await.unwrap();
    let after = router.messages(0).await.unwrap();
    assert_eq!(after.len(), messages.len() - 1);
    assert!(messages[0].new && !after[0].new);
    assert!(matches!(
        router.delete_message(&messages[1]).await,
        Err(Error::Router { code: 713 })
    ));
}

#[tokio::test]
async fn dialling_and_blocking() {
    let fake = FakeBox::start().await.unwrap();
    let router = app(&fake).await.1;
    assert_eq!(
        router.dialling_phone().await.unwrap().as_deref(),
        Some("DECT: Mobilteil 1")
    );
    router.dial("030 23125-014").await.unwrap();
    assert_eq!(fake.dialled(), ["03023125014"]);

    let phones = router.phones().await.unwrap();
    assert_eq!(
        phones,
        ["DECT: Mobilteil 1", "DECT: Mobilteil 2", "FON1: Telefon"]
    );
    router.set_dialling_phone(&phones[2]).await.unwrap();
    assert_eq!(fake.dialling_phone(), "FON1: Telefon");
    assert_eq!(
        router.dialling_phone().await.unwrap().as_ref(),
        Some(&phones[2])
    );
    assert!(router.set_dialling_phone("FON9: Nobody").await.is_err());
    router.stop_dialling().await.unwrap();
    assert!(router.blocked().await.unwrap().is_empty());
    router.block("02214710233", "Müller & <Co>").await.unwrap();
    let blocked = router.blocked().await.unwrap();
    assert_eq!(blocked[0].name, "Müller & <Co>");
    assert_eq!(blocked[0].numbers[0].number, "02214710233");
    router.unblock(blocked[0].id.unwrap()).await.unwrap();
    assert!(router.blocked().await.unwrap().is_empty());
}

#[tokio::test]
async fn changes_the_phone_book() {
    let fake = FakeBox::start().await.unwrap();
    let router = app(&fake).await.1;
    let number = |kind: &str, number: &str| Number {
        kind: kind.into(),
        number: number.into(),
    };
    router
        .add_contact(0, "Möbel & <Co>", &[number("work", "0221 4710233")])
        .await
        .unwrap();
    let find = async |name: &str| {
        let contacts = router.contacts().await.unwrap();
        contacts.into_iter().find(|c| c.name == name)
    };
    let new = find("Möbel & <Co>").await.unwrap();
    assert_eq!(new.book, Some(0));
    assert_eq!(new.numbers, [number("work", "0221 4710233")]);

    let old = find("Marlene Vogt").await.unwrap();
    assert_eq!(old.book, Some(1));
    let mut numbers = old.numbers.clone();
    numbers.push(number("mobile", "0171 5550000"));
    router
        .edit_contact(&old, "Marlene Vogt-Lindner", &numbers)
        .await
        .unwrap();
    let edited = find("Marlene Vogt-Lindner").await.unwrap();
    assert_eq!((edited.book, edited.id), (old.book, old.id));
    assert_eq!(edited.numbers, numbers);
    // With what was true before, nothing is overwritten.
    assert!(matches!(
        router.edit_contact(&old, "X", &numbers).await,
        Err(Error::Changed)
    ));
    router.delete_contact(&edited).await.unwrap();
    assert!(find("Marlene Vogt-Lindner").await.is_none());

    router.add_book("Chor & Co").await.unwrap();
    let (books, _) = router.phone_books().await.unwrap();
    let names: Vec<_> = books.iter().map(|b| b.name.as_str()).collect();
    assert_eq!(names, ["Familie", "Verein", "Chor & Co"]);
    router
        .add_contact(books[2].id, "Alt", &[number("home", "1")])
        .await
        .unwrap();
    let other = Book {
        name: "Verein".into(),
        ..books[2]
    };
    assert!(matches!(
        router.delete_book(&other).await,
        Err(Error::Changed)
    ));
    router.delete_book(&books[2]).await.unwrap();
    assert!(find("Alt").await.is_none());
    assert!(router.delete_book(&books[0]).await.is_err());
}

#[tokio::test]
async fn joins_by_button() {
    let fake = FakeBox::start().await.unwrap();
    let router = app(&fake).await.1;
    assert_eq!(router.wps().await.unwrap(), Wps::Off);
    router.enable_wps().await.unwrap();
    assert_eq!(router.wps().await.unwrap(), Wps::Ready);
    router.start_wps(true).await.unwrap();
    assert_eq!(router.wps().await.unwrap(), Wps::Running);
    router.start_wps(false).await.unwrap();
    assert_eq!(router.wps().await.unwrap(), Wps::Ready);
    assert_eq!(router.join_by_button().await.unwrap(), Wps::Joined);
}

#[tokio::test]
async fn networks_and_line() {
    let fake = FakeBox::start().await.unwrap();
    let router = app(&fake).await.1;
    let networks = router.networks().await.unwrap();
    assert_eq!(
        networks
            .iter()
            .map(|n| (n.index, n.band, n.guest, n.enabled))
            .collect::<Vec<_>>(),
        [
            (1, Band::Ghz2, false, true),
            (2, Band::Ghz5, false, true),
            (3, Band::Ghz2, true, false),
        ]
    );
    let guest = &networks[2];
    router.switch_network(guest, true).await.unwrap();
    assert!(fake.guest_network() && router.networks().await.unwrap()[2].enabled);
    assert_eq!(
        router.network_password(guest).await.unwrap().as_deref(),
        Some("Beispiel-Gast-2026")
    );
    assert_eq!(
        router.line(Carrier::Fiber).await.unwrap(),
        Some(Line::Fiber {
            received: -18_420,
            sent: 2_310
        })
    );
    assert_eq!(router.line(Carrier::Dsl).await.unwrap(), None);
}

#[tokio::test]
async fn watching_the_connection() {
    let fake = FakeBox::start().await.unwrap();
    let (sender, mut updates) = tokio::sync::mpsc::channel(4);
    let watch = tokio::spawn(internet::watch(endpoint(&fake), internet::INTERVAL, sender));
    assert!(matches!(updates.recv().await, Some(internet::Update::State(s)) if s.connected));
    assert!(matches!(updates.recv().await, Some(internet::Update::Rates(r)) if r.down > 0));
    drop(updates);
    tokio::time::timeout(std::time::Duration::from_secs(2), watch)
        .await
        .expect("ends without a listener")
        .unwrap();
}

#[tokio::test]
async fn faxes() {
    let fake = FakeBox::start().await.unwrap();
    fake.store_fax();
    let router = app(&fake).await.1;
    let calls = router.calls().await.unwrap();
    let faxes: Vec<_> = calls.iter().filter(|c| c.medium == Medium::Fax).collect();
    assert_eq!(faxes.len(), 3);
    assert!(router.fax(faxes[0]).await.unwrap().starts_with(b"%PDF"));
    // The router did not keep this one.
    assert!(matches!(router.fax(faxes[1]).await, Err(Error::Answer(_))));
    assert_eq!(router.numbers().await.unwrap(), ["4711", "4712"]);
}

#[tokio::test]
async fn settings_of_the_app_login() {
    let fake = FakeBox::start().await.unwrap();
    let (_, router) = app(&fake).await;
    let basics = router.basics().await.unwrap();
    assert_eq!(basics.answering.len(), 1);
    assert_eq!(basics.answering[0].seconds, Some(20));
    assert_eq!(basics.diversions[0].from, From::Line("4711".into()));
    // The two that were never set up stay out.
    assert_eq!(basics.alarms.len(), 1);
    let alarm = &basics.alarms[0];
    assert_eq!(
        (alarm.time, &alarm.days[..]),
        (Some((6, 30)), &[0, 1, 2, 3, 4][..])
    );
    assert_eq!(alarm.phone.as_deref(), Some("Mobilteil 1"));
    assert_eq!(basics.wifi, Some(true));

    router.switch_machine(0, false).await.unwrap();
    router.switch_diversion(0, true).await.unwrap();
    router.switch_alarm(0, false).await.unwrap();
    router.switch_wifi(false).await.unwrap();
    let guest = router
        .networks()
        .await
        .unwrap()
        .into_iter()
        .find(|n| n.guest)
        .unwrap();
    router
        .set_network_password(&guest, "Neues Kennwort")
        .await
        .unwrap();
    router
        .rename_device("02:00:5E:10:00:30", "Büro & Co")
        .await
        .unwrap();
    let basics = router.basics().await.unwrap();
    assert!(!basics.answering[0].machine.enabled && basics.diversions[0].enabled);
    assert!(!basics.alarms[0].enabled && basics.wifi == Some(false));
    let password = router.network_password(&guest).await.unwrap();
    assert_eq!(password.as_deref(), Some("Neues Kennwort"));
    assert!(
        router
            .hosts()
            .await
            .unwrap()
            .iter()
            .any(|h| h.name == "Büro & Co")
    );
    // The rest needs all rights.
    assert!(matches!(
        router.rename_network(&guest, "Neu").await,
        Err(Error::NotPermitted)
    ));
    assert!(matches!(router.system().await, Err(Error::NotPermitted)));
    assert!(matches!(router.restart().await, Err(Error::NotPermitted)));
    assert!(fake.config().done.is_empty());
}

#[tokio::test]
async fn settings_with_all_rights() {
    let fake = FakeBox::start().await.unwrap();
    let (access, router) = app(&fake).await;
    let unlock = |user: &'static str, password: &str| {
        let (access, password) = (access.clone(), password.to_owned());
        async move { Router::unlock(&access, user, password).await }
    };
    assert!(matches!(
        unlock("jonas", "falsch").await,
        Err(Error::WrongCredentials)
    ));
    // A valid user, but without the rights.
    assert!(matches!(
        unlock("gast", PASSWORD).await,
        Err(Error::NotPermitted)
    ));
    let full = Router::open(&unlock("jonas", PASSWORD).await.unwrap())
        .await
        .unwrap();

    let system = full.system().await.unwrap();
    let firmware = system.firmware.unwrap();
    assert_eq!(firmware.version, "8.54");
    assert_eq!(firmware.available, None);
    assert!(full.check_update().await.unwrap());
    let found = full.system().await.unwrap().firmware.unwrap();
    assert_eq!(found.available.as_deref(), Some("8.60"));
    assert_eq!(firmware.updates, Updates::Important);
    assert_eq!(system.time_servers.unwrap().0, "ntp.example.org");
    let old = system.dhcp.unwrap();
    old.check().unwrap();
    let forwardings = system.forwardings.unwrap();
    assert_eq!(forwardings.len(), 2);
    let storage = system.storage.unwrap();
    assert_eq!(
        storage,
        Storage {
            smb: true,
            ftp: false
        }
    );

    full.set_updates(Updates::Never).await.unwrap();
    full.set_time_servers("a.example", "b.example")
        .await
        .unwrap();
    let mut new = old.clone();
    new.last = [192, 168, 178, 150].into();
    full.set_dhcp(&old, &new).await.unwrap();
    full.set_storage(
        storage,
        Storage {
            smb: false,
            ftp: false,
        },
    )
    .await
    .unwrap();
    full.set_forwarding(&Forwarding {
        enabled: false,
        ..forwardings[0].clone()
    })
    .await
    .unwrap();
    full.delete_forwarding(&forwardings[1]).await.unwrap();
    let guest = router
        .networks()
        .await
        .unwrap()
        .into_iter()
        .find(|n| n.guest)
        .unwrap();
    full.rename_network(&guest, "Besuch").await.unwrap();
    full.renew_connection().await.unwrap();
    full.restart().await.unwrap();
    let config = fake.config();
    assert_eq!(config.updates, "notify");
    assert_eq!(config.time_servers, ["a.example", "b.example"]);
    assert_eq!(config.range[1], "192.168.178.150");
    assert!(config.dhcp && !config.smb);
    assert_eq!(config.forwardings.len(), 1);
    assert!(!config.forwardings[0].enabled);
    assert_eq!(config.guest_name, "Besuch");
    assert_eq!(
        config.done,
        ["ForceTermination", "RequestConnection", "Reboot"]
    );

    assert!(
        full.backup("Geheim-1")
            .await
            .unwrap()
            .contains("END OF EXPORT")
    );
    assert_eq!(fake.config().backup_password, "Geheim-1");
}

#[tokio::test]
async fn name_in_the_internet() {
    let fake = FakeBox::start().await.unwrap();
    let router = app(&fake).await.1;
    // The provider for dynamic names is off.
    assert_eq!(
        router.outside_names().await.unwrap(),
        ["beispiel.example.net"]
    );
    fake.set_name("");
    assert!(router.outside_names().await.unwrap().is_empty());
}

#[tokio::test]
async fn writes_down_the_connection() {
    use klingeldraht_core::record::{self, Change, Event, Record};
    let fake = FakeBox::start().await.unwrap();
    let folder = std::env::temp_dir().join(format!("kld-router-record-{}", std::process::id()));
    let mut record = Record::open(&folder).unwrap();
    let read = async || record::read(&endpoint(&fake)).await.unwrap();
    record.add(&read().await).unwrap();
    fake.add_traffic(8_000);
    record.add(&read().await).unwrap();
    let today = record.days().last().unwrap().1;
    assert_eq!((today.down, today.up), (8_000, 1_000));
    fake.set_online(false);
    assert_eq!(record.add(&read().await).unwrap(), None);
    assert_eq!(record.add(&read().await).unwrap(), Some(Change::Down));
    fake.set_online(true);
    assert!(matches!(
        record.add(&read().await).unwrap(),
        Some(Change::Up(_))
    ));
    let events: Vec<_> = record.events().collect();
    assert!(
        matches!(events[..], [Event::Address { address, .. }, Event::Outage { .. }] if address == "203.0.113.77"),
        "{events:?}"
    );
    std::fs::remove_dir_all(folder).unwrap();
}

#[tokio::test]
async fn event_log_needs_all_rights() {
    let fake = FakeBox::start().await.unwrap();
    let (_, app) = app(&fake).await;
    assert!(matches!(app.event_log().await, Err(Error::NotPermitted)));
    let full = login(&fake, "jonas", PASSWORD).await.unwrap();
    let log = full.event_log().await.unwrap();
    assert_eq!(log.len(), 90);
    assert!(log.iter().all(|e| e.date.is_some()) && log[0].date > log[1].date);
}

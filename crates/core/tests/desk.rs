//! This computer as a phone of the pretend router.

use std::time::Duration;

use fake_box::{FakeBox, PASSWORD};
use klingeldraht_core::desk::{Confirmed, Plan};
use klingeldraht_core::{Access, Endpoint, Error, Router};
use klingeldraht_sip::{Event, State};
use tokio::sync::mpsc;

async fn app(fake: &FakeBox) -> (Access, Router) {
    let endpoint = Endpoint {
        host: "127.0.0.1".into(),
        http_port: fake.http_port,
        monitor_port: fake.monitor_port,
    };
    let router = Router::connect(&endpoint).await.unwrap();
    let fingerprint = router.fetch_fingerprint().await.unwrap();
    let access = router
        .login("jonas", PASSWORD.to_owned().into(), fingerprint)
        .await
        .unwrap()
        .register("klingeldrahttest", "Klingeldraht")
        .await
        .unwrap();
    let router = Router::open(&access).await.unwrap();
    (access, router)
}

fn plan() -> Plan {
    Plan {
        name: "Klingeldraht & Co".into(),
        outgoing: "4711".into(),
        incoming: vec!["4711".into()],
    }
}

#[tokio::test]
async fn needs_a_confirmation() {
    let fake = FakeBox::start().await.unwrap();
    fake.require_confirmation();
    let (access, router) = app(&fake).await;
    assert!(router.takes_phones());
    let refused = router.create_phone(&access, &plan(), None).await;
    assert!(matches!(refused, Err(Error::SecondFactorRequired)));

    let confirmation = router.begin_confirmation().await.unwrap();
    assert!(confirmation.button);
    assert_eq!(confirmation.code.as_deref(), Some("*14711"));
    let state = router.confirmation(&access, &confirmation).await.unwrap();
    assert_eq!(state, Confirmed::Waiting);
    let refused = router
        .create_phone(&access, &plan(), Some(&confirmation))
        .await;
    assert!(matches!(refused, Err(Error::SecondFactorRequired)));

    fake.confirm();
    let state = router.confirmation(&access, &confirmation).await.unwrap();
    assert_eq!(state, Confirmed::Yes);
    let desk = router
        .create_phone(&access, &plan(), Some(&confirmation))
        .await
        .unwrap();
    assert_eq!((desk.index, desk.extension()), (0, 20));
    assert_eq!((desk.internal.as_str(), desk.port), ("620", fake.sip_port));
    let there = &fake.ip_phones()[0];
    assert_eq!(there.name, "Klingeldraht & Co");
    assert_eq!(there.outgoing, "4711");
    assert_eq!(there.incoming, ["4711"]);
    assert!(there.owner.starts_with("klingeldraht"));

    // The login works.
    let (_commands, receiver) = mpsc::channel(1);
    let (sender, mut events) = mpsc::channel(4);
    tokio::spawn(klingeldraht_sip::run(desk.account(), receiver, sender));
    let ready = async { while events.recv().await != Some(Event::State(State::Registered)) {} };
    tokio::time::timeout(Duration::from_secs(5), ready)
        .await
        .unwrap();

    router.delete_phone(&desk).await.unwrap();
    assert!(fake.ip_phones().is_empty());
}

#[tokio::test]
async fn can_be_stopped() {
    let fake = FakeBox::start().await.unwrap();
    fake.require_confirmation();
    let (access, router) = app(&fake).await;
    let confirmation = router.begin_confirmation().await.unwrap();
    router
        .stop_confirmation(&access, &confirmation)
        .await
        .unwrap();
    assert!(!fake.is_confirming());
    let state = router.confirmation(&access, &confirmation).await.unwrap();
    assert_eq!(state, Confirmed::No);
}

#[tokio::test]
async fn leaves_other_phones_alone() {
    let fake = FakeBox::start().await.unwrap();
    let (access, router) = app(&fake).await;
    let other = |index| fake_box::sip::Phone {
        index,
        username: format!("phone{index}"),
        password: "something".into(),
        name: "Office".into(),
        id: String::new(),
        outgoing: String::new(),
        incoming: Vec::new(),
        owner: String::new(),
    };
    fake.add_ip_phone(other(0));
    let first = router.create_phone(&access, &plan(), None).await.unwrap();
    assert_eq!(first.index, 1);
    // Again, it takes its own place.
    let second = router.create_phone(&access, &plan(), None).await.unwrap();
    assert_eq!(second.index, 1);
    assert_ne!(first, second);
    assert_eq!(fake.ip_phones().len(), 2);
    router.delete_phone(&second).await.unwrap();
    assert_eq!(fake.ip_phones(), [other(0)]);
    // Somebody else has the place by now.
    fake.add_ip_phone(other(1));
    router.delete_phone(&second).await.unwrap();
    assert_eq!(fake.ip_phones().len(), 2);
    for index in 2..10 {
        fake.add_ip_phone(other(index));
    }
    let full = router.create_phone(&access, &plan(), None).await;
    assert!(matches!(full, Err(Error::Unsupported(_))));
    assert_eq!(fake.ip_phones().len(), 10);
}

//! The background service against the pretend router.

use std::time::Duration;

use fake_box::{FakeBox, PASSWORD};
use klingeldraht_core::phonebook::{Contact, Number};
use klingeldraht_core::service::{self, Command, Monitor, Notice, Ringing};
use klingeldraht_core::{Access, Endpoint, Router};
use tokio::sync::mpsc;

async fn access(fake: &FakeBox) -> Access {
    let router = Router::connect(&Endpoint {
        host: "127.0.0.1".into(),
        http_port: fake.http_port,
        monitor_port: fake.monitor_port,
    })
    .await
    .unwrap();
    let fingerprint = router.fetch_fingerprint().await.unwrap();
    router
        .login("jonas", PASSWORD.to_owned().into(), fingerprint)
        .await
        .unwrap()
        .register("klingeldrahttest", "Klingeldraht")
        .await
        .unwrap()
}

struct Service {
    commands: mpsc::Sender<Command>,
    notices: mpsc::Receiver<Notice>,
}

impl Service {
    fn start(access: Access) -> Self {
        let (commands, receiver) = mpsc::channel(4);
        let (sender, notices) = mpsc::channel(16);
        tokio::spawn(service::run(access, receiver, sender));
        Self { commands, notices }
    }

    /// The next notice that `pick` wants, skipping the others.
    async fn next<T>(&mut self, pick: impl Fn(Notice) -> Option<T>) -> T {
        tokio::time::timeout(Duration::from_secs(8), async {
            loop {
                let notice = self.notices.recv().await.expect("the service runs");
                if let Some(found) = pick(notice) {
                    return found;
                }
            }
        })
        .await
        .expect("a notice in time")
    }

    /// Connected and names loaded.
    async fn ready(&mut self) {
        let (mut waiting, mut loaded) = (false, false);
        while !(waiting && loaded) {
            match self.next(Some).await {
                Notice::Monitor(Monitor::Waiting) => waiting = true,
                Notice::Loaded(_) => loaded = true,
                other => panic!("{other:?}"),
            }
        }
    }

    async fn ringing(&mut self) -> Ringing {
        self.next(|n| match n {
            Notice::Ringing(r) => Some(r),
            _ => None,
        })
        .await
    }

    async fn ended(&mut self) {
        self.next(|n| matches!(n, Notice::Ended(_)).then_some(()))
            .await;
    }

    async fn missed(&mut self) -> Ringing {
        self.next(|n| match n {
            Notice::Missed(r) => Some(r),
            _ => None,
        })
        .await
    }

    /// Everything within some seconds.
    async fn collect(&mut self, seconds: u64) -> Vec<Notice> {
        let mut notices = Vec::new();
        let _ = tokio::time::timeout(Duration::from_secs(seconds), async {
            while let Some(notice) = self.notices.recv().await {
                notices.push(notice);
            }
        })
        .await;
        notices
    }
}

#[tokio::test]
async fn rings_with_a_name_and_ends() {
    let fake = FakeBox::start().await.unwrap();
    let mut service = Service::start(access(&fake).await);
    service.ready().await;

    for take in [Some(10), Some(40), None] {
        fake.ring("03023125014");
        let call = service.ringing().await;
        assert!(call.name.is_some());
        assert_eq!(call.line, "4711");
        if let Some(extension) = take {
            fake.take(extension);
        }
        fake.hang_up();
        service.ended().await;
        if take != Some(10) {
            assert_eq!(
                service.missed().await.number.as_deref(),
                Some("03023125014")
            );
        }
    }

    fake.ring("");
    let call = service.ringing().await;
    assert_eq!((call.number, call.name), (None, None));
    fake.hang_up();
    assert_eq!(service.missed().await.number, None);

    // The list is read again after a call.
    service
        .next(|n| matches!(n, Notice::Loaded(_)).then_some(()))
        .await;
}

#[tokio::test]
async fn names_from_elsewhere() {
    let fake = FakeBox::start().await.unwrap();
    let mut service = Service::start(access(&fake).await);
    service.ready().await;
    let contact = |name: &str, number: &str| Contact {
        book: None,
        id: None,
        name: name.into(),
        numbers: vec![Number {
            kind: "home".into(),
            number: number.into(),
        }],
    };
    let names = vec![
        contact("Klempnerei", "+49 221 4710233"),
        contact("Nicht der", "030 23125014"),
    ];
    service.commands.send(Command::Names(names)).await.unwrap();
    let calls = service
        .next(|n| match n {
            Notice::Loaded(data) => Some(data.calls),
            _ => None,
        })
        .await;
    assert!(
        calls
            .iter()
            .any(|c| c.name.as_deref() == Some("Klempnerei"))
    );
    // The phone book of the router wins.
    assert!(!calls.iter().any(|c| c.name.as_deref() == Some("Nicht der")));
    fake.ring("02214710233");
    assert_eq!(service.ringing().await.name.as_deref(), Some("Klempnerei"));
}

#[tokio::test]
async fn fax_is_no_missed_call() {
    let fake = FakeBox::start().await.unwrap();
    let mut service = Service::start(access(&fake).await);
    service.ready().await;
    fake.receive_fax();
    // Someone calls in vain while the fax is on its way.
    fake.ring("03023125014");
    fake.hang_up();
    let notices = service.collect(8).await;
    let missed: Vec<_> = notices
        .iter()
        .filter_map(|n| match n {
            Notice::Missed(r) => r.number.as_deref(),
            _ => None,
        })
        .collect();
    assert_eq!(missed, ["03023125014"]);
    let last = notices.iter().rev().find_map(|n| match n {
        Notice::Loaded(data) => data.calls.iter().find(|c| c.id == 7),
        _ => None,
    });
    assert!(last.is_some_and(|c| c.path.is_some()));
}

#[tokio::test]
async fn taken_call_is_not_missed() {
    let fake = FakeBox::start().await.unwrap();
    let mut service = Service::start(access(&fake).await);
    service.ready().await;
    fake.ring("03023125014");
    fake.take(10);
    fake.hang_up();
    let notices = service.collect(4).await;
    assert!(!notices.iter().any(|n| matches!(n, Notice::Missed(_))));
}

#[tokio::test]
async fn reconnects_on_command() {
    let fake = FakeBox::start().await.unwrap();
    let mut service = Service::start(access(&fake).await);
    service.ready().await;
    fake.ring("03023125014");
    service.ringing().await;
    service.commands.send(Command::Reconnect).await.unwrap();
    service.ended().await;
    service.ready().await;
    // The pretend router gives up the old connection only when writing.
    fake.ring("03023125014");
    service.ringing().await;
}

#[tokio::test]
async fn removed_login_stops_asking() {
    let fake = FakeBox::start().await.unwrap();
    let old = access(&fake).await;
    // Setting up again on the same computer replaces the login.
    access(&fake).await;
    let before = fake.rejected_logins();
    let mut service = Service::start(old);
    let error = service
        .next(|n| match n {
            Notice::Failed(e) => Some(e),
            _ => None,
        })
        .await;
    assert!(service::needs_setup(&error), "{error}");
    fake.ring("03023125014");
    fake.hang_up();
    tokio::time::sleep(Duration::from_secs(3)).await;
    while let Ok(notice) = service.notices.try_recv() {
        assert!(!matches!(notice, Notice::Ringing(_)));
    }
    assert_eq!(fake.rejected_logins() - before, 1);
}

#[tokio::test]
async fn monitor_switched_off() {
    let fake = FakeBox::start().await.unwrap();
    let mut access = access(&fake).await;
    access.monitor_port = 1;
    let mut service = Service::start(access);
    let state = service
        .next(|n| match n {
            Notice::Monitor(m) => Some(m),
            _ => None,
        })
        .await;
    assert_eq!(state, Monitor::Off);
}

#[tokio::test]
async fn follows_calls() {
    let fake = FakeBox::start().await.unwrap();
    let access = access(&fake).await;
    let mut service = Service::start(access.clone());
    service.ready().await;
    let talks = |n: Notice| match n {
        Notice::Talks(talks) => Some(talks),
        _ => None,
    };

    // Someone calls and is taken. An answering machine is no talk.
    for (extension, taken) in [(40, false), (10, true)] {
        fake.ring("03023125014");
        service.ringing().await;
        fake.take(extension);
        service.ended().await;
        if taken {
            let list = service.next(talks).await;
            assert_eq!(list.len(), 1);
            assert_eq!(list[0].device.as_deref(), Some("Mobilteil 1"));
            assert!(list[0].name.is_some() && !list[0].outgoing && list[0].since.is_some());
        }
        fake.hang_up();
    }
    assert_eq!(service.next(talks).await, []);

    let router = Router::open(&access).await.unwrap();
    router.dial("04066969118").await.unwrap();
    fake.pick_up();
    let list = service.next(talks).await;
    assert!(list[0].outgoing && list[0].since.is_none());
    assert_eq!(list[0].number.as_deref(), Some("04066969118"));
    fake.answer();
    assert!(service.next(talks).await[0].since.is_some());
    router.stop_dialling().await.unwrap();
    assert_eq!(service.next(talks).await, []);
}

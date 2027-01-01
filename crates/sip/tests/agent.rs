use std::time::Duration;

use fake_box::FakeBox;
use fake_box::sip::{BUSY, Joining, Phone};
use klingeldraht_sip::{Account, Codec, Command, End, Event, Local, Media, State, next_id, run};
use tokio::net::UdpSocket;
use tokio::sync::mpsc;
use tokio::time::timeout;

struct Desk {
    fake: FakeBox,
    commands: mpsc::Sender<Command>,
    events: mpsc::Receiver<Event>,
    fake_refuses: bool,
}

fn local() -> Local {
    Local {
        port: 40_000,
        codecs: vec![Codec::G722, Codec::Alaw],
    }
}

fn phone(password: &str) -> Phone {
    Phone {
        index: 0,
        username: "klingeldraht".into(),
        password: password.into(),
        name: "Test".into(),
        id: "test".into(),
        outgoing: String::new(),
        incoming: Vec::new(),
        owner: String::new(),
    }
}

impl Desk {
    async fn new(password: &str) -> Self {
        let fake = FakeBox::start().await.unwrap();
        fake.add_ip_phone(phone("secret-1"));
        let account = Account {
            host: "127.0.0.1".into(),
            port: fake.sip_port,
            username: "klingeldraht".into(),
            password: password.into(),
        };
        let (commands, receiver) = mpsc::channel(8);
        let (sender, events) = mpsc::channel(32);
        tokio::spawn(run(account, receiver, sender));
        Self {
            fake,
            commands,
            events,
            fake_refuses: false,
        }
    }

    async fn ready() -> Self {
        let mut desk = Self::new("secret-1").await;
        assert_eq!(desk.next().await, Event::State(State::Connecting));
        assert_eq!(desk.next().await, Event::State(State::Registered));
        desk
    }

    async fn next(&mut self) -> Event {
        timeout(Duration::from_secs(5), self.events.recv())
            .await
            .expect("an event in time")
            .expect("still running")
    }

    async fn quiet(&mut self) {
        let event = timeout(Duration::from_millis(300), self.events.recv()).await;
        assert!(event.is_err(), "{event:?}");
    }

    async fn send(&self, command: Command) {
        self.commands.send(command).await.unwrap();
    }

    async fn dial(&self, number: &str) -> u32 {
        let id = next_id();
        self.send(Command::Dial {
            id,
            number: number.into(),
            local: local(),
        })
        .await;
        id
    }

    async fn media(&mut self, id: u32) -> Media {
        match self.next().await {
            Event::Media { id: of, media } if of == id => media,
            other => panic!("{other:?}"),
        }
    }

    async fn rings(&mut self, caller: &str) -> u32 {
        self.fake.ring(caller);
        match self.next().await {
            Event::Incoming { id, number, name } => {
                assert_eq!(number.as_deref(), Some(caller).filter(|c| !c.is_empty()));
                assert_eq!(name, None);
                id
            }
            other => panic!("{other:?}"),
        }
    }
}

impl Desk {
    async fn answer(&mut self, id: u32) {
        self.send(Command::Answer { id, local: local() }).await;
        self.media(id).await;
        assert_eq!(self.next().await, Event::Answered(id));
    }

    async fn hold(&mut self, id: u32, on: bool) {
        self.send(Command::Hold { id, on }).await;
        if !self.fake_refuses {
            assert_eq!(self.media(id).await.receive, !on);
        }
        assert_eq!(self.next().await, Event::Held { id, on });
    }

    /// One on hold, and a second one.
    async fn two(&mut self) -> (u32, u32) {
        let first = self.rings("03023125014").await;
        self.answer(first).await;
        self.hold(first, true).await;
        let second = self.dial("04066969118").await;
        assert_eq!(self.next().await, Event::Ringing(second));
        self.fake.answer();
        self.media(second).await;
        assert_eq!(self.next().await, Event::Answered(second));
        (first, second)
    }
}

#[tokio::test]
async fn logs_in_and_off() {
    let desk = Desk::ready().await;
    assert_eq!(desk.fake.logged_in(), 1);
    assert_eq!(desk.fake.rejected_logins(), 0);
    let Desk {
        fake,
        commands,
        mut events,
        ..
    } = desk;
    drop(commands);
    assert_eq!(
        timeout(Duration::from_secs(3), events.recv()).await,
        Ok(None)
    );
    assert_eq!(fake.logged_in(), 0);
}

#[tokio::test]
async fn a_wrong_password_is_sent_once() {
    let mut desk = Desk::new("wrong-one").await;
    desk.next().await;
    assert_eq!(desk.next().await, Event::State(State::Rejected));
    desk.quiet().await;
    assert_eq!(desk.fake.rejected_logins(), 1);
}

#[tokio::test]
async fn takes_a_call() {
    let mut desk = Desk::ready().await;
    let id = desk.rings("03023125014").await;
    desk.send(Command::Answer { id, local: local() }).await;
    let media = desk.media(id).await;
    assert_eq!((media.codec, media.keys), (Codec::G722, Some(101)));
    assert!(media.send && media.receive);
    assert_eq!(desk.next().await, Event::Answered(id));

    // The other end sends back what it gets.
    let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    socket.send_to(&[0x80; 32], media.address).await.unwrap();
    let mut buffer = [0; 64];
    let (length, _) = timeout(Duration::from_secs(2), socket.recv_from(&mut buffer))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(length, 32);

    desk.fake.hold(true);
    assert!(!desk.media(id).await.send);
    desk.fake.hold(false);
    assert!(desk.media(id).await.send);
    desk.fake.end_talk();
    let end = End::Normal;
    assert_eq!(desk.next().await, Event::Ended { id, end });
}

#[tokio::test]
async fn hangs_up() {
    let mut desk = Desk::ready().await;
    let id = desk.rings("").await;
    desk.send(Command::Answer { id, local: local() }).await;
    desk.media(id).await;
    desk.next().await;
    desk.send(Command::HangUp(id)).await;
    let end = End::Normal;
    assert_eq!(desk.next().await, Event::Ended { id, end });
    // Its BYE was answered, so nothing is sent again.
    desk.quiet().await;
    // And the next one works.
    desk.rings("017612345678").await;
}

#[tokio::test]
async fn someone_else_is_faster() {
    let mut desk = Desk::ready().await;
    let id = desk.rings("03023125014").await;
    desk.fake.take(10);
    let end = End::Elsewhere;
    assert_eq!(desk.next().await, Event::Ended { id, end });
    let id = desk.rings("03023125014").await;
    desk.fake.hang_up();
    let end = End::NoAnswer;
    assert_eq!(desk.next().await, Event::Ended { id, end });
    // Too late.
    desk.send(Command::Answer { id, local: local() }).await;
    desk.quiet().await;
}

#[tokio::test]
async fn two_at_once() {
    let mut desk = Desk::ready().await;
    let first = desk.rings("03023125014").await;
    let second = desk.rings("03023125015").await;
    assert_ne!(first, second);
    desk.send(Command::HangUp(first)).await;
    let end = End::Normal;
    assert_eq!(desk.next().await, Event::Ended { id: first, end });
    desk.send(Command::Answer {
        id: second,
        local: local(),
    })
    .await;
    desk.media(second).await;
    assert_eq!(desk.next().await, Event::Answered(second));
}

#[tokio::test]
async fn dials() {
    let mut desk = Desk::ready().await;
    let id = desk.dial("030 / 23125-014").await;
    assert_eq!(desk.next().await, Event::Ringing(id));
    assert_eq!(desk.fake.dialled(), ["03023125014"]);
    desk.fake.answer();
    assert_eq!(desk.media(id).await.codec, Codec::G722);
    assert_eq!(desk.next().await, Event::Answered(id));
    desk.send(Command::HangUp(id)).await;
    let end = End::Normal;
    assert_eq!(desk.next().await, Event::Ended { id, end });
}

#[tokio::test]
async fn dials_in_vain() {
    let mut desk = Desk::ready().await;
    let id = desk.dial(BUSY).await;
    let end = End::Busy;
    assert_eq!(desk.next().await, Event::Ended { id, end });
    let id = desk.dial("<sip:x>").await;
    let end = End::NotFound;
    assert_eq!(desk.next().await, Event::Ended { id, end });
    let id = desk.dial("*31#030").await;
    assert_eq!(desk.next().await, Event::Ringing(id));
    assert_eq!(desk.fake.dialled(), ["*31#030"]);
    desk.fake.end_talk();
    let end = End::NoAnswer;
    assert_eq!(desk.next().await, Event::Ended { id, end });
}

#[tokio::test]
async fn gives_up_dialling() {
    let mut desk = Desk::ready().await;
    // At once, before the router has said anything.
    let id = desk.dial("03023125014").await;
    desk.send(Command::HangUp(id)).await;
    let end = End::Normal;
    assert_eq!(desk.next().await, Event::Ended { id, end });
    let id = desk.dial("03023125014").await;
    assert_eq!(desk.next().await, Event::Ringing(id));
    desk.send(Command::HangUp(id)).await;
    assert_eq!(desk.next().await, Event::Ended { id, end });
    desk.quiet().await;
}

#[tokio::test]
async fn starts_over() {
    let mut desk = Desk::ready().await;
    let id = desk.rings("03023125014").await;
    desk.send(Command::Reconnect).await;
    assert!(matches!(desk.next().await, Event::Ended { id: of, .. } if of == id));
    timeout(Duration::from_secs(3), async {
        while desk.fake.logged_in() != 1 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let mut next = desk.next().await;
    while next != Event::State(State::Registered) {
        next = desk.next().await;
    }
    desk.rings("03023125014").await;
}

#[tokio::test]
async fn switches_between_two() {
    let mut desk = Desk::ready().await;
    let (first, second) = desk.two().await;
    assert_eq!(desk.fake.held(), 1);
    desk.hold(second, true).await;
    assert_eq!(desk.fake.held(), 2);
    desk.hold(first, false).await;
    assert_eq!(desk.fake.held(), 1);
    // Each change has to look like one.
    assert_eq!(desk.fake.hold_versions(), ["2", "2", "3"]);
    // Nothing to do, but it is answered.
    desk.send(Command::Hold {
        id: first,
        on: false,
    })
    .await;
    let (id, on) = (first, false);
    assert_eq!(desk.next().await, Event::Held { id, on });
    // The last one hangs up, the other one stays.
    desk.fake.end_last();
    let (id, end) = (second, End::Normal);
    assert_eq!(desk.next().await, Event::Ended { id, end });
    desk.quiet().await;
    desk.send(Command::HangUp(first)).await;
    let id = first;
    assert_eq!(desk.next().await, Event::Ended { id, end });
}

#[tokio::test]
async fn both_sides_hold() {
    let mut desk = Desk::ready().await;
    let id = desk.rings("03023125014").await;
    desk.answer(id).await;
    desk.hold(id, true).await;
    desk.fake.hold(true);
    let media = desk.media(id).await;
    assert!(!media.send && !media.receive, "{media:?}");
    desk.fake.hold(false);
    assert!(desk.media(id).await.send);
    desk.hold(id, false).await;
}

#[tokio::test]
async fn two_wishes_at_once() {
    let mut desk = Desk::ready().await;
    let id = desk.rings("03023125014").await;
    desk.answer(id).await;
    // Until the router has confirmed the call.
    desk.quiet().await;
    for on in [true, false] {
        desk.send(Command::Hold { id, on }).await;
    }
    for on in [true, false] {
        desk.media(id).await;
        assert_eq!(desk.next().await, Event::Held { id, on });
    }
    assert_eq!(desk.fake.held(), 0);
}

#[tokio::test]
async fn holds_without_the_router() {
    let mut desk = Desk::ready().await;
    desk.fake.refuse_hold(true);
    desk.fake_refuses = true;
    let id = desk.rings("03023125014").await;
    desk.answer(id).await;
    desk.hold(id, true).await;
    desk.hold(id, false).await;
    desk.fake.end_talk();
    let end = End::Normal;
    assert_eq!(desk.next().await, Event::Ended { id, end });
}

#[tokio::test]
async fn joins_two() {
    for joining in [Joining::Works, Joining::Odd, Joining::Lazy] {
        let mut desk = Desk::ready().await;
        desk.fake.set_joining(joining);
        let (held, other) = desk.two().await;
        desk.send(Command::Join { held, other }).await;
        let mut ended = Vec::new();
        for _ in 0..2 {
            match desk.next().await {
                Event::Ended { id, .. } => ended.push(id),
                other => panic!("{joining:?}: {other:?}"),
            }
        }
        ended.sort_unstable();
        assert_eq!(ended, [held, other]);
        assert_eq!(desk.next().await, Event::Joined(true), "{joining:?}");
        assert_eq!(desk.fake.joined(), 1);
        desk.quiet().await;
    }
}

#[tokio::test]
async fn both_stay_if_it_fails() {
    let mut desk = Desk::ready().await;
    desk.fake.set_joining(Joining::Refused);
    let (held, other) = desk.two().await;
    desk.send(Command::Join { held, other }).await;
    assert_eq!(desk.next().await, Event::Joined(false));
    // Both are still there.
    desk.hold(other, true).await;
    desk.hold(held, false).await;
    desk.send(Command::HangUp(other)).await;
    let (id, end) = (other, End::Normal);
    assert_eq!(desk.next().await, Event::Ended { id, end });
    // Without a second one, there is nothing to join.
    desk.send(Command::Join { held, other }).await;
    assert_eq!(desk.next().await, Event::Joined(false));
}

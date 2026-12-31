use std::time::{Duration, Instant};

use fake_box::FakeBox;
use fake_box::sip::Phone;
use klingeldraht_sip::{Account, Codec, Command, Event, Media, State, next_id, run};
use klingeldraht_voice::{Check, Line, Playing, Talk, Tone};
use tokio::sync::mpsc;
use tokio::time::timeout;

fn silent() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    // SAFETY: before any thread of the tests reads it.
    ONCE.call_once(|| unsafe { std::env::set_var("KLINGELDRAHT_SILENT", "1") });
}

fn no_errors(bus: &gst::Bus) {
    while let Some(message) = bus.pop() {
        if let gst::MessageView::Error(e) = message.view() {
            panic!("{e:?}");
        }
    }
}

async fn wait(what: &str, done: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(5);
    while !done() {
        assert!(Instant::now() < end, "{what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Dials the pretend router, which sends everything back.
async fn talk(prefer: Option<Codec>) {
    silent();
    let fake = FakeBox::start().await.unwrap();
    fake.add_ip_phone(Phone {
        index: 0,
        username: "klingeldraht".into(),
        password: "secret-1".into(),
        name: "Test".into(),
        id: String::new(),
        outgoing: String::new(),
        incoming: Vec::new(),
        owner: String::new(),
    });
    let account = Account {
        host: "127.0.0.1".into(),
        port: fake.sip_port,
        username: "klingeldraht".into(),
        password: "secret-1".into(),
    };
    let (commands, receiver) = mpsc::channel(8);
    let (sender, mut events) = mpsc::channel(8);
    tokio::spawn(run(account, receiver, sender));
    let mut next = async || {
        timeout(Duration::from_secs(5), events.recv())
            .await
            .unwrap()
            .unwrap()
    };
    while next().await != Event::State(State::Registered) {}
    let line = Line::open().unwrap();
    let mut local = line.local();
    if let Some(codec) = prefer {
        local.codecs.retain(|c| *c == codec);
    }
    let id = next_id();
    let number = "030".into();
    commands
        .send(Command::Dial { id, number, local })
        .await
        .unwrap();
    assert_eq!(next().await, Event::Ringing(id));
    fake.answer();
    let Event::Media { media, .. } = next().await else {
        panic!("no sound");
    };
    if let Some(codec) = prefer {
        assert_eq!(media.codec, codec);
    }
    let mut talk = Talk::start(line, media.clone(), None, None).unwrap();
    wait("sound arrives", || fake.sound() > 20).await;
    talk.mute(true);
    talk.set_volume(0.5);
    for key in "12#".chars() {
        talk.press(key);
    }
    wait("keys arrive", || fake.keys() == "12#").await;
    no_errors(&talk.bus().unwrap());

    // On hold, nothing is sent.
    let hold = Media {
        send: false,
        ..media.clone()
    };
    talk.change(hold).unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    let before = fake.sound();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(fake.sound(), before);
    talk.change(media).unwrap();
    // Another device, in the middle of it.
    talk.use_devices(Some(String::new()), None).unwrap();
    wait("sound goes on", || fake.sound() > before + 20).await;
    no_errors(&talk.bus().unwrap());
}

#[tokio::test]
async fn talks_clearly() {
    if klingeldraht_voice::Line::open().unwrap().local().codecs[0] == Codec::G722 {
        talk(Some(Codec::G722)).await;
    }
}

#[tokio::test]
async fn talks_like_a_phone() {
    talk(Some(Codec::Alaw)).await;
}

#[tokio::test]
async fn talks_like_an_american_phone() {
    talk(Some(Codec::Ulaw)).await;
}

#[tokio::test]
async fn shows_the_level() {
    silent();
    let check = Check::start(None).unwrap();
    let bus = check.bus().unwrap();
    let mut loudest: f64 = 0.0;
    let end = Instant::now() + Duration::from_secs(3);
    while loudest < 0.3 && Instant::now() < end {
        if let Some(message) = bus.timed_pop(gst::ClockTime::from_mseconds(100)) {
            loudest = loudest.max(Check::level(&message).unwrap_or_default());
        }
    }
    assert!(loudest >= 0.3, "{loudest}");
}

#[tokio::test]
async fn plays_tones() {
    silent();
    for tone in [
        Tone::Ring,
        Tone::Waiting,
        Tone::Busy,
        Tone::Test,
        Tone::Knock,
    ] {
        Playing::start(tone, None).unwrap();
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
}

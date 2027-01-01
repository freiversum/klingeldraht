use chrono::Local;
use fake_box::FakeBox;
use klingeldraht_core::spam::{About, Failed, Hit, Linked, Service};

#[tokio::test]
async fn links_checks_and_reports() {
    let fake = FakeBox::start().await.unwrap();
    let site = format!("http://127.0.0.1:{}/phoneblock", fake.http_port);
    let service = Service::at(&site).unwrap();

    let link = service.link().await.unwrap();
    assert_eq!(link.code, fake_box::phoneblock::CODE);
    // Never an address that came with the answer.
    assert_eq!(link.page, format!("{site}/link"));
    assert_eq!(service.linked(&link).await.unwrap(), Linked::Waiting);
    fake.decide_link(false);
    assert_eq!(service.linked(&link).await.unwrap(), Linked::No);
    assert_eq!(service.linked(&link).await.unwrap(), Linked::TooLate);

    let link = service.link().await.unwrap();
    fake.decide_link(true);
    let Linked::Yes(account) = service.linked(&link).await.unwrap() else {
        panic!("not linked");
    };
    assert_eq!(account.since, Local::now().date_naive());
    assert!(!format!("{account:?} {link:?}").contains("invented"));

    let hit = service.check(&account, "+492214710233").await.unwrap();
    assert_eq!(
        hit,
        Some(Hit {
            reports: 34,
            fraud: false,
            own: false
        })
    );
    // Two reports are not enough, and this one nobody knows.
    for number in ["+494066969133", "+493023125014"] {
        assert_eq!(service.check(&account, number).await.unwrap(), None);
    }
    assert_eq!(fake.asked().len(), 3);
    assert!(fake.asked().iter().all(|start| start.len() == 4));
    assert!(fake.reports().is_empty());

    service.called(&account, "+492214710233").await.unwrap();
    service
        .rate(&account, "+493023125014", About::Ping)
        .await
        .unwrap();
    assert_eq!(
        fake.reports(),
        [
            ("00492214710233".into(), None),
            ("+493023125014".into(), Some("C_PING".into()))
        ]
    );

    fake.unlink();
    let refused = service.check(&account, "+492214710233").await;
    assert!(matches!(refused, Err(Failed::LoggedOut)), "{refused:?}");
}

//! Whole faxes, from the document to the pages at the other end.

use std::path::PathBuf;

use fake_box::{FakeBox, capi};
use klingeldraht_fax::{Failure, Job, Progress, document, send};
use tokio::sync::{mpsc, oneshot};

struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let folder = std::env::temp_dir().join(format!("kld-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        Self(folder)
    }

    /// Two pages in PostScript.
    fn document(&self) -> PathBuf {
        let file = self.0.join("brief.ps");
        std::fs::write(
            &file,
            "%!PS-Adobe-3.0\n/Helvetica findfont 30 scalefont setfont\n\
             72 700 moveto (Kuendigung) show showpage\n\
             /Helvetica findfont 30 scalefont setfont\n\
             72 700 moveto (Seite 2) show 100 100 300 300 rectfill showpage\n",
        )
        .unwrap();
        file
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn job(fake: &FakeBox, file: PathBuf, number: &str) -> Job {
    Job {
        host: "127.0.0.1".into(),
        port: fake.capi_port,
        file,
        number: number.into(),
        line: "4711".into(),
        ident: "+49 30 23125000".into(),
        header: "Jörg Beispiel".into(),
    }
}

async fn run(job: &Job) -> (Result<u32, Failure>, Vec<Progress>) {
    // Read only at the end, so there must be room for all.
    let (sender, mut progress) = mpsc::channel(1000);
    let (_keep, cancel) = oneshot::channel();
    let result = send(job, sender, cancel).await;
    let mut steps = Vec::new();
    while let Ok(step) = progress.try_recv() {
        steps.push(step);
    }
    (result, steps)
}

#[tokio::test(flavor = "multi_thread")]
async fn two_pages() {
    let (fake, folder) = (FakeBox::start().await.unwrap(), Folder::new("two"));
    let file = folder.0.join("fax.tif");
    assert_eq!(document::fax(&folder.document(), true, &file).await, Ok(2));
    let (result, steps) = run(&job(&fake, file, "03023125000")).await;
    assert_eq!(result, Ok(2));
    let (within, steps): (Vec<_>, Vec<_>) = steps
        .into_iter()
        .partition(|s| matches!(s, Progress::Page { .. }));
    for wanted in [1, 2] {
        let last = within.iter().rev().find_map(|s| match s {
            Progress::Page { page, percent } if *page == wanted => Some(*percent),
            _ => None,
        });
        assert!(last.is_some_and(|p| p >= 90), "page {wanted}: {last:?}");
    }
    assert_eq!(
        steps,
        [
            Progress::Dialling,
            Progress::Connected,
            Progress::Pages(1),
            Progress::Pages(2)
        ]
    );
    let faxes = fake.faxes();
    let [fax] = &faxes[..] else {
        panic!("{} faxes", faxes.len());
    };
    assert_eq!((&*fax.number, &*fax.line), ("03023125000", "4711"));
    assert_eq!(document::pages(&fax.file), Some(2));
    if let Ok(out) = std::env::var("KEEP") {
        std::fs::write(out, &fax.file).unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn nobody_takes_it() {
    let (fake, folder) = (FakeBox::start().await.unwrap(), Folder::new("busy"));
    let file = folder.0.join("fax.tif");
    document::fax(&folder.document(), false, &file)
        .await
        .unwrap();
    let busy = run(&job(&fake, file.clone(), capi::BUSY)).await;
    assert_eq!(busy, (Err(Failure::Busy), vec![Progress::Dialling]));
    let person = run(&job(&fake, file.clone(), capi::PERSON)).await.0;
    assert_eq!(person, Err(Failure::NoFax));
    let mut closed = job(&fake, file, "0");
    closed.port = 1;
    assert_eq!(run(&closed).await.0, Err(Failure::NoCapi));
    assert!(fake.faxes().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn cancelled() {
    let (fake, folder) = (FakeBox::start().await.unwrap(), Folder::new("cancel"));
    let file = folder.0.join("fax.tif");
    document::fax(&folder.document(), true, &file)
        .await
        .unwrap();
    let (sender, mut progress) = mpsc::channel(32);
    let (stop, cancel) = oneshot::channel();
    let job = job(&fake, file, "03023125000");
    let task = tokio::spawn(async move { send(&job, sender, cancel).await });
    while progress.recv().await != Some(Progress::Connected) {}
    stop.send(()).unwrap();
    assert_eq!(task.await.unwrap(), Err(Failure::Cancelled));
}

#[tokio::test]
async fn documents() {
    let folder = Folder::new("documents");
    let pictures = document::pictures(&folder.document(), &folder.0)
        .await
        .unwrap();
    assert_eq!(pictures.len(), 2);
    let text = folder.0.join("notes.pdf");
    std::fs::write(&text, "not a document at all").unwrap();
    let result = document::fax(&text, true, &folder.0.join("x.tif")).await;
    assert!(
        matches!(result, Err(document::Unreadable::Document(_))),
        "{result:?}"
    );
}

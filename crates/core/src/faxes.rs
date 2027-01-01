//! What the router does not remember about faxes: which ones were seen, and
//! those sent from this computer.

use std::collections::BTreeSet;
use std::io;
use std::path::{Path, PathBuf};

use chrono::{Local, NaiveDateTime, TimeDelta};
use serde::{Deserialize, Serialize};

use crate::calls::{Call, Kind, Medium};

/// Older ones go when a new one is sent.
const KEPT: usize = 100;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sent {
    pub id: u32,
    pub date: NaiveDateTime,
    pub number: String,
    pub name: Option<String>,
    /// The own number that called.
    pub line: String,
    /// Name of the document.
    pub title: String,
    pub pages: u32,
    pub fine: bool,
    /// `None` if all went well, else the reason as the app names it.
    pub failure: Option<String>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Content {
    /// `None` until the first list: what is there then is not new.
    seen: Option<BTreeSet<String>>,
    /// New ones the user was told about.
    #[serde(default)]
    reported: BTreeSet<String>,
    #[serde(default)]
    sent: Vec<Sent>,
    /// The newest fax when the user closed the hint about keeping them.
    #[serde(default)]
    hint_closed: Option<String>,
}

/// A folder with a list and the documents of the sent faxes.
#[derive(Debug)]
pub struct Archive {
    folder: PathBuf,
    content: Content,
}

fn key(call: &Call) -> String {
    // The router starts over with its numbers after a reset.
    let date = call.date.map(|d| d.format("%F %R").to_string());
    format!("{} {}", call.id, date.unwrap_or_default())
}

pub fn is_received(call: &Call) -> bool {
    call.medium == Medium::Fax && call.kind == Kind::Incoming
}

pub fn is_sent(call: &Call) -> bool {
    call.medium == Medium::Fax && call.kind == Kind::Outgoing
}

/// The router did not keep it, and had time enough to do so.
pub fn is_lost(call: &Call) -> bool {
    call.path.is_none()
        && call
            .date
            .is_some_and(|date| now() - date > TimeDelta::minutes(10))
}

impl Archive {
    pub fn open(folder: &Path) -> Self {
        let content = std::fs::read(folder.join("faxes.json"))
            .ok()
            .and_then(|file| serde_json::from_slice(&file).ok())
            .unwrap_or_default();
        Self {
            folder: folder.to_owned(),
            content,
        }
    }

    fn save(&self) -> io::Result<()> {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.folder)?;
        // Never leaves half a file behind.
        let (file, part) = (
            self.folder.join("faxes.json"),
            self.folder.join("faxes.part"),
        );
        std::fs::write(&part, serde_json::to_vec_pretty(&self.content)?)?;
        std::fs::rename(part, file)
    }

    /// Takes note of the call list. Returns the faxes that are not seen yet.
    pub fn unseen<'a>(&mut self, calls: &'a [Call]) -> io::Result<Vec<&'a Call>> {
        let faxes = || calls.iter().filter(|c| is_received(c));
        let Some(seen) = &mut self.content.seen else {
            self.content.seen = Some(faxes().map(key).collect());
            self.save()?;
            return Ok(Vec::new());
        };
        // What the router has forgotten need not be remembered here.
        let known: BTreeSet<String> = faxes().map(key).collect();
        let before = seen.len();
        // An empty list may only mean that reading it went wrong.
        if !known.is_empty() {
            seen.retain(|k| known.contains(k));
            self.content.reported.retain(|k| known.contains(k));
        }
        let changed = seen.len() != before;
        if changed {
            self.save()?;
        }
        Ok(faxes().filter(|c| self.is_new(c)).collect())
    }

    /// Whether the user has to be told, which is the case once.
    pub fn report(&mut self, call: &Call) -> io::Result<bool> {
        let first = self.content.reported.insert(key(call));
        if first {
            self.save()?;
        }
        Ok(first)
    }

    pub fn is_new(&self, call: &Call) -> bool {
        is_received(call)
            && self
                .content
                .seen
                .as_ref()
                .is_some_and(|s| !s.contains(&key(call)))
    }

    /// The newest fax if the router did not keep it. Whether it keeps faxes
    /// now cannot be asked, so the user may say so until the next one.
    pub fn not_kept<'a>(&self, calls: &'a [Call]) -> Option<&'a Call> {
        calls
            .iter()
            .find(|c| is_received(c))
            .filter(|c| c.path.is_none() && self.content.hint_closed.as_ref() != Some(&key(c)))
    }

    pub fn close_hint(&mut self, call: &Call) -> io::Result<()> {
        self.content.hint_closed = Some(key(call));
        self.save()
    }

    pub fn mark(&mut self, call: &Call, new: bool) -> io::Result<()> {
        let seen = self.content.seen.get_or_insert_default();
        let changed = if new {
            seen.remove(&key(call))
        } else {
            seen.insert(key(call))
        };
        if changed { self.save() } else { Ok(()) }
    }

    /// Newest first.
    pub fn sent(&self) -> &[Sent] {
        &self.content.sent
    }

    pub fn document(&self, id: u32) -> PathBuf {
        self.folder.join(format!("sent-{id}.pdf"))
    }

    /// Keeps a sent fax with its document.
    pub fn add(&mut self, mut sent: Sent, document: &Path) -> io::Result<u32> {
        sent.id = self.content.sent.iter().map(|s| s.id).max().unwrap_or(0) + 1;
        let id = sent.id;
        self.content.sent.insert(0, sent);
        for old in self.content.sent.drain(KEPT.min(self.content.sent.len())..) {
            let _ = std::fs::remove_file(self.folder.join(format!("sent-{}.pdf", old.id)));
        }
        self.save()?;
        std::fs::copy(document, self.document(id))?;
        Ok(id)
    }

    pub fn remove(&mut self, id: u32) -> io::Result<()> {
        self.content.sent.retain(|s| s.id != id);
        let _ = std::fs::remove_file(self.document(id));
        self.save()
    }

    /// Bytes of the documents.
    pub fn size(&self) -> u64 {
        let sizes = self.content.sent.iter().map(|s| self.document(s.id));
        sizes
            .filter_map(|file| std::fs::metadata(file).ok())
            .map(|m| m.len())
            .sum()
    }

    pub fn clear(&mut self) -> io::Result<()> {
        for sent in std::mem::take(&mut self.content.sent) {
            let _ = std::fs::remove_file(self.document(sent.id));
        }
        self.save()
    }

    /// Calls of the router for a fax from here. Without it, they would show
    /// as sent by something else.
    pub fn calls_of<'a>(sent: &Sent, calls: &'a [Call]) -> Vec<&'a Call> {
        calls
            .iter()
            .filter(|c| is_sent(c) && belongs(c, sent))
            .collect()
    }

    /// Faxes that something else sent through the router. Those from here
    /// are in its list, too, and would show twice.
    pub fn sent_elsewhere<'a>(&self, calls: &'a [Call]) -> Vec<&'a Call> {
        calls
            .iter()
            .filter(|c| is_sent(c) && !self.content.sent.iter().any(|s| belongs(c, s)))
            .collect()
    }
}

fn belongs(call: &Call, sent: &Sent) -> bool {
    call.date
        .is_some_and(|d| (d - sent.date).abs() < TimeDelta::minutes(30))
        && call
            .number
            .as_deref()
            .is_some_and(|n| same(n, &sent.number))
}

/// The router may write the area code where the user left it out.
fn same(a: &str, b: &str) -> bool {
    let digits = |t: &str| t.chars().filter(char::is_ascii_digit).collect::<String>();
    let (a, b) = (digits(a), digits(b));
    let end = |t: &str| t.trim_start_matches('0').to_owned();
    !a.is_empty() && !b.is_empty() && (a.ends_with(&end(&b)) || b.ends_with(&end(&a)))
}

pub fn now() -> NaiveDateTime {
    Local::now().naive_local()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fax(id: u32, kind: Kind) -> Call {
        Call {
            id,
            kind,
            medium: Medium::Fax,
            port: 0,
            number: Some("03023125014".into()),
            name: None,
            line: None,
            device: None,
            date: Some(now()),
            minutes: 1,
            path: None,
        }
    }

    #[test]
    fn new_and_sent() {
        let folder = std::env::temp_dir().join(format!("kld-archive-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let mut archive = Archive::open(&folder);
        let old = fax(1, Kind::Incoming);
        assert!(
            archive
                .unseen(std::slice::from_ref(&old))
                .unwrap()
                .is_empty()
        );
        let calls = [fax(2, Kind::Incoming), old];
        let mut archive = Archive::open(&folder);
        assert_eq!(archive.unseen(&calls).unwrap(), [&calls[0]]);
        assert!(archive.report(&calls[0]).unwrap());
        let mut archive = Archive::open(&folder);
        assert!(!archive.report(&calls[0]).unwrap(), "told twice");
        archive.mark(&calls[0], false).unwrap();
        assert!(Archive::open(&folder).unseen(&calls).unwrap().is_empty());

        assert_eq!(archive.not_kept(&calls), Some(&calls[0]));
        archive.close_hint(&calls[0]).unwrap();
        let mut archive = Archive::open(&folder);
        assert_eq!(archive.not_kept(&calls), None);
        assert!(archive.not_kept(&[fax(4, Kind::Incoming)]).is_some());

        let document = folder.join("x.pdf");
        std::fs::write(&document, "%PDF").unwrap();
        let sent = Sent {
            id: 0,
            date: now(),
            number: "030 23125-014".into(),
            name: None,
            line: "4711".into(),
            title: "Brief".into(),
            pages: 1,
            fine: true,
            failure: None,
        };
        let id = archive.add(sent, &document).unwrap();
        let mut archive = Archive::open(&folder);
        assert_eq!(archive.sent().len(), 1);
        assert!(archive.document(id).is_file());
        // The router lists it as well.
        assert!(archive.sent_elsewhere(&[fax(3, Kind::Outgoing)]).is_empty());
        let calls = [fax(3, Kind::Outgoing), fax(4, Kind::Incoming)];
        let sent = archive.sent()[0].clone();
        assert_eq!(Archive::calls_of(&sent, &calls), [&calls[0]]);
        assert_eq!(archive.size(), 4);
        archive.remove(id).unwrap();
        assert!(!archive.document(id).exists());
        assert_eq!(archive.sent_elsewhere(&[fax(3, Kind::Outgoing)]).len(), 1);

        std::fs::write(&document, "%PDF").unwrap();
        let id = archive.add(sent, &document).unwrap();
        archive.clear().unwrap();
        assert!(!archive.document(id).exists());
        assert!(Archive::open(&folder).sent().is_empty());
        std::fs::remove_dir_all(folder).unwrap();
    }
}

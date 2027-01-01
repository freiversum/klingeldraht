//! Calls and faxes the user deleted here. The router has no way to delete
//! them, so they only leave the app. Kept without numbers and names, and only
//! for as long as the router has them.

use std::collections::BTreeSet;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::calls::{Call, Medium};
use crate::known;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct Content {
    /// Gone from all pages.
    gone: BTreeSet<String>,
    /// Faxes that are gone from the list of calls, but not from the faxes.
    unlisted: BTreeSet<String>,
}

#[derive(Debug)]
pub struct Hidden {
    file: PathBuf,
    content: Content,
}

/// The router starts over with its numbers after a reset.
pub fn key(call: &Call) -> String {
    let date = call.date.map(|d| d.to_string()).unwrap_or_default();
    format!("{} {date}", call.id)
}

impl Hidden {
    pub fn open(folder: &Path) -> Self {
        let file = folder.join("hidden.json");
        let content = std::fs::read(&file)
            .ok()
            .and_then(|text| serde_json::from_slice(&text).ok())
            .unwrap_or_default();
        Self { file, content }
    }

    fn change(&mut self, edit: impl FnOnce(&mut Content)) -> io::Result<()> {
        let before = self.content.clone();
        edit(&mut self.content);
        if self.content == before {
            return Ok(());
        }
        if self.content == Content::default() {
            return known::remove(&self.file);
        }
        known::save(&self.file, &self.content)
    }

    /// Takes out what was deleted.
    pub fn sift(&self, calls: &mut Vec<Call>) {
        calls.retain(|c| !self.content.gone.contains(&key(c)));
    }

    /// What the router has forgotten need not be remembered here. `calls` is
    /// its whole list.
    pub fn tidy(&mut self, calls: &[Call]) -> io::Result<()> {
        // An empty list may only mean that reading it went wrong.
        if calls.is_empty() {
            return Ok(());
        }
        let known: BTreeSet<_> = calls.iter().map(key).collect();
        self.change(|content| {
            content.gone.retain(|k| known.contains(k));
            content.unlisted.retain(|k| known.contains(k));
        })
    }

    pub fn clear(&mut self) -> io::Result<()> {
        self.change(|content| *content = Content::default())
    }

    /// The [`key`]s of what does not belong in the list of calls.
    pub fn unlisted(&self) -> &BTreeSet<String> {
        &self.content.unlisted
    }

    /// Without `faxes`, a fax only leaves the list of calls.
    pub fn hide(&mut self, calls: &[Call], faxes: bool) -> io::Result<()> {
        self.change(|content| {
            for call in calls {
                if call.medium == Medium::Fax && !faxes {
                    content.unlisted.insert(key(call));
                } else {
                    content.gone.insert(key(call));
                }
            }
        })
    }

    pub fn restore(&mut self, calls: &[Call]) -> io::Result<()> {
        self.change(|content| {
            for call in calls.iter().map(key) {
                content.gone.remove(&call);
                content.unlisted.remove(&call);
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::calls::Kind;

    fn call(id: u32, medium: Medium) -> Call {
        Call {
            id,
            kind: Kind::Incoming,
            medium,
            port: 0,
            number: Some("03023125014".into()),
            name: Some("Lindner".into()),
            line: None,
            device: None,
            date: chrono::NaiveDate::from_ymd_opt(2027, 1, 1).and_then(|d| d.and_hms_opt(9, 0, 0)),
            minutes: 0,
            path: None,
        }
    }

    #[test]
    fn hides_and_restores() {
        let folder = std::env::temp_dir().join(format!("kld-hidden-{}", std::process::id()));
        let all = [
            call(3, Medium::Voice),
            call(2, Medium::Fax),
            call(1, Medium::Fax),
        ];
        let left = |hidden: &Hidden| {
            let mut calls = all.to_vec();
            hidden.sift(&mut calls);
            let listed = calls
                .iter()
                .filter(|c| !hidden.unlisted().contains(&key(c)));
            let listed: Vec<_> = listed.map(|c| c.id).collect();
            (calls.iter().map(|c| c.id).collect::<Vec<_>>(), listed)
        };
        let mut hidden = Hidden::open(&folder);
        hidden.hide(&all[..2], false).unwrap();
        hidden.hide(&all[2..], true).unwrap();
        // Also after a restart.
        let mut hidden = Hidden::open(&folder);
        assert_eq!(left(&hidden), (vec![2], vec![]));
        let text = std::fs::read_to_string(folder.join("hidden.json")).unwrap();
        assert!(!text.contains("Lindner") && !text.contains("23125"));

        hidden.restore(&all[..1]).unwrap();
        assert_eq!(left(&hidden), (vec![3, 2], vec![3]));
        hidden.tidy(&[]).unwrap();
        assert_eq!(left(&hidden), (vec![3, 2], vec![3]));
        // The router no longer has the faxes.
        hidden.tidy(&all[..1]).unwrap();
        assert!(!folder.join("hidden.json").exists());
        std::fs::remove_dir_all(folder).unwrap();
    }
}

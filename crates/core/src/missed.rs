//! Which missed calls the user has been told of, and which are still new.

use std::io;
use std::path::{Path, PathBuf};

use chrono::NaiveDateTime;
use serde::{Deserialize, Serialize};

use crate::calls::{Call, Kind, Medium};
use crate::known;
use crate::number::Region;

/// The place of a call in the list. The router gives only minutes.
type Mark = (Option<NaiveDateTime>, u32);

#[derive(Debug, Default, Serialize, Deserialize)]
struct Marks {
    told: Mark,
    looked: Mark,
}

#[derive(Debug)]
pub struct Missed {
    file: PathBuf,
    /// `None` until the first list: what is there then is not new.
    marks: Option<Marks>,
    /// The numbers of calls reported while they happened, which the list
    /// does not have yet.
    live: Vec<Option<String>>,
}

fn mark(call: &Call) -> Mark {
    (call.date, call.id)
}

/// Nobody took it, or only the answering machine.
pub fn is_missed(call: &Call) -> bool {
    call.medium != Medium::Fax
        && (call.kind == Kind::Missed
            || (call.kind == Kind::Incoming && call.medium == Medium::AnsweringMachine))
}

impl Missed {
    pub fn open(folder: &Path) -> Self {
        let file = folder.join("missed.json");
        let marks = std::fs::read(&file)
            .ok()
            .and_then(|text| serde_json::from_slice(&text).ok());
        Self {
            file,
            marks,
            live: Vec::new(),
        }
    }

    /// Starts over, with the next list as what is known.
    pub fn reset(&mut self) -> io::Result<()> {
        self.marks = None;
        self.live.clear();
        known::remove(&self.file)
    }

    /// The user was told of this call while it happened.
    pub fn reported(&mut self, number: Option<&str>) {
        self.live.push(number.map(Into::into));
    }

    /// Takes note of the call list. Returns the missed calls nobody was told
    /// of, because the app was not running then.
    pub fn untold<'a>(&mut self, calls: &'a [Call], region: &Region) -> io::Result<Vec<&'a Call>> {
        let Some(newest) = calls.iter().map(mark).max() else {
            return Ok(Vec::new());
        };
        let Some(marks) = &mut self.marks else {
            self.marks = Some(Marks {
                told: newest,
                looked: newest,
            });
            self.live.clear();
            return self.save().map(|()| Vec::new());
        };
        if newest <= marks.told {
            return Ok(Vec::new());
        }
        // The monitor leaves out the country code, the list does not.
        let same = |n: Option<&str>| n.map(|n| region.normalize(n).unwrap_or_else(|| n.to_owned()));
        let untold = calls
            .iter()
            .filter(|c| is_missed(c) && mark(c) > marks.told)
            .filter(|c| {
                let at = self
                    .live
                    .iter()
                    .position(|n| same(n.as_deref()) == same(c.number.as_deref()));
                at.map(|at| self.live.remove(at)).is_none()
            })
            .collect();
        marks.told = newest;
        self.save()?;
        Ok(untold)
    }

    /// Those the user has not seen in the list yet, without the ones from
    /// people they have talked to since.
    pub fn fresh<'a>(&self, calls: &'a [Call], region: &Region) -> Vec<&'a Call> {
        let Some(marks) = &self.marks else {
            return Vec::new();
        };
        let number = |c: &Call| {
            let number = c.number.as_ref()?;
            Some(region.normalize(number).unwrap_or_else(|| number.clone()))
        };
        let settled = |missed: &Call| {
            let who = number(missed);
            who.is_some()
                && calls
                    .iter()
                    .filter(|c| mark(c) > mark(missed))
                    .filter(|c| c.medium == Medium::Voice && c.kind != Kind::Rejected)
                    .any(|c| !is_missed(c) && number(c) == who)
        };
        calls
            .iter()
            .filter(|c| is_missed(c) && mark(c) > marks.looked && !settled(c))
            .collect()
    }

    /// The user looks at the list. Tells whether that changed something.
    pub fn look(&mut self, calls: &[Call]) -> io::Result<bool> {
        let (Some(marks), Some(newest)) = (&mut self.marks, calls.iter().map(mark).max()) else {
            return Ok(false);
        };
        if newest <= marks.looked {
            return Ok(false);
        }
        marks.looked = newest;
        self.save().map(|()| true)
    }

    fn save(&self) -> io::Result<()> {
        known::save(&self.file, &self.marks)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(id: u32, minute: u32, kind: Kind, number: &str) -> Call {
        Call {
            id,
            kind,
            medium: Medium::Voice,
            port: 0,
            number: Some(number.into()).filter(|n: &String| !n.is_empty()),
            name: None,
            line: None,
            device: None,
            date: chrono::NaiveDate::from_ymd_opt(2026, 12, 31)
                .and_then(|d| d.and_hms_opt(10, minute, 0)),
            minutes: 0,
            path: None,
        }
    }

    #[test]
    fn tells_each_call_once() {
        let folder = std::env::temp_dir().join(format!("kld-missed-{}", std::process::id()));
        let region = Region::default();
        let mut calls = vec![call(1, 1, Kind::Missed, "030")];
        let mut missed = Missed::open(&folder);
        assert!(missed.untold(&calls, &region).unwrap().is_empty(), "first");
        assert_eq!(missed.fresh(&calls, &region).len(), 0);

        // The same minute, and one that was taken.
        calls.insert(0, call(2, 1, Kind::Missed, "040"));
        calls.insert(0, call(3, 2, Kind::Incoming, "050"));
        // Also after a restart.
        let mut missed = Missed::open(&folder);
        let ids = |c: Vec<&Call>| c.iter().map(|c| c.id).collect::<Vec<_>>();
        assert_eq!(ids(missed.untold(&calls, &region).unwrap()), [2]);
        assert!(missed.untold(&calls, &region).unwrap().is_empty());
        assert_eq!(missed.fresh(&calls, &region).len(), 1);
        assert!(missed.look(&calls).unwrap());
        assert!(!missed.look(&calls).unwrap());
        assert_eq!(missed.fresh(&calls, &region).len(), 0);

        // Reported by the call monitor, one of the two.
        missed.reported(None);
        calls.insert(0, call(4, 3, Kind::Missed, ""));
        calls.insert(0, call(5, 3, Kind::Missed, "060"));
        assert_eq!(ids(missed.untold(&calls, &region).unwrap()), [5]);
        assert_eq!(ids(missed.fresh(&calls, &region)), [5, 4]);

        // Called back.
        calls.insert(0, call(6, 4, Kind::Outgoing, "060"));
        assert_eq!(ids(missed.fresh(&calls, &region)), [4]);
        std::fs::remove_dir_all(folder).unwrap();
    }
}

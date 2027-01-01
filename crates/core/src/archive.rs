//! Keeps calls that the router has forgotten. Off unless the user wants it:
//! it tells who called whom.

use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};

use chrono::NaiveDateTime;

use crate::calls::{Call, Kind};
use crate::known;

#[derive(Debug)]
pub struct Archive {
    file: PathBuf,
    calls: Vec<Call>,
}

/// After its list was deleted, the router counts from the start again.
fn key(call: &Call) -> (Option<NaiveDateTime>, u32) {
    (call.date, call.id)
}

impl Archive {
    /// A file that cannot be read is an error: writing would replace it.
    pub fn open(folder: &Path) -> io::Result<Self> {
        let file = folder.join("calls.json");
        let calls = match std::fs::read(&file) {
            Ok(text) => serde_json::from_slice(&text)?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(e),
        };
        Ok(Self { file, calls })
    }

    pub fn is_empty(&self) -> bool {
        self.calls.is_empty()
    }

    /// Takes over the list of the router.
    pub fn keep(&mut self, calls: &[Call]) -> io::Result<()> {
        // One that still goes on comes again with all it has.
        let over = |c: &&Call| !matches!(c.kind, Kind::ActiveIncoming | Kind::ActiveOutgoing);
        let mut now: Vec<Call> = calls.iter().filter(over).cloned().collect();
        now.extend(self.older(calls));
        now.sort_by_key(|c| std::cmp::Reverse(key(c)));
        self.replace(now)
    }

    /// The calls that are no longer in the list of the router.
    pub fn older(&self, calls: &[Call]) -> Vec<Call> {
        let known: HashSet<_> = calls.iter().map(key).collect();
        self.calls
            .iter()
            .filter(|c| !known.contains(&key(c)))
            .cloned()
            .map(|call| Call {
                // Recordings and faxes stay on the router.
                path: None,
                ..call
            })
            .collect()
    }

    pub fn len(&self) -> usize {
        self.calls.len()
    }

    fn replace(&mut self, calls: Vec<Call>) -> io::Result<()> {
        if calls == self.calls {
            return Ok(());
        }
        if calls.is_empty() {
            return self.delete();
        }
        known::save(&self.file, &calls)?;
        self.calls = calls;
        Ok(())
    }

    pub fn remove(&mut self, calls: &[Call]) -> io::Result<()> {
        let gone: HashSet<_> = calls.iter().map(key).collect();
        let rest = self.calls.iter().filter(|c| !gone.contains(&key(c)));
        self.replace(rest.cloned().collect())
    }

    /// Undoes [`remove`](Self::remove).
    pub fn restore(&mut self, calls: &[Call]) -> io::Result<()> {
        let mut all = self.calls.clone();
        let missing = calls
            .iter()
            .filter(|c| self.calls.iter().all(|k| key(k) != key(c)));
        all.extend(missing.cloned());
        all.sort_by_key(|c| std::cmp::Reverse(key(c)));
        self.replace(all)
    }

    pub fn delete(&mut self) -> io::Result<()> {
        known::remove(&self.file)?;
        self.calls.clear();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::calls::Medium;

    fn call(id: u32, day: u32, kind: Kind) -> Call {
        Call {
            id,
            kind,
            medium: Medium::Voice,
            port: 10,
            number: Some("030".into()),
            name: Some("Ä".into()),
            line: None,
            device: None,
            date: chrono::NaiveDate::from_ymd_opt(2026, 12, day)
                .and_then(|d| d.and_hms_opt(10, 0, 0)),
            minutes: 1,
            path: Some("/x".into()),
        }
    }

    #[test]
    fn removes_and_restores() {
        let folder = std::env::temp_dir().join(format!("kld-remove-{}", std::process::id()));
        let all = [
            call(3, 3, Kind::Missed),
            call(2, 2, Kind::Missed),
            call(1, 1, Kind::Incoming),
        ];
        let mut archive = Archive::open(&folder).unwrap();
        archive.keep(&all).unwrap();
        let before = archive.older(&[]);
        archive.remove(&all[1..2]).unwrap();
        assert_eq!(Archive::open(&folder).unwrap().len(), 2);
        // Twice does not double it.
        archive.restore(&before[1..2]).unwrap();
        archive.restore(&before[1..2]).unwrap();
        assert_eq!(Archive::open(&folder).unwrap().older(&[]), before);
        archive.remove(&all).unwrap();
        assert!(archive.is_empty() && !folder.join("calls.json").exists());
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn outlives_the_list() {
        let folder = std::env::temp_dir().join(format!("kld-calls-{}", std::process::id()));
        let mut archive = Archive::open(&folder).unwrap();
        archive
            .keep(&[
                call(3, 3, Kind::ActiveIncoming),
                call(2, 2, Kind::Missed),
                call(1, 1, Kind::Incoming),
            ])
            .unwrap();
        // Deleted on the router, which starts at 1 again.
        let list = [call(1, 4, Kind::Outgoing)];
        let mut archive = Archive::open(&folder).unwrap();
        archive.keep(&list).unwrap();
        archive.keep(&[]).unwrap();
        let archive = Archive::open(&folder).unwrap();
        let older: Vec<_> = archive
            .older(&list)
            .into_iter()
            .map(|c| (c.id, c.kind, c.path))
            .collect();
        assert_eq!(older, [(2, Kind::Missed, None), (1, Kind::Incoming, None)]);
        assert_eq!(archive.older(&[]).len(), 3);

        std::fs::write(folder.join("calls.json"), "broken").unwrap();
        assert!(Archive::open(&folder).is_err());
        let mut archive = archive;
        archive.delete().unwrap();
        assert!(archive.is_empty() && Archive::open(&folder).unwrap().is_empty());
        std::fs::remove_dir_all(folder).unwrap();
    }
}

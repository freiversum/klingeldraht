//! Which devices were in the home network before, to tell new ones.

use std::collections::BTreeSet;
use std::io;
use std::path::{Path, PathBuf};

use crate::hosts::Host;

#[derive(Debug)]
pub struct Known {
    file: PathBuf,
    /// `None` until the first list: what is there then is not new.
    devices: Option<BTreeSet<String>>,
}

impl Known {
    pub fn open(folder: &Path) -> Self {
        let file = folder.join("devices.json");
        let devices = std::fs::read(&file)
            .ok()
            .and_then(|text| serde_json::from_slice(&text).ok());
        Self { file, devices }
    }

    /// Starts over, with the next list as what is known.
    pub fn reset(&mut self) -> io::Result<()> {
        self.devices = None;
        remove(&self.file)
    }

    /// Takes note of the devices. Returns those that joined for the first
    /// time.
    pub fn joined<'a>(&mut self, hosts: &'a [Host]) -> io::Result<Vec<&'a Host>> {
        // An empty list may only mean that reading it went wrong.
        if hosts.is_empty() {
            return Ok(Vec::new());
        }
        let first = self.devices.is_none();
        let devices = self.devices.get_or_insert_default();
        let new: Vec<_> = hosts
            .iter()
            .filter(|h| first || h.active)
            .filter(|h| {
                h.mac
                    .as_ref()
                    .is_some_and(|m| devices.insert(m.to_uppercase()))
            })
            .collect();
        if !new.is_empty() {
            self.save()?;
        }
        Ok(if first { Vec::new() } else { new })
    }

    fn save(&self) -> io::Result<()> {
        save(&self.file, &self.devices)
    }
}

pub(crate) fn remove(file: &Path) -> io::Result<()> {
    match std::fs::remove_file(file) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

pub(crate) fn save(file: &Path, content: &impl serde::Serialize) -> io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    if let Some(folder) = file.parent() {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(folder)?;
    }
    // Never leaves half a file behind.
    let part = file.with_extension("part");
    // The mode only counts for a new file.
    remove(&part)?;
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&part)?
        .write_all(&serde_json::to_vec(content)?)?;
    std::fs::rename(part, file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_new_ones() {
        let folder =
            std::env::temp_dir().join(format!("klingeldraht-known-{}", std::process::id()));
        let list = |macs: &[(&str, u8)]| {
            let items: String = macs
                .iter()
                .map(|(mac, active)| {
                    format!("<Item><MACAddress>{mac}</MACAddress><Active>{active}</Active></Item>")
                })
                .collect();
            crate::hosts::parse(&format!("<List>{items}</List>")).unwrap()
        };
        let mut known = Known::open(&folder);
        assert!(known.joined(&list(&[])).unwrap().is_empty());
        assert!(
            known
                .joined(&list(&[("0A", 1), ("0B", 0)]))
                .unwrap()
                .is_empty()
        );
        // After a restart, and with an entry that is not connected yet.
        let mut known = Known::open(&folder);
        let now = list(&[("0a", 1), ("0B", 1), ("0C", 1), ("0D", 0)]);
        let new = known.joined(&now).unwrap();
        assert_eq!(new.len(), 1);
        assert_eq!(new[0].mac.as_deref(), Some("0C"));
        assert!(known.joined(&now).unwrap().is_empty());
        assert_eq!(known.joined(&list(&[("0D", 1)])).unwrap().len(), 1);
        known.reset().unwrap();
        assert!(known.joined(&list(&[("0E", 1)])).unwrap().is_empty());
        std::fs::remove_dir_all(folder).unwrap();
    }
}

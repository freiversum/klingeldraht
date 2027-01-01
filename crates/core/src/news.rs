//! What is new for the user, all kinds in one list, and what of it was
//! dismissed there. Messages and faxes stay new on their own pages.

use std::collections::BTreeSet;
use std::io;
use std::path::{Path, PathBuf};

use chrono::{NaiveDateTime, TimeDelta};
use serde::{Deserialize, Serialize};

use crate::calls::Call;
use crate::hosts::Host;
use crate::known;
use crate::messages::Message;
use crate::number::Region;
use crate::record::{Event, Record};

/// Shorter ones are only in the log: some providers cut the line every night.
const OUTAGE: TimeDelta = TimeDelta::minutes(2);
/// Nobody goes through more new devices than this.
const DEVICES: usize = 20;

/// A device that was in the home network for the first time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Joined {
    pub mac: String,
    pub name: String,
    pub at: NaiveDateTime,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Item {
    /// The newest call from a number, and how many there are from it.
    Missed {
        call: Call,
        count: usize,
    },
    Message(Message),
    Fax(Call),
    Joined(Joined),
    /// The newest one, and how many there are.
    Outage {
        from: NaiveDateTime,
        to: NaiveDateTime,
        count: usize,
    },
    Update {
        mac: String,
        name: String,
    },
}

impl Item {
    fn date(&self) -> Option<NaiveDateTime> {
        match self {
            Self::Missed { call, .. } | Self::Fax(call) => call.date,
            Self::Message(message) => message.date,
            Self::Joined(joined) => Some(joined.at),
            Self::Outage { from, .. } => Some(*from),
            Self::Update { .. } => None,
        }
    }

    /// For what can be dismissed one by one.
    fn key(&self) -> Option<String> {
        let date = |d: &Option<NaiveDateTime>| d.map(|d| d.to_string()).unwrap_or_default();
        match self {
            Self::Message(m) => Some(format!(
                "message {} {} {}",
                m.machine,
                m.index,
                date(&m.date)
            )),
            Self::Fax(c) => Some(format!(
                "fax {} {}",
                date(&c.date),
                c.number.as_deref().unwrap_or_default()
            )),
            Self::Update { mac, .. } => Some(update(mac)),
            _ => None,
        }
    }
}

fn update(mac: &str) -> String {
    format!("update {}", mac.to_uppercase())
}

/// Where news may come from.
#[derive(Default)]
pub struct Sources<'a> {
    /// See [`crate::missed::Missed::fresh`].
    pub missed: Vec<&'a Call>,
    pub messages: &'a [Message],
    pub faxes: Vec<&'a Call>,
    pub hosts: &'a [Host],
    pub record: Option<&'a Record>,
    pub region: Region,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct Content {
    dismissed: BTreeSet<String>,
    joined: Vec<Joined>,
    /// Outages until then are old.
    outages: Option<NaiveDateTime>,
}

#[derive(Debug)]
pub struct News {
    file: PathBuf,
    content: Content,
}

impl News {
    pub fn open(folder: &Path, now: NaiveDateTime) -> Self {
        let file = folder.join("news.json");
        let content = std::fs::read(&file)
            .ok()
            .and_then(|text| serde_json::from_slice(&text).ok())
            .unwrap_or_default();
        let mut news = Self { file, content };
        // What the log has from before is not new.
        news.content.outages.get_or_insert(now);
        news
    }

    /// Another router may come next.
    pub fn reset(&mut self, now: NaiveDateTime) -> io::Result<()> {
        self.content = Content {
            outages: Some(now),
            ..Content::default()
        };
        known::remove(&self.file)
    }

    fn change(&mut self, edit: impl FnOnce(&mut Content)) -> io::Result<()> {
        let before = self.content.clone();
        edit(&mut self.content);
        if self.content == before {
            return Ok(());
        }
        known::save(&self.file, &self.content)
    }

    pub fn joined(&mut self, hosts: &[&Host], now: NaiveDateTime) -> io::Result<()> {
        self.change(|content| {
            for host in hosts {
                if let Some(mac) = &host.mac {
                    content.joined.push(Joined {
                        mac: mac.clone(),
                        name: host.name.clone(),
                        at: now,
                    });
                }
            }
            let over = content.joined.len().saturating_sub(DEVICES);
            content.joined.drain(..over);
        })
    }

    /// The user looks at this device.
    pub fn met(&mut self, mac: &str) -> io::Result<()> {
        self.change(|c| c.joined.retain(|j| !j.mac.eq_ignore_ascii_case(mac)))
    }

    /// The user looks at the connection.
    pub fn saw_outages(&mut self, now: NaiveDateTime) -> io::Result<()> {
        self.change(|c| c.outages = Some(now))
    }

    /// An installed update makes room for the next one.
    pub fn tidy(&mut self, hosts: &[Host]) -> io::Result<()> {
        let open: BTreeSet<_> = hosts
            .iter()
            .filter(|h| h.update || !h.active)
            .filter_map(|h| h.mac.as_deref().map(update))
            .collect();
        self.change(|c| {
            c.dismissed
                .retain(|k| !k.starts_with("update ") || open.contains(k));
        })
    }

    /// Dismissed or not, the newest first.
    fn all(&self, sources: &Sources) -> Vec<Item> {
        let mut items = Vec::new();
        let mut callers: Vec<(Option<String>, &Call, usize)> = Vec::new();
        for call in &sources.missed {
            let who = call
                .number
                .as_ref()
                .map(|n| sources.region.normalize(n).unwrap_or_else(|| n.clone()));
            match callers.iter_mut().find(|c| c.0 == who) {
                Some(caller) => {
                    caller.2 += 1;
                    if call.date > caller.1.date {
                        caller.1 = call;
                    }
                }
                None => callers.push((who, call, 1)),
            }
        }
        items.extend(callers.into_iter().map(|(_, call, count)| Item::Missed {
            call: call.clone(),
            count,
        }));
        let messages = sources.messages.iter().filter(|m| m.new);
        items.extend(messages.cloned().map(Item::Message));
        items.extend(sources.faxes.iter().map(|c| Item::Fax((*c).clone())));
        items.extend(self.content.joined.iter().cloned().map(Item::Joined));
        let outages: Vec<_> = sources
            .record
            .into_iter()
            .flat_map(Record::events)
            .filter_map(|event| match event {
                Event::Outage {
                    from: Some(from),
                    to: Some(to),
                } if *to - *from >= OUTAGE && Some(*to) > self.content.outages => {
                    Some((*from, *to))
                }
                _ => None,
            })
            .collect();
        if let Some(&(from, to)) = outages.first() {
            items.push(Item::Outage {
                from,
                to,
                count: outages.len(),
            });
        }
        items.sort_by_key(|i| std::cmp::Reverse(i.date()));
        let updates = sources.hosts.iter().filter(|h| h.update && h.active);
        items.extend(updates.filter_map(|h| {
            Some(Item::Update {
                mac: h.mac.clone()?,
                name: h.name.clone(),
            })
        }));
        items
    }

    /// The newest first, what has no date last.
    pub fn items(&self, sources: &Sources) -> Vec<Item> {
        let mut items = self.all(sources);
        items.retain(|i| i.key().is_none_or(|k| !self.content.dismissed.contains(&k)));
        items
    }

    /// Missed calls have a mark of their own.
    pub fn dismiss(&mut self, sources: &Sources, now: NaiveDateTime) -> io::Result<()> {
        // Only what there is now, older keys are of no use any more.
        let keys = self.all(sources).iter().filter_map(Item::key).collect();
        self.change(|content| {
            content.dismissed = keys;
            content.joined.clear();
            content.outages = Some(now);
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::calls::{Kind, Medium};
    use crate::hosts::Link;

    fn at(hour: u32, minute: u32) -> NaiveDateTime {
        chrono::NaiveDate::from_ymd_opt(2027, 1, 1)
            .and_then(|d| d.and_hms_opt(hour, minute, 0))
            .unwrap()
    }

    fn call(id: u32, hour: u32, number: &str) -> Call {
        Call {
            id,
            kind: Kind::Missed,
            medium: Medium::Voice,
            port: 0,
            number: Some(number.into()),
            name: None,
            line: None,
            device: None,
            date: Some(at(hour, 0)),
            minutes: 0,
            path: None,
        }
    }

    fn host(update: bool) -> Host {
        Host {
            name: "Repeater".into(),
            ip: None,
            mac: Some("02:00:00:00:00:01".into()),
            active: true,
            link: Link::Ethernet,
            speed: 0,
            port: 0,
            guest: false,
            vpn: false,
            own: false,
            internet: None,
            radio: None,
            via: None,
            update,
        }
    }

    #[test]
    fn only_outages_that_matter() {
        let folder = std::env::temp_dir().join(format!("kld-outages-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let outage = |from: Option<NaiveDateTime>, to| Event::Outage { from, to: Some(to) };
        let events = [
            outage(Some(at(1, 0)), at(1, 30)),
            outage(Some(at(3, 10)), at(3, 14)),
            outage(Some(at(4, 0)), at(4, 1)),
            outage(None, at(5, 0)),
        ];
        let text = serde_json::json!({ "events": events }).to_string();
        std::fs::write(folder.join("connection.json"), text).unwrap();
        let record = Record::open(&folder).unwrap();
        let sources = Sources {
            record: Some(&record),
            ..Sources::default()
        };
        let mut news = News::open(&folder, at(2, 0));
        let expected = Item::Outage {
            from: at(3, 10),
            to: at(3, 14),
            count: 1,
        };
        assert_eq!(news.items(&sources), [expected]);
        news.saw_outages(at(6, 0)).unwrap();
        assert!(news.items(&sources).is_empty());
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn newest_first_and_dismissed_once() {
        let folder = std::env::temp_dir().join(format!("kld-news-{}", std::process::id()));
        let message = Message {
            machine: 0,
            index: 3,
            new: true,
            number: None,
            name: None,
            date: Some(at(9, 0)),
            minutes: 1,
            path: None,
        };
        let calls = [
            call(3, 10, "0301"),
            call(2, 8, "0302"),
            call(1, 7, "+49301"),
        ];
        let (hosts, messages) = ([host(true)], [message]);
        let sources = |missed| Sources {
            missed,
            messages: &messages,
            hosts: &hosts,
            region: Region {
                country: "49".into(),
                area: "30".into(),
            },
            ..Sources::default()
        };
        let mut news = News::open(&folder, at(6, 0));
        news.joined(&[&hosts[0]], at(11, 0)).unwrap();
        let kinds = |items: &[Item]| -> String {
            items
                .iter()
                .map(|i| match i {
                    Item::Missed { count, .. } => count.to_string(),
                    Item::Message(_) => "m".into(),
                    Item::Joined(_) => "j".into(),
                    Item::Update { .. } => "u".into(),
                    _ => "?".into(),
                })
                .collect()
        };
        let all = sources(calls.iter().collect());
        assert_eq!(kinds(&news.items(&all)), "j2m1u");
        news.dismiss(&all, at(12, 0)).unwrap();
        // Also after a restart.
        let mut news = News::open(&folder, at(12, 0));
        let rest = sources(Vec::new());
        assert_eq!(kinds(&news.items(&rest)), "");

        // The next update is new again.
        news.tidy(&[host(false)]).unwrap();
        assert_eq!(kinds(&news.items(&rest)), "u");
        std::fs::remove_dir_all(folder).unwrap();
    }
}

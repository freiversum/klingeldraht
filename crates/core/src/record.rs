//! Writes down how much data went through the connection, when it was down and
//! which addresses it had. The router only tells the present.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::{DateTime, Days, Local, NaiveDate, NaiveDateTime, TimeDelta};
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

use crate::{Endpoint, Error, Router, known};

/// How long days and events are kept.
const DAYS: u64 = 400;
const EVENTS: usize = 500;
/// The counter of the router makes up for what was not saved, so there is no
/// need to write every minute.
const SAVE: TimeDelta = TimeDelta::minutes(10);
/// Two looks at the same connection differ by this much at most.
const TOLERANCE: TimeDelta = TimeDelta::seconds(90);

/// What the router says at one moment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reading {
    /// Which router it is, so another one with the same name does not count.
    pub router: String,
    pub at: NaiveDateTime,
    pub connected: bool,
    /// `None` if the router does not know.
    pub uptime: Option<Duration>,
    /// All bytes since the router started. `None` if it does not count them.
    pub total: Option<Volume>,
    pub ipv4: Option<String>,
    pub prefix: Option<String>,
}

/// In bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Volume {
    pub down: u64,
    pub up: u64,
}

impl Volume {
    pub fn sum(self) -> u64 {
        self.down.saturating_add(self.up)
    }

    fn add(&mut self, other: Self) {
        self.down = self.down.saturating_add(other.down);
        self.up = self.up.saturating_add(other.up);
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Event {
    Outage {
        /// `None` if nobody looked when it began.
        from: Option<NaiveDateTime>,
        /// `None` while it lasts.
        to: Option<NaiveDateTime>,
    },
    Address {
        at: NaiveDateTime,
        address: String,
    },
}

impl Event {
    pub fn at(&self) -> Option<NaiveDateTime> {
        match self {
            Self::Outage { from, to } => from.or(*to),
            Self::Address { at, .. } => Some(*at),
        }
    }
}

/// For a notification. Interruptions that are over by the next look are only
/// written down: some providers cut the line every night.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    Down,
    /// With the time it took.
    Up(TimeDelta),
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
struct Content {
    router: Option<String>,
    days: BTreeMap<NaiveDate, Volume>,
    /// The newest last.
    events: Vec<Event>,
    counter: Option<(NaiveDateTime, Volume)>,
    /// When the present connection began.
    since: Option<NaiveDateTime>,
    /// The outage that lasts was reported.
    told: bool,
    ipv4: Option<String>,
    prefix: Option<String>,
}

#[derive(Debug)]
pub struct Record {
    file: PathBuf,
    content: Content,
    saved: Option<NaiveDateTime>,
}

impl Record {
    /// A file that cannot be read is an error: writing would replace it.
    pub fn open(folder: &Path) -> io::Result<Self> {
        let file = folder.join("connection.json");
        let content = match std::fs::read(&file) {
            Ok(text) => serde_json::from_slice(&text)?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => Content::default(),
            Err(e) => return Err(e),
        };
        Ok(Self {
            file,
            content,
            saved: None,
        })
    }

    pub fn is_empty(&self) -> bool {
        self.content.days.is_empty() && self.content.events.is_empty()
    }

    pub fn delete(&mut self) -> io::Result<()> {
        known::remove(&self.file)?;
        self.content = Content::default();
        self.saved = None;
        Ok(())
    }

    /// The login was forgotten: what comes next may be another router.
    pub fn release(&mut self) -> io::Result<()> {
        if self.content == Content::default() {
            return Ok(());
        }
        self.content = Content {
            days: std::mem::take(&mut self.content.days),
            events: std::mem::take(&mut self.content.events),
            ..Content::default()
        };
        known::save(&self.file, &self.content)
    }

    /// The newest first.
    pub fn events(&self) -> impl Iterator<Item = &Event> {
        self.content.events.iter().rev()
    }

    /// When the present connection began, `None` without one.
    pub fn since(&self) -> Option<NaiveDateTime> {
        self.content.since
    }

    pub fn day(&self, day: NaiveDate) -> Volume {
        self.content.days.get(&day).copied().unwrap_or_default()
    }

    pub fn first_day(&self) -> Option<NaiveDate> {
        self.content.days.keys().next().copied()
    }

    pub fn days(&self) -> impl Iterator<Item = (NaiveDate, Volume)> {
        self.content.days.iter().map(|(d, v)| (*d, *v))
    }

    /// From this day on.
    pub fn from(&self, day: NaiveDate) -> Volume {
        let mut sum = Volume::default();
        for volume in self.content.days.range(day..).map(|(_, v)| *v) {
            sum.add(volume);
        }
        sum
    }

    /// Takes a reading over. Another router than before is left out.
    pub fn add(&mut self, reading: &Reading) -> io::Result<Option<Change>> {
        if *self
            .content
            .router
            .get_or_insert_with(|| reading.router.clone())
            != reading.router
        {
            return Ok(None);
        }
        let before = (self.content.events.clone(), self.content.told);
        self.count(reading);
        let change = self.follow(reading);
        self.note_addresses(reading);
        let content = &mut self.content;
        let over = content.events.len().saturating_sub(EVENTS);
        content.events.drain(..over);
        if let Some(first) = reading.at.date().checked_sub_days(Days::new(DAYS)) {
            content.days.retain(|day, _| *day >= first);
        }
        let due = self.saved.is_none_or(|at| (reading.at - at).abs() >= SAVE);
        if due || before != (self.content.events.clone(), self.content.told) {
            known::save(&self.file, &self.content)?;
            self.saved = Some(reading.at);
        }
        Ok(change)
    }

    fn count(&mut self, reading: &Reading) {
        let Some(now) = reading.total else {
            return;
        };
        let before = self.content.counter.replace((reading.at, now));
        let Some((at, before)) = before else {
            return;
        };
        // After a restart the router counts from zero. What came between the
        // last look and the restart is lost.
        let restarted = now.down < before.down || now.up < before.up;
        let volume = if restarted {
            now
        } else {
            Volume {
                down: now.down - before.down,
                up: now.up - before.up,
            }
        };
        for (day, part) in spread(volume, at, reading.at) {
            self.content.days.entry(day).or_default().add(part);
        }
    }

    fn follow(&mut self, reading: &Reading) -> Option<Change> {
        let content = &mut self.content;
        let open = match content.events.iter_mut().rev().find_map(|e| match e {
            Event::Outage { from, to } => Some((*from, to)),
            Event::Address { .. } => None,
        }) {
            Some((from, to)) if to.is_none() => Some((from, to)),
            _ => None,
        };
        if !reading.connected {
            content.since = None;
            if open.is_some() {
                let first = !std::mem::replace(&mut content.told, true);
                return first.then_some(Change::Down);
            }
            content.events.push(Event::Outage {
                from: Some(reading.at),
                to: None,
            });
            content.told = false;
            return None;
        }
        let began = reading
            .uptime
            .and_then(|up| TimeDelta::from_std(up).ok())
            .map(|up| reading.at - up);
        if let Some((from, to)) = open {
            let end = began.unwrap_or(reading.at).max(from.unwrap_or_default());
            *to = Some(end);
            content.since = Some(end);
            let told = std::mem::take(&mut content.told);
            return from.filter(|_| told).map(|from| Change::Up(end - from));
        }
        match (content.since, began) {
            // Connected anew while nobody looked.
            (Some(since), Some(began)) if began - since > TOLERANCE => {
                content.events.push(Event::Outage {
                    from: None,
                    to: Some(began),
                });
                content.since = Some(began);
            }
            (None, began) => content.since = began,
            _ => {}
        }
        None
    }

    fn note_addresses(&mut self, reading: &Reading) {
        let content = &mut self.content;
        let at = content.since.unwrap_or(reading.at);
        let changed = |known: &mut Option<String>, now: &Option<String>| {
            let Some(now) = now else {
                return None;
            };
            let before = known.replace(now.clone());
            (before.is_some() && before.as_ref() != Some(now)).then(|| now.clone())
        };
        let v4 = changed(&mut content.ipv4, &reading.ipv4);
        let prefix = changed(&mut content.prefix, &reading.prefix);
        for address in [v4, prefix].into_iter().flatten() {
            content.events.push(Event::Address { at, address });
        }
    }
}

/// Shares a volume evenly among the days it may be from.
fn spread(volume: Volume, from: NaiveDateTime, to: NaiveDateTime) -> Vec<(NaiveDate, Volume)> {
    let whole = (to - from).num_seconds();
    if whole <= 0 || from.date() == to.date() {
        return vec![(to.date(), volume)];
    }
    let share = |bytes: u64, seconds: i64| {
        u64::try_from(u128::from(bytes) * seconds.unsigned_abs() as u128 / whole as u128)
            .unwrap_or(0)
    };
    let (mut parts, mut rest) = (Vec::new(), volume);
    let mut start = from;
    for day in from.date().iter_days() {
        let end = match day.succ_opt() {
            Some(next) if day < to.date() => next.and_time(chrono::NaiveTime::MIN),
            _ => {
                // With what rounding has left.
                parts.push((day, rest));
                return parts;
            }
        };
        let seconds = (end - start).num_seconds();
        let part = Volume {
            down: share(volume.down, seconds),
            up: share(volume.up, seconds),
        };
        rest.down -= part.down;
        rest.up -= part.up;
        parts.push((day, part));
        start = end;
    }
    parts
}

/// Looks once in a while, until the receiver is dropped. A router out of
/// reach is no outage: the computer may be somewhere else.
pub async fn watch(endpoint: Endpoint, interval: Duration, readings: mpsc::Sender<Reading>) {
    loop {
        if let Ok(reading) = read(&endpoint).await
            && readings.send(reading).await.is_err()
        {
            return;
        }
        tokio::select! {
            () = tokio::time::sleep(interval) => {}
            () = readings.closed() => return,
        }
    }
}

pub async fn read(endpoint: &Endpoint) -> Result<Reading, Error> {
    let router = Router::connect(endpoint).await?;
    router.gateway().await?.reading().await
}

pub(crate) fn now() -> NaiveDateTime {
    DateTime::<Local>::from(std::time::SystemTime::now()).naive_local()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> NaiveDateTime {
        NaiveDateTime::parse_from_str(&format!("2026-12-{text}"), "%F %H:%M").unwrap()
    }

    fn reading(time: &str, minutes: u64, down: u64) -> Reading {
        Reading {
            router: "a".into(),
            at: at(time),
            connected: true,
            uptime: Some(Duration::from_secs(minutes * 60)),
            total: Some(Volume { down, up: 10 }),
            ipv4: Some("203.0.113.1".into()),
            prefix: None,
        }
    }

    fn folder(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("kld-record-{name}-{}", std::process::id()))
    }

    #[test]
    fn counts_and_catches_up() {
        let folder = folder("count");
        let mut record = Record::open(&folder).unwrap();
        // The first value says nothing about today.
        record.add(&reading("10 12:00", 600, 5000)).unwrap();
        assert_eq!(record.day(at("10 00:00").date()), Volume::default());
        record.add(&reading("10 12:10", 610, 5600)).unwrap();
        // The app was off for two days and nights.
        let mut record = Record::open(&folder).unwrap();
        record.add(&reading("12 12:10", 3490, 5600 + 4800)).unwrap();
        let day = |r: &Record, d: &str| r.day(at(&format!("{d} 00:00")).date()).down;
        assert_eq!(day(&record, "11"), 2400);
        assert_eq!(
            day(&record, "10") + day(&record, "11") + day(&record, "12"),
            5400
        );
        assert!(day(&record, "10") > 600 && day(&record, "12") > 1000);
        // The router has restarted.
        let before = day(&record, "12");
        record.add(&reading("12 13:00", 5, 70)).unwrap();
        assert_eq!(day(&record, "12"), before + 70);
        assert_eq!(record.from(at("11 00:00").date()).down, 2400 + before + 70);
        // The same name in another home.
        let other = Reading {
            router: "b".into(),
            total: Some(Volume {
                down: 1 << 40,
                up: 0,
            }),
            ..reading("12 14:00", 1, 0)
        };
        assert_eq!(record.add(&other).unwrap(), None);
        assert_eq!(day(&record, "12"), before + 70);
        // Another router after the login was forgotten.
        record.release().unwrap();
        record.add(&other).unwrap();
        assert_eq!(day(&record, "12"), before + 70);
        record.delete().unwrap();
        assert!(record.is_empty() && Record::open(&folder).unwrap().is_empty());
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn outages_and_addresses() {
        let folder = folder("outage");
        let mut record = Record::open(&folder).unwrap();
        record.add(&reading("10 12:00", 600, 0)).unwrap();
        assert_eq!(record.since(), Some(at("10 02:00")));
        let down = Reading {
            connected: false,
            uptime: None,
            ipv4: None,
            ..reading("10 12:10", 0, 0)
        };
        assert_eq!(record.add(&down).unwrap(), None);
        assert_eq!(record.since(), None);
        let still = Reading {
            at: at("10 12:11"),
            ..down
        };
        assert_eq!(record.add(&still).unwrap(), Some(Change::Down));
        assert_eq!(record.add(&still).unwrap(), None);
        // Goes on after a restart of the app.
        let mut record = Record::open(&folder).unwrap();
        let back = Reading {
            ipv4: Some("203.0.113.9".into()),
            ..reading("10 12:20", 3, 0)
        };
        assert_eq!(
            record.add(&back).unwrap(),
            Some(Change::Up(TimeDelta::minutes(7)))
        );
        assert_eq!(record.since(), Some(at("10 12:17")));
        // A little off, and then connected anew unseen.
        let same = Reading {
            at: at("10 12:31"),
            uptime: Some(Duration::from_secs(13 * 60)),
            ..back.clone()
        };
        assert_eq!(record.add(&same).unwrap(), None);
        let anew = Reading {
            at: at("11 12:00"),
            uptime: Some(Duration::from_secs(3600)),
            ..back
        };
        assert_eq!(record.add(&anew).unwrap(), None);
        let events: Vec<_> = record.events().cloned().collect();
        assert_eq!(
            events,
            [
                Event::Outage {
                    from: None,
                    to: Some(at("11 11:00"))
                },
                Event::Address {
                    at: at("10 12:17"),
                    address: "203.0.113.9".into()
                },
                Event::Outage {
                    from: Some(at("10 12:10")),
                    to: Some(at("10 12:17"))
                },
            ]
        );
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn broken_file_stays() {
        let folder = folder("broken");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("connection.json"), "broken").unwrap();
        assert!(Record::open(&folder).is_err());
        std::fs::remove_dir_all(folder).unwrap();
    }
}

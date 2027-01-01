//! Likely spam callers, from the list people share at PhoneBlock
//! (<https://phoneblock.net>, CC BY-NC-SA). Only the start of a checksum is
//! sent for a caller. It fits thousands of numbers, and which of them calls
//! is found out here. No error holds a number.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use aws_lc_rs::digest;
use chrono::{Days, NaiveDate};
use rustls::crypto::aws_lc_rs::default_provider;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::number::Region;
use crate::{Error, access, known};

const SITE: &str = "https://phoneblock.net/phoneblock";
/// PhoneBlock only links apps it knows. Until it knows this one, nothing of
/// this is shown.
const REGISTERED: bool = false;
const APP: &str = "Klingeldraht";
const AGENT: &str = concat!("Klingeldraht/", env!("CARGO_PKG_VERSION"), " (Linux)");
const KEYRING: &str = "de.linuxundich.Klingeldraht.PhoneBlock";
/// Somebody waits for the phone to say who calls.
const CHECK: Duration = Duration::from_secs(5);
const TIMEOUT: Duration = Duration::from_secs(20);
/// An answer holds all numbers with the same start, some dozens.
const LIMIT: usize = 4 << 20;
/// Fewer reports may be a mistake, or a grudge.
const ENOUGH: i64 = 4;
/// Characters of the checksum, the fewest PhoneBlock takes.
const SENT: usize = 4;
/// Numbers get new owners.
const FORGET: Days = Days::new(365);

#[derive(Debug, thiserror::Error)]
pub enum Failed {
    #[error("PhoneBlock cannot be reached: {0}")]
    Unreachable(String),
    /// The user has withdrawn it there.
    #[error("PhoneBlock no longer accepts the login")]
    LoggedOut,
    #[error("too many requests")]
    TooMany,
    #[error("unexpected answer: {0}")]
    Answer(String),
}

/// The URL can hold the start of a checksum.
impl From<reqwest::Error> for Failed {
    fn from(e: reqwest::Error) -> Self {
        Self::Unreachable(e.without_url().to_string())
    }
}

/// The way to PhoneBlock for this app. `Debug` leaves out the secret.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Account {
    token: String,
    pub since: NaiveDate,
}

impl std::fmt::Debug for Account {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Account")
            .field("since", &self.since)
            .finish_non_exhaustive()
    }
}

impl Account {
    pub async fn load() -> Result<Option<Self>, Error> {
        access::load(KEYRING).await
    }

    pub async fn store(&self) -> Result<(), Error> {
        access::store(KEYRING, "Klingeldraht: PhoneBlock", self).await
    }

    /// Removes it from the keyring. PhoneBlock keeps its side.
    pub async fn forget() -> Result<(), Error> {
        access::forget(KEYRING).await
    }
}

/// Waits for the user to confirm it on the website.
#[derive(Clone, PartialEq, Eq)]
pub struct Link {
    secret: String,
    /// To type in there.
    pub code: String,
    /// The page for it.
    pub page: String,
    /// Between two questions.
    pub pause: Duration,
}

impl std::fmt::Debug for Link {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Link").finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Linked {
    Waiting,
    /// Ask less often.
    Slower,
    Yes(Account),
    No,
    TooLate,
}

/// What others say about a number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hit {
    pub reports: u32,
    pub fraud: bool,
    /// The user has blocked it at PhoneBlock.
    #[serde(default)]
    pub own: bool,
}

/// What a call was about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum About {
    Ping,
    Advertising,
    Poll,
    Gambling,
    Fraud,
}

impl About {
    fn code(self) -> &'static str {
        match self {
            Self::Ping => "C_PING",
            Self::Advertising => "E_ADVERTISING",
            Self::Poll => "D_POLL",
            Self::Gambling => "F_GAMBLE",
            Self::Fraud => "G_FRAUD",
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Started {
    device_code: String,
    user_code: String,
    interval: Option<u64>,
}

#[derive(Deserialize)]
struct Polled {
    status: String,
    token: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Found {
    numbers: Vec<Entry>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Entry {
    phone: String,
    votes: i64,
    rating: Option<String>,
    white_listed: bool,
    black_listed: bool,
}

/// The number as PhoneBlock writes it. `None` for those within the home and
/// for short ones, such as emergency numbers.
pub fn international(region: &Region, number: &str) -> Option<String> {
    let number = region.normalize(number)?;
    let digits = number.strip_prefix("00")?;
    (digits.len() >= 7).then(|| format!("+{digits}"))
}

fn checksum(number: &str) -> String {
    digest::digest(&digest::SHA1_FOR_LEGACY_USE_ONLY, number.as_bytes())
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn judge(found: Found, number: &str) -> Option<Hit> {
    let entry = found.numbers.into_iter().find(|e| e.phone == number)?;
    let hit = Hit {
        reports: entry.votes.clamp(0, i64::from(u32::MAX)) as u32,
        fraud: entry.rating.as_deref() == Some("G_FRAUD"),
        own: entry.black_listed,
    };
    (!entry.white_listed && (entry.black_listed || entry.votes >= ENOUGH)).then_some(hit)
}

/// Another place for the website, for tests with the pretend one.
fn site() -> Option<String> {
    if cfg!(debug_assertions) {
        std::env::var("KLINGELDRAHT_PHONEBLOCK").ok()
    } else {
        None
    }
}

pub fn is_available() -> bool {
    REGISTERED || site().is_some()
}

#[derive(Debug, Clone)]
pub struct Service {
    site: String,
    client: reqwest::Client,
}

impl Service {
    pub fn new() -> Result<Self, Failed> {
        Self::at(&site().unwrap_or_else(|| SITE.into()))
    }

    pub fn at(site: &str) -> Result<Self, Failed> {
        // Fails if there is one already, which is as good.
        let _ = default_provider().install_default();
        let client = reqwest::Client::builder()
            .https_only(site.starts_with("https:"))
            .user_agent(AGENT)
            .redirect(reqwest::redirect::Policy::none())
            .timeout(TIMEOUT)
            .build()?;
        Ok(Self {
            site: site.trim_end_matches('/').to_owned(),
            client,
        })
    }

    fn address(&self, path: &str) -> String {
        format!("{}/api/{path}", self.site)
    }

    async fn send(&self, request: reqwest::RequestBuilder) -> Result<Vec<u8>, Failed> {
        let mut response = request.send().await?;
        match response.status().as_u16() {
            200..300 => {}
            401 | 403 => return Err(Failed::LoggedOut),
            429 => return Err(Failed::TooMany),
            code => return Err(Failed::Answer(format!("HTTP status {code}"))),
        }
        let mut data = Vec::new();
        while let Some(part) = response.chunk().await? {
            if data.len() + part.len() > LIMIT {
                return Err(Failed::Answer("too long".into()));
            }
            data.extend_from_slice(&part);
        }
        Ok(data)
    }

    async fn read<T: DeserializeOwned>(
        &self,
        request: reqwest::RequestBuilder,
    ) -> Result<T, Failed> {
        // The text of the error would show a part of the answer.
        serde_json::from_slice(&self.send(request).await?)
            .map_err(|_| Failed::Answer("not readable".into()))
    }

    fn post(&self, path: &str, body: &serde_json::Value) -> reqwest::RequestBuilder {
        self.client
            .post(self.address(path))
            .header("Content-Type", "application/json")
            .body(body.to_string())
    }

    /// Asks for a code the user has to confirm.
    pub async fn link(&self) -> Result<Link, Failed> {
        let body = json!({ "appId": APP, "label": APP });
        let started: Started =
            self.read(self.post("link/start", &body))
                .await
                .map_err(|e| match e {
                    // There is no login yet.
                    Failed::LoggedOut => Failed::Answer("refused".into()),
                    e => e,
                })?;
        Ok(Link {
            secret: started.device_code,
            code: started.user_code,
            // Not the address from the answer: this one goes to a browser.
            page: format!("{}/link", self.site),
            pause: Duration::from_secs(started.interval.unwrap_or(5).clamp(1, 60)),
        })
    }

    pub async fn linked(&self, link: &Link) -> Result<Linked, Failed> {
        let body = json!({ "deviceCode": link.secret });
        let answer: Polled = self.read(self.post("link/poll", &body)).await?;
        Ok(match (answer.status.as_str(), answer.token) {
            ("pending", _) => Linked::Waiting,
            ("slow_down", _) => Linked::Slower,
            ("approved", Some(token)) => Linked::Yes(Account {
                token,
                since: chrono::Local::now().date_naive(),
            }),
            ("denied", _) => Linked::No,
            ("expired", _) => Linked::TooLate,
            _ => return Err(Failed::Answer("unknown state".into())),
        })
    }

    /// `number` comes from [`international`].
    pub async fn check(&self, account: &Account, number: &str) -> Result<Option<Hit>, Failed> {
        let start = &checksum(number)[..SENT];
        let request = self
            .client
            .get(format!(
                "{}?sha1={start}&format=json",
                self.address("check-prefix")
            ))
            .bearer_auth(&account.token)
            .timeout(CHECK);
        Ok(judge(self.read(request).await?, number))
    }

    /// Tells that this number has called, after a hit.
    pub async fn called(&self, account: &Account, number: &str) -> Result<(), Failed> {
        let path = format!("report-call/{}", number.replace('+', "00"));
        let request = self.client.post(self.address(&path));
        self.send(request.bearer_auth(&account.token))
            .await
            .map(drop)
    }

    pub async fn rate(&self, account: &Account, number: &str, about: About) -> Result<(), Failed> {
        let body = json!({ "phone": number, "rating": about.code(), "comment": "" });
        self.send(self.post("rate", &body).bearer_auth(&account.token))
            .await
            .map(drop)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct Noted {
    hit: Hit,
    day: NaiveDate,
}

/// The likely spam callers so far, to mark them in the list of calls.
#[derive(Debug)]
pub struct Notes {
    file: PathBuf,
    numbers: HashMap<String, Noted>,
}

impl Notes {
    pub fn open(folder: &Path) -> Self {
        let file = folder.join("spam.json");
        let numbers = std::fs::read(&file)
            .ok()
            .and_then(|text| serde_json::from_slice(&text).ok())
            .unwrap_or_default();
        Self { file, numbers }
    }

    pub fn get(&self, number: &str) -> Option<Hit> {
        self.numbers.get(number).map(|n| n.hit)
    }

    /// `None`: it is not, or not any more.
    pub fn set(&mut self, number: &str, hit: Option<Hit>, today: NaiveDate) -> io::Result<()> {
        let before = self.numbers.clone();
        match hit {
            Some(hit) => {
                let noted = Noted { hit, day: today };
                self.numbers.insert(number.to_owned(), noted);
            }
            None => {
                self.numbers.remove(number);
            }
        }
        if let Some(old) = today.checked_sub_days(FORGET) {
            self.numbers.retain(|_, n| n.day > old);
        }
        if self.numbers == before {
            return Ok(());
        }
        known::save(&self.file, &self.numbers)
    }

    pub fn len(&self) -> usize {
        self.numbers.len()
    }

    pub fn is_empty(&self) -> bool {
        self.numbers.is_empty()
    }

    pub fn clear(&mut self) -> io::Result<()> {
        self.numbers.clear();
        known::remove(&self.file)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checksums() {
        // The same as sha1sum says.
        assert_eq!(
            checksum("+4917650642602"),
            "3d1d76f0c3664e1e818c6eccfd8843ad1f4091cc"
        );
    }

    #[test]
    fn only_numbers_from_outside() {
        let region = Region {
            country: "49".into(),
            area: "30".into(),
        };
        for (number, sent) in [
            ("02214710233", Some("+492214710233")),
            ("23125014", Some("+493023125014")),
            ("+43 1 5880", Some("+4315880")),
            ("**610", None),
            ("112", None),
            ("0110", None),
            ("", None),
        ] {
            assert_eq!(international(&region, number).as_deref(), sent, "{number}");
        }
    }

    #[test]
    fn judges() {
        let judge = |fields: &str| {
            let text = format!(
                r#"{{"numbers":[{{"phone":"+49111","votes":99}},{{"phone":"+49222",{fields}}}],"range10":[]}}"#
            );
            judge(serde_json::from_str(&text).unwrap(), "+49222")
        };
        let hit = |reports, fraud, own| {
            Some(Hit {
                reports,
                fraud,
                own,
            })
        };
        assert_eq!(
            judge(r#""votes":34,"rating":"E_ADVERTISING""#),
            hit(34, false, false)
        );
        assert_eq!(
            judge(r#""votes":4,"rating":"G_FRAUD""#),
            hit(4, true, false)
        );
        assert_eq!(judge(r#""votes":3"#), None);
        assert_eq!(judge(r#""votes":-3"#), None);
        assert_eq!(judge(r#""votes":80,"whiteListed":true"#), None);
        assert_eq!(
            judge(r#""votes":0,"blackListed":true"#),
            hit(0, false, true)
        );
        assert_eq!(super::judge(Found::default(), "+49222"), None);
    }

    #[test]
    fn notes() {
        let folder = std::env::temp_dir().join(format!("klingeldraht-spam-{}", std::process::id()));
        let day = |d| NaiveDate::from_ymd_opt(2027, 1, 1).unwrap() + Days::new(d);
        let hit = Hit {
            reports: 34,
            fraud: false,
            own: false,
        };
        let mut notes = Notes::open(&folder);
        notes.set("+49222", Some(hit), day(0)).unwrap();
        notes.set("+49333", Some(hit), day(300)).unwrap();
        let mut notes = Notes::open(&folder);
        assert_eq!(notes.get("+49222"), Some(hit));
        // A year later, and one that has become harmless.
        notes.set("+49444", None, day(366)).unwrap();
        assert_eq!((notes.get("+49222"), notes.len()), (None, 1));
        notes.set("+49333", None, day(366)).unwrap();
        assert!(Notes::open(&folder).is_empty());
        notes.clear().unwrap();
        std::fs::remove_dir_all(folder).unwrap();
    }
}

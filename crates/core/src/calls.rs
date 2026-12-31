//! The call list.

use chrono::NaiveDateTime;
use serde::{Deserialize, Serialize};

use crate::{Error, xml};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    Incoming,
    Missed,
    Outgoing,
    Rejected,
    ActiveIncoming,
    ActiveOutgoing,
}

impl Kind {
    fn from_code(code: u32) -> Option<Self> {
        Some(match code {
            1 => Self::Incoming,
            2 => Self::Missed,
            3 => Self::Outgoing,
            9 => Self::ActiveIncoming,
            10 => Self::Rejected,
            11 => Self::ActiveOutgoing,
            _ => return None,
        })
    }

    pub fn is_outgoing(self) -> bool {
        matches!(self, Self::Outgoing | Self::ActiveOutgoing)
    }
}

/// Who or what took the call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Medium {
    Voice,
    Fax,
    AnsweringMachine,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Call {
    pub id: u32,
    pub kind: Kind,
    pub medium: Medium,
    /// The extension, as the call monitor tells it, too.
    pub port: u32,
    /// The other side; `None` if withheld.
    pub number: Option<String>,
    /// From the phone book of the router.
    pub name: Option<String>,
    /// The own number or line.
    pub line: Option<String>,
    /// The phone, for example `Mobilteil 1`.
    pub device: Option<String>,
    pub date: Option<NaiveDateTime>,
    /// Rounded up by the router.
    pub minutes: u32,
    /// Path of the recording or fax.
    pub path: Option<String>,
}

/// Parses the call list, newest first. Calls of an unknown kind are left out.
pub fn parse(document: &str) -> Result<Vec<Call>, Error> {
    let document = roxmltree::Document::parse(document)?;
    Ok(document
        .root_element()
        .children()
        .filter(|n| n.has_tag_name("Call"))
        .filter_map(|n| {
            let kind = Kind::from_code(xml::text(n, "Type")?.parse().ok()?)?;
            let port: u32 = xml::text(n, "Port")
                .and_then(|p| p.parse().ok())
                .unwrap_or(0);
            // Outgoing calls name the own side in Caller, incoming ones in Called.
            let (other, own, own_number) = if kind.is_outgoing() {
                ("Called", "Caller", "CallerNumber")
            } else {
                ("Caller", "Called", "CalledNumber")
            };
            Some(Call {
                id: xml::text(n, "Id")?.parse().ok()?,
                kind,
                medium: match port {
                    5 => Medium::Fax,
                    6 | 40..=49 => Medium::AnsweringMachine,
                    _ => Medium::Voice,
                },
                port,
                number: xml::text(n, other),
                name: xml::text(n, "Name"),
                line: xml::text(n, own_number).or_else(|| xml::text(n, own)),
                device: xml::text(n, "Device"),
                date: xml::date(n, "Date"),
                minutes: xml::minutes(n, "Duration"),
                path: xml::text(n, "Path"),
            })
        })
        .collect())
}

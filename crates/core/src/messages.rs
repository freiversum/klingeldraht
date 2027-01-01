//! Answering machines and their messages.

use chrono::NaiveDateTime;
use serde::{Deserialize, Serialize};

use crate::{Error, xml};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Machine {
    pub index: u32,
    pub name: String,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    pub machine: u32,
    /// Stable, even if other messages are deleted.
    pub index: u32,
    pub new: bool,
    pub number: Option<String>,
    pub name: Option<String>,
    pub date: Option<NaiveDateTime>,
    pub minutes: u32,
    pub path: Option<String>,
}

/// The machines that are shown in the router's own interface.
pub fn parse_machines(document: &str) -> Result<Vec<Machine>, Error> {
    let document = roxmltree::Document::parse(document)?;
    Ok(document
        .descendants()
        .filter(|n| n.has_tag_name("Item") && xml::flag(*n, "Display"))
        .filter_map(|n| {
            Some(Machine {
                index: xml::text(n, "Index")?.parse().ok()?,
                name: xml::text(n, "Name").unwrap_or_default(),
                enabled: xml::flag(n, "Enable"),
            })
        })
        .collect())
}

pub fn parse(document: &str) -> Result<Vec<Message>, Error> {
    let document = roxmltree::Document::parse(document)?;
    Ok(document
        .descendants()
        .filter(|n| n.has_tag_name("Message"))
        .filter_map(|n| {
            Some(Message {
                machine: xml::text(n, "Tam")?.parse().ok()?,
                index: xml::text(n, "Index")?.parse().ok()?,
                // The documentation has 0 and 1 swapped in its table; to be
                // confirmed with a real message.
                new: xml::flag(n, "New"),
                number: xml::text(n, "Number"),
                name: xml::text(n, "Name"),
                date: xml::date(n, "Date"),
                minutes: xml::minutes(n, "Duration"),
                path: xml::text(n, "Path"),
            })
        })
        .collect())
}

//! Parental controls: internet access of the devices, profiles and tickets.
//!
//! Profiles are only assigned here. Creating and editing them is up to the
//! interface of the router.

use std::time::Duration;

use tr064::Arguments;

use crate::hosts::{self, Host};
use crate::router::value;
use crate::{Error, Router, xml};

const SERVICE: &str = "X_AVM-DE_HostFilter1";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Standard,
    /// For the guest network.
    Guest,
    Unrestricted,
    Personal,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    pub id: String,
    /// Empty for those that come with the router.
    pub name: String,
    pub kind: Kind,
    /// Has a time table or a budget, so more time is of use.
    pub limited: bool,
}

/// The time online today.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Times {
    pub used: Duration,
    /// Without the time from tickets. `None` if the day has no budget.
    pub budget: Option<Duration>,
    /// Shared with the other devices of the profile.
    pub shared: bool,
    /// What is left of the running ticket.
    pub extra: Duration,
    /// Tickets that wait for their turn.
    pub waiting: u32,
}

/// What the page of a device shows beyond the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    /// The id of its profile.
    pub profile: String,
    pub profiles: Vec<Profile>,
    pub times: Times,
}

fn profiles(document: &str) -> Result<Vec<Profile>, Error> {
    const DAYS: [&str; 7] = [
        "Monday",
        "Tuesday",
        "Wednesday",
        "Thursday",
        "Friday",
        "Saturday",
        "Sunday",
    ];
    let document = roxmltree::Document::parse(document.trim())?;
    Ok(document
        .descendants()
        .filter(|n| n.has_tag_name("FilterProfile"))
        .filter_map(|n| {
            let kind = match xml::text(n, "FilterProfileType").as_deref() {
                Some("Standard") => Kind::Standard,
                Some("Guest") => Kind::Guest,
                Some("Unrestricted") => Kind::Unrestricted,
                _ => Kind::Personal,
            };
            let budget = DAYS
                .iter()
                .any(|day| xml::text(n, day).is_some_and(|t| t != "0"));
            let table = n.descendants().any(|n| n.has_tag_name("TimeValue"));
            Some(Profile {
                id: xml::text(n, "FilterProfileID")?,
                name: xml::text(n, "Name").unwrap_or_default(),
                kind,
                limited: kind != Kind::Unrestricted && (budget || table),
            })
        })
        .collect())
}

fn times(out: &Arguments) -> Times {
    let number = |name| -> u32 {
        out.get(name)
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(0)
    };
    let seconds = |name| Duration::from_secs(number(name).into());
    Times {
        used: seconds("NewTimeUsed"),
        budget: Some(seconds("NewTimeMax")).filter(|t| !t.is_zero()),
        shared: number("NewIsTimeShared") == 1,
        extra: Duration::from_secs(u64::from(number("NewTicketValid")) * 60),
        waiting: number("NewTicketsInAdvance"),
    }
}

/// The router only takes addresses here, and an old one may belong to
/// another device by now.
fn address<'a>(hosts: &'a [Host], mac: &str) -> Result<&'a str, Error> {
    let host = hosts::find(hosts, mac).ok_or(Error::Changed)?;
    let ip = host
        .ip
        .as_deref()
        .ok_or_else(|| Error::Unsupported("devices without an address".into()))?;
    let taken = hosts
        .iter()
        .any(|h| h.mac != host.mac && h.ip.as_deref() == Some(ip) && (h.active || !host.active));
    if taken {
        return Err(Error::Changed);
    }
    Ok(ip)
}

impl Router {
    async fn address(&self, mac: &str) -> Result<String, Error> {
        Ok(address(&self.hosts().await?, mac)?.to_owned())
    }

    /// The profile of a device and its time today.
    pub async fn device(&self, mac: &str) -> Result<Device, Error> {
        let ip = self.address(mac).await?;
        let entry = self
            .call(SERVICE, "GetHostEntryByIP", &[("NewIPv4Address", &ip)])
            .await?;
        Ok(Device {
            profile: entry
                .get("NewFilterProfileID")
                .unwrap_or_default()
                .trim()
                .to_owned(),
            profiles: self.profiles().await?,
            times: times(&entry),
        })
    }

    pub async fn profiles(&self) -> Result<Vec<Profile>, Error> {
        let out = self.call(SERVICE, "GetFilterProfiles", &[]).await?;
        profiles(value(&out, "NewFilterProfileList")?)
    }

    /// Blocks the internet for a device or lets it in again. The home
    /// network stays open.
    pub async fn block_internet(&self, mac: &str, block: bool) -> Result<(), Error> {
        let ip = self.address(mac).await?;
        let wanted = if block { "1" } else { "0" };
        self.call(
            SERVICE,
            "DisallowWANAccessByIP",
            &[("NewIPv4Address", &ip), ("NewDisallow", wanted)],
        )
        .await?;
        // The router takes its time, and would show the old state until then.
        for _ in 0..10 {
            let out = self
                .call(SERVICE, "GetWANAccessByIP", &[("NewIPv4Address", &ip)])
                .await?;
            if value(&out, "NewDisallow")?.trim() == wanted {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(400)).await;
        }
        Err(Error::Answer("the state has not changed".into()))
    }

    pub async fn set_profile(&self, mac: &str, profile: &str) -> Result<(), Error> {
        let ip = self.address(mac).await?;
        self.call(
            SERVICE,
            "AddHostEntryToFilterProfile",
            &[("NewIPv4Address", &ip), ("NewFilterProfileID", profile)],
        )
        .await
        .map(drop)
    }

    /// Adds the time of one ticket, 45 minutes.
    pub async fn add_time(&self, mac: &str) -> Result<(), Error> {
        let ip = self.address(mac).await?;
        self.call(
            SERVICE,
            "AddTicketTimeToHostEntryByIP",
            &[("NewIPv4Address", &ip)],
        )
        .await
        .map(drop)
    }

    /// A code for 45 more minutes on any device. `None` if all codes are
    /// handed out.
    pub async fn ticket(&self) -> Result<Option<String>, Error> {
        match self.call(SERVICE, "MarkTicket", &[]).await {
            Ok(out) => Ok(Some(value(&out, "NewTicketID")?.trim().to_owned())),
            Err(Error::Router { code: 714 }) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Makes all codes invalid, also those from the interface of the router.
    pub async fn discard_tickets(&self) -> Result<(), Error> {
        self.call(SERVICE, "DiscardAllTickets", &[]).await.map(drop)
    }

    /// Whether the router wakes the device when somebody talks to it.
    pub async fn wakes_on_access(&self, mac: &str) -> Result<bool, Error> {
        let out = self
            .call(
                "Hosts1",
                "X_AVM-DE_GetAutoWakeOnLANByMACAddress",
                &[("NewMACAddress", mac)],
            )
            .await?;
        Ok(value(&out, "NewAutoWOLEnabled")?.trim() == "1")
    }

    pub async fn set_wakes_on_access(&self, mac: &str, on: bool) -> Result<(), Error> {
        self.call(
            "Hosts1",
            "X_AVM-DE_SetAutoWakeOnLANByMACAddress",
            &[
                ("NewMACAddress", mac),
                ("NewAutoWOLEnabled", if on { "1" } else { "0" }),
            ],
        )
        .await
        .map(drop)
    }
}

/// Whether the device has a page for the browser.
pub async fn has_page(host: &Host) -> bool {
    let Some(ip) = host.ip.as_deref().filter(|_| host.active) else {
        return false;
    };
    let connect = tokio::net::TcpStream::connect((ip, 80));
    matches!(
        tokio::time::timeout(Duration::from_secs(1), connect).await,
        Ok(Ok(_))
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limited_profiles() {
        let profile = |kind: &str, day: u32, table: &str| {
            format!(
                "<FilterProfile><FilterProfileID>{kind}{day}</FilterProfileID><Name>A &amp; B</Name>\
                 <FilterProfileType>{kind}</FilterProfileType><Monday>0</Monday><Friday>{day}</Friday>\
                 <TimeTable>{table}</TimeTable></FilterProfile>"
            )
        };
        let value = "<TimeValue><Time>90</Time><Action>0</Action></TimeValue>";
        let list = [
            profile("Standard", 0, ""),
            profile("Unrestricted", 0, value),
            profile("Personal", 0, value),
            profile("Guest", 60, ""),
        ]
        .concat();
        let list = profiles(&format!("<List>{list}</List>")).unwrap();
        assert_eq!(
            list.iter().map(|p| p.limited).collect::<Vec<_>>(),
            [false, false, true, true]
        );
        assert_eq!(
            (list[3].kind, list[0].name.as_str()),
            (Kind::Guest, "A & B")
        );
    }

    #[test]
    fn address_of_another_device() {
        let item = |mac: &str, ip: &str| {
            format!("<Item><IPAddress>{ip}</IPAddress><MACAddress>{mac}</MACAddress></Item>")
        };
        let hosts = hosts::parse(&format!(
            "<List>{}{}{}{}</List>",
            item("02:00:5E:10:00:01", "192.168.178.5"),
            item("02:00:5E:10:00:02", "192.168.178.5"),
            item("02:00:5E:10:00:0A", "192.168.178.6"),
            item("02:00:5E:10:00:04", ""),
        ))
        .unwrap();
        assert_eq!(
            address(&hosts, "02:00:5e:10:00:0a").unwrap(),
            "192.168.178.6"
        );
        assert!(matches!(
            address(&hosts, "02:00:5E:10:00:01"),
            Err(Error::Changed)
        ));
        assert!(matches!(
            address(&hosts, "02:00:5E:10:00:09"),
            Err(Error::Changed)
        ));
        assert!(matches!(
            address(&hosts, "02:00:5E:10:00:04"),
            Err(Error::Unsupported(_))
        ));
    }
}

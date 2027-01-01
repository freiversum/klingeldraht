//! Devices in the home network.

use crate::wlan::{Band, Network};
use crate::{Error, xml};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Link {
    Ethernet,
    Wireless,
    Powerline,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Host {
    pub name: String,
    pub ip: Option<String>,
    /// Missing for VPN clients.
    pub mac: Option<String>,
    pub active: bool,
    pub link: Link,
    /// Mbit/s, 0 if unknown.
    pub speed: u32,
    /// The LAN socket, 0 if none.
    pub port: u32,
    pub guest: bool,
    pub vpn: bool,
    /// This computer.
    pub own: bool,
    /// `None` if the router does not tell.
    pub internet: Option<Internet>,
    pub radio: Option<Radio>,
    /// The repeater it is connected to, if not to the router itself.
    pub via: Option<String>,
    /// For repeaters and the like: a newer version is there.
    pub update: bool,
}

/// What the parental controls make of a device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Internet {
    /// Blocked by hand, regardless of the profile.
    pub blocked: bool,
    /// Whether it gets through right now, if known.
    pub granted: Option<bool>,
    /// The router refuses changes for itself, repeaters and the like.
    pub editable: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Radio {
    pub band: Band,
    /// In percent.
    pub signal: u32,
}

pub fn parse(document: &str) -> Result<Vec<Host>, Error> {
    let document = roxmltree::Document::parse(document)?;
    let number = |n, name| xml::text(n, name).and_then(|t| t.parse().ok()).unwrap_or(0);
    Ok(document
        .descendants()
        .filter(|n| n.has_tag_name("Item"))
        .map(|n| Host {
            name: xml::text(n, "X_AVM-DE_FriendlyName")
                .or_else(|| xml::text(n, "HostName"))
                .unwrap_or_default(),
            ip: xml::text(n, "IPAddress"),
            mac: xml::text(n, "MACAddress"),
            active: xml::flag(n, "Active"),
            link: match xml::text(n, "InterfaceType").as_deref() {
                Some("Ethernet") => Link::Ethernet,
                Some("802.11") => Link::Wireless,
                Some("HomePlug") => Link::Powerline,
                _ => Link::Unknown,
            },
            speed: number(n, "X_AVM-DE_Speed"),
            port: number(n, "X_AVM-DE_Port"),
            guest: xml::flag(n, "X_AVM-DE_Guest"),
            vpn: xml::flag(n, "X_AVM-DE_VPN"),
            own: xml::flag(n, "X_AVM-DE_RequestClient"),
            internet: xml::text(n, "X_AVM-DE_Disallow").map(|blocked| Internet {
                blocked: blocked == "1",
                granted: match xml::text(n, "X_AVM-DE_WANAccess").as_deref() {
                    Some("granted") => Some(true),
                    Some("denied") => Some(false),
                    _ => None,
                },
                editable: !xml::flag(n, "X_AVM-DE_HostFilterEditHide"),
            }),
            radio: None,
            via: None,
            update: xml::flag(n, "X_AVM-DE_UpdateAvailable"),
        })
        .collect())
}

/// The device in a list, by its hardware address.
pub fn find<'a>(hosts: &'a [Host], mac: &str) -> Option<&'a Host> {
    hosts
        .iter()
        .find(|h| h.mac.as_ref().is_some_and(|m| m.eq_ignore_ascii_case(mac)))
}

/// Adds what the router knows about the devices at its own antennas.
pub(crate) fn add_radio(
    hosts: &mut [Host],
    document: &str,
    networks: &[Network],
) -> Result<(), Error> {
    let document = roxmltree::Document::parse(document)?;
    let number = |n, name| xml::text(n, name).and_then(|t| t.parse::<u32>().ok());
    for n in document.descendants().filter(|n| n.has_tag_name("Item")) {
        let Some(mac) = xml::text(n, "AssociatedDeviceMACAddress") else {
            continue;
        };
        let Some(host) = hosts
            .iter_mut()
            .find(|h| h.mac.as_ref().is_some_and(|m| m.eq_ignore_ascii_case(&mac)))
        else {
            continue;
        };
        host.radio = number(n, "X_AVM-DE_SignalStrength").map(|signal| Radio {
            band: band(number(n, "AssociatedDeviceChannel").unwrap_or(0), networks),
            signal: signal.min(100),
        });
    }
    Ok(())
}

/// Channel numbers repeat between the bands, so only the one of a network
/// tells for sure.
fn band(channel: u32, networks: &[Network]) -> Band {
    let mut found = Band::Unknown;
    for network in networks
        .iter()
        .filter(|n| channel > 0 && n.channel == channel)
    {
        if found != Band::Unknown && found != network.band {
            return Band::Unknown;
        }
        found = network.band;
    }
    found
}

//! Which device hangs on which access point.
//!
//! The router describes its network as nodes with interfaces and the links
//! between them. Only what is needed for a list is taken from that.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::Error;
use crate::hosts::{Host, Link, Radio};
use crate::wlan::Band;

/// The router itself, a repeater or the like.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Station {
    pub name: String,
    pub model: String,
    /// Like 8.54.
    pub version: Option<String>,
    pub mac: String,
    /// The router that leads the mesh.
    pub master: bool,
    /// `None` for the master and for those that cannot be reached.
    pub uplink: Option<Uplink>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Uplink {
    /// The position of the station on the other end.
    pub to: usize,
    pub link: Link,
    pub band: Band,
    /// Mbit/s, 0 if unknown.
    pub speed: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mesh {
    /// The master first, those that cannot be reached last.
    pub stations: Vec<Station>,
    /// The station of each device, by its hardware address in capitals.
    places: BTreeMap<String, Place>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Place {
    station: usize,
    radio: Option<Radio>,
}

#[derive(Deserialize)]
struct Document {
    nodes: Vec<Node>,
}

#[derive(Deserialize)]
struct Node {
    uid: String,
    device_friendly_name: Option<String>,
    device_name: Option<String>,
    device_model: Option<String>,
    device_firmware_version: Option<String>,
    #[serde(default)]
    device_mac_address: String,
    #[serde(default)]
    is_meshed: bool,
    mesh_role: Option<String>,
    #[serde(default)]
    node_interfaces: Vec<Interface>,
}

#[derive(Deserialize)]
struct Interface {
    name: Option<String>,
    current_channel_info: Option<Channel>,
    #[serde(default)]
    node_links: Vec<Connection>,
}

#[derive(Deserialize)]
struct Channel {
    /// In kHz.
    primary_freq: Option<u64>,
}

#[derive(Deserialize)]
struct Connection {
    #[serde(rename = "type")]
    kind: Option<String>,
    state: Option<String>,
    node_1_uid: String,
    node_2_uid: String,
    /// What the first node receives, in dBm. 255 if unknown.
    rx_rcpi: Option<i32>,
    tx_rcpi: Option<i32>,
    // In kbit/s.
    cur_data_rate_rx: Option<u64>,
    cur_data_rate_tx: Option<u64>,
}

/// A working link, seen from a station.
struct Hop<'a> {
    to: &'a str,
    link: Link,
    band: Band,
    /// What the station receives.
    level: Option<i32>,
    speed: u32,
}

fn band(interface: &Interface) -> Band {
    let frequency = interface
        .current_channel_info
        .as_ref()
        .and_then(|c| c.primary_freq);
    match (frequency, interface.name.as_deref().unwrap_or_default()) {
        (Some(5_925_000..), _) => Band::Ghz6,
        (Some(4_900_000..), _) => Band::Ghz5,
        (Some(2_000_000..), _) => Band::Ghz2,
        (_, name) if name.contains(":2G") => Band::Ghz2,
        (_, name) if name.contains(":5G") => Band::Ghz5,
        (_, name) if name.contains(":6G") => Band::Ghz6,
        _ => Band::Unknown,
    }
}

/// The scale of the router for the devices at its own antennas, found by
/// comparing its two lists.
fn percent(level: i32) -> u32 {
    (195 + 2 * level).clamp(1, 100).unsigned_abs()
}

fn hops(node: &Node) -> Vec<Hop<'_>> {
    let mut hops = Vec::new();
    for interface in &node.node_interfaces {
        for c in &interface.node_links {
            if c.state.as_deref() != Some("CONNECTED") {
                continue;
            }
            let first = c.node_1_uid == node.uid;
            let level = if first { c.rx_rcpi } else { c.tx_rcpi };
            let rate = c.cur_data_rate_rx.max(c.cur_data_rate_tx).unwrap_or(0);
            hops.push(Hop {
                to: if first { &c.node_2_uid } else { &c.node_1_uid },
                link: match c.kind.as_deref() {
                    Some("LAN") => Link::Ethernet,
                    Some("WLAN") => Link::Wireless,
                    Some("PLC") => Link::Powerline,
                    _ => Link::Unknown,
                },
                band: band(interface),
                level: level.filter(|l| (-120..0).contains(l)),
                speed: u32::try_from(rate / 1000).unwrap_or(0),
            });
        }
    }
    // With several links to the same device, the fastest one counts.
    hops.sort_by_key(|h| std::cmp::Reverse(h.speed));
    hops
}

fn station(node: &Node, master: bool, uplink: Option<Uplink>) -> Station {
    let text = |t: &Option<String>| t.clone().filter(|t| !t.trim().is_empty());
    let model = text(&node.device_model).unwrap_or_default();
    Station {
        name: text(&node.device_friendly_name)
            .or_else(|| text(&node.device_name))
            .unwrap_or_else(|| model.clone()),
        model,
        version: text(&node.device_firmware_version).map(|v| crate::config::version(&v)),
        mac: node.device_mac_address.to_uppercase(),
        master,
        uplink,
    }
}

pub fn parse(document: &str) -> Result<Mesh, Error> {
    let document: Document = serde_json::from_str(document)
        .map_err(|e| Error::Answer(format!("invalid mesh list: {e}")))?;
    let nodes = &document.nodes;
    let find = |uid: &str| nodes.iter().position(|n| n.uid == uid);
    let Some(master) = nodes
        .iter()
        .position(|n| n.is_meshed && n.mesh_role.as_deref() == Some("master"))
    else {
        return Ok(Mesh::default());
    };

    // From the master outwards, so loops do no harm.
    let mut order = vec![master];
    let mut mesh = Mesh {
        stations: vec![station(&nodes[master], true, None)],
        places: BTreeMap::new(),
    };
    let mut at = 0;
    while at < order.len() {
        for hop in hops(&nodes[order[at]]) {
            let Some(other) = find(hop.to) else {
                continue;
            };
            if nodes[other].is_meshed {
                if !order.contains(&other) {
                    order.push(other);
                    mesh.stations.push(station(
                        &nodes[other],
                        false,
                        Some(Uplink {
                            to: at,
                            link: hop.link,
                            band: hop.band,
                            speed: hop.speed,
                        }),
                    ));
                }
                continue;
            }
            mesh.places
                .entry(nodes[other].device_mac_address.to_uppercase())
                .or_insert(Place {
                    station: at,
                    radio: hop
                        .level
                        .filter(|_| hop.link == Link::Wireless)
                        .map(|level| Radio {
                            band: hop.band,
                            signal: percent(level),
                        }),
                });
        }
        at += 1;
    }
    for (i, node) in nodes.iter().enumerate() {
        if node.is_meshed && !order.contains(&i) {
            mesh.stations.push(station(node, false, None));
        }
    }
    Ok(mesh)
}

impl Mesh {
    /// The position of the station this device is connected to.
    pub fn place(&self, host: &Host) -> Option<usize> {
        let mac = host.mac.as_ref()?.to_uppercase();
        Some(self.places.get(&mac)?.station)
    }

    /// The stations beside the router.
    pub fn has_repeaters(&self) -> bool {
        self.stations.len() > 1
    }

    /// Adds the repeater, and what it knows about the radio link.
    pub fn complete(&self, hosts: &mut [Host]) {
        for host in hosts {
            host.via = None;
            let Some(mac) = host.mac.as_ref().map(|m| m.to_uppercase()) else {
                continue;
            };
            let Some(place) = self.places.get(&mac).filter(|_| host.active) else {
                continue;
            };
            let station = &self.stations[place.station];
            if !station.master {
                host.via = Some(station.name.clone());
            }
            host.radio = host.radio.or(place.radio);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(uid: &str, role: &str, links: &str) -> String {
        format!(
            r#"{{"uid":"{uid}","device_name":"{uid}","device_mac_address":"02:00:5e:10:00:0{uid}",
            "is_meshed":{},"mesh_role":"{role}","node_interfaces":[{{"name":"AP:5G:0","node_links":[{links}]}}]}}"#,
            role != "unknown"
        )
    }

    fn link(a: &str, b: &str, kind: &str, state: &str, rate: u32) -> String {
        format!(
            r#"{{"type":"{kind}","state":"{state}","node_1_uid":"{a}","node_2_uid":"{b}",
            "rx_rcpi":-65,"tx_rcpi":255,"cur_data_rate_rx":0,"cur_data_rate_tx":{rate}}}"#
        )
    }

    #[test]
    fn chain_with_a_loop() {
        let up = [
            link("1", "2", "PLC", "CONNECTED", 200_000),
            link("1", "2", "WLAN", "CONNECTED", 600_000),
            link("1", "3", "PLC", "DISCONNECTED", 0),
        ]
        .join(",");
        let middle = [
            up.clone(),
            link("2", "3", "WLAN", "CONNECTED", 300_000),
            link("2", "4", "WLAN", "CONNECTED", 100_000),
        ]
        .join(",");
        let nodes = [
            node("3", "slave", &link("2", "3", "WLAN", "CONNECTED", 300_000)),
            node("5", "slave", ""),
            node("1", "master", &up),
            node("2", "slave", &middle),
            node("4", "unknown", ""),
        ]
        .join(",");
        let mesh = parse(&format!(r#"{{"schema_version":"9.6","nodes":[{nodes}]}}"#)).unwrap();
        let names: Vec<_> = mesh.stations.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["1", "2", "3", "5"]);
        let up = |i: usize| mesh.stations[i].uplink.as_ref().map(|u| (u.to, u.speed));
        assert_eq!(
            [up(0), up(1), up(2), up(3)],
            [None, Some((0, 600)), Some((1, 300)), None]
        );
        assert_eq!(
            mesh.stations[1].uplink.as_ref().unwrap().link,
            Link::Wireless
        );
        let place = &mesh.places["02:00:5E:10:00:04"];
        assert_eq!(place.station, 1);
        assert_eq!(
            place.radio,
            Some(Radio {
                band: Band::Ghz5,
                signal: 65
            })
        );
        // Without a master, there is no mesh to show.
        assert!(!parse(r#"{"nodes":[]}"#).unwrap().has_repeaters());
        assert!(parse("<html>").is_err());
    }
}

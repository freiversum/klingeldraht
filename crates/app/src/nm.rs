//! The connection in NetworkManager that leads home. Only ever changes the
//! one it has made itself, those of others it switches on and off.

use std::collections::HashMap;
use std::net::IpAddr;

use gtk::glib::variant::ObjectPath;
use gtk::prelude::*;
use gtk::{gio, glib};
use klingeldraht_core::vpn::{self, Config, Net};
use secrecy::ExposeSecret;

const NM: &str = "org.freedesktop.NetworkManager";
const PATH: &str = "/org/freedesktop/NetworkManager";
const SETTINGS: &str = "org.freedesktop.NetworkManager.Settings";
const CONNECTION: &str = "org.freedesktop.NetworkManager.Settings.Connection";
const ACTIVE: &str = "org.freedesktop.NetworkManager.Connection.Active";
/// 15 characters are the most.
const INTERFACE: &str = "wg-klingeldraht";
/// Asks for a password may take a while.
const TIMEOUT: i32 = 60_000;
/// Keeps the name servers of the other networks out.
const EXCLUSIVE: i32 = -50;

type Section = HashMap<String, glib::Variant>;
type Sections = HashMap<String, Section>;

/// The state of the connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Vpn {
    pub id: String,
    pub name: String,
    pub active: bool,
    /// All of the internet goes through it, too.
    pub everything: bool,
}

async fn bus() -> Result<gio::DBusConnection, glib::Error> {
    gio::bus_get_future(gio::BusType::System).await
}

async fn call(
    path: &str,
    interface: &str,
    method: &str,
    arguments: Option<glib::Variant>,
) -> Result<glib::Variant, glib::Error> {
    bus()
        .await?
        .call_future(
            Some(NM),
            path,
            interface,
            method,
            arguments.as_ref(),
            None,
            gio::DBusCallFlags::ALLOW_INTERACTIVE_AUTHORIZATION,
            TIMEOUT,
        )
        .await
}

fn unexpected() -> glib::Error {
    glib::Error::new(gio::IOErrorEnum::InvalidData, "unexpected answer")
}

fn text((address, length): &Net) -> String {
    format!("{address}/{length}")
}

fn everything(ipv4: bool, ipv6: bool) -> Vec<String> {
    let mut list = Vec::new();
    if ipv4 {
        list.push("0.0.0.0/0".to_owned());
    }
    if ipv6 {
        list.push("::/0".to_owned());
    }
    list
}

fn section(values: Vec<(&str, glib::Variant)>) -> Section {
    values.into_iter().map(|(k, v)| (k.to_owned(), v)).collect()
}

/// Sets how much goes through the tunnel.
fn set_scope(section: &mut Section, all: bool) {
    section.insert("never-default".into(), (!all).to_variant());
    let priority = if all { EXCLUSIVE } else { 0 };
    section.insert("dns-priority".into(), priority.to_variant());
}

fn addresses(config: &Config, ipv4: bool, all: bool) -> Section {
    let own: Vec<_> = config
        .addresses
        .iter()
        .filter(|(a, _)| a.is_ipv4() == ipv4)
        .map(|(address, length)| {
            section(vec![
                ("address", address.to_string().to_variant()),
                ("prefix", u32::from(*length).to_variant()),
            ])
        })
        .collect();
    if own.is_empty() {
        return section(vec![("method", "disabled".to_variant())]);
    }
    let dns: Vec<_> = config
        .dns
        .iter()
        .filter(|a| a.is_ipv4() == ipv4)
        .map(IpAddr::to_string)
        .collect();
    let mut domains = config.domains.clone();
    if domains.is_empty() {
        domains.push("fritz.box".into());
    }
    let mut result = section(vec![
        ("method", "manual".to_variant()),
        ("address-data", own.to_variant()),
    ]);
    if !dns.is_empty() {
        result.insert("dns-data".into(), dns.to_variant());
        result.insert("dns-search".into(), domains.to_variant());
    }
    set_scope(&mut result, all);
    result
}

/// `user`: only this one can see and use it.
fn sections(config: &Config, name: &str, id: &str, user: Option<&str>, all: bool) -> Sections {
    let mut connection = section(vec![
        ("id", name.to_variant()),
        ("uuid", id.to_variant()),
        ("type", "wireguard".to_variant()),
        ("interface-name", INTERFACE.to_variant()),
        ("autoconnect", false.to_variant()),
    ]);
    if let Some(user) = user {
        let list = vec![format!("user:{user}:")];
        connection.insert("permissions".into(), list.to_variant());
    }
    let has = |ipv4: bool| config.addresses.iter().any(|(a, _)| a.is_ipv4() == ipv4);
    let mut allowed: Vec<_> = config
        .home()
        .filter(|(a, _)| has(a.is_ipv4()))
        .map(text)
        .collect();
    if all {
        allowed.extend(everything(has(true), has(false)));
    }
    let mut peer = section(vec![
        ("public-key", config.public_key.to_variant()),
        ("endpoint", config.endpoint.to_variant()),
        ("allowed-ips", allowed.to_variant()),
        ("persistent-keepalive", config.keepalive.to_variant()),
    ]);
    if let Some(key) = &config.preshared_key {
        peer.insert("preshared-key".into(), key.expose_secret().to_variant());
        peer.insert("preshared-key-flags".into(), 0u32.to_variant());
    }
    HashMap::from([
        ("connection".into(), connection),
        (
            "wireguard".into(),
            section(vec![
                (
                    "private-key",
                    config.private_key.expose_secret().to_variant(),
                ),
                ("private-key-flags", 0u32.to_variant()),
                ("peers", vec![peer].to_variant()),
            ]),
        ),
        ("ipv4".into(), addresses(config, true, all)),
        ("ipv6".into(), addresses(config, false, all)),
    ])
}

/// Creates the connection and returns its id.
pub async fn add(
    config: &Config,
    name: &str,
    user: Option<&str>,
    all: bool,
) -> Result<String, glib::Error> {
    let id = glib::uuid_string_random().to_string();
    let sections = sections(config, name, &id, user, all);
    call(
        &format!("{PATH}/Settings"),
        SETTINGS,
        "AddConnection",
        Some((sections,).to_variant()),
    )
    .await?;
    Ok(id)
}

async fn find(id: &str) -> Result<ObjectPath, glib::Error> {
    call(
        &format!("{PATH}/Settings"),
        SETTINGS,
        "GetConnectionByUuid",
        Some((id,).to_variant()),
    )
    .await?
    .get::<(ObjectPath,)>()
    .map(|p| p.0)
    .ok_or_else(unexpected)
}

async fn property(path: &str, interface: &str, name: &str) -> Result<glib::Variant, glib::Error> {
    let arguments = (interface, name).to_variant();
    call(
        path,
        "org.freedesktop.DBus.Properties",
        "Get",
        Some(arguments),
    )
    .await?
    .child_value(0)
    .as_variant()
    .ok_or_else(unexpected)
}

/// The connection in use, if it is.
async fn active(id: &str) -> Result<Option<ObjectPath>, glib::Error> {
    let list: Vec<ObjectPath> = property(PATH, NM, "ActiveConnections")
        .await?
        .get()
        .ok_or_else(unexpected)?;
    for path in list {
        // It may be gone by now.
        let Ok(uuid) = property(path.as_str(), ACTIVE, "Uuid").await else {
            continue;
        };
        if uuid.str() == Some(id) {
            let state = property(path.as_str(), ACTIVE, "State").await?;
            // Activating or activated.
            return Ok(matches!(state.get::<u32>(), Some(1 | 2)).then_some(path));
        }
    }
    Ok(None)
}

async fn read(path: &ObjectPath) -> Result<Sections, glib::Error> {
    call(path.as_str(), CONNECTION, "GetSettings", None)
        .await?
        .get::<(Sections,)>()
        .map(|s| s.0)
        .ok_or_else(unexpected)
}

fn peers(sections: &Sections) -> Vec<Section> {
    sections
        .get("wireguard")
        .and_then(|w| w.get("peers"))
        .and_then(glib::Variant::get)
        .unwrap_or_default()
}

fn allowed(peer: &Section) -> Vec<String> {
    peer.get("allowed-ips")
        .and_then(glib::Variant::get)
        .unwrap_or_default()
}

fn is_everything(net: &str) -> bool {
    net.split_once('/')
        .and_then(|(a, l)| Some((a.parse().ok()?, l.parse().ok()?)))
        .is_some_and(|net| vpn::is_everything(&net))
}

fn is_gone(error: &glib::Error) -> bool {
    gio::DBusError::remote_error(error)
        .is_some_and(|name| name.ends_with(".Settings.InvalidConnection"))
}

/// Whether there is a NetworkManager.
pub async fn available() -> bool {
    property(PATH, NM, "Version").await.is_ok()
}

/// `None` if the connection does not exist any more.
pub async fn state(id: &str) -> Result<Option<Vpn>, glib::Error> {
    let path = match find(id).await {
        Ok(path) => path,
        // Removed in the settings of the desktop, most likely.
        Err(e) if is_gone(&e) => return Ok(None),
        Err(e) => return Err(e),
    };
    let sections = read(&path).await?;
    let name = sections
        .get("connection")
        .and_then(|c| c.get("id"))
        .and_then(glib::Variant::get)
        .unwrap_or_default();
    Ok(Some(Vpn {
        id: id.to_owned(),
        name,
        active: active(id).await?.is_some(),
        everything: peers(&sections)
            .iter()
            .flat_map(allowed)
            .any(|n| is_everything(&n)),
    }))
}

/// Where a connection leads to, without the port.
fn targets(sections: &Sections) -> Vec<String> {
    let mut list: Vec<String> = peers(sections)
        .iter()
        .filter_map(|p| p.get("endpoint")?.get::<String>())
        .filter_map(|e| Some(e.rsplit_once(':')?.0.to_owned()))
        .collect();
    // Plugins each have a name of their own for it: vpnc, strongSwan, OpenVPN.
    let data: HashMap<String, String> = sections
        .get("vpn")
        .and_then(|v| v.get("data"))
        .and_then(glib::Variant::get)
        .unwrap_or_default();
    for name in ["IPSec gateway", "address", "gateway", "remote"] {
        list.extend(data.get(name).cloned());
    }
    list.iter()
        .map(|t| t.trim_matches(['[', ']']).to_lowercase())
        .collect()
}

/// A connection somebody else has made, if it leads to this router.
pub async fn search(home: &vpn::Outside) -> Result<Option<String>, glib::Error> {
    let list = call(
        &format!("{PATH}/Settings"),
        SETTINGS,
        "ListConnections",
        None,
    )
    .await?
    .get::<(Vec<ObjectPath>,)>()
    .ok_or_else(unexpected)?
    .0;
    let mut others = Vec::new();
    for path in list {
        // It may be gone by now.
        let Ok(sections) = read(&path).await else {
            continue;
        };
        let text = |name: &str| {
            let value = sections.get("connection")?.get(name)?;
            value.get::<String>()
        };
        let (Some(id), Some(kind)) = (text("uuid"), text("type")) else {
            continue;
        };
        if kind != "wireguard" && kind != "vpn" {
            continue;
        }
        let targets = targets(&sections);
        if targets.iter().any(|t| home.is_named(t)) {
            return Ok(Some(id));
        }
        if kind == "wireguard" {
            others.extend(targets.into_iter().map(|t| (id.clone(), t)));
        }
    }
    // A name from another service, known only by its address.
    for (id, target) in others {
        let found = gio::Resolver::default()
            .lookup_by_name_future(&target)
            .await;
        if found.is_ok_and(|list| {
            list.iter()
                .filter_map(|a| a.to_str().parse().ok())
                .any(|a| home.has(a))
        }) {
            return Ok(Some(id));
        }
    }
    Ok(None)
}

pub async fn switch(id: &str, on: bool) -> Result<(), glib::Error> {
    if on {
        let any = || ObjectPath::try_from("/").expect("a valid path");
        let arguments = (find(id).await?, any(), any()).to_variant();
        call(PATH, NM, "ActivateConnection", Some(arguments)).await?;
    } else if let Some(path) = active(id).await? {
        let arguments = (path,).to_variant();
        call(PATH, NM, "DeactivateConnection", Some(arguments)).await?;
    }
    Ok(())
}

/// Changes how much goes through the tunnel.
pub async fn choose(id: &str, all: bool) -> Result<(), glib::Error> {
    let path = find(id).await?;
    let mut sections = read(&path).await?;
    // The keys are not among the settings, and would be lost.
    let secrets = call(
        path.as_str(),
        CONNECTION,
        "GetSecrets",
        Some(("wireguard",).to_variant()),
    )
    .await?
    .get::<(Sections,)>()
    .ok_or_else(unexpected)?
    .0;
    let secret_peers = peers(&secrets);
    let has = |name: &str| {
        sections
            .get(name)
            .and_then(|s| s.get("method"))
            .and_then(glib::Variant::str)
            == Some("manual")
    };
    let full = everything(has("ipv4"), has("ipv6"));
    let mut list = peers(&sections);
    for peer in &mut list {
        let mut nets = allowed(peer);
        nets.retain(|n| !is_everything(n));
        if all {
            nets.extend(full.iter().cloned());
        }
        peer.insert("allowed-ips".into(), nets.to_variant());
        let public = peer.get("public-key").cloned();
        if let Some(key) = secret_peers
            .iter()
            .find(|p| p.get("public-key") == public.as_ref())
            .and_then(|p| p.get("preshared-key"))
        {
            peer.insert("preshared-key".into(), key.clone());
        }
    }
    if let Some(wireguard) = sections.get_mut("wireguard") {
        let private = secrets
            .get("wireguard")
            .and_then(|w| w.get("private-key"))
            .ok_or_else(unexpected)?;
        wireguard.insert("private-key".into(), private.clone());
        wireguard.insert("peers".into(), list.to_variant());
    }
    for name in ["ipv4", "ipv6"] {
        if let Some(section) = sections
            .get_mut(name)
            .filter(|s| s.get("method").and_then(|m| m.str()) == Some("manual"))
        {
            set_scope(section, all);
        }
    }
    let was_active = active(id).await?.is_some();
    let arguments = (sections,).to_variant();
    call(path.as_str(), CONNECTION, "Update", Some(arguments)).await?;
    if was_active {
        // Starting it again replaces the one before.
        switch(id, true).await?;
    }
    Ok(())
}

pub async fn remove(id: &str) -> Result<(), glib::Error> {
    call(find(id).await?.as_str(), CONNECTION, "Delete", None)
        .await
        .map(drop)
}

/// Calls `changed` when a connection starts, stops, changes or goes.
pub async fn watch(changed: impl Fn() + 'static) -> Result<(), glib::Error> {
    let changed = std::rc::Rc::new(changed);
    for (interface, signal, path) in [
        (
            "org.freedesktop.DBus.Properties",
            "PropertiesChanged",
            Some(PATH),
        ),
        (ACTIVE, "StateChanged", None),
        (SETTINGS, "NewConnection", None),
        (SETTINGS, "ConnectionRemoved", None),
        (CONNECTION, "Updated", None),
    ] {
        let changed = changed.clone();
        let subscription = bus().await?.subscribe_to_signal(
            Some(NM),
            Some(interface),
            Some(signal),
            path,
            None,
            gio::DBusSignalFlags::NONE,
            move |_| changed(),
        );
        // For as long as the process runs.
        std::mem::forget(subscription);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";

    /// Needs a NetworkManager of its own, see `build-aux/nm-test.sh`.
    #[test]
    #[ignore = "changes the network"]
    fn with_a_real_network_manager() {
        assert!(std::env::var_os("KLINGELDRAHT_NM_TEST").is_some());
        let config = Config::parse(&std::fs::read_to_string("/tmp/home.conf").unwrap()).unwrap();
        let show = || {
            let run = |c: &str, a: &[&str]| {
                let out = std::process::Command::new(c).args(a).output().unwrap();
                String::from_utf8(out.stdout).unwrap()
            };
            (
                run("wg", &["show", INTERFACE, "allowed-ips"]),
                run("wg", &["show", INTERFACE, "preshared-keys"]),
                run("ip", &["address", "show", INTERFACE]),
            )
        };
        let wait = async || glib::timeout_future(std::time::Duration::from_millis(1500)).await;
        glib::MainContext::default().block_on(async {
            let id = add(&config, "Zuhause", None, false).await.unwrap();
            let vpn = |active, everything| {
                Some(Vpn {
                    id: id.clone(),
                    name: "Zuhause".into(),
                    active,
                    everything,
                })
            };
            assert_eq!(state(&id).await.unwrap(), vpn(false, false));
            switch(&id, true).await.unwrap();
            wait().await;
            assert_eq!(state(&id).await.unwrap(), vpn(true, false));
            let (allowed, preshared, address) = show();
            assert!(allowed.contains("192.168.178.0/24"), "{allowed}");
            assert!(!allowed.contains("0.0.0.0/0"), "{allowed}");
            assert!(!preshared.contains("none") && !preshared.contains(KEY));
            assert!(address.contains("192.168.178.202/24"), "{address}");

            choose(&id, true).await.unwrap();
            wait().await;
            assert_eq!(state(&id).await.unwrap(), vpn(true, true));
            let (allowed, still, _) = show();
            assert!(allowed.contains("0.0.0.0/0") && allowed.contains("::/0"));
            assert_eq!(preshared, still, "the keys stay");
            choose(&id, false).await.unwrap();
            wait().await;
            assert!(!show().0.contains("0.0.0.0/0"));

            switch(&id, false).await.unwrap();
            wait().await;
            assert_eq!(state(&id).await.unwrap(), vpn(false, false));
            assert_eq!(show().2, "");
            remove(&id).await.unwrap();
            assert_eq!(state(&id).await.unwrap(), None);
        });
    }
}

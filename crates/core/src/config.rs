//! What can be changed on the router.
//!
//! The first part works with the login of the app. The second needs a user
//! with all rights, see [`Router::unlock`]. Left out on purpose: factory
//! reset, restoring a backup, remote access, passwords of the router and the
//! login of the provider. A mistake there locks out or opens the router to
//! the internet.

use std::net::Ipv4Addr;
use std::time::Duration;

use tr064::{Arguments, Url};

use crate::messages::Machine;
use crate::wlan::Network;
use crate::{Access, Error, Router, log, xml};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answering {
    pub machine: Machine,
    /// `None` if the router decides that by itself or does not tell.
    pub seconds: Option<u32>,
}

/// Which calls are diverted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum From {
    All,
    Withheld,
    /// From this number.
    Caller(String),
    /// For this own number.
    Line(String),
    /// Something else, like a group of contacts.
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diversion {
    pub id: u32,
    pub enabled: bool,
    pub from: From,
    pub to: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Alarm {
    pub index: u32,
    pub enabled: bool,
    pub name: String,
    pub time: Option<(u8, u8)>,
    /// From Monday, 0, to Sunday, 6. Empty for an alarm that rings once.
    pub days: Vec<u8>,
    /// `None` for all phones.
    pub phone: Option<String>,
}

/// What the login of the app may change.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Basics {
    pub answering: Vec<Answering>,
    pub diversions: Vec<Diversion>,
    pub alarms: Vec<Alarm>,
    /// `None` if the router has no Wi-Fi.
    pub wifi: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Updates {
    All,
    Important,
    /// Only tells about them.
    Never,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Firmware {
    pub version: String,
    pub updates: Updates,
    /// A newer version, if the router knows of one.
    pub available: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dhcp {
    pub enabled: bool,
    pub first: Ipv4Addr,
    pub last: Ipv4Addr,
    pub router: Ipv4Addr,
    pub mask: Ipv4Addr,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BadRange {
    /// Not in the home network.
    Outside,
    Reversed,
    /// The address of the router lies within.
    Router,
}

impl Dhcp {
    pub fn check(&self) -> Result<(), BadRange> {
        let (router, mask) = (u32::from(self.router), u32::from(self.mask));
        let (first, last) = (u32::from(self.first), u32::from(self.last));
        // Neither the address of the network nor the one for all.
        let inside = |a: u32| a & mask == router & mask && a & !mask != 0 && a | mask != u32::MAX;
        if !inside(first) || !inside(last) {
            Err(BadRange::Outside)
        } else if first > last {
            Err(BadRange::Reversed)
        } else if (first..=last).contains(&router) {
            Err(BadRange::Router)
        } else {
            Ok(())
        }
    }
}

/// Lets the internet reach a device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Forwarding {
    pub enabled: bool,
    pub name: String,
    pub udp: bool,
    pub outside: u16,
    pub inside: u16,
    pub device: String,
    /// The address that may connect, empty for all.
    pub remote: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Storage {
    pub smb: bool,
    pub ftp: bool,
}

/// What needs all rights. Parts the router does not offer are missing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct System {
    pub firmware: Option<Firmware>,
    pub time_servers: Option<(String, String)>,
    pub dhcp: Option<Dhcp>,
    pub forwardings: Option<Vec<Forwarding>>,
    pub storage: Option<Storage>,
}

fn get<'a>(out: &'a Arguments, name: &str) -> &'a str {
    out.get(name).unwrap_or_default().trim()
}

fn flag(on: bool) -> &'static str {
    if on { "1" } else { "0" }
}

fn diversions(list: &str) -> Result<Vec<Diversion>, Error> {
    if list.trim().is_empty() {
        return Ok(Vec::new());
    }
    let document = roxmltree::Document::parse(list.trim())?;
    Ok(document
        .descendants()
        .filter(|n| n.has_tag_name("Item"))
        .filter_map(|n| {
            let number = xml::text(n, "Number").unwrap_or_default();
            Some(Diversion {
                id: xml::text(n, "DeflectionId")?.parse().ok()?,
                enabled: xml::flag(n, "Enable"),
                from: match xml::text(n, "Type").unwrap_or_default().as_str() {
                    "fromAll" | "toAny" => From::All,
                    "fromAnonymous" => From::Withheld,
                    "fromNumber" if !number.is_empty() => From::Caller(number),
                    "toMSN" | "toPOTS" | "toVoIP" if !number.is_empty() => From::Line(number),
                    _ => From::Other,
                },
                to: xml::text(n, "DeflectionToNumber").unwrap_or_default(),
            })
        })
        .collect())
}

fn alarm(index: u32, out: &Arguments) -> Alarm {
    const DAYS: [&str; 7] = ["MO", "TU", "WE", "TH", "FR", "SA", "SU"];
    let days = get(out, "NewX_AVM-DE_AlarmClockWeekdays");
    let time = get(out, "NewX_AVM-DE_AlarmClockTime");
    let part = |range: std::ops::Range<usize>| time.get(range)?.parse().ok();
    Alarm {
        index,
        enabled: get(out, "NewX_AVM-DE_AlarmClockEnable") == "1",
        name: get(out, "NewX_AVM-DE_AlarmClockName").to_owned(),
        time: part(0..2).zip(part(2..4)),
        days: (0..7)
            .filter(|d| days.split(',').any(|t| t.trim() == DAYS[usize::from(*d)]))
            .collect(),
        // "DECT: Mobilteil 1": the kind of socket is of no interest.
        phone: match get(out, "NewX_AVM-DE_AlarmClockPhoneName") {
            "" | "all phones" => None,
            name => Some(name.split_once(": ").map_or(name, |(_, n)| n).to_owned()),
        },
    }
}

/// With the login of the app.
impl Router {
    pub async fn basics(&self) -> Result<Basics, Error> {
        let mut answering = Vec::new();
        // Not every router has every one of these.
        for machine in self.machines().await.unwrap_or_default() {
            let info = self
                .call(
                    "X_AVM-DE_TAM1",
                    "GetInfo",
                    &[("NewIndex", &machine.index.to_string())],
                )
                .await;
            answering.push(Answering {
                machine,
                seconds: info
                    .ok()
                    .and_then(|i| get(&i, "NewRingSeconds").parse().ok())
                    .filter(|s| *s < 255),
            });
        }
        let list = self
            .call("X_AVM-DE_OnTel1", "GetDeflections", &[])
            .await
            .map(|out| get(&out, "NewDeflectionList").to_owned())
            .unwrap_or_default();
        let count: u32 = self
            .call("X_VoIP1", "X_AVM-DE_GetNumberOfAlarmClocks", &[])
            .await
            .ok()
            .and_then(|out| get(&out, "NewX_AVM-DE_NumberOfAlarmClocks").parse().ok())
            .unwrap_or(0);
        let mut alarms = Vec::new();
        for index in 0..count.min(10) {
            if let Ok(out) = self
                .call(
                    "X_VoIP1",
                    "X_AVM-DE_GetAlarmClock",
                    &[("NewIndex", &index.to_string())],
                )
                .await
            {
                alarms.push(alarm(index, &out));
            }
        }
        // Alarms never set up have no time.
        alarms.retain(|a| a.time.is_some());
        let wifi = if self.offers("WLANConfiguration1") {
            let out = self.call("WLANConfiguration1", "GetInfo", &[]).await?;
            out.get("NewX_AVM-DE_WLANGlobalEnable")
                .map(|on| on.trim() == "1")
        } else {
            None
        };
        Ok(Basics {
            answering,
            diversions: diversions(&list)?,
            alarms,
            wifi,
        })
    }

    async fn set(
        &self,
        service: &str,
        action: &str,
        arguments: &[(&str, &str)],
    ) -> Result<(), Error> {
        self.call(service, action, arguments).await.map(drop)
    }

    pub async fn switch_machine(&self, index: u32, on: bool) -> Result<(), Error> {
        self.set(
            "X_AVM-DE_TAM1",
            "SetEnable",
            &[("NewIndex", &index.to_string()), ("NewEnable", flag(on))],
        )
        .await
    }

    pub async fn switch_diversion(&self, id: u32, on: bool) -> Result<(), Error> {
        self.set(
            "X_AVM-DE_OnTel1",
            "SetDeflectionEnable",
            &[
                ("NewDeflectionId", &id.to_string()),
                ("NewEnable", flag(on)),
            ],
        )
        .await
    }

    pub async fn switch_alarm(&self, index: u32, on: bool) -> Result<(), Error> {
        self.set(
            "X_VoIP1",
            "X_AVM-DE_SetAlarmClockEnable",
            &[
                ("NewIndex", &index.to_string()),
                ("NewX_AVM-DE_AlarmClockEnable", flag(on)),
            ],
        )
        .await
    }

    /// Like the button on the router.
    pub async fn switch_wifi(&self, on: bool) -> Result<(), Error> {
        self.set(
            "WLANConfiguration1",
            "X_AVM-DE_SetWLANGlobalEnable",
            &[("NewX_AVM-DE_WLANGlobalEnable", flag(on))],
        )
        .await
    }

    /// With the login of the app, only for the guest network.
    pub async fn set_network_password(
        &self,
        network: &Network,
        password: &str,
    ) -> Result<(), Error> {
        self.set(
            &format!("WLANConfiguration{}", network.index),
            "SetSecurityKeys",
            &[
                ("NewWEPKey0", ""),
                ("NewWEPKey1", ""),
                ("NewWEPKey2", ""),
                ("NewWEPKey3", ""),
                ("NewPreSharedKey", ""),
                ("NewKeyPassphrase", password),
            ],
        )
        .await
    }

    pub async fn rename_device(&self, mac: &str, name: &str) -> Result<(), Error> {
        self.set(
            "Hosts1",
            "X_AVM-DE_SetFriendlyNameByMAC",
            &[("NewMACAddress", mac), ("NewX_AVM-DE_FriendlyName", name)],
        )
        .await
    }

    /// Checks a user with all rights. The result is only for the memory and
    /// must never be [stored](Access::store).
    pub async fn unlock(
        access: &Access,
        username: &str,
        password: String,
    ) -> Result<Access, Error> {
        let fingerprint = access.fingerprint()?;
        let full = Access::new(
            &access.endpoint(),
            username.to_owned(),
            password,
            fingerprint,
        );
        // Only with all rights, a plain login would pass `open`.
        Self::open(&full)
            .await?
            .call("DeviceInfo1", "GetInfo", &[])
            .await?;
        Ok(full)
    }
}

/// Only with all rights.
impl Router {
    pub async fn system(&self) -> Result<System, Error> {
        Ok(System {
            firmware: optional(self.firmware().await)?,
            time_servers: optional(self.call("Time1", "GetInfo", &[]).await)?.map(|out| {
                (
                    get(&out, "NewNTPServer1").to_owned(),
                    get(&out, "NewNTPServer2").to_owned(),
                )
            }),
            dhcp: optional(self.dhcp().await)?,
            forwardings: optional(self.forwardings().await)?,
            storage: optional(self.call("X_AVM-DE_Storage1", "GetInfo", &[]).await)?.map(|out| {
                Storage {
                    smb: get(&out, "NewSMBEnable") == "1",
                    ftp: get(&out, "NewFTPEnable") == "1",
                }
            }),
        })
    }

    async fn firmware(&self) -> Result<Firmware, Error> {
        let info = self.call("DeviceInfo1", "GetInfo", &[]).await?;
        let state = self.call("UserInterface1", "GetInfo", &[]).await?;
        let mode = self.call("UserInterface1", "X_AVM-DE_GetInfo", &[]).await?;
        Ok(Firmware {
            version: version(get(&info, "NewSoftwareVersion")),
            updates: match get(&mode, "NewX_AVM-DE_AutoUpdateMode") {
                "all" => Updates::All,
                "important" => Updates::Important,
                _ => Updates::Never,
            },
            available: (get(&state, "NewUpgradeAvailable") == "1")
                .then(|| version(get(&state, "NewX_AVM-DE_Version"))),
        })
    }

    pub async fn set_updates(&self, updates: Updates) -> Result<(), Error> {
        let mode = match updates {
            Updates::All => "all",
            Updates::Important => "important",
            Updates::Never => "notify",
        };
        self.set(
            "UserInterface1",
            "X_AVM-DE_SetConfig",
            &[("NewX_AVM-DE_AutoUpdateMode", mode)],
        )
        .await
    }

    /// Lets the router ask for a new version. [`system`](Self::system) then
    /// knows it.
    pub async fn check_update(&self) -> Result<bool, Error> {
        const STEP: Duration = Duration::from_secs(1);
        self.set("UserInterface1", "X_AVM-DE_CheckUpdate", &[])
            .await?;
        for _ in 0..60 {
            tokio::time::sleep(STEP).await;
            let state = self.call("UserInterface1", "GetInfo", &[]).await?;
            match get(&state, "NewX_AVM-DE_UpdateState") {
                "Started" => {}
                "Error" => return Err(Error::Answer("no answer from the update server".into())),
                _ => return Ok(get(&state, "NewUpgradeAvailable") == "1"),
            }
        }
        Err(Error::Answer("the search takes too long".into()))
    }

    /// Installs the new version. The router restarts for that.
    pub async fn update(&self) -> Result<(), Error> {
        self.set("UserInterface1", "X_AVM-DE_DoUpdate", &[]).await
    }

    pub async fn set_time_servers(&self, first: &str, second: &str) -> Result<(), Error> {
        self.set(
            "Time1",
            "SetNTPServers",
            &[("NewNTPServer1", first), ("NewNTPServer2", second)],
        )
        .await
    }

    async fn dhcp(&self) -> Result<Dhcp, Error> {
        let out = self
            .call("LANHostConfigManagement1", "GetInfo", &[])
            .await?;
        let address = |name| {
            // The list of routers has one entry.
            get(&out, name)
                .split(',')
                .next()
                .unwrap_or_default()
                .trim()
                .parse()
                .map_err(|_| Error::Answer(format!("{name} is no address")))
        };
        Ok(Dhcp {
            enabled: get(&out, "NewDHCPServerEnable") == "1",
            first: address("NewMinAddress")?,
            last: address("NewMaxAddress")?,
            router: address("NewIPRouters")?,
            mask: address("NewSubnetMask")?,
        })
    }

    pub async fn set_dhcp(&self, old: &Dhcp, new: &Dhcp) -> Result<(), Error> {
        const SERVICE: &str = "LANHostConfigManagement1";
        if (old.first, old.last) != (new.first, new.last) {
            self.set(
                SERVICE,
                "SetAddressRange",
                &[
                    ("NewMinAddress", &new.first.to_string()),
                    ("NewMaxAddress", &new.last.to_string()),
                ],
            )
            .await?;
        }
        if old.enabled != new.enabled {
            self.set(
                SERVICE,
                "SetDHCPServerEnable",
                &[("NewDHCPServerEnable", flag(new.enabled))],
            )
            .await?;
        }
        Ok(())
    }

    /// The service of the connection in use.
    async fn connection(&self) -> Result<&'static str, Error> {
        let mut last = Error::Unsupported("a connection".into());
        for service in ["WANPPPConnection1", "WANIPConnection1"] {
            match self.call(service, "GetInfo", &[]).await {
                Ok(out) if get(&out, "NewConnectionStatus") == "Connected" => return Ok(service),
                Ok(_) => {}
                Err(e) => last = e,
            }
        }
        Err(last)
    }

    async fn forwardings(&self) -> Result<Vec<Forwarding>, Error> {
        let service = self.connection().await?;
        let count: u32 = get(
            &self
                .call(service, "GetPortMappingNumberOfEntries", &[])
                .await?,
            "NewPortMappingNumberOfEntries",
        )
        .parse()
        .unwrap_or(0);
        let mut list = Vec::new();
        for index in 0..count {
            let out = self
                .call(
                    service,
                    "GetGenericPortMappingEntry",
                    &[("NewPortMappingIndex", &index.to_string())],
                )
                .await?;
            let port = |name| get(&out, name).parse().unwrap_or(0);
            list.push(Forwarding {
                enabled: get(&out, "NewEnabled") == "1",
                name: get(&out, "NewPortMappingDescription").to_owned(),
                udp: get(&out, "NewProtocol") == "UDP",
                outside: port("NewExternalPort"),
                inside: port("NewInternalPort"),
                device: get(&out, "NewInternalClient").to_owned(),
                remote: get(&out, "NewRemoteHost").to_owned(),
            });
        }
        Ok(list)
    }

    /// Adds one, or changes the one for the same port.
    pub async fn set_forwarding(&self, entry: &Forwarding) -> Result<(), Error> {
        self.set(
            self.connection().await?,
            "AddPortMapping",
            &[
                ("NewRemoteHost", &entry.remote),
                ("NewExternalPort", &entry.outside.to_string()),
                ("NewProtocol", if entry.udp { "UDP" } else { "TCP" }),
                ("NewInternalPort", &entry.inside.to_string()),
                ("NewInternalClient", &entry.device),
                ("NewEnabled", flag(entry.enabled)),
                ("NewPortMappingDescription", &entry.name),
                ("NewLeaseDuration", "0"),
            ],
        )
        .await
    }

    pub async fn delete_forwarding(&self, entry: &Forwarding) -> Result<(), Error> {
        self.set(
            self.connection().await?,
            "DeletePortMapping",
            &[
                ("NewRemoteHost", &entry.remote),
                ("NewExternalPort", &entry.outside.to_string()),
                ("NewProtocol", if entry.udp { "UDP" } else { "TCP" }),
            ],
        )
        .await
    }

    pub async fn set_storage(&self, old: Storage, new: Storage) -> Result<(), Error> {
        for (action, name, old, new) in [
            ("SetSMBServer", "NewSMBEnable", old.smb, new.smb),
            ("SetFTPServer", "NewFTPEnable", old.ftp, new.ftp),
        ] {
            if old != new {
                self.set("X_AVM-DE_Storage1", action, &[(name, flag(new))])
                    .await?;
            }
        }
        Ok(())
    }

    pub async fn rename_network(&self, network: &Network, name: &str) -> Result<(), Error> {
        self.set(
            &format!("WLANConfiguration{}", network.index),
            "SetSSID",
            &[("NewSSID", name)],
        )
        .await
    }

    /// The settings as an encrypted file. The password opens it again, also
    /// on another router.
    pub async fn backup(&self, password: &str) -> Result<String, Error> {
        let out = self
            .call(
                "DeviceConfig1",
                "X_AVM-DE_GetConfigFile",
                &[("NewX_AVM-DE_Password", password)],
            )
            .await?;
        let link = Url::parse(get(&out, "NewX_AVM-DE_ConfigFileUrl"))
            .map_err(|_| Error::Answer("no valid link".into()))?;
        // Asked over the connection with the login and the known certificate.
        let path = match link.query() {
            Some(query) => format!("{}?{query}", link.path()),
            None => link.path().to_owned(),
        };
        if path.starts_with("//") {
            return Err(Error::Answer("no valid link".into()));
        }
        let file = self.client.get(&path).await?;
        // A damaged file would only be noticed when it is needed.
        if file.contains('\u{fffd}') || !file.contains("END OF EXPORT") {
            return Err(Error::Answer("the backup is not complete".into()));
        }
        Ok(file)
    }

    /// Gets a new address from most providers.
    pub async fn renew_connection(&self) -> Result<(), Error> {
        let service = self.connection().await?;
        self.set(service, "ForceTermination", &[]).await?;
        tokio::time::sleep(Duration::from_secs(2)).await;
        // Most routers are already connecting on their own.
        let _ = self.set(service, "RequestConnection", &[]).await;
        Ok(())
    }

    pub async fn event_log(&self) -> Result<Vec<log::Entry>, Error> {
        let out = self.call("DeviceInfo1", "GetDeviceLog", &[]).await?;
        Ok(log::parse(get(&out, "NewDeviceLog")))
    }

    pub async fn restart(&self) -> Result<(), Error> {
        self.set("DeviceConfig1", "Reboot", &[]).await
    }
}

/// What a router lacks is no reason to hide the rest.
fn optional<T>(result: Result<T, Error>) -> Result<Option<T>, Error> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(
            e @ (Error::Unreachable(_)
            | Error::WrongCredentials
            | Error::NotPermitted
            | Error::CertificateChanged { .. }),
        ) => Err(e),
        Err(_) => Ok(None),
    }
}

/// "285.08.54" as 8.54: the first part stands for the model.
pub(crate) fn version(text: &str) -> String {
    let text = text.trim();
    match text.split_once('.') {
        Some((_, rest)) if rest.contains('.') => rest.trim_start_matches('0').to_owned(),
        _ => text.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn address_ranges() {
        let range = |first: [u8; 4], last: [u8; 4]| {
            Dhcp {
                enabled: true,
                first: first.into(),
                last: last.into(),
                router: [192, 168, 178, 1].into(),
                mask: [255, 255, 255, 0].into(),
            }
            .check()
        };
        assert_eq!(range([192, 168, 178, 20], [192, 168, 178, 200]), Ok(()));
        assert_eq!(range([192, 168, 178, 20], [192, 168, 178, 20]), Ok(()));
        for (first, last, wrong) in [
            ([192, 168, 1, 20], [192, 168, 1, 200], BadRange::Outside),
            ([192, 168, 178, 20], [192, 168, 178, 255], BadRange::Outside),
            ([192, 168, 178, 0], [192, 168, 178, 9], BadRange::Outside),
            ([192, 168, 178, 90], [192, 168, 178, 20], BadRange::Reversed),
            ([192, 168, 178, 1], [192, 168, 178, 20], BadRange::Router),
        ] {
            assert_eq!(range(first, last), Err(wrong));
        }
    }

    #[test]
    fn kinds_of_diversions() {
        let item = |kind: &str, number: &str| {
            let list = format!(
                "<List><Item><DeflectionId>2</DeflectionId><Enable>1</Enable><Type>{kind}</Type>\
                 <Number>{number}</Number><DeflectionToNumber>0171</DeflectionToNumber></Item></List>"
            );
            diversions(&list).unwrap().remove(0).from
        };
        assert_eq!(item("fromAll", ""), From::All);
        assert_eq!(item("toMSN", "4711"), From::Line("4711".into()));
        assert_eq!(item("fromNumber", "030"), From::Caller("030".into()));
        assert_eq!(item("fromVIP", "7"), From::Other);
        assert!(diversions("").unwrap().is_empty());
    }
}

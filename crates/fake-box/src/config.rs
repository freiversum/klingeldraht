//! The settings of the pretend router.

use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone)]
pub struct Forwarding {
    pub enabled: bool,
    pub name: String,
    pub protocol: String,
    pub outside: String,
    pub inside: String,
    pub device: String,
}

#[derive(Debug, Clone)]
pub struct Config {
    pub machine: bool,
    /// The name in the internet, empty without one.
    pub outside: String,
    pub diversion: bool,
    pub alarm: bool,
    pub wifi: bool,
    pub guest_name: String,
    pub guest_password: String,
    /// Addresses without internet access.
    pub blocked: HashSet<String>,
    /// A change on its way: address, state, and how often it was asked for.
    pub blocking: Option<(String, bool, u32)>,
    /// Profiles that differ from the standard one, by address.
    pub profiles: HashMap<String, String>,
    /// Tickets used today, by address.
    pub extra: HashMap<String, u32>,
    /// Tickets handed out.
    pub tickets: u32,
    /// Hardware addresses.
    pub wakes: HashSet<String>,
    /// Repeaters that got their update.
    pub updated: HashSet<String>,
    /// By MAC address.
    pub names: HashMap<String, String>,
    pub updates: String,
    pub time_servers: [String; 2],
    pub dhcp: bool,
    pub range: [String; 2],
    pub forwardings: Vec<Forwarding>,
    pub smb: bool,
    pub ftp: bool,
    /// Things without a lasting trace, like a restart.
    pub done: Vec<String>,
    pub backup_password: String,
    /// The state of WPS, and how often it was asked for since the start.
    pub wps: (&'static str, u32),
    /// Asked for an update, and how often since then.
    pub searched: Option<u32>,
}

impl Default for Config {
    fn default() -> Self {
        let forwarding = |enabled, name: &str, port: &str, device: &str| Forwarding {
            enabled,
            name: name.into(),
            protocol: "TCP".into(),
            outside: port.into(),
            inside: port.into(),
            device: device.into(),
        };
        Self {
            outside: "beispiel.example.net".into(),
            machine: true,
            diversion: false,
            alarm: true,
            wifi: true,
            guest_name: "Heimathafen Gast".into(),
            guest_password: "Beispiel-Gast-2026".into(),
            blocked: HashSet::new(),
            blocking: None,
            profiles: [("192.168.178.36".into(), "filtprof8802".into())].into(),
            extra: HashMap::new(),
            tickets: 0,
            wakes: HashSet::new(),
            updated: HashSet::new(),
            names: HashMap::new(),
            updates: "important".into(),
            time_servers: ["ntp.example.org".into(), String::new()],
            dhcp: true,
            range: ["192.168.178.20".into(), "192.168.178.200".into()],
            forwardings: vec![
                forwarding(true, "Webserver", "443", "192.168.178.5"),
                forwarding(false, "Spieleserver", "25565", "192.168.178.30"),
            ],
            smb: true,
            ftp: false,
            done: Vec::new(),
            backup_password: String::new(),
            wps: ("off", 0),
            searched: None,
        }
    }
}

/// Those with an empty name come with the router.
const PROFILES: &str = "<FilterProfileList>\
    <FilterProfile><FilterProfileID>filtprof2</FilterProfileID><Name></Name>\
    <FilterProfileType>Guest</FilterProfileType><Monday>0</Monday><TimeTable /></FilterProfile>\
    <FilterProfile><FilterProfileID>filtprof1</FilterProfileID><Name></Name>\
    <FilterProfileType>Standard</FilterProfileType><Monday>0</Monday><TimeTable /></FilterProfile>\
    <FilterProfile><FilterProfileID>filtprof3</FilterProfileID><Name></Name>\
    <FilterProfileType>Unrestricted</FilterProfileType><Monday>0</Monday><TimeTable /></FilterProfile>\
    <FilterProfile><FilterProfileID>filtprof8802</FilterProfileID><Name>Kinder &amp; Co</Name>\
    <FilterProfileType>Personal</FilterProfileType><Monday>7200</Monday><Shared>0</Shared>\
    <TimeTable><TimeValue><Time>480</Time><Action>1</Action></TimeValue></TimeTable></FilterProfile>\
    </FilterProfileList>";

type Answer = Vec<(&'static str, String)>;

/// Needs no right to change the whole configuration.
pub fn for_apps(action: &str) -> bool {
    matches!(
        action,
        "X_AVM-DE_SetWLANGlobalEnable"
            | "SetSecurityKeys"
            | "X_AVM-DE_SetFriendlyNameByMAC"
            | "X_AVM-DE_GetAutoWakeOnLANByMACAddress"
            | "X_AVM-DE_HostDoUpdate"
            | "X_AVM-DE_SetAutoWakeOnLANByMACAddress"
            | "X_AVM-DE_GetWPSInfo"
            | "X_AVM-DE_SetWPSEnable"
            | "X_AVM-DE_SetWPSConfig"
    )
}

/// Needs all rights.
pub fn is_system(kind: &str) -> bool {
    [
        "DeviceConfig",
        "UserInterface",
        ":Time:",
        "LANHostConfigManagement",
        "WANIPConnection",
        "X_AVM-DE_Storage",
    ]
    .iter()
    .any(|s| kind.contains(s))
}

/// The newest first, over some days.
fn event_log() -> String {
    const EVENTS: [&str; 6] = [
        "WLAN-Gerät angemeldet (5 GHz), 866 Mbit/s, Tablet, IP 192.168.178.31.",
        "Anmeldung an der FRITZ!Box-Benutzeroberfläche von IP-Adresse 192.168.178.20.",
        "Internetverbindung wurde erfolgreich hergestellt. IP-Adresse: 203.0.113.42",
        "Internetverbindung wurde getrennt.",
        "Die Systemzeit wurde erfolgreich aktualisiert von Zeitserver ntp.example.org.",
        "WLAN-Gerät abgemeldet (2,4 GHz), Drucker, IP 192.168.178.25.",
    ];
    let now = chrono::Local::now().naive_local();
    (0..90)
        .map(|i| {
            let at = now - chrono::TimeDelta::minutes(7 + 53 * i);
            let text = EVENTS[usize::try_from(i).unwrap_or(0) % EVENTS.len()];
            format!("{} {text}\n", at.format("%d.%m.%y %H:%M:%S"))
        })
        .collect()
}

/// `None` if this is not about settings.
pub fn answer(
    config: &mut Config,
    kind: &str,
    action: &str,
    argument: &dyn Fn(&str) -> String,
    https: u16,
) -> Option<Result<Answer, u16>> {
    let flag = |on: bool| if on { "1" } else { "0" }.to_owned();
    let on = |name: &str| argument(name) == "1";
    let first = |name: &str| argument(name) == "0";
    let service = |name: &str| kind.contains(name);
    let done = Ok(Vec::new());
    Some(match action {
        "GetInfo" if service("X_AVM-DE_MyFritz") => Ok(vec![
            ("NewEnabled", flag(!config.outside.is_empty())),
            ("NewDynDNSName", config.outside.clone()),
        ]),
        "GetDDNSInfo" => Ok(vec![
            ("NewEnabled", "0".into()),
            ("NewDomain", "alt.example.org".into()),
        ]),
        "GetInfo" if service("X_AVM-DE_TAM") => Ok(vec![
            ("NewEnable", flag(config.machine)),
            ("NewRingSeconds", "20".into()),
        ]),
        "SetEnable" if service("X_AVM-DE_TAM") && first("NewIndex") => {
            config.machine = on("NewEnable");
            done
        }
        "GetDeflections" => Ok(vec![(
            "NewDeflectionList",
            format!(
                "<List><Item><DeflectionId>0</DeflectionId><Enable>{}</Enable><Type>toMSN</Type>\
                 <Number>4711</Number><DeflectionToNumber>01713920021</DeflectionToNumber>\
                 <Mode>eImmediately</Mode></Item></List>",
                flag(config.diversion)
            ),
        )]),
        "SetDeflectionEnable" if first("NewDeflectionId") => {
            config.diversion = on("NewEnable");
            done
        }
        "X_AVM-DE_GetNumberOfAlarmClocks" => {
            Ok(vec![("NewX_AVM-DE_NumberOfAlarmClocks", "3".into())])
        }
        "X_AVM-DE_GetAlarmClock" if first("NewIndex") => Ok(vec![
            ("NewX_AVM-DE_AlarmClockEnable", flag(config.alarm)),
            ("NewX_AVM-DE_AlarmClockName", "Weckruf".into()),
            ("NewX_AVM-DE_AlarmClockTime", "0630".into()),
            ("NewX_AVM-DE_AlarmClockWeekdays", "MO,TU,WE,TH,FR".into()),
            (
                "NewX_AVM-DE_AlarmClockPhoneName",
                "DECT: Mobilteil 1".into(),
            ),
        ]),
        // Never set up.
        "X_AVM-DE_GetAlarmClock" => Ok(vec![("NewX_AVM-DE_AlarmClockTime", String::new())]),
        "X_AVM-DE_SetAlarmClockEnable" if first("NewIndex") => {
            config.alarm = on("NewX_AVM-DE_AlarmClockEnable");
            done
        }
        "X_AVM-DE_SetWLANGlobalEnable" => {
            config.wifi = on("NewX_AVM-DE_WLANGlobalEnable");
            done
        }
        "SetSSID" => {
            config.guest_name = argument("NewSSID");
            done
        }
        "SetSecurityKeys" => {
            config.guest_password = argument("NewKeyPassphrase");
            done
        }
        "X_AVM-DE_SetFriendlyNameByMAC" => {
            config.names.insert(
                argument("NewMACAddress"),
                argument("NewX_AVM-DE_FriendlyName"),
            );
            done
        }
        "X_AVM-DE_HostDoUpdate" => {
            config.updated.insert(argument("NewMACAddress"));
            done
        }
        "GetFilterProfiles" => Ok(vec![("NewFilterProfileList", PROFILES.into())]),
        "MarkTicket" if config.tickets >= 12 => Err(714),
        "MarkTicket" => {
            config.tickets += 1;
            let code = 428_317 + (config.tickets - 1) * 7_919;
            Ok(vec![("NewTicketID", code.to_string())])
        }
        "DiscardAllTickets" => {
            config.tickets = 0;
            done
        }
        "X_AVM-DE_GetAutoWakeOnLANByMACAddress" => Ok(vec![(
            "NewAutoWOLEnabled",
            flag(config.wakes.contains(&argument("NewMACAddress"))),
        )]),
        "X_AVM-DE_SetAutoWakeOnLANByMACAddress" => {
            let mac = argument("NewMACAddress");
            if on("NewAutoWOLEnabled") {
                config.wakes.insert(mac);
            } else {
                config.wakes.remove(&mac);
            }
            done
        }
        _ if service("X_AVM-DE_HostFilter") => {
            let ip = argument("NewIPv4Address");
            let limited = config
                .profiles
                .get(&ip)
                .is_some_and(|p| p == "filtprof8802");
            match action {
                "DisallowWANAccessByIP"
                | "AddTicketTimeToHostEntryByIP"
                | "AddHostEntryToFilterProfile"
                    if ip == "192.168.178.2" =>
                {
                    Err(880)
                }
                "DisallowWANAccessByIP" => {
                    config.blocking = Some((ip, on("NewDisallow"), 0));
                    done
                }
                "GetWANAccessByIP" => {
                    // It takes a while, as with the real one.
                    if let Some((which, block, asked)) = &mut config.blocking {
                        *asked += 1;
                        if *asked > 2 {
                            if *block {
                                config.blocked.insert(which.clone());
                            } else {
                                config.blocked.remove(which);
                            }
                            config.blocking = None;
                        }
                    }
                    let blocked = config.blocked.contains(&ip);
                    Ok(vec![
                        ("NewDisallow", flag(blocked)),
                        (
                            "NewWANAccess",
                            if blocked { "denied" } else { "granted" }.into(),
                        ),
                    ])
                }
                "GetHostEntryByIP" => {
                    let tickets = config.extra.get(&ip).copied().unwrap_or(0);
                    let of = |n: u32| if limited { n } else { 0 }.to_string();
                    let profile = config.profiles.get(&ip).map_or("filtprof1", String::as_str);
                    Ok(vec![
                        ("NewFilterProfileID", profile.to_owned()),
                        ("NewTimeUsed", if limited { "5040" } else { "63639" }.into()),
                        ("NewTimeMax", of(7200)),
                        ("NewTicketsInAdvance", of(tickets.saturating_sub(1))),
                        ("NewTicketValid", of(tickets.min(1) * 45)),
                        ("NewIsTimeShared", "0".into()),
                        ("NewWANAccess", "granted".into()),
                    ])
                }
                "AddTicketTimeToHostEntryByIP" if !limited => Err(402),
                "AddTicketTimeToHostEntryByIP" => {
                    *config.extra.entry(ip).or_default() += 1;
                    done
                }
                "AddHostEntryToFilterProfile" => {
                    config.profiles.insert(ip, argument("NewFilterProfileID"));
                    done
                }
                _ => Err(401),
            }
        }
        "X_AVM-DE_GetWPSInfo" => {
            let (status, asked) = &mut config.wps;
            if *status == "active" {
                *asked += 1;
                if *asked > 3 {
                    *status = "success";
                }
            }
            Ok(vec![("NewX_AVM-DE_WPSStatus", (*status).into())])
        }
        "X_AVM-DE_SetWPSEnable" => {
            let on = on("NewX_AVM-DE_WPSEnable");
            config.wps = (if on { "inactive" } else { "off" }, 0);
            done
        }
        "X_AVM-DE_SetWPSConfig" if config.wps.0 == "off" => Err(501),
        "X_AVM-DE_SetWPSConfig" => {
            let start = argument("NewX_AVM-DE_WPSMode") == "pbc";
            config.wps = (if start { "active" } else { "inactive" }, 0);
            Ok(vec![("NewX_AVM-DE_WPSStatus", config.wps.0.into())])
        }
        "X_AVM-DE_CheckUpdate" => {
            config.searched = Some(0);
            done
        }
        "GetInfo" if service("UserInterface") => {
            let found = match &mut config.searched {
                None => false,
                Some(asked) => {
                    *asked += 1;
                    *asked > 1
                }
            };
            let state = match (config.searched, found) {
                (None, _) => "Unknown",
                (_, false) => "Started",
                (_, true) => "UpdateAvailable",
            };
            let version = if found { "000.08.60" } else { "" };
            Ok(vec![
                ("NewUpgradeAvailable", flag(found)),
                ("NewX_AVM-DE_Version", version.into()),
                ("NewX_AVM-DE_UpdateState", state.into()),
            ])
        }
        "X_AVM-DE_GetInfo" if service("UserInterface") => {
            Ok(vec![("NewX_AVM-DE_AutoUpdateMode", config.updates.clone())])
        }
        "X_AVM-DE_SetConfig" => {
            config.updates = argument("NewX_AVM-DE_AutoUpdateMode");
            done
        }
        "GetInfo" if service(":Time:") => Ok(vec![
            ("NewNTPServer1", config.time_servers[0].clone()),
            ("NewNTPServer2", config.time_servers[1].clone()),
        ]),
        "SetNTPServers" => {
            config.time_servers = [argument("NewNTPServer1"), argument("NewNTPServer2")];
            done
        }
        "GetInfo" if service("LANHostConfigManagement") => Ok(vec![
            ("NewMinAddress", config.range[0].clone()),
            ("NewMaxAddress", config.range[1].clone()),
            ("NewDHCPServerEnable", flag(config.dhcp)),
            ("NewIPRouters", "192.168.178.1".into()),
            ("NewSubnetMask", "255.255.255.0".into()),
        ]),
        "SetAddressRange" => {
            config.range = [argument("NewMinAddress"), argument("NewMaxAddress")];
            done
        }
        "SetDHCPServerEnable" => {
            config.dhcp = on("NewDHCPServerEnable");
            done
        }
        "GetInfo" if service("WANIPConnection") => {
            Ok(vec![("NewConnectionStatus", "Connected".into())])
        }
        "GetPortMappingNumberOfEntries" => Ok(vec![(
            "NewPortMappingNumberOfEntries",
            config.forwardings.len().to_string(),
        )]),
        "GetGenericPortMappingEntry" => {
            let index = argument("NewPortMappingIndex").parse::<usize>().ok();
            match index.and_then(|i| config.forwardings.get(i)) {
                None => Err(713),
                Some(f) => Ok(vec![
                    ("NewRemoteHost", String::new()),
                    ("NewExternalPort", f.outside.clone()),
                    ("NewProtocol", f.protocol.clone()),
                    ("NewInternalPort", f.inside.clone()),
                    ("NewInternalClient", f.device.clone()),
                    ("NewEnabled", flag(f.enabled)),
                    ("NewPortMappingDescription", f.name.clone()),
                ]),
            }
        }
        "AddPortMapping" | "DeletePortMapping" => {
            let (port, protocol) = (argument("NewExternalPort"), argument("NewProtocol"));
            let at = config
                .forwardings
                .iter()
                .position(|f| f.outside == port && f.protocol == protocol);
            if action == "DeletePortMapping" {
                match at {
                    None => Err(714),
                    Some(at) => {
                        config.forwardings.remove(at);
                        done
                    }
                }
            } else {
                let new = Forwarding {
                    enabled: on("NewEnabled"),
                    name: argument("NewPortMappingDescription"),
                    protocol,
                    outside: port,
                    inside: argument("NewInternalPort"),
                    device: argument("NewInternalClient"),
                };
                match at {
                    Some(at) => config.forwardings[at] = new,
                    None => config.forwardings.push(new),
                }
                done
            }
        }
        "GetInfo" if service("X_AVM-DE_Storage") => Ok(vec![
            ("NewSMBEnable", flag(config.smb)),
            ("NewFTPEnable", flag(config.ftp)),
        ]),
        "SetSMBServer" => {
            config.smb = on("NewSMBEnable");
            done
        }
        "SetFTPServer" => {
            config.ftp = on("NewFTPEnable");
            done
        }
        "GetDeviceLog" => Ok(vec![("NewDeviceLog", event_log())]),
        "X_AVM-DE_GetConfigFile" => {
            config.backup_password = argument("NewX_AVM-DE_Password");
            Ok(vec![(
                "NewX_AVM-DE_ConfigFileUrl",
                format!("https://127.0.0.1:{https}/config.export"),
            )])
        }
        "Reboot" | "ForceTermination" | "RequestConnection" | "X_AVM-DE_DoUpdate" => {
            config.done.push(action.to_owned());
            done
        }
        _ => return None,
    })
}

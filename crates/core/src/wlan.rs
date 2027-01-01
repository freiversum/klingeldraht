//! The wireless networks of the router.

use serde::{Deserialize, Serialize};
use tr064::Arguments;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Band {
    Ghz2,
    Ghz5,
    Ghz6,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Network {
    /// The number of the service on the router.
    pub index: u32,
    pub ssid: String,
    pub enabled: bool,
    pub band: Band,
    pub guest: bool,
    /// Needs a password.
    pub secured: bool,
    /// 0 if unknown.
    pub channel: u32,
}

/// `extra` is missing on routers without guest access.
pub(crate) fn network(index: u32, info: &Arguments, extra: Option<&Arguments>) -> Network {
    let of = |out: &Arguments, name| out.get(name).unwrap_or_default().trim().to_owned();
    let band = |out: &Arguments| match of(out, "NewX_AVM-DE_FrequencyBand").as_str() {
        "2400" => Band::Ghz2,
        "5000" => Band::Ghz5,
        "6000" => Band::Ghz6,
        _ => Band::Unknown,
    };
    Network {
        index,
        ssid: of(info, "NewSSID"),
        enabled: of(info, "NewEnable") == "1",
        band: band(info),
        guest: extra.is_some_and(|e| of(e, "NewX_AVM-DE_APType") == "guest"),
        secured: !matches!(
            of(info, "NewBeaconType").as_str(),
            "None" | "OWE" | "OWETrans"
        ),
        channel: of(info, "NewChannel").parse().unwrap_or(0),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wps {
    /// Switched off on the router.
    Off,
    Ready,
    /// Waits for a device.
    Running,
    Joined,
    TimedOut,
    Failed,
}

pub(crate) fn wps(status: &str) -> Wps {
    match status {
        "off" => Wps::Off,
        "active" => Wps::Running,
        "success" => Wps::Joined,
        "err_timeout" => Wps::TimedOut,
        s if s.starts_with("err_") && s != "err_abort" => Wps::Failed,
        _ => Wps::Ready,
    }
}

/// What phones read from a QR code to join.
pub fn join_code(ssid: &str, password: Option<&str>) -> String {
    let escape = |text: &str| {
        text.chars()
            .flat_map(|c| {
                matches!(c, '\\' | ';' | ',' | ':' | '"')
                    .then_some('\\')
                    .into_iter()
                    .chain([c])
            })
            .collect::<String>()
    };
    match password {
        Some(password) => format!("WIFI:T:WPA;S:{};P:{};;", escape(ssid), escape(password)),
        None => format!("WIFI:T:nopass;S:{};;", escape(ssid)),
    }
}

#[cfg(test)]
mod tests {
    use super::join_code;

    #[test]
    fn codes() {
        assert_eq!(
            join_code("Café; \"Nord\"", Some(r"a:b\c,d")),
            r#"WIFI:T:WPA;S:Café\; \"Nord\";P:a\:b\\c\,d;;"#
        );
        assert_eq!(join_code("Offen", None), "WIFI:T:nopass;S:Offen;;");
    }
}

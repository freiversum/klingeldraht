//! The way home from elsewhere: the WireGuard file the router offers, and
//! whether the router can be reached at all.

use std::net::IpAddr;

use crate::{Error, Router, SecretString};

/// An address with the length of its prefix.
pub type Net = (IpAddr, u8);

/// A WireGuard file with one peer, as the router writes it. Has the keys to
/// the home network in it, so it cannot be printed.
pub struct Config {
    pub private_key: SecretString,
    pub addresses: Vec<Net>,
    pub dns: Vec<IpAddr>,
    pub domains: Vec<String>,
    pub public_key: String,
    pub preshared_key: Option<SecretString>,
    /// What goes through the tunnel, as the router suggests it.
    pub allowed: Vec<Net>,
    /// Name or address with a port.
    pub endpoint: String,
    pub keepalive: u32,
}

/// Larger files are something else.
pub const MAX_SIZE: u64 = 16 * 1024;

fn net(text: &str) -> Option<Net> {
    let (address, length) = match text.split_once('/') {
        Some((address, length)) => (address, Some(length.trim().parse().ok()?)),
        None => (text, None),
    };
    let address: IpAddr = address.trim().parse().ok()?;
    let most = if address.is_ipv4() { 32 } else { 128 };
    let length = length.unwrap_or(most);
    (length <= most).then_some((address, length))
}

/// 32 bytes in Base64.
fn is_key(text: &str) -> bool {
    text.len() == 44
        && text.ends_with('=')
        && text[..43]
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/')
}

fn is_endpoint(text: &str) -> bool {
    text.rsplit_once(':').is_some_and(|(host, port)| {
        port.parse::<u16>().is_ok_and(|p| p > 0)
            && !host.is_empty()
            && host
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "-._:[]".contains(c))
    })
}

/// Everything, or half of it: a way to say everything in two parts.
pub fn is_everything(net: &Net) -> bool {
    net.1 <= 1
}

/// How the router can be reached from the internet.
#[derive(Debug, Clone, Default)]
pub struct Outside {
    pub names: Vec<String>,
    pub ipv4: Option<String>,
    pub ipv6: Option<String>,
    /// With its length.
    pub prefix: Option<String>,
}

impl Outside {
    pub fn is_named(&self, host: &str) -> bool {
        let host = host.trim_end_matches('.');
        self.names.iter().any(|n| n.eq_ignore_ascii_case(host))
    }

    pub fn has(&self, address: IpAddr) -> bool {
        let same =
            |own: &Option<String>| own.as_ref().and_then(|a| a.parse().ok()) == Some(address);
        let inside = || {
            let (IpAddr::V6(prefix), length) = net(self.prefix.as_ref()?)? else {
                return None;
            };
            let IpAddr::V6(address) = address else {
                return None;
            };
            let rest = 128 - u32::from(length);
            let cut = |a: std::net::Ipv6Addr| a.to_bits().checked_shr(rest).unwrap_or(0);
            // A prefix for everybody would say nothing.
            Some(length >= 32 && cut(prefix) == cut(address))
        };
        same(&self.ipv4) || same(&self.ipv6) || inside().unwrap_or(false)
    }
}

impl Config {
    /// `None` if this is no WireGuard file with a single peer.
    pub fn parse(text: &str) -> Option<Self> {
        let mut section = String::new();
        let mut peers = 0;
        let (mut private_key, mut public_key, mut preshared_key) = (None, None, None);
        let (mut addresses, mut dns, mut domains) = (Vec::new(), Vec::new(), Vec::new());
        let (mut allowed, mut endpoint, mut keepalive) = (Vec::new(), None, 0);
        for line in text.trim_start_matches('\u{feff}').lines() {
            let line = line.split('#').next().unwrap_or_default().trim();
            if line.is_empty() {
                continue;
            }
            if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
                section = name.trim().to_lowercase();
                peers += u32::from(section == "peer");
                continue;
            }
            let (name, value) = line.split_once('=')?;
            let value = value.trim();
            let key = || is_key(value).then(|| value.to_owned());
            let list = || value.split(',').map(str::trim).filter(|v| !v.is_empty());
            match (section.as_str(), name.trim().to_lowercase().as_str()) {
                ("interface", "privatekey") => private_key = Some(key()?),
                ("interface", "address") => {
                    for part in list() {
                        addresses.push(net(part)?);
                    }
                }
                ("interface", "dns") => {
                    for part in list() {
                        match part.parse() {
                            Ok(address) => dns.push(address),
                            Err(_) => domains.push(part.to_owned()),
                        }
                    }
                }
                ("peer", "publickey") => public_key = Some(key()?),
                ("peer", "presharedkey") => preshared_key = Some(key()?),
                ("peer", "allowedips") => {
                    for part in list() {
                        allowed.push(net(part)?);
                    }
                }
                ("peer", "endpoint") => {
                    endpoint = Some(value.to_owned()).filter(|e| is_endpoint(e));
                }
                ("peer", "persistentkeepalive") => keepalive = value.parse().unwrap_or(0),
                // Others are of no use here. Commands to run are among them,
                // and those are left out on purpose.
                _ => {}
            }
        }
        if peers != 1 || addresses.is_empty() || allowed.is_empty() {
            return None;
        }
        Some(Self {
            private_key: SecretString::from(private_key?),
            addresses,
            dns,
            domains,
            public_key: public_key?,
            preshared_key: preshared_key.map(SecretString::from),
            allowed,
            endpoint: endpoint?,
            keepalive,
        })
    }

    /// The home network alone.
    pub fn home(&self) -> impl Iterator<Item = &Net> {
        self.allowed.iter().filter(|n| !is_everything(n))
    }

    /// Whether it leads to a router with one of these names.
    pub fn leads_to(&self, names: &[String]) -> bool {
        self.endpoint
            .rsplit_once(':')
            .is_some_and(|(host, _)| names.iter().any(|n| n.eq_ignore_ascii_case(host)))
    }
}

impl Router {
    /// The names the router has in the internet, MyFRITZ! first.
    pub async fn outside_names(&self) -> Result<Vec<String>, Error> {
        let mut names = Vec::new();
        for (service, action, name) in [
            ("X_AVM-DE_MyFritz1", "GetInfo", "NewDynDNSName"),
            ("X_AVM-DE_RemoteAccess1", "GetDDNSInfo", "NewDomain"),
        ] {
            let out = match self.call(service, action, &[]).await {
                Ok(out) => out,
                Err(Error::Unsupported(_)) => continue,
                Err(e) => return Err(e),
            };
            if out.get("NewEnabled").map(str::trim) == Some("1") {
                let list = out.get(name).unwrap_or_default();
                names.extend(
                    list.split([',', ' '])
                        .filter(|n| !n.is_empty())
                        .map(Into::into),
                );
            }
        }
        Ok(names)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";

    fn file() -> String {
        format!(
            "[Interface]\r\nPrivateKey = {KEY}\r\nAddress = 192.168.178.202/24,fd00::202/64\r\n\
             DNS = 192.168.178.1,fd00::1\r\nDNS = fritz.box\r\nPostUp = rm -rf /\r\n\r\n[Peer]\r\n\
             PublicKey = {KEY}\r\nPresharedKey = {KEY}\r\n\
             AllowedIPs = 192.168.178.0/24,0.0.0.0/0,fd00::/64,::/0\r\n\
             Endpoint = beispiel.example.net:51820\r\nPersistentKeepalive = 25\r\n"
        )
    }

    #[test]
    fn leads_home() {
        let home = Outside {
            names: vec!["beispiel.example.net".into()],
            ipv4: Some("203.0.113.42".into()),
            ipv6: None,
            prefix: Some("2001:db8:42:100::/56".into()),
        };
        assert!(home.is_named("Beispiel.example.net."));
        assert!(!home.is_named("example.net"));
        for (address, expected) in [
            ("203.0.113.42", true),
            ("203.0.113.43", false),
            ("2001:db8:42:1ff::1", true),
            ("2001:db8:42:200::1", false),
        ] {
            assert_eq!(home.has(address.parse().unwrap()), expected, "{address}");
        }
        assert!(!Outside::default().has("203.0.113.42".parse().unwrap()));
    }

    #[test]
    fn reads_the_file() {
        let config = Config::parse(&file()).unwrap();
        assert_eq!(config.addresses.len(), 2);
        assert_eq!(
            (config.dns.len(), &config.domains[..]),
            (2, &["fritz.box".to_owned()][..])
        );
        assert_eq!((config.allowed.len(), config.home().count()), (4, 2));
        assert_eq!(config.endpoint, "beispiel.example.net:51820");
        assert_eq!(config.keepalive, 25);
        assert!(config.preshared_key.is_some());
        assert!(config.leads_to(&["Beispiel.example.net".into()]));
        assert!(!config.leads_to(&["example.net".into()]));
    }

    #[test]
    fn refuses_other_files() {
        let file = file();
        for broken in [
            String::new(),
            "[Interface]\nfoo".into(),
            file.replace("Endpoint", "Other"),
            file.replace(KEY, "short"),
            file.replace("/24", "/99"),
            file.replace(":51820", ":0"),
            format!("{file}\n[Peer]\nPublicKey = {KEY}\n"),
        ] {
            assert!(Config::parse(&broken).is_none(), "{broken}");
        }
    }
}

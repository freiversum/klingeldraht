//! Agrees on where the sound goes and how it is packed (RFC 3264).

use std::net::{IpAddr, SocketAddr};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Codec {
    /// Twice the frequencies of the others.
    G722,
    Alaw,
    Ulaw,
}

impl Codec {
    pub fn payload(self) -> u8 {
        match self {
            Self::G722 => 9,
            Self::Alaw => 8,
            Self::Ulaw => 0,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::G722 => "G722",
            Self::Alaw => "PCMA",
            Self::Ulaw => "PCMU",
        }
    }
}

/// For the tones of the keys. The number is free to choose.
const KEYS: u8 = 101;

/// What this side can do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Local {
    pub port: u16,
    /// The best one first.
    pub codecs: Vec<Codec>,
}

/// What both sides have agreed on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Media {
    pub address: SocketAddr,
    pub codec: Codec,
    /// The payload type for keys, if the other side takes them.
    pub keys: Option<u8>,
    /// Off while the other side has put us on hold.
    pub send: bool,
    pub receive: bool,
}

fn write(
    address: IpAddr,
    local: &Local,
    codecs: &[Codec],
    keys: Option<u8>,
    direction: &str,
    version: u32,
) -> String {
    let kind = if address.is_ipv6() { "IP6" } else { "IP4" };
    let mut numbers: Vec<String> = codecs.iter().map(|c| c.payload().to_string()).collect();
    numbers.extend(keys.map(|k| k.to_string()));
    let mut text = format!(
        "v=0\r\no=- 1 {version} IN {kind} {address}\r\ns=-\r\nc=IN {kind} {address}\r\nt=0 0\r\nm=audio {} RTP/AVP {}\r\n",
        local.port,
        numbers.join(" ")
    );
    for codec in codecs {
        text.push_str(&format!(
            "a=rtpmap:{} {}/8000\r\n",
            codec.payload(),
            codec.name()
        ));
    }
    if let Some(keys) = keys {
        text.push_str(&format!(
            "a=rtpmap:{keys} telephone-event/8000\r\na=fmtp:{keys} 0-15\r\n"
        ));
    }
    text.push_str(&format!("a=ptime:20\r\na={direction}\r\n"));
    text
}

/// `version` counts what was said about one call, or changes would be
/// overlooked. On `hold`, nothing of the other side is heard here.
pub fn offer(address: IpAddr, local: &Local, version: u32, hold: bool) -> String {
    let direction = if hold { "sendonly" } else { "sendrecv" };
    write(
        address,
        local,
        &local.codecs,
        Some(KEYS),
        direction,
        version,
    )
}

/// The answer to an offer that was read as `media`.
pub fn answer(address: IpAddr, local: &Local, media: &Media, version: u32) -> String {
    let direction = match (media.send, media.receive) {
        (true, true) => "sendrecv",
        (true, false) => "sendonly",
        (false, true) => "recvonly",
        (false, false) => "inactive",
    };
    write(
        address,
        local,
        &[media.codec],
        media.keys,
        direction,
        version,
    )
}

/// Reads an offer or an answer. `None` if there is nothing in common.
pub fn read(text: &str, codecs: &[Codec]) -> Option<Media> {
    let mut address = None;
    let mut audio: Option<(u16, Vec<u8>)> = None;
    let (mut of_session, mut direction) = ("sendrecv", None);
    let mut names: Vec<(u8, String)> = Vec::new();
    let mut inside = false;
    for line in text.lines() {
        let Some((kind, value)) = line.trim_end().split_once('=') else {
            continue;
        };
        match kind {
            "m" => {
                let mut parts = value.split_whitespace();
                inside = parts.next() == Some("audio") && audio.is_none();
                if !inside {
                    continue;
                }
                let port = parts.next()?.split('/').next()?.parse().ok()?;
                if parts.next()? != "RTP/AVP" {
                    return None;
                }
                audio = Some((port, parts.filter_map(|p| p.parse().ok()).collect()));
            }
            // For the session, or for this part of it alone.
            "c" if audio.is_none() || inside => {
                address = Some(
                    value
                        .split_whitespace()
                        .nth(2)?
                        .split('/')
                        .next()?
                        .parse::<IpAddr>()
                        .ok()?,
                );
            }
            "a" if audio.is_none() || inside => match value {
                "sendrecv" | "sendonly" | "recvonly" | "inactive" => {
                    if inside {
                        direction = Some(value);
                    } else {
                        of_session = value;
                    }
                }
                _ => {
                    if let Some((number, name)) = value
                        .strip_prefix("rtpmap:")
                        .and_then(|v| v.split_once(' '))
                        && let Ok(number) = number.parse()
                    {
                        names.push((number, name.trim().to_ascii_lowercase()));
                    }
                }
            },
            _ => {}
        }
    }
    let (address, (port, offered)) = (address?, audio?);
    // Our order counts, the best one is first.
    let codec = *codecs.iter().find(|c| offered.contains(&c.payload()))?;
    let keys = names
        .iter()
        .find(|(n, name)| name.starts_with("telephone-event/8000") && offered.contains(n))
        .map(|(n, _)| *n);
    // The old way to put on hold.
    let nowhere = address.is_unspecified() || port == 0;
    let direction = direction.unwrap_or(of_session);
    Some(Media {
        address: (address, port).into(),
        codec,
        keys,
        send: !nowhere && matches!(direction, "sendrecv" | "recvonly"),
        receive: matches!(direction, "sendrecv" | "sendonly"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [Codec; 3] = [Codec::G722, Codec::Alaw, Codec::Ulaw];

    fn local() -> Local {
        Local {
            port: 7078,
            codecs: ALL.into(),
        }
    }

    /// The kind of offer the router makes.
    const OFFER: &str = "v=0\r\no=user 1 1 IN IP4 192.0.2.1\r\ns=call\r\nc=IN IP4 192.0.2.1\r\nt=0 0\r\n\
        m=audio 7090 RTP/AVP 8 0 9 2 102 101\r\na=sendrecv\r\na=rtpmap:2 G726-32/8000\r\n\
        a=rtpmap:102 G726-32/8000\r\na=rtpmap:101 telephone-event/8000\r\na=fmtp:101 0-15\r\na=rtcp:7091\r\n";

    #[test]
    fn takes_the_best() {
        let media = read(OFFER, &ALL).unwrap();
        assert_eq!(media.codec, Codec::G722);
        assert_eq!(media.address, "192.0.2.1:7090".parse().unwrap());
        assert_eq!(media.keys, Some(101));
        assert!(media.send && media.receive);
        assert_eq!(read(OFFER, &ALL[1..]).unwrap().codec, Codec::Alaw);
    }

    #[test]
    fn the_answer_fits_the_offer() {
        let ip = "192.0.2.5".parse().unwrap();
        let there = read(&offer(ip, &local(), 1, false), &ALL[1..]).unwrap();
        assert_eq!(there.codec, Codec::Alaw);
        let back = read(&answer(ip, &local(), &there, 1), &ALL).unwrap();
        assert_eq!(back, there);
    }

    #[test]
    fn on_hold() {
        let media = read(&OFFER.replace("a=sendrecv", "a=sendonly"), &ALL).unwrap();
        assert!(!media.send && media.receive);
        assert!(answer("192.0.2.5".parse().unwrap(), &local(), &media, 1).contains("a=recvonly"));
        let old = read(
            &OFFER.replace("c=IN IP4 192.0.2.1", "c=IN IP4 0.0.0.0"),
            &ALL,
        )
        .unwrap();
        assert!(!old.send);
    }

    #[test]
    fn nothing_in_common() {
        for bad in [
            "",
            "v=0",
            &OFFER.replace("8 0 9 ", ""),
            &OFFER.replace("RTP/AVP", "RTP/SAVP"),
            &OFFER.replace("m=audio", "m=video"),
            &OFFER.replace("192.0.2.1", "somewhere"),
        ] {
            assert_eq!(read(bad, &ALL), None);
        }
    }
}

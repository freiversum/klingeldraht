//! Wake-on-LAN without the router.

use std::net::{Ipv4Addr, SocketAddr};

use crate::Error;

pub fn parse_mac(mac: &str) -> Option<[u8; 6]> {
    let mut bytes = [0; 6];
    let mut parts = mac.split([':', '-']);
    for byte in &mut bytes {
        let part = parts
            .next()
            .filter(|p| p.len() == 2 && p.bytes().all(|b| b.is_ascii_hexdigit()))?;
        *byte = u8::from_str_radix(part, 16).ok()?;
    }
    parts.next().is_none().then_some(bytes)
}

pub fn packet(mac: [u8; 6]) -> [u8; 102] {
    let mut packet = [0xff; 102];
    for (i, byte) in packet[6..].iter_mut().enumerate() {
        *byte = mac[i % 6];
    }
    packet
}

/// Broadcasts the magic packet. Reaches only the own network segment.
pub async fn send(mac: [u8; 6]) -> Result<(), Error> {
    let socket = tokio::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await?;
    socket.set_broadcast(true)?;
    socket
        .send_to(&packet(mac), SocketAddr::from((Ipv4Addr::BROADCAST, 9)))
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn magic_packet() {
        let mac = parse_mac("02:00:5e:10:AB-01").unwrap();
        let p = packet(mac);
        assert_eq!(p[..6], [0xff; 6]);
        assert_eq!(p[96..], mac);
        for bad in [
            "",
            "02:00:5e:10:ab",
            "02:00:5e:10:ab:01:02",
            "02:00:5e:10:ab:+1",
            "zz:00:5e:10:ab:01",
        ] {
            assert_eq!(parse_mac(bad), None, "{bad}");
        }
    }
}

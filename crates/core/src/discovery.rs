//! Finding the router in the home network.

use std::collections::BTreeSet;
use std::net::{IpAddr, Ipv4Addr};
use std::time::Duration;

use tokio::net::UdpSocket;
use tokio::time::{Instant, timeout_at};

use crate::{Endpoint, Error, Router};

const DEVICE: &str = "urn:dslforum-org:device:InternetGatewayDevice:1";

/// The addresses of all devices that answer the search. Repeaters answer
/// too, and so do some devices that were not asked.
pub async fn search(wait: Duration) -> Result<Vec<IpAddr>, Error> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await?;
    let request = format!(
        "M-SEARCH * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\nMAN: \"ssdp:discover\"\r\nMX: 1\r\nST: {DEVICE}\r\n\r\n"
    );
    socket
        .send_to(
            request.as_bytes(),
            (Ipv4Addr::new(239, 255, 255, 250), 1900),
        )
        .await?;
    let end = Instant::now() + wait;
    let mut found = BTreeSet::new();
    let mut buffer = [0; 2048];
    while let Ok(answer) = timeout_at(end, socket.recv_from(&mut buffer)).await {
        let (length, from) = answer?;
        if String::from_utf8_lossy(&buffer[..length]).contains(DEVICE) {
            found.insert(from.ip());
        }
    }
    Ok(found.into_iter().collect())
}

/// Finds the router: first by search, then by its usual name. Only devices
/// with an own internet connection count, which leaves out repeaters.
pub async fn find() -> Result<Endpoint, Error> {
    let mut hosts: Vec<String> = search(Duration::from_secs(2))
        .await
        .unwrap_or_default()
        .iter()
        .map(IpAddr::to_string)
        .collect();
    hosts.push("fritz.box".into());
    let mut fallback = None;
    for host in hosts {
        let endpoint = Endpoint::new(host);
        let Ok(router) = Router::connect(&endpoint).await else {
            continue;
        };
        if router.offers("X_AVM-DE_OnTel1") && connected(&router).await {
            return Ok(endpoint);
        }
        fallback.get_or_insert(endpoint);
    }
    fallback.ok_or_else(|| Error::Unreachable("no router found".into()))
}

async fn connected(router: &Router) -> bool {
    match router.gateway().await {
        Ok(gateway) => gateway.state().await.is_ok_and(|s| s.connected),
        Err(_) => false,
    }
}

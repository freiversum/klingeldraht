//! The internet connection. The router tells its state without a login, by
//! UPnP IGD.

use serde::{Deserialize, Serialize};
use std::time::Duration;

use tokio::sync::mpsc;
use tr064::Arguments;

use crate::{Endpoint, Error, Router};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Carrier {
    Dsl,
    Fiber,
    Cable,
    Mobile,
    /// Behind another modem or router.
    Ethernet,
    #[default]
    Unknown,
}

/// What rarely changes.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Internet {
    pub connected: bool,
    pub uptime: Duration,
    pub carrier: Carrier,
    /// Bits per second, 0 if unknown.
    pub max_down: u64,
    pub max_up: u64,
    pub ipv4: Option<String>,
    pub ipv6: Option<String>,
    /// With its length, like `2001:db8::/56`.
    pub prefix: Option<String>,
}

/// Bytes per second.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Rates {
    pub down: u64,
    pub up: u64,
}

/// The quality of the line, as far as the router tells.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Line {
    /// In thousandths of dBm.
    Fiber { received: i32, sent: i32 },
    /// Down and up, in tenths of dB.
    Dsl {
        margin: (u32, u32),
        attenuation: (u32, u32),
        crc_errors: u32,
    },
}

pub(crate) fn number(out: &Arguments, name: &str) -> u64 {
    out.get(name)
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(0)
}

/// Empty addresses come as such or as zeros.
pub(crate) fn address(out: &Arguments, name: &str) -> Option<String> {
    out.get(name)
        .map(str::trim)
        .filter(|a| !matches!(*a, "" | "0.0.0.0" | "::"))
        .map(Into::into)
}

pub(crate) fn carrier(kind: &str) -> Carrier {
    match kind.trim_start_matches("X_AVM-DE_") {
        "DSL" => Carrier::Dsl,
        "Fiber" => Carrier::Fiber,
        "Cable" => Carrier::Cable,
        "UMTS" | "LTE" | "Mobile" => Carrier::Mobile,
        "Ethernet" => Carrier::Ethernet,
        _ => Carrier::Unknown,
    }
}

#[derive(Debug)]
pub enum Update {
    State(Internet),
    Rates(Rates),
    /// Said once; the watch goes on trying.
    Failed(Error),
}

/// The router measures anew every five seconds, so this is what to use.
pub const INTERVAL: Duration = Duration::from_secs(5);
/// Rates between two looks at the rest.
const ROUNDS: u32 = 6;

/// Follows the connection until the receiver is dropped.
pub async fn watch(endpoint: Endpoint, interval: Duration, updates: mpsc::Sender<Update>) {
    let mut failed = false;
    loop {
        let error = match follow(&endpoint, interval, &updates, &mut failed).await {
            Ok(()) => return,
            Err(e) => e,
        };
        if !failed {
            failed = true;
            if updates.send(Update::Failed(error)).await.is_err() {
                return;
            }
        }
        tokio::select! {
            () = tokio::time::sleep(interval * 2) => {}
            () = updates.closed() => return,
        }
    }
}

/// Ends with `Ok` when nobody listens any more.
async fn follow(
    endpoint: &Endpoint,
    interval: Duration,
    updates: &mpsc::Sender<Update>,
    failed: &mut bool,
) -> Result<(), Error> {
    let router = Router::connect(endpoint).await?;
    let gateway = router.gateway().await?;
    loop {
        for round in 0..ROUNDS {
            if round == 0 {
                let state = gateway.state().await?;
                *failed = false;
                if updates.send(Update::State(state)).await.is_err() {
                    return Ok(());
                }
            }
            let rates = gateway.rates().await?;
            if updates.send(Update::Rates(rates)).await.is_err() {
                return Ok(());
            }
            tokio::select! {
                () = tokio::time::sleep(interval) => {}
                () = updates.closed() => return Ok(()),
            }
        }
    }
}

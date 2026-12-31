//! The call monitor on port 1012, which reports calls while they ring.
//!
//! It has to be switched on once with a phone, by dialling `#96*5*`.

use std::time::Duration;

use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::net::TcpStream;
use tokio::sync::mpsc;

use crate::Error;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// Someone is calling. `caller` is `None` if withheld.
    Ring {
        connection: u32,
        caller: Option<String>,
        line: String,
    },
    /// Someone here is dialling.
    Dial {
        connection: u32,
        extension: u32,
        line: String,
        called: String,
    },
    /// The call was taken; 40 to 49 are answering machines.
    Connect {
        connection: u32,
        extension: u32,
    },
    Disconnect {
        connection: u32,
        seconds: u32,
    },
}

/// Parses a line like `31.12.26 10:42:00;RING;0;03023125014;4711;SIP0;`.
pub fn parse(line: &str) -> Option<Event> {
    let mut fields = line.trim_end().split(';').skip(1);
    let kind = fields.next()?;
    let connection = fields.next()?.parse().ok()?;
    Some(match kind {
        "RING" => Event::Ring {
            connection,
            caller: Some(fields.next()?.to_owned()).filter(|c| !c.is_empty()),
            line: fields.next()?.to_owned(),
        },
        "CALL" => {
            let extension = fields.next()?.parse().ok()?;
            Event::Dial {
                connection,
                extension,
                line: fields.next()?.to_owned(),
                called: fields.next()?.to_owned(),
            }
        }
        "CONNECT" => Event::Connect {
            connection,
            extension: fields.next()?.parse().ok()?,
        },
        "DISCONNECT" => Event::Disconnect {
            connection,
            seconds: fields.next()?.parse().ok()?,
        },
        _ => return None,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Update {
    Connected,
    Call(Event),
    /// `refused` means that the call monitor is switched off.
    Disconnected {
        refused: bool,
    },
}

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const RETRY_MIN: Duration = Duration::from_secs(1);
const RETRY_MAX: Duration = Duration::from_secs(60);

async fn connect(host: &str, port: u16) -> Result<TcpStream, Error> {
    let stream = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect((host, port)))
        .await
        .map_err(|_| Error::Unreachable("timeout".into()))??;
    // The router never speaks first. Without keepalive, a restart of the
    // router or a suspend would leave a dead connection unnoticed.
    socket2::SockRef::from(&stream).set_tcp_keepalive(
        &socket2::TcpKeepalive::new()
            .with_time(Duration::from_secs(30))
            .with_interval(Duration::from_secs(10))
            .with_retries(3),
    )?;
    Ok(stream)
}

/// Reports calls until the receiver is dropped, reconnecting as needed.
pub async fn watch(host: String, port: u16, updates: mpsc::Sender<Update>) {
    let mut delay = RETRY_MIN;
    let mut last = None;
    loop {
        let refused = match connect(&host, port).await {
            Ok(stream) => {
                delay = RETRY_MIN;
                last = None;
                if updates.send(Update::Connected).await.is_err() {
                    return;
                }
                let mut lines = BufReader::new(stream).lines();
                loop {
                    let line = tokio::select! {
                        line = lines.next_line() => line,
                        () = updates.closed() => return,
                    };
                    let Ok(Some(line)) = line else { break };
                    if let Some(event) = parse(&line)
                        && updates.send(Update::Call(event)).await.is_err()
                    {
                        return;
                    }
                }
                false
            }
            Err(Error::Io(e)) => e.kind() == std::io::ErrorKind::ConnectionRefused,
            Err(_) => false,
        };
        // Say it once, not on every attempt.
        if last != Some(refused) {
            last = Some(refused);
            if updates
                .send(Update::Disconnected { refused })
                .await
                .is_err()
            {
                return;
            }
        }
        tokio::select! {
            () = tokio::time::sleep(delay) => {}
            () = updates.closed() => return,
        }
        delay = (delay * 2).min(RETRY_MAX);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events() {
        assert_eq!(
            parse("31.12.26 10:42:00;RING;0;03023125014;4711;SIP0;\r"),
            Some(Event::Ring {
                connection: 0,
                caller: Some("03023125014".into()),
                line: "4711".into()
            })
        );
        assert_eq!(
            parse("31.12.26 10:42:00;RING;1;;4711;SIP0;"),
            Some(Event::Ring {
                connection: 1,
                caller: None,
                line: "4711".into()
            })
        );
        assert_eq!(
            parse("31.12.26 10:43:00;CALL;2;10;4711;04066969118;SIP0;"),
            Some(Event::Dial {
                connection: 2,
                extension: 10,
                line: "4711".into(),
                called: "04066969118".into()
            })
        );
        assert_eq!(
            parse("31.12.26 10:43:05;CONNECT;0;40;03023125014;"),
            Some(Event::Connect {
                connection: 0,
                extension: 40
            })
        );
        assert_eq!(
            parse("31.12.26 10:43:32;DISCONNECT;0;27;"),
            Some(Event::Disconnect {
                connection: 0,
                seconds: 27
            })
        );
    }

    #[test]
    fn garbage() {
        for line in [
            "",
            ";",
            "x;RING",
            "x;RING;a;b;c;",
            "x;NEW;0;1;",
            "x;DISCONNECT;0;",
        ] {
            assert_eq!(parse(line), None, "{line}");
        }
    }
}

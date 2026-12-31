//! Adds and removes the printer in CUPS. That needs an administrator, so
//! the system asks for the password.

use std::path::Path;
use std::process::Stdio;

use klingeldraht_fax::printer;
use tokio::process::Command;

use crate::text::t;

const NAME: &str = "Klingeldraht_Fax";

pub fn port() -> u16 {
    #[cfg(debug_assertions)]
    if let Some(port) = std::env::var("KLINGELDRAHT_PRINTER")
        .ok()
        .and_then(|v| v.parse().ok())
    {
        return port;
    }
    printer::PORT
}

pub enum Change {
    Done,
    /// The password was not given.
    Declined,
}

async fn lpadmin(arguments: &[&str]) -> Result<Change, String> {
    // Some distributions keep it where only root looks.
    let program = ["/usr/bin/lpadmin", "/usr/sbin/lpadmin"]
        .into_iter()
        .find(|p| Path::new(p).exists())
        .ok_or_else(|| t("CUPS is not installed"))?;
    let output = Command::new("pkexec")
        .arg(program)
        .args(arguments)
        .stdin(Stdio::null())
        .output()
        .await
        .map_err(|e| e.to_string())?;
    match output.status.code() {
        Some(0) => Ok(Change::Done),
        // From pkexec: not allowed, or the dialog was closed.
        Some(126 | 127) => Ok(Change::Declined),
        _ => Err(String::from_utf8_lossy(&output.stderr)
            .lines()
            .next_back()
            .unwrap_or_default()
            .to_owned()),
    }
}

/// The printer has to answer already, CUPS asks it what it can do.
pub async fn add() -> Result<Change, String> {
    lpadmin(&[
        "-p",
        NAME,
        "-D",
        "Klingeldraht Fax",
        "-E",
        "-v",
        &printer::address(port()),
        "-m",
        "everywhere",
        // Jobs wait while Klingeldraht does not run.
        "-o",
        "printer-error-policy=retry-job",
    ])
    .await
}

pub async fn remove() -> Result<Change, String> {
    lpadmin(&["-x", NAME]).await
}

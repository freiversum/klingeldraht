//! The login Klingeldraht creates for itself on the router, and where it is
//! kept.
//!
//! The user logs in once. With that login, the router creates an app login
//! with fewer rights. Only the app login is stored, and only in the keyring.

use std::collections::HashMap;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tr064::{Fingerprint, SecretString};

use crate::Error;

const ACCESS: &str = "de.linuxundich.Klingeldraht";

/// Everything needed to log in again. `Debug` leaves out the password.
#[derive(Clone, Serialize, Deserialize)]
pub struct Access {
    pub host: String,
    pub http_port: u16,
    pub monitor_port: u16,
    pub username: String,
    password: String,
    fingerprint: String,
}

impl std::fmt::Debug for Access {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Access")
            .field("host", &self.host)
            .field("username", &self.username)
            .finish_non_exhaustive()
    }
}

impl Access {
    pub(crate) fn new(
        endpoint: &crate::Endpoint,
        username: String,
        password: String,
        fingerprint: Fingerprint,
    ) -> Self {
        Self {
            host: endpoint.host.clone(),
            http_port: endpoint.http_port,
            monitor_port: endpoint.monitor_port,
            username,
            password,
            fingerprint: fingerprint.to_string(),
        }
    }

    pub fn endpoint(&self) -> crate::Endpoint {
        crate::Endpoint {
            host: self.host.clone(),
            http_port: self.http_port,
            monitor_port: self.monitor_port,
        }
    }

    pub fn password(&self) -> SecretString {
        self.password.clone().into()
    }

    pub(crate) fn plain_password(&self) -> &str {
        &self.password
    }

    pub fn fingerprint(&self) -> Result<Fingerprint, Error> {
        Ok(self.fingerprint.parse::<Fingerprint>()?)
    }

    /// Reads the login from the keyring.
    pub async fn load() -> Result<Option<Self>, Error> {
        load(ACCESS).await
    }

    pub async fn store(&self) -> Result<(), Error> {
        store(ACCESS, "Klingeldraht", self).await
    }

    /// Removes the login from the keyring. The router keeps its side until
    /// the user removes it there.
    pub async fn forget() -> Result<(), Error> {
        forget(ACCESS).await
    }
}

/// Reads something from the keyring. A search finds all items that have at
/// least these attributes, so each kind needs a name of its own.
pub(crate) async fn load<T: DeserializeOwned>(kind: &str) -> Result<Option<T>, Error> {
    let keyring = open().await?;
    let items = keyring
        .search_items(&attributes(kind))
        .await
        .map_err(keyring_error)?;
    let Some(item) = items.first() else {
        return Ok(None);
    };
    let secret = item.secret().await.map_err(keyring_error)?;
    serde_json::from_slice(secret.as_bytes())
        .map(Some)
        .map_err(|_| Error::Keyring("the stored login is damaged".into()))
}

pub(crate) async fn store(kind: &str, label: &str, value: &impl Serialize) -> Result<(), Error> {
    let secret = serde_json::to_vec(value).map_err(|e| Error::Keyring(e.to_string()))?;
    open()
        .await?
        .create_item(label, &attributes(kind), secret, true)
        .await
        .map_err(keyring_error)
}

pub(crate) async fn forget(kind: &str) -> Result<(), Error> {
    open()
        .await?
        .delete(&attributes(kind))
        .await
        .map_err(keyring_error)
}

fn attributes(kind: &str) -> HashMap<&str, &str> {
    [("application", kind)].into()
}

async fn open() -> Result<oo7::Keyring, Error> {
    let keyring = oo7::Keyring::new().await.map_err(keyring_error)?;
    keyring.unlock().await.map_err(keyring_error)?;
    Ok(keyring)
}

fn keyring_error(e: oo7::Error) -> Error {
    Error::Keyring(e.to_string())
}

/// Random characters without bias.
pub(crate) fn random(alphabet: &[u8], length: usize) -> String {
    let limit = 256 - 256 % alphabet.len();
    let mut text = String::with_capacity(length);
    while text.len() < length {
        let mut byte = [0];
        getrandom::fill(&mut byte).expect("the system has a random source");
        if usize::from(byte[0]) < limit {
            text.push(char::from(alphabet[usize::from(byte[0]) % alphabet.len()]));
        }
    }
    text
}

pub(crate) const LOWER: &[u8] = b"abcdefghijklmnopqrstuvwxyz";
pub(crate) const UPPER: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ";
pub(crate) const DIGITS: &[u8] = b"0123456789";
const SPECIAL: &[u8] = b"-_.!";

/// 32 characters, the most the router takes, with at least one of each kind
/// it asks for. The fixed places cost next to nothing at this length.
pub(crate) fn password() -> String {
    let all = [LOWER, UPPER, DIGITS, SPECIAL].concat();
    [
        random(LOWER, 1),
        random(UPPER, 1),
        random(DIGITS, 1),
        random(SPECIAL, 1),
        random(&all, 28),
    ]
    .concat()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn password_meets_the_rules() {
        let p = password();
        assert_eq!(p.len(), 32);
        for kind in [LOWER, UPPER, DIGITS, SPECIAL] {
            assert!(p.bytes().any(|b| kind.contains(&b)));
        }
        assert_ne!(p, password());
    }

    #[test]
    fn debug_hides_the_password() {
        let a = Access::new(
            &crate::Endpoint::new("router.test"),
            "app".into(),
            "topsecret".into(),
            Fingerprint::of(b"x"),
        );
        assert!(!format!("{a:?}").contains("topsecret"));
    }
}

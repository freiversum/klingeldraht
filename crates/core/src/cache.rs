//! What the router said last, so there is something to see at once after the
//! start. As private as the call list: only the user can read the files.

use std::io;
use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::hosts::Host;
use crate::internet::{Internet, Line};
use crate::mesh::Mesh;
use crate::service::Data;
use crate::wlan::Network;
use crate::{Access, known};

/// The home network.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Home {
    pub hosts: Vec<Host>,
    pub mesh: Mesh,
    pub networks: Vec<Network>,
    pub line: Option<Line>,
}

/// Something that is kept, and the name of its file.
pub trait Kept: Serialize + DeserializeOwned {
    const NAME: &str;
}

impl Kept for Data {
    const NAME: &str = "telephone.json";
}

impl Kept for Home {
    const NAME: &str = "home.json";
}

impl Kept for Internet {
    const NAME: &str = "internet.json";
}

#[derive(Debug)]
pub struct Cache {
    folder: PathBuf,
    owner: String,
}

impl Cache {
    /// What was kept with another login is not found.
    pub fn new(folder: &Path, access: &Access) -> Self {
        Self {
            folder: folder.to_owned(),
            owner: format!("{}@{}:{}", access.username, access.host, access.http_port),
        }
    }

    pub fn save(&self, content: &impl Kept) -> io::Result<()> {
        fn write<T: Kept>(cache: &Cache, content: &T) -> io::Result<()> {
            known::save(&cache.folder.join(T::NAME), &(&cache.owner, content))
        }
        write(self, content)
    }

    /// `None` also for a file from another version that does not fit.
    pub fn load<T: Kept>(&self) -> Option<T> {
        let text = std::fs::read(self.folder.join(T::NAME)).ok()?;
        let (owner, content): (String, T) = serde_json::from_slice(&text).ok()?;
        (owner == self.owner).then_some(content)
    }

    pub fn delete(&self) -> io::Result<()> {
        for name in [Data::NAME, Home::NAME, Internet::NAME] {
            known::remove(&self.folder.join(name))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn access(user: &str) -> Access {
        let endpoint = crate::Endpoint {
            host: "192.0.2.1".into(),
            http_port: 49000,
            monitor_port: 1012,
        };
        let fingerprint = "00".repeat(32).parse().unwrap();
        Access::new(&endpoint, user.into(), "secret".into(), fingerprint)
    }

    #[test]
    fn only_for_the_same_login() {
        use std::os::unix::fs::PermissionsExt;
        let folder = std::env::temp_dir().join(format!("kld-cache-{}", std::process::id()));
        let cache = Cache::new(&folder, &access("a"));
        assert!(cache.load::<Data>().is_none());
        let data = Data {
            model: "FRITZ!Box 0000".into(),
            numbers: vec!["4711".into()],
            ..Data::default()
        };
        cache.save(&data).unwrap();
        assert_eq!(cache.load(), Some(data));
        assert!(cache.load::<Home>().is_none());
        assert!(Cache::new(&folder, &access("b")).load::<Data>().is_none());

        let file = folder.join(Data::NAME);
        let mode = std::fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        assert!(!std::fs::read_to_string(&file).unwrap().contains("secret"));
        std::fs::write(&file, "[\"a@192.0.2.1:49000\", {}]").unwrap();
        assert!(cache.load::<Data>().is_none());
        cache.delete().unwrap();
        assert!(!file.exists());
        cache.delete().unwrap();
        std::fs::remove_dir_all(folder).unwrap();
    }
}

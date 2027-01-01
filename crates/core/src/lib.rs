//! Everything Klingeldraht knows about the router, without a user interface.
//!
//! Only documented interfaces are used: TR-064, UPnP IGD, and the call
//! monitor on port 1012. Only [`spam`] talks to somebody else. Nothing in this crate logs names or phone numbers.

pub mod access;
pub mod archive;
pub mod cache;
pub mod calls;
pub mod config;
pub mod desk;
pub mod discovery;
mod download;
mod error;
pub mod family;
pub mod faxes;
pub mod hidden;
pub mod hosts;
pub mod internet;
pub mod known;
pub mod log;
pub mod mesh;
pub mod messages;
pub mod missed;
pub mod monitor;
pub mod news;
pub mod number;
pub mod phonebook;
pub mod record;
pub mod router;
pub mod service;
pub mod spam;
pub mod vcard;
pub mod vpn;
pub mod wake;
pub mod wlan;
mod xml;

pub use access::Access;
pub use error::Error;
pub use router::{Endpoint, Router};
pub use tr064::{Fingerprint, SecretString};

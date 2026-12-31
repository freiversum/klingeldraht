//! Sends faxes through the router: the fax modem runs in software, the
//! router only carries its sound as a phone call.
//!
//! The way to the router is CAPI over TCP on port 5031. Its maker does not
//! document that, unlike everything in `klingeldraht-core`. Nothing here
//! logs numbers.

pub mod alaw;
pub mod capi;
pub mod document;
pub mod modem;
pub mod printer;
mod send;

pub use send::{CONTROLLER_PORT, Failure, Job, Progress, check, send};

//! Makes this computer a phone of the router.
//!
//! Only what that takes: one account, UDP in the home network, and calls with
//! sound. The sound itself is up to the caller, this crate agrees on where it
//! goes. Nothing in here logs names, numbers or passwords.

mod agent;
pub mod digest;
pub mod message;
pub mod sdp;

pub use agent::{Account, Command, End, Event, State, next_id, run};
pub use sdp::{Codec, Local, Media};

/// Random text for tags and the like.
pub(crate) fn token() -> String {
    let mut bytes = [0; 12];
    getrandom::fill(&mut bytes).expect("the system has a random source");
    digest::hex(&bytes)
}

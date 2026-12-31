//! The sound of a phone call. The packets go through a socket of our own,
//! GStreamer does the rest: codecs, echo, microphone and speaker.

mod rtp;
mod talk;
mod tone;

use std::net::{Ipv4Addr, UdpSocket};
use std::sync::Arc;

use gst::prelude::*;
use klingeldraht_sip::{Codec, Local};

pub use talk::{Check, Talk};
pub use tone::{Playing, Tone};

/// Why there is no sound. For the log, it is not translated.
#[derive(Debug)]
pub struct Failed(String);

impl std::fmt::Display for Failed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Failed {}

macro_rules! failed {
    ($($kind:ty),*) => {
        $(impl From<$kind> for Failed {
            fn from(e: $kind) -> Self {
                Self(e.to_string())
            }
        })*
    };
}

failed!(
    glib::Error,
    glib::BoolError,
    gst::StateChangeError,
    std::io::Error
);

/// The end of a call on this computer. It has to exist before the call, to
/// tell the other side where the sound goes.
#[derive(Debug, Clone)]
pub struct Line {
    pub(crate) socket: Arc<UdpSocket>,
    port: u16,
}

impl Line {
    pub fn open() -> Result<Self, Failed> {
        let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
        let port = socket.local_addr()?.port();
        Ok(Self {
            socket: Arc::new(socket),
            port,
        })
    }

    /// What this side offers.
    pub fn local(&self) -> Local {
        Local {
            port: self.port,
            codecs: codecs(),
        }
    }
}

fn has(element: &str) -> bool {
    gst::ElementFactory::find(element).is_some()
}

/// The good one first, if it is installed.
fn codecs() -> Vec<Codec> {
    let mut codecs = vec![Codec::Alaw, Codec::Ulaw];
    if gst::init().is_ok() && has("avenc_g722") && has("avdec_g722") {
        codecs.insert(0, Codec::G722);
    }
    codecs
}

/// Whether the echo of the speaker is taken out of the microphone.
pub fn cancels_echo() -> bool {
    gst::init().is_ok() && has("webrtcdsp") && has("webrtcechoprobe")
}

/// What is missing for calls at all.
pub fn is_available() -> bool {
    gst::init().is_ok()
        && [
            "pulsesrc",
            "pulsesink",
            "rtpjitterbuffer",
            "rtppcmadepay",
            "alawenc",
            "mulawenc",
            "level",
        ]
        .into_iter()
        .all(has)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    /// Stays the same, also after plugging it in again.
    pub id: String,
    pub name: String,
    pub microphone: bool,
}

/// All microphones and speakers. Takes a moment.
pub fn devices() -> Vec<Device> {
    if silent() {
        return [("Headset", true), ("Headset", false), ("Speaker", false)]
            .map(|(name, microphone)| Device {
                id: name.to_lowercase(),
                name: name.into(),
                microphone,
            })
            .into();
    }
    if gst::init().is_err() {
        return Vec::new();
    }
    let monitor = gst::DeviceMonitor::new();
    monitor.add_filter(Some("Audio/Source"), None);
    monitor.add_filter(Some("Audio/Sink"), None);
    if monitor.start().is_err() {
        return Vec::new();
    }
    let found = monitor.devices();
    monitor.stop();
    let mut devices: Vec<Device> = Vec::new();
    for device in found {
        // The same ones come again from other sound systems.
        let Ok(element) = device.create_element(None) else {
            continue;
        };
        let kind = element.factory().map(|f| f.name());
        let microphone = match kind.as_deref() {
            Some("pulsesrc") => true,
            Some("pulsesink") => false,
            _ => continue,
        };
        let Some(id) = element.property::<Option<String>>("device") else {
            continue;
        };
        // What a speaker plays, not a microphone.
        if id.ends_with(".monitor") {
            continue;
        }
        devices.push(Device {
            id,
            name: device.display_name().into(),
            microphone,
        });
    }
    devices
}

/// The tests must neither make a sound nor listen.
/// Packages test the release build, so this works there, too.
fn silent() -> bool {
    std::env::var_os("KLINGELDRAHT_SILENT").is_some()
}

fn role() -> gst::Structure {
    gst::Structure::builder("properties")
        .field("media.role", "phone")
        .build()
}

/// Short buffers, else the two talk at the same time all the time.
fn pulse(kind: &str, device: Option<&str>) -> Result<gst::Element, Failed> {
    let element = gst::ElementFactory::make(kind)
        .property("buffer-time", 80_000_i64)
        .property("latency-time", 10_000_i64)
        .property("client-name", "Klingeldraht")
        .property("stream-properties", role())
        .build()?;
    if let Some(device) = device {
        element.set_property("device", device);
    }
    Ok(element)
}

fn sink(device: Option<&str>) -> Result<gst::Element, Failed> {
    if silent() {
        return Ok(gst::ElementFactory::make("fakesink")
            .name("speaker")
            .property("sync", true)
            .build()?);
    }
    pulse("pulsesink", device)
}

/// `None` stands for the one of the system, `Some("")` for silence.
fn source(device: Option<&str>) -> Result<gst::Element, Failed> {
    if silent() || device == Some("") {
        let source = gst::ElementFactory::make("audiotestsrc")
            .property("is-live", true)
            .property("samplesperbuffer", 441)
            .build()?;
        source.set_property_from_str("wave", if silent() { "ticks" } else { "silence" });
        return Ok(source);
    }
    pulse("pulsesrc", device)
}

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use gst::prelude::*;
use klingeldraht_sip::{Codec, Media};

use crate::rtp::{self, Packer};
use crate::{Failed, Line, cancels_echo, sink, source};

/// How late a packet may be, in ms.
const JITTER: u32 = 60;
/// The canceller only knows a few rates. This one is all the codecs have.
const RATE: i32 = 16_000;
/// More packets than the system keeps.
const STALE: usize = 4096;
/// How often the socket looks whether the call is over.
const LOOK: Duration = Duration::from_millis(200);

fn raw() -> gst::Caps {
    gst::Caps::builder("audio/x-raw")
        .field("format", "S16LE")
        .field("layout", "interleaved")
        .field("rate", RATE)
        .field("channels", 1)
        .build()
}

fn make(kind: &str) -> Result<gst::Element, Failed> {
    Ok(gst::ElementFactory::make(kind).build()?)
}

fn filter(caps: gst::Caps) -> Result<gst::Element, Failed> {
    Ok(gst::ElementFactory::make("capsfilter")
        .property("caps", caps)
        .build()?)
}

/// Adds the elements and links them one after the other.
fn chain(pipeline: &gst::Pipeline, elements: &[gst::Element]) -> Result<(), Failed> {
    pipeline.add_many(elements)?;
    gst::Element::link_many(elements)?;
    Ok(())
}

/// Encoder, depayloader, decoder, rate of the codec and its RTP name.
fn parts(codec: Codec) -> (&'static str, &'static str, &'static str, i32, &'static str) {
    match codec {
        Codec::G722 => ("avenc_g722", "rtpg722depay", "avdec_g722", 16_000, "G722"),
        Codec::Alaw => ("alawenc", "rtppcmadepay", "alawdec", 8000, "PCMA"),
        Codec::Ulaw => ("mulawenc", "rtppcmudepay", "mulawdec", 8000, "PCMU"),
    }
}

/// What the sender has to know about the call.
struct Route {
    packer: Packer,
    payload: u8,
    keys: Option<u8>,
    send: bool,
}

/// A running call. It ends when dropped.
pub struct Talk {
    line: Line,
    media: Media,
    microphone: Option<String>,
    speaker: Option<String>,
    muted: bool,
    volume: f64,
    route: Arc<Mutex<Route>>,
    running: Option<Running>,
}

struct Running {
    pipeline: gst::Pipeline,
    mute: gst::Element,
    volume: gst::Element,
    over: Arc<AtomicBool>,
    receiver: Option<JoinHandle<()>>,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.over.store(true, Ordering::Relaxed);
        let _ = self.pipeline.set_state(gst::State::Null);
        if let Some(receiver) = self.receiver.take() {
            let _ = receiver.join();
        }
    }
}

impl std::fmt::Debug for Talk {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Talk")
            .field("codec", &self.media.codec)
            .field("muted", &self.muted)
            .finish_non_exhaustive()
    }
}

impl Talk {
    /// `microphone` and `speaker` are ids of [`crate::Device`], `None` is
    /// what the system uses. An empty microphone is none at all.
    pub fn start(
        line: Line,
        media: Media,
        microphone: Option<String>,
        speaker: Option<String>,
    ) -> Result<Self, Failed> {
        gst::init()?;
        let route = Route {
            packer: Packer::new(),
            payload: media.codec.payload(),
            keys: media.keys,
            send: media.send,
        };
        let mut talk = Self {
            line,
            media,
            microphone,
            speaker,
            muted: false,
            volume: 1.0,
            route: Arc::new(Mutex::new(route)),
            running: None,
        };
        talk.restart()?;
        Ok(talk)
    }

    /// Tells of errors.
    pub fn bus(&self) -> Option<gst::Bus> {
        self.running.as_ref()?.pipeline.bus()
    }

    pub fn is_clear(&self) -> bool {
        self.media.codec == Codec::G722
    }

    /// The router wants it differently from now on.
    pub fn change(&mut self, media: Media) -> Result<(), Failed> {
        let same = (self.media.codec, self.media.address, self.media.receive)
            == (media.codec, media.address, media.receive);
        {
            let mut route = self.route.lock().unwrap_or_else(|e| e.into_inner());
            route.payload = media.codec.payload();
            route.keys = media.keys;
            route.send = media.send;
        }
        self.media = media;
        if same { Ok(()) } else { self.restart() }
    }

    pub fn use_devices(
        &mut self,
        microphone: Option<String>,
        speaker: Option<String>,
    ) -> Result<(), Failed> {
        if (&self.microphone, &self.speaker) == (&microphone, &speaker) {
            return Ok(());
        }
        self.microphone = microphone;
        self.speaker = speaker;
        self.restart()
    }

    pub fn mute(&mut self, muted: bool) {
        self.muted = muted;
        if let Some(running) = &self.running {
            running.mute.set_property("mute", muted);
        }
    }

    /// From 0 to 1, or a little more.
    pub fn set_volume(&mut self, volume: f64) {
        self.volume = volume;
        if let Some(running) = &self.running {
            running.volume.set_property("volume", volume.powi(3));
        }
    }

    /// Whether the other side can hear keys.
    pub fn has_keys(&self) -> bool {
        self.media.keys.is_some()
    }

    pub fn press(&self, key: char) {
        let mut route = self.route.lock().unwrap_or_else(|e| e.into_inner());
        route.packer.press(key);
    }

    fn restart(&mut self) -> Result<(), Failed> {
        self.running = None;
        // Only the other side gets through from now on.
        self.line.socket.connect(self.media.address)?;
        // What came in while nobody listened, such as music on hold.
        self.line.socket.set_nonblocking(true)?;
        let mut old = [0; 2048];
        for _ in 0..STALE {
            if self.line.socket.recv(&mut old).is_err() {
                break;
            }
        }
        self.line.socket.set_nonblocking(false)?;
        let pipeline = gst::Pipeline::new();
        let mute = gst::ElementFactory::make("volume")
            .property("mute", self.muted)
            .build()?;
        let volume = gst::ElementFactory::make("volume")
            .property("volume", self.volume.powi(3))
            .build()?;
        let mut running = Running {
            pipeline,
            mute,
            volume,
            over: Arc::default(),
            receiver: None,
        };
        let packets = self.speaker_side(&running)?;
        self.microphone_side(&running)?;
        running.pipeline.set_state(gst::State::Playing)?;
        running.receiver = Some(self.receive(packets, running.over.clone())?);
        self.running = Some(running);
        Ok(())
    }

    fn speaker_side(&self, running: &Running) -> Result<gst_app::AppSrc, Failed> {
        let (_, depay, decoder, _, name) = parts(self.media.codec);
        let caps = gst::Caps::builder("application/x-rtp")
            .field("media", "audio")
            .field("clock-rate", 8000)
            .field("encoding-name", name)
            .field("payload", i32::from(self.media.codec.payload()))
            .build();
        let packets = gst_app::AppSrc::builder()
            .caps(&caps)
            .format(gst::Format::Time)
            .is_live(true)
            .do_timestamp(true)
            .build();
        let buffer = gst::ElementFactory::make("rtpjitterbuffer")
            .property("latency", JITTER)
            .build()?;
        let mut elements = vec![
            packets.clone().upcast(),
            buffer,
            make(depay)?,
            make(decoder)?,
            make("audioconvert")?,
            make("audioresample")?,
            running.volume.clone(),
            filter(raw())?,
        ];
        if cancels_echo() {
            elements.push(
                gst::ElementFactory::make("webrtcechoprobe")
                    .name(probe(self))
                    .build()?,
            );
        }
        let out = sink(self.speaker.as_deref())?;
        out.set_property("async", false);
        elements.extend([make("audioconvert")?, make("audioresample")?, out]);
        chain(&running.pipeline, &elements)?;
        Ok(packets)
    }

    fn microphone_side(&self, running: &Running) -> Result<(), Failed> {
        let (encoder, _, _, rate, _) = parts(self.media.codec);
        let mut elements = vec![
            source(self.microphone.as_deref())?,
            make("queue")?,
            make("audioconvert")?,
            make("audioresample")?,
            filter(raw())?,
        ];
        if cancels_echo() {
            elements.push(
                gst::ElementFactory::make("webrtcdsp")
                    .property("probe", probe(self))
                    .build()?,
            );
        }
        let coded = gst::Caps::builder("audio/x-raw")
            .field("rate", rate)
            .field("channels", 1)
            .build();
        let route = self.route.clone();
        let socket = self.line.socket.clone();
        // Without `async`, nobody waits for the other end to have sound first.
        let out = gst_app::AppSink::builder()
            .sync(false)
            .async_(false)
            .callbacks(
                gst_app::AppSinkCallbacks::builder()
                    .new_sample(move |sink| {
                        let sample = sink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                        let data = sample.buffer().and_then(|b| b.map_readable().ok());
                        let Some(data) = data else {
                            return Ok(gst::FlowSuccess::Ok);
                        };
                        let packets = {
                            let mut route = route.lock().unwrap_or_else(|e| e.into_inner());
                            let (payload, keys) = (route.payload, route.keys);
                            let packets = route.packer.pack(&data, payload, keys);
                            if route.send { packets } else { Vec::new() }
                        };
                        for packet in packets {
                            // A lost packet is no reason to end the call.
                            let _ = socket.send(&packet);
                        }
                        Ok(gst::FlowSuccess::Ok)
                    })
                    .build(),
            )
            .build();
        elements.extend([
            running.mute.clone(),
            make("audioconvert")?,
            make("audioresample")?,
            filter(coded)?,
            make(encoder)?,
            out.upcast(),
        ]);
        chain(&running.pipeline, &elements)
    }

    fn receive(
        &self,
        packets: gst_app::AppSrc,
        over: Arc<AtomicBool>,
    ) -> Result<JoinHandle<()>, Failed> {
        let socket = self.line.socket.clone();
        socket.set_read_timeout(Some(LOOK))?;
        let payload = self.media.codec.payload();
        let wanted = self.media.receive;
        let receive = move || {
            let mut buffer = [0; 2048];
            while !over.load(Ordering::Relaxed) {
                match socket.recv(&mut buffer) {
                    Ok(length) => {
                        let packet = &buffer[..length];
                        if wanted && rtp::payload(packet) == Some(payload) {
                            let buffer = gst::Buffer::from_slice(packet.to_vec());
                            if packets.push_buffer(buffer).is_err() {
                                return;
                            }
                        }
                    }
                    Err(e)
                        if matches!(
                            e.kind(),
                            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                        ) => {}
                    // Nobody listens there yet.
                    Err(_) => std::thread::sleep(Duration::from_millis(20)),
                }
            }
        };
        Ok(std::thread::Builder::new()
            .name("rtp".into())
            .spawn(receive)?)
    }
}

/// The two ends of the canceller find each other by name, in the whole
/// program.
fn probe(talk: &Talk) -> String {
    format!("echo{}", talk.line.port)
}

/// Listens to the microphone, to show how loud it is. It ends when dropped.
#[derive(Debug)]
pub struct Check {
    pipeline: gst::Pipeline,
}

impl Drop for Check {
    fn drop(&mut self) {
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}

impl Check {
    pub fn start(microphone: Option<&str>) -> Result<Self, Failed> {
        gst::init()?;
        let check = Self {
            pipeline: gst::Pipeline::new(),
        };
        let level = gst::ElementFactory::make("level")
            .property("interval", 50_000_000_u64)
            .build()?;
        let out = gst::ElementFactory::make("fakesink")
            .property("sync", false)
            .build()?;
        chain(
            &check.pipeline,
            &[source(microphone)?, make("audioconvert")?, level, out],
        )?;
        check.pipeline.set_state(gst::State::Playing)?;
        Ok(check)
    }

    pub fn bus(&self) -> Option<gst::Bus> {
        self.pipeline.bus()
    }

    /// From 0 to 1, if the message tells it.
    pub fn level(message: &gst::MessageRef) -> Option<f64> {
        let structure = message.structure().filter(|s| s.name() == "level")?;
        let peaks = structure.get::<glib::ValueArray>("peak").ok()?;
        let loudest = peaks
            .iter()
            .filter_map(|p| p.get::<f64>().ok())
            .fold(f64::NEG_INFINITY, f64::max);
        // Below -60 dB is silence.
        Some((loudest / 60.0 + 1.0).clamp(0.0, 1.0))
    }
}

#[cfg(test)]
mod tests {
    use std::net::UdpSocket;
    use std::sync::atomic::AtomicU32;

    use super::*;

    /// What goes out comes back and arrives at the speaker.
    #[test]
    fn one_hears_what_was_said() {
        // SAFETY: the only test here that reads it.
        unsafe { std::env::set_var("KLINGELDRAHT_SILENT", "1") };
        let other = UdpSocket::bind("127.0.0.1:0").unwrap();
        let address = other.local_addr().unwrap();
        std::thread::spawn(move || {
            let mut buffer = [0; 2048];
            while let Ok((length, from)) = other.recv_from(&mut buffer) {
                let _ = other.send_to(&buffer[..length], from);
            }
        });
        let codecs = Line::open().unwrap().local().codecs;
        std::thread::scope(|all| {
            for codec in codecs {
                all.spawn(move || {
                    let media = Media {
                        address,
                        codec,
                        keys: None,
                        send: true,
                        receive: true,
                    };
                    let mut talk = Talk::start(Line::open().unwrap(), media, None, None).unwrap();
                    let peak = Arc::new(AtomicU32::new(0));
                    let speaker = &talk.running.as_ref().unwrap().pipeline;
                    let pad = speaker.by_name("speaker").unwrap().static_pad("sink");
                    let seen = peak.clone();
                    pad.unwrap()
                        .add_probe(gst::PadProbeType::BUFFER, move |pad, info| {
                            let caps = pad.current_caps().unwrap();
                            let format =
                                caps.structure(0).unwrap().get::<String>("format").unwrap();
                            assert_eq!(format, "S16LE");
                            let data = info.buffer().unwrap().map_readable().unwrap();
                            let loudest = data
                                .as_chunks::<2>()
                                .0
                                .iter()
                                .map(|s| i16::from_le_bytes(*s).unsigned_abs())
                                .max();
                            seen.fetch_max(loudest.unwrap_or(0).into(), Ordering::Relaxed);
                            gst::PadProbeReturn::Ok
                        });
                    // One tick each second.
                    std::thread::sleep(Duration::from_millis(1700));
                    let loudest = peak.swap(0, Ordering::Relaxed);
                    assert!(loudest > 3000, "{codec:?}: {loudest}");
                    talk.mute(true);
                    std::thread::sleep(Duration::from_millis(400));
                    peak.store(0, Ordering::Relaxed);
                    std::thread::sleep(Duration::from_millis(1200));
                    let loudest = peak.load(Ordering::Relaxed);
                    assert!(loudest < 100, "{codec:?} muted: {loudest}");
                });
            }
        });
    }
}

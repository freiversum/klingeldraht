//! The sounds of a phone, made here so that they need no files.

use gst::prelude::*;
use std::f64::consts::TAU;

use crate::{Failed, sink};

const RATE: u32 = 16_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    /// It rings here.
    Ring,
    /// It rings at the other end.
    Waiting,
    Busy,
    /// To try the speaker, once.
    Test,
    /// A second call while talking, once.
    Knock,
}

/// Frequencies, length in ms, loudness.
type Part = (&'static [f64], u32, f64);

impl Tone {
    fn parts(self) -> &'static [Part] {
        const LINE: &[f64] = &[425.0];
        const NONE: &[f64] = &[];
        match self {
            Self::Ring => &[
                (&[659.3, 1318.5], 180, 0.5),
                (&[784.0, 1568.0], 180, 0.5),
                (&[987.8, 1975.5], 420, 0.5),
                (NONE, 180, 0.0),
                (&[659.3, 1318.5], 180, 0.5),
                (&[784.0, 1568.0], 180, 0.5),
                (&[987.8, 1975.5], 420, 0.5),
                (NONE, 2200, 0.0),
            ],
            // As in Germany.
            Self::Waiting => &[(LINE, 1000, 0.15), (NONE, 4000, 0.0)],
            Self::Busy => &[(LINE, 480, 0.15), (NONE, 480, 0.0)],
            Self::Test => &[
                (&[523.3], 250, 0.35),
                (&[659.3], 250, 0.35),
                (&[784.0], 500, 0.35),
            ],
            Self::Knock => &[(LINE, 200, 0.15), (NONE, 200, 0.0), (LINE, 200, 0.15)],
        }
    }

    fn repeats(self) -> bool {
        !matches!(self, Self::Test | Self::Knock)
    }

    fn samples(self) -> Vec<u8> {
        let mut samples = Vec::new();
        for (frequencies, length, loudness) in self.parts() {
            let count = length * RATE / 1000;
            let edge = f64::from(RATE / 100);
            for n in 0..count {
                // Soft edges, else it clicks.
                let shape = (f64::from(n) / edge)
                    .min(f64::from(count - n) / edge)
                    .min(1.0);
                let time = f64::from(n) / f64::from(RATE);
                let wave: f64 = frequencies.iter().map(|f| (TAU * f * time).sin()).sum();
                let height = wave / frequencies.len().max(1) as f64 * shape * loudness;
                let sample = (height * f64::from(i16::MAX)) as i16;
                samples.extend(sample.to_le_bytes());
            }
        }
        samples
    }
}

/// A sound that plays until this is dropped.
#[derive(Debug)]
pub struct Playing {
    pipeline: gst::Pipeline,
}

impl Drop for Playing {
    fn drop(&mut self) {
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}

impl Playing {
    /// `speaker` is the id of a [`crate::Device`].
    pub fn start(tone: Tone, speaker: Option<&str>) -> Result<Self, Failed> {
        gst::init()?;
        let caps = gst::Caps::builder("audio/x-raw")
            .field("format", "S16LE")
            .field("layout", "interleaved")
            .field("rate", RATE as i32)
            .field("channels", 1)
            .build();
        let source = gst_app::AppSrc::builder()
            .caps(&caps)
            .format(gst::Format::Time)
            .max_bytes(u64::from(RATE))
            .build();
        let samples = tone.samples();
        // A tenth of a second.
        let step = RATE as usize / 10 * 2;
        let mut at = 0;
        let mut time = gst::ClockTime::ZERO;
        source.set_callbacks(
            gst_app::AppSrcCallbacks::builder()
                .need_data(move |source, _| {
                    if at >= samples.len() {
                        if !tone.repeats() {
                            let _ = source.end_of_stream();
                            return;
                        }
                        at = 0;
                    }
                    let end = (at + step).min(samples.len());
                    let mut buffer = gst::Buffer::from_slice(samples[at..end].to_vec());
                    let length = gst::ClockTime::from_nseconds(
                        (end - at) as u64 / 2 * 1_000_000_000 / u64::from(RATE),
                    );
                    if let Some(buffer) = buffer.get_mut() {
                        buffer.set_pts(time);
                        buffer.set_duration(length);
                    }
                    time += length;
                    at = end;
                    let _ = source.push_buffer(buffer);
                })
                .build(),
        );
        let pipeline = gst::Pipeline::new();
        let playing = Self { pipeline };
        let convert = gst::ElementFactory::make("audioconvert").build()?;
        let resample = gst::ElementFactory::make("audioresample").build()?;
        let sink = sink(speaker)?;
        let elements = [source.upcast_ref(), &convert, &resample, &sink];
        playing.pipeline.add_many(elements)?;
        gst::Element::link_many(elements)?;
        playing.pipeline.set_state(gst::State::Playing)?;
        Ok(playing)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tones_are_neither_silent_nor_too_loud() {
        for tone in [
            Tone::Ring,
            Tone::Waiting,
            Tone::Busy,
            Tone::Test,
            Tone::Knock,
        ] {
            let peak = tone
                .samples()
                .chunks(2)
                .map(|s| i16::from_le_bytes([s[0], s[1]]).unsigned_abs())
                .max()
                .unwrap();
            assert!((3000..20_000).contains(&peak), "{tone:?}: {peak}");
        }
    }
}

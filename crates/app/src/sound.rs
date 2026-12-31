//! Microphone, speaker and tones on a thread of their own: opening a device
//! can take a while, above all with Bluetooth.

use std::sync::mpsc::{Receiver, Sender, channel};

use klingeldraht_sip::Media;
use klingeldraht_voice::{Device, Line, Playing, Talk, Tone};
use tokio::sync::mpsc::UnboundedSender;

use crate::settings;

/// What the user chose, by id. `None` is what the system uses.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Choice {
    pub microphone: Option<String>,
    pub speaker: Option<String>,
}

impl Choice {
    pub fn stored() -> Self {
        let computer = settings::computer();
        Self {
            microphone: computer.microphone,
            speaker: computer.speaker,
        }
    }

    /// A headset that is not there now is no reason for silence.
    fn present(self) -> (Option<String>, Option<String>, bool) {
        let devices = klingeldraht_voice::devices();
        let there = |id: &String, microphone| {
            devices
                .iter()
                .any(|d| d.microphone == microphone && d.id == *id)
        };
        let any = devices.iter().any(|d| d.microphone);
        let microphone = if any {
            self.microphone.filter(|id| there(id, true))
        } else {
            // Else the system would take what the speaker plays.
            Some(String::new())
        };
        (microphone, self.speaker.filter(|id| there(id, false)), any)
    }
}

pub enum Job {
    /// Instead of the one before.
    Tone(Option<Tone>),
    Talk(Line, Media),
    Change(Media),
    Devices(Choice),
    Mute(bool),
    Volume(f64),
    Key(char),
    End,
}

pub enum Report {
    /// Tells of errors later on.
    Bus(gst::Bus),
    NoMicrophone,
    Failed(String),
}

pub struct Sound {
    jobs: Sender<Job>,
}

impl Sound {
    pub fn new(reports: UnboundedSender<Report>) -> Self {
        let (jobs, receiver) = channel();
        let _ = std::thread::Builder::new()
            .name("sound".into())
            .spawn(move || work(&receiver, &reports));
        Self { jobs }
    }

    pub fn send(&self, job: Job) {
        let _ = self.jobs.send(job);
    }
}

fn work(jobs: &Receiver<Job>, reports: &UnboundedSender<Report>) {
    // The old one ends before the new one starts.
    let mut tone: Option<Playing> = None;
    let mut talk: Option<Talk> = None;
    let mut volume = 1.0;
    while let Ok(job) = jobs.recv() {
        let mut new = false;
        let result = match job {
            Job::Tone(None) => {
                drop(tone.take());
                Ok(())
            }
            Job::Tone(Some(kind)) => {
                drop(tone.take());
                let speaker = if kind == Tone::Ring {
                    let ringer = settings::computer().ringer;
                    ringer.filter(|id| klingeldraht_voice::devices().iter().any(|d| d.id == *id))
                } else {
                    let speaker = Choice::stored().speaker;
                    speaker.filter(|id| klingeldraht_voice::devices().iter().any(|d| d.id == *id))
                };
                Playing::start(kind, speaker.as_deref()).map(|t| tone = Some(t))
            }
            Job::Talk(line, media) => {
                drop(tone.take());
                drop(talk.take());
                let (microphone, speaker, any) = Choice::stored().present();
                if !any {
                    let _ = reports.send(Report::NoMicrophone);
                }
                new = true;
                Talk::start(line, media, microphone, speaker).map(|mut t| {
                    t.set_volume(volume);
                    talk = Some(t);
                })
            }
            Job::Change(media) => {
                new = true;
                talk.as_mut().map_or(Ok(()), |t| t.change(media))
            }
            Job::Devices(choice) => {
                new = true;
                let (microphone, speaker, _) = choice.present();
                talk.as_mut()
                    .map_or(Ok(()), |t| t.use_devices(microphone, speaker))
            }
            Job::Mute(on) => {
                if let Some(talk) = &mut talk {
                    talk.mute(on);
                }
                Ok(())
            }
            Job::Volume(to) => {
                volume = to;
                if let Some(talk) = &mut talk {
                    talk.set_volume(to);
                }
                Ok(())
            }
            Job::Key(key) => {
                if let Some(talk) = &talk {
                    talk.press(key);
                }
                Ok(())
            }
            Job::End => {
                drop(talk.take());
                Ok(())
            }
        };
        match result {
            Err(e) => {
                let _ = reports.send(Report::Failed(e.to_string()));
            }
            Ok(()) if new => {
                if let Some(bus) = talk.as_ref().and_then(Talk::bus) {
                    let _ = reports.send(Report::Bus(bus));
                }
            }
            Ok(()) => {}
        }
    }
}

/// A headset has both, so one choice is enough.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pair {
    pub name: String,
    pub choice: Choice,
}

/// The part of the id that the two ends of one device share.
fn card(id: &str) -> &str {
    let id = id.split_once('.').map_or(id, |(_, rest)| rest);
    id.rsplit_once('.').map_or(id, |(card, _)| card)
}

/// Speakers with the microphone next to them, if there is one.
pub fn pairs(devices: &[Device]) -> Vec<Pair> {
    devices
        .iter()
        .filter(|d| !d.microphone)
        .map(|speaker| Pair {
            name: speaker.name.clone(),
            choice: Choice {
                microphone: devices
                    .iter()
                    .find(|d| d.microphone && card(&d.id) == card(&speaker.id))
                    .map(|d| d.id.clone()),
                speaker: Some(speaker.id.clone()),
            },
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_headset_is_one_device() {
        let device = |id: &str, microphone| Device {
            id: id.into(),
            name: id.into(),
            microphone,
        };
        let pairs = pairs(&[
            device("alsa_output.usb-Headset-00.analog-stereo", false),
            device("alsa_output.pci-0000_00_1f.3.hdmi-stereo", false),
            device("alsa_input.usb-Headset-00.mono-fallback", true),
            device("bluez_input.00:11:22:33:44:55", true),
            device("bluez_output.00:11:22:33:44:55.1", false),
        ]);
        let microphones: Vec<_> = pairs
            .iter()
            .map(|p| p.choice.microphone.as_deref())
            .collect();
        assert_eq!(
            microphones,
            [
                Some("alsa_input.usb-Headset-00.mono-fallback"),
                None,
                Some("bluez_input.00:11:22:33:44:55"),
            ]
        );
    }
}

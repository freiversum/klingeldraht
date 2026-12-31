//! The other end of a fax: takes calls over CAPI and answers them with a
//! fax modem of its own. The number decides what happens.

use std::path::PathBuf;

use klingeldraht_fax::alaw;
use klingeldraht_fax::capi::{self, Message, Reader};
use klingeldraht_fax::modem::Modem;
use tokio::io::AsyncWriteExt;
use tokio::net::{TcpListener, TcpStream};

use crate::Shared;

/// Nobody hears the call out, but the line is taken.
pub const BUSY: &str = "03023125999";
/// A person picks up, no fax.
pub const PERSON: &str = "03023125998";

const PLCI: u32 = 0x0105;
const NCCI: u32 = 0x0001_0105;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fax {
    pub number: String,
    /// The own number that called.
    pub line: String,
    /// The pages as a TIFF file.
    pub file: Vec<u8>,
}

pub(crate) async fn serve(listener: TcpListener, state: Shared) {
    while let Ok((stream, _)) = listener.accept().await {
        let state = state.clone();
        tokio::spawn(async move { drop(talk(stream, &state).await) });
    }
}

fn file() -> PathBuf {
    std::env::temp_dir().join(format!("fake-box-{}.tif", crate::random()))
}

/// The number in a value like `<length> 80 "030…"`, and where the next
/// value starts.
fn number(body: &[u8], at: usize, skip: usize) -> (String, usize) {
    let end = at + 1 + usize::from(body[at]);
    let digits = body.get(at + 1 + skip..end).unwrap_or_default();
    (String::from_utf8_lossy(digits).into_owned(), end)
}

async fn talk(mut stream: TcpStream, state: &Shared) -> std::io::Result<()> {
    let mut reader = Reader::default();
    let (mut called, mut calling) = (String::new(), String::new());
    let mut modem: Option<(Modem, PathBuf)> = None;
    let mut handle = 0u16;
    loop {
        let message = reader.next(&mut stream).await?;
        let mut out = Vec::new();
        let tell = |command| Message::new(1, command, capi::IND, 77);
        match (message.command, message.subcommand) {
            (capi::REGISTER, capi::REQ) if message.body[2] == 9 => {
                let mut answer = message.reply(capi::CONF);
                answer.application = 1;
                answer.body = vec![0, 0, 2, 0, 5, 1, 0, 0x42, 0, 0];
                // The real one answers this with the short form.
                let bytes = answer.wrap();
                let short = [&[0x40, bytes[1]][..], &bytes[3..]].concat();
                stream.write_all(&short).await?;
            }
            (capi::REGISTER, _) => return Ok(()),
            (capi::CONNECT, capi::REQ) => {
                let (number_called, next) = number(&message.body, 6, 1);
                (called, (calling, _)) = (number_called, number(&message.body, next, 2));
                out.push(message.reply(capi::CONF).u32(PLCI).u16(0));
                if called == BUSY {
                    out.push(tell(capi::DISCONNECT).u32(PLCI).u16(0x3491));
                } else {
                    out.push(
                        tell(capi::CONNECT_ACTIVE)
                            .u32(PLCI)
                            .bytes(&[])
                            .bytes(&[])
                            .bytes(&[]),
                    );
                }
            }
            (capi::CONNECT_B3, capi::REQ) => {
                out.push(message.reply(capi::CONF).u32(NCCI).u16(0));
                out.push(tell(capi::CONNECT_B3_ACTIVE).u32(NCCI).bytes(&[]));
                if called != PERSON {
                    let file = file();
                    modem = Some((Modem::receiving(&file)?, file));
                }
            }
            (capi::DATA_B3, capi::REQ) => {
                let mut sound: Vec<i16> = message.data.iter().map(|b| alaw::decode(*b)).collect();
                let sent = message.u16_at(10);
                out.push(message.reply(capi::CONF).u32(NCCI).u16(sent).u16(0));
                // As much back as came in, so both sides keep the same time.
                let mut answer = vec![0; sound.len()];
                if let Some((modem, _)) = &mut modem {
                    modem.hear(&mut sound);
                    modem.speak(&mut answer);
                }
                handle = handle.wrapping_add(1);
                let mut data = tell(capi::DATA_B3)
                    .u32(NCCI)
                    .u32(0)
                    .u16(answer.len() as u16)
                    .u16(handle)
                    .u16(0);
                data.data = answer.iter().map(|s| alaw::encode(*s)).collect();
                out.push(data);
            }
            (capi::DISCONNECT_B3, capi::REQ) => {
                out.push(message.reply(capi::CONF).u32(NCCI).u16(0));
                out.push(tell(capi::DISCONNECT_B3).u32(NCCI).u16(0).bytes(&[]));
                if let Some((modem, file)) = modem.take() {
                    drop(modem);
                    if let Ok(pages) = std::fs::read(&file) {
                        let _ = std::fs::remove_file(&file);
                        state.faxes.lock().unwrap().push(Fax {
                            number: called.clone(),
                            line: calling.clone(),
                            file: pages,
                        });
                    }
                }
            }
            (capi::DISCONNECT, capi::REQ) => {
                out.push(message.reply(capi::CONF).u32(PLCI).u16(0));
                out.push(tell(capi::DISCONNECT).u32(PLCI).u16(0x3490));
            }
            _ => {}
        }
        for message in out {
            // Slowed down for screenshots only.
            if message.is(capi::DATA_B3, capi::IND) && !state.pace.is_zero() {
                tokio::time::sleep(state.pace).await;
            }
            stream.write_all(&message.wrap()).await?;
        }
    }
}

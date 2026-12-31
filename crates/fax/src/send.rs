//! One call that sends a fax.

use std::collections::HashSet;
use std::path::PathBuf;
use std::time::Duration;

use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot};
use tokio::time::timeout;

use crate::capi::{self, Message, Reader};
use crate::modem::{End, Modem};
use crate::{alaw, document};

/// The port for CAPI over TCP.
pub const CONTROLLER_PORT: u16 = 5031;

/// Samples in one message, an eighth of a second.
const BLOCK: usize = 1024;
/// Messages on their way at the same time. More would delay the answers of
/// the modem, fewer would leave gaps in the sound.
const WINDOW: usize = 5;
const TIMEOUT: Duration = Duration::from_secs(10);
/// How long the other side may ring.
const RINGING: Duration = Duration::from_secs(90);
/// Without any sound from the other side, the call is dead.
const SILENCE: Duration = Duration::from_secs(15);

#[derive(Debug, Clone)]
pub struct Job {
    pub host: String,
    pub port: u16,
    /// Pages from [`document::fax`].
    pub file: PathBuf,
    /// Where to, only digits and `+*#`.
    pub number: String,
    /// The own number that calls.
    pub line: String,
    /// The own fax number and name, on top of each page.
    pub ident: String,
    pub header: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Progress {
    Dialling,
    /// The other side has picked up.
    Connected,
    /// So much of a page is sent; the first one is 1. Some of these may be
    /// left out.
    Page {
        page: u32,
        percent: u8,
    },
    /// This many pages went through.
    Pages(u32),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// Port 5031 is closed or nobody answers there.
    NoCapi,
    /// The router does not start the call.
    Refused(u16),
    Busy,
    NoAnswer,
    WrongNumber,
    /// Somebody picked up, but no fax.
    NoFax,
    /// The call ended early, with the reason of the router.
    Disconnected(u16),
    /// The code of the modem.
    Transfer(i32),
    Cancelled,
    File(String),
}

/// Sends the fax. `cancel` ends the call when it is used or dropped.
/// Returns how many pages went through. That comes some seconds after the
/// last [`Progress::Pages`], when the call has ended, too.
pub async fn send(
    job: &Job,
    progress: mpsc::Sender<Progress>,
    mut cancel: oneshot::Receiver<()>,
) -> Result<u32, Failure> {
    let file = std::fs::read(&job.file).map_err(|e| Failure::File(e.to_string()))?;
    if document::pages(&file).is_none_or(|p| p == 0) {
        return Err(Failure::File("no pages".into()));
    }
    let modem = Modem::sending(&job.file, &job.ident, &job.header)
        .map_err(|e| Failure::File(e.to_string()))?;
    let mut call = Call::open(job, modem, progress).await?;
    let result = tokio::select! {
        result = call.run(job) => result,
        _ = &mut cancel => Err(Failure::Cancelled),
    };
    // Never leave a call behind, whatever has happened.
    let _ = timeout(Duration::from_secs(5), call.close()).await;
    result.map(|()| call.modem.pages_sent())
}

/// Whether faxes can go through this router: asks it for a place and gives
/// that back at once, without a call.
pub async fn check(host: &str, port: u16) -> Result<(), Failure> {
    let (mut stream, mut reader) = connect_to(host, port).await?;
    let application = register(&mut stream, &mut reader).await?;
    let _ = stream.write_all(&capi::release(application).wrap()).await;
    Ok(())
}

async fn connect_to(host: &str, port: u16) -> Result<(TcpStream, Reader), Failure> {
    let stream = timeout(TIMEOUT, TcpStream::connect((host, port)))
        .await
        .ok()
        .and_then(Result::ok)
        .ok_or(Failure::NoCapi)?;
    let _ = stream.set_nodelay(true);
    Ok((stream, Reader::default()))
}

async fn register(stream: &mut TcpStream, reader: &mut Reader) -> Result<u16, Failure> {
    let ask = async {
        stream
            .write_all(&capi::register(2, 7, 2048).wrap())
            .await
            .ok()?;
        reader.next(stream).await.ok()
    };
    let answer = timeout(TIMEOUT, ask)
        .await
        .ok()
        .flatten()
        .filter(|a| a.is(capi::REGISTER, capi::CONF))
        .ok_or(Failure::NoCapi)?;
    match answer.u16_at(REGISTER_INFO) {
        0 => Ok(answer.application),
        info => Err(Failure::Refused(info)),
    }
}

struct Call {
    stream: TcpStream,
    reader: Reader,
    modem: Modem,
    progress: mpsc::Sender<Progress>,
    application: u16,
    number: u16,
    /// The call and the channel for its sound, once they exist.
    plci: Option<u32>,
    ncci: Option<u32>,
    /// Blocks on their way.
    sent: HashSet<u16>,
    pages: u32,
    percent: u8,
}

impl Call {
    async fn open(
        job: &Job,
        modem: Modem,
        progress: mpsc::Sender<Progress>,
    ) -> Result<Self, Failure> {
        let (mut stream, mut reader) = connect_to(&job.host, job.port).await?;
        let application = register(&mut stream, &mut reader).await?;
        Ok(Self {
            stream,
            reader,
            modem,
            progress,
            application,
            number: 1,
            plci: None,
            ncci: None,
            sent: HashSet::new(),
            pages: 0,
            percent: 0,
        })
    }

    async fn put(&mut self, message: Message) -> Result<(), Failure> {
        self.stream
            .write_all(&message.wrap())
            .await
            .map_err(|_| Failure::Disconnected(0))
    }

    async fn next(&mut self) -> Result<Message, Failure> {
        self.reader
            .next(&mut self.stream)
            .await
            .map_err(|_| Failure::Disconnected(0))
    }

    fn request(&mut self, command: u8) -> Message {
        self.number = self.number.wrapping_add(1);
        Message::new(self.application, command, capi::REQ, self.number)
    }

    async fn run(&mut self, job: &Job) -> Result<(), Failure> {
        let request = self.request(capi::CONNECT);
        self.put(connect(request, &job.number, &job.line)).await?;
        let _ = self.progress.send(Progress::Dialling).await;
        loop {
            let patience = if self.ncci.is_some() {
                SILENCE
            } else {
                RINGING
            };
            let message = match timeout(patience, self.next()).await {
                Ok(message) => message?,
                Err(_) if self.ncci.is_some() => return Err(Failure::Disconnected(0)),
                Err(_) => return Err(Failure::NoAnswer),
            };
            self.handle(&message).await?;
            match self.modem.end() {
                None => {}
                Some(End::Done) => return Ok(()),
                Some(End::NoFax) => return Err(Failure::NoFax),
                Some(End::Failed(code)) => return Err(Failure::Transfer(code)),
            }
            let pages = self.modem.pages_sent();
            if pages > self.pages {
                self.pages = pages;
                self.percent = 0;
                let _ = self.progress.send(Progress::Pages(pages)).await;
            }
            let percent = self.modem.percent();
            if percent > self.percent {
                self.percent = percent;
                // The modem must not wait for whoever is watching.
                let _ = self.progress.try_send(Progress::Page {
                    page: pages + 1,
                    percent,
                });
            }
        }
    }

    async fn handle(&mut self, message: &Message) -> Result<(), Failure> {
        let id = message.u32_at(0);
        match (message.command, message.subcommand) {
            (capi::CONNECT | capi::CONNECT_B3, capi::CONF) => {
                match message.u16_at(4) {
                    // Up to here, the numbers only tell that something is ignored.
                    0..=0xff => {}
                    info => return Err(Failure::Refused(info)),
                }
                if message.command == capi::CONNECT {
                    self.plci = Some(id);
                }
            }
            (capi::CONNECT_ACTIVE, capi::IND) => {
                self.put(message.reply(capi::RESP).u32(id)).await?;
                let _ = self.progress.send(Progress::Connected).await;
                let request = self.request(capi::CONNECT_B3).u32(id).bytes(&[]);
                self.put(request).await?;
            }
            (capi::CONNECT_B3_ACTIVE, capi::IND) => {
                self.put(message.reply(capi::RESP).u32(id)).await?;
                self.ncci = Some(id);
                self.speak().await?;
            }
            (capi::DATA_B3, capi::CONF) => {
                self.sent.remove(&message.u16_at(4));
                self.speak().await?;
            }
            (capi::DATA_B3, capi::IND) => {
                let mut sound: Vec<i16> = message.data.iter().map(|b| alaw::decode(*b)).collect();
                self.modem.hear(&mut sound);
                let handle = message.u16_at(10);
                self.put(message.reply(capi::RESP).u32(id).u16(handle))
                    .await?;
            }
            (capi::DISCONNECT_B3, capi::IND) => {
                self.ncci = None;
                self.put(message.reply(capi::RESP).u32(id)).await?;
                self.modem.hang_up();
            }
            (capi::DISCONNECT, capi::IND) => {
                self.plci = None;
                self.put(message.reply(capi::RESP).u32(id)).await?;
                return Err(reason(message.u16_at(4)));
            }
            (capi::FACILITY, capi::IND) => {
                let selector = message.u16_at(4);
                let reply = message.reply(capi::RESP).u32(id).u16(selector).bytes(&[]);
                self.put(reply).await?;
            }
            (_, capi::IND) => {
                // CONNECT_B3, INFO: all want the same short answer; the first
                // one also a word for "accepted" and an empty value.
                let mut reply = message.reply(capi::RESP).u32(id);
                if message.command == capi::CONNECT_B3 {
                    reply = reply.u16(0).bytes(&[]);
                }
                self.put(reply).await?;
            }
            _ => {}
        }
        Ok(())
    }

    /// Fills the window with what the modem says.
    async fn speak(&mut self) -> Result<(), Failure> {
        let Some(ncci) = self.ncci else {
            return Ok(());
        };
        while self.sent.len() < WINDOW {
            let mut sound = [0; BLOCK];
            self.modem.speak(&mut sound);
            let mut request = self.request(capi::DATA_B3);
            let handle = request.number;
            // The second number is a pointer, of no use over the network.
            request = request
                .u32(ncci)
                .u32(0)
                .u16(BLOCK as u16)
                .u16(handle)
                .u16(0);
            request.data = sound.iter().map(|s| alaw::encode(*s)).collect();
            self.sent.insert(handle);
            self.put(request).await?;
        }
        Ok(())
    }

    async fn close(&mut self) -> Result<(), Failure> {
        if let Some(ncci) = self.ncci {
            let request = self.request(capi::DISCONNECT_B3).u32(ncci).bytes(&[]);
            self.put(request).await?;
            while self.ncci.is_some() {
                let message = self.next().await?;
                let end = self.handle_end(&message).await?;
                if end {
                    break;
                }
            }
        }
        if let Some(plci) = self.plci {
            let request = self.request(capi::DISCONNECT).u32(plci).bytes(&[]);
            self.put(request).await?;
            while self.plci.is_some() {
                let message = self.next().await?;
                self.handle_end(&message).await?;
            }
        }
        self.put(capi::release(self.application)).await
    }

    /// While hanging up, only the end matters. True when all is over.
    async fn handle_end(&mut self, message: &Message) -> Result<bool, Failure> {
        let id = message.u32_at(0);
        if message.subcommand == capi::IND {
            match message.command {
                capi::DISCONNECT_B3 => self.ncci = None,
                capi::DISCONNECT => (self.ncci, self.plci) = (None, None),
                _ => {}
            }
            let mut reply = message.reply(capi::RESP).u32(id);
            if message.command == capi::DATA_B3 {
                reply = reply.u16(message.u16_at(10));
            }
            self.put(reply).await?;
        }
        Ok(self.plci.is_none())
    }
}

/// Where the answer to the registration says whether it worked.
const REGISTER_INFO: usize = 8;

/// A call to a fax over an analogue line, with plain sound.
fn connect(request: Message, number: &str, line: &str) -> Message {
    // Controller 5 stands for the numbers of the internet telephony.
    const CONTROLLER: u32 = 5;
    // 3.1 kHz audio, the service for analogue devices.
    const SERVICE: u16 = 4;
    let called = [&[0x80], number.as_bytes()].concat();
    let calling = [&[0x00, 0x80], line.as_bytes()].concat();
    request
        .u32(CONTROLLER)
        .u16(SERVICE)
        .bytes(&called)
        .bytes(&calling)
        .bytes(&[])
        .bytes(&[])
        // Transparent sound on all three layers, without further settings.
        .bytes(&[1, 0, 1, 0, 0, 0, 0, 0, 0, 0])
        .bytes(&[])
        .bytes(&[0x80, 0x90])
        .bytes(&[0x91, 0x81])
        .bytes(&[])
}

/// 0x34xx carries the reason of the phone network.
fn reason(code: u16) -> Failure {
    if code & 0xff00 != 0x3400 {
        return Failure::Disconnected(code);
    }
    match code & 0x7f {
        17 => Failure::Busy,
        18 | 19 => Failure::NoAnswer,
        1 | 3 | 22 | 28 => Failure::WrongNumber,
        _ => Failure::Disconnected(code),
    }
}

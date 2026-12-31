//! Messages of CAPI 2.0 and how the router wraps them for TCP: a mark and
//! the length in front, the data of a call behind the message.

use std::io;

use tokio::io::{AsyncRead, AsyncReadExt};

/// Commands.
pub const CONNECT: u8 = 0x02;
pub const CONNECT_ACTIVE: u8 = 0x03;
pub const DISCONNECT: u8 = 0x04;
pub const INFO: u8 = 0x08;
pub const REGISTER: u8 = 0x20;
pub const FACILITY: u8 = 0x80;
pub const CONNECT_B3: u8 = 0x82;
pub const CONNECT_B3_ACTIVE: u8 = 0x83;
pub const DISCONNECT_B3: u8 = 0x84;
pub const DATA_B3: u8 = 0x86;

/// Subcommands: asked by the program and answered, or told by the router
/// and confirmed.
pub const REQ: u8 = 0x80;
pub const CONF: u8 = 0x81;
pub const IND: u8 = 0x82;
pub const RESP: u8 = 0x83;

/// Marks in front of a message: the length has one byte or two.
const SHORT: u8 = 0x40;
const LONG: u8 = 0x80;

const HEADER: usize = 8;
/// More than any message with data can have.
const LIMIT: usize = 8192;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub application: u16,
    pub command: u8,
    pub subcommand: u8,
    pub number: u16,
    /// Parameters, numbers with the low byte first.
    pub body: Vec<u8>,
    /// Sound of a `DATA_B3` message.
    pub data: Vec<u8>,
}

impl Message {
    pub fn new(application: u16, command: u8, subcommand: u8, number: u16) -> Self {
        Self {
            application,
            command,
            subcommand,
            number,
            body: Vec::new(),
            data: Vec::new(),
        }
    }

    /// The answer to a message, with the same number.
    pub fn reply(&self, subcommand: u8) -> Self {
        Self::new(self.application, self.command, subcommand, self.number)
    }

    pub fn is(&self, command: u8, subcommand: u8) -> bool {
        (self.command, self.subcommand) == (command, subcommand)
    }

    #[must_use]
    pub fn u16(mut self, value: u16) -> Self {
        self.body.extend(value.to_le_bytes());
        self
    }

    #[must_use]
    pub fn u32(mut self, value: u32) -> Self {
        self.body.extend(value.to_le_bytes());
        self
    }

    /// Bytes with their length in front.
    #[must_use]
    pub fn bytes(mut self, value: &[u8]) -> Self {
        // Longer ones have another form, but nothing here needs them.
        let length = u8::try_from(value.len()).expect("a short value");
        self.body.push(length);
        self.body.extend(value);
        self
    }

    pub fn u16_at(&self, at: usize) -> u16 {
        self.body
            .get(at..at + 2)
            .map_or(0, |b| u16::from_le_bytes([b[0], b[1]]))
    }

    pub fn u32_at(&self, at: usize) -> u32 {
        self.body
            .get(at..at + 4)
            .map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    /// As it goes over the network.
    pub fn wrap(&self) -> Vec<u8> {
        let length = HEADER + self.body.len();
        let mut out = vec![LONG];
        out.extend(((length + self.data.len()) as u16).to_le_bytes());
        out.extend((length as u16).to_le_bytes());
        out.extend(self.application.to_le_bytes());
        out.extend([self.command, self.subcommand]);
        out.extend(self.number.to_le_bytes());
        out.extend(&self.body);
        out.extend(&self.data);
        out
    }

    fn parse(bytes: &[u8]) -> Option<Self> {
        let word = |at: usize| u16::from_le_bytes([bytes[at], bytes[at + 1]]);
        if bytes.len() < HEADER {
            return None;
        }
        let length = usize::from(word(0));
        if !(HEADER..=bytes.len()).contains(&length) {
            return None;
        }
        Some(Self {
            application: word(2),
            command: bytes[4],
            subcommand: bytes[5],
            number: word(6),
            body: bytes[HEADER..length].to_vec(),
            data: bytes[length..].to_vec(),
        })
    }
}

/// Splits what comes in into messages. Keeps the rest between two calls, so
/// a read may be given up at any time.
#[derive(Debug, Default)]
pub struct Reader {
    buffer: Vec<u8>,
}

impl Reader {
    /// The next message; an error at the end of the connection.
    pub async fn next(&mut self, stream: &mut (impl AsyncRead + Unpin)) -> io::Result<Message> {
        loop {
            if let Some(message) = self.take()? {
                return Ok(message);
            }
            let mut part = [0; 4096];
            let count = stream.read(&mut part).await?;
            if count == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            self.buffer.extend(&part[..count]);
        }
    }

    fn take(&mut self) -> io::Result<Option<Message>> {
        let (start, length) = match self.buffer[..] {
            [SHORT, length, ..] => (2, usize::from(length)),
            [LONG, low, high, ..] => (3, usize::from(u16::from_le_bytes([low, high]))),
            [] | [SHORT | LONG, ..] => return Ok(None),
            _ => return Err(io::ErrorKind::InvalidData.into()),
        };
        if !(HEADER..=LIMIT).contains(&length) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        if self.buffer.len() < start + length {
            return Ok(None);
        }
        let message = Message::parse(&self.buffer[start..start + length]);
        self.buffer.drain(..start + length);
        message.map(Some).ok_or(io::ErrorKind::InvalidData.into())
    }
}

/// Asks for a number to use in all further messages.
pub fn register(connections: u16, blocks: u16, size: u16) -> Message {
    let mut message = Message::new(0, REGISTER, REQ, 1);
    message.body = vec![0x02, 0x00, 0x09, 0x00, 0x00, 0x06];
    message.u16(connections).u16(blocks).u16(size)
}

pub fn release(application: u16) -> Message {
    let mut message = Message::new(application, REGISTER, REQ, 1);
    message.body = vec![0x02, 0x00, 0x03, 0x01, 0x00, 0x00];
    message
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_bytes_as_other_programs() {
        assert_eq!(
            register(2, 7, 2048).wrap(),
            [
                0x80, 20, 0, 20, 0, 0, 0, 0x20, 0x80, 1, 0, 2, 0, 9, 0, 0, 6, 2, 0, 7, 0, 0, 8
            ]
        );
        assert_eq!(
            release(3).wrap(),
            [0x80, 14, 0, 14, 0, 3, 0, 0x20, 0x80, 1, 0, 2, 0, 3, 1, 0, 0]
        );
    }

    #[tokio::test]
    async fn messages_in_pieces() {
        let mut one = Message::new(3, DATA_B3, IND, 9).u32(0x0001_0105).u16(2);
        one.data = vec![1, 2, 3];
        let two = one.reply(RESP).u32(5).bytes(b"**1");
        let bytes = [one.wrap(), two.wrap()].concat();
        let (mut far, near) = tokio::io::duplex(5);
        tokio::spawn(async move {
            let _ = tokio::io::AsyncWriteExt::write_all(&mut far, &bytes).await;
        });
        let (mut reader, mut near) = (Reader::default(), near);
        assert_eq!(reader.next(&mut near).await.unwrap(), one);
        assert_eq!(reader.next(&mut near).await.unwrap(), two);
        assert!(reader.next(&mut near).await.is_err());
        // Both forms of the length, as the router uses them.
        let short = [&[SHORT, 8][..], &one.reply(RESP).wrap()[3..]].concat();
        let mut reader = Reader::default();
        assert!(
            reader
                .next(&mut &short[..])
                .await
                .unwrap()
                .is(DATA_B3, RESP)
        );
        // Something else answers on the port.
        let mut other = Reader::default();
        assert!(other.next(&mut &b"HTTP/1.1 400"[..]).await.is_err());
    }
}

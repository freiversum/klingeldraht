//! The packets of a call. Every codec here has 160 bytes in 20 ms, and with
//! G.722 the time counts as with the others, by an old mistake in the
//! standard.

use std::collections::VecDeque;

/// Bytes of sound in a packet, and what the time grows by.
pub const PIECE: usize = 160;
const HEAD: usize = 12;
/// Pieces a key is held.
const HOLD: u16 = 6;
/// Pieces between two keys.
const GAP: u8 = 4;
const KEYS: &str = "0123456789*#";

struct Key {
    event: u8,
    start: u32,
    pieces: u16,
}

/// Turns sound and keys into packets.
pub struct Packer {
    source: u32,
    sequence: u16,
    time: u32,
    first: bool,
    rest: Vec<u8>,
    waiting: VecDeque<u8>,
    key: Option<Key>,
    gap: u8,
}

impl Packer {
    pub fn new() -> Self {
        let mut random = [0; 10];
        getrandom::fill(&mut random).expect("the system has a random source");
        let [a, b, c, d, e, f, g, h, i, j] = random;
        Self {
            source: u32::from_be_bytes([a, b, c, d]),
            sequence: u16::from_be_bytes([e, f]),
            time: u32::from_be_bytes([g, h, i, j]),
            first: true,
            rest: Vec::new(),
            waiting: VecDeque::new(),
            key: None,
            gap: 0,
        }
    }

    /// Queues a key. Others than digits, `*` and `#` are left out.
    pub fn press(&mut self, key: char) {
        if let Some(event) = KEYS.find(key) {
            self.waiting.push_back(event as u8);
        }
    }

    /// The packets that are due now. `keys` is their payload type, `None` if
    /// the other side does not know them.
    pub fn pack(&mut self, sound: &[u8], payload: u8, keys: Option<u8>) -> Vec<Vec<u8>> {
        self.rest.extend_from_slice(sound);
        let mut packets = Vec::new();
        while self.rest.len() >= PIECE {
            let piece: Vec<u8> = self.rest.drain(..PIECE).collect();
            self.piece(&piece, payload, keys, &mut packets);
            self.time = self.time.wrapping_add(PIECE as u32);
        }
        packets
    }

    fn piece(&mut self, piece: &[u8], payload: u8, keys: Option<u8>, packets: &mut Vec<Vec<u8>>) {
        let Some(keys) = keys else {
            self.waiting.clear();
            self.key = None;
            return packets.push(self.packet(payload, self.time, false, piece));
        };
        if self.key.is_none() && self.gap == 0 {
            self.key = self.waiting.pop_front().map(|event| Key {
                event,
                start: self.time,
                pieces: 0,
            });
        }
        let Some(mut key) = self.key.take() else {
            self.gap = self.gap.saturating_sub(1);
            return packets.push(self.packet(payload, self.time, false, piece));
        };
        key.pieces += 1;
        let length = (key.pieces * PIECE as u16).to_be_bytes();
        let last = key.pieces == HOLD;
        // The end is sent three times, so that it does not get lost.
        for _ in 0..if last { 3 } else { 1 } {
            let state = if last { 0x80 | 10 } else { 10 };
            let event = [key.event, state, length[0], length[1]];
            packets.push(self.packet(keys, key.start, key.pieces == 1, &event));
        }
        if last {
            self.gap = GAP;
            // The sound that follows is a new start.
            self.first = true;
        } else {
            self.key = Some(key);
        }
    }

    fn packet(&mut self, payload: u8, time: u32, marked: bool, content: &[u8]) -> Vec<u8> {
        let marked = std::mem::take(&mut self.first) || marked;
        let mut packet = Vec::with_capacity(HEAD + content.len());
        packet.extend([0x80, payload | if marked { 0x80 } else { 0 }]);
        packet.extend(self.sequence.to_be_bytes());
        packet.extend(time.to_be_bytes());
        packet.extend(self.source.to_be_bytes());
        packet.extend(content);
        self.sequence = self.sequence.wrapping_add(1);
        packet
    }
}

/// The payload type, if this is a packet at all.
pub fn payload(packet: &[u8]) -> Option<u8> {
    (packet.len() > HEAD && packet[0] >> 6 == 2).then(|| packet[1] & 0x7f)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn number(packet: &[u8]) -> (u16, u32) {
        (
            u16::from_be_bytes([packet[2], packet[3]]),
            u32::from_be_bytes([packet[4], packet[5], packet[6], packet[7]]),
        )
    }

    #[test]
    fn packs_whole_pieces() {
        let mut packer = Packer::new();
        assert!(packer.pack(&[1; 100], 8, None).is_empty());
        let packets = packer.pack(&[1; 300], 8, None);
        assert_eq!(packets.len(), 2);
        assert_eq!(packets[0].len(), HEAD + PIECE);
        assert_eq!((packets[0][1], packets[1][1]), (0x88, 8));
        let (first, second) = (number(&packets[0]), number(&packets[1]));
        assert_eq!(second.0, first.0.wrapping_add(1));
        assert_eq!(second.1, first.1.wrapping_add(160));
        assert_eq!(payload(&packets[1]), Some(8));
    }

    #[test]
    fn sends_keys() {
        let mut packer = Packer::new();
        packer.press('5');
        packer.press('x');
        packer.press('#');
        let packets = packer.pack(&[0; PIECE * 20], 8, Some(101));
        let events: Vec<_> = packets.iter().filter(|p| payload(p) == Some(101)).collect();
        // Twice five on the way and three for the end.
        assert_eq!(events.len(), 16);
        assert!(events[..8].iter().all(|p| p[12] == 5));
        assert!(events[8..].iter().all(|p| p[12] == 11));
        assert!(
            events[..8]
                .iter()
                .all(|p| number(p).1 == number(events[0]).1)
        );
        assert_eq!(events[0][1] & 0x80, 0x80);
        assert_eq!(events[1][1] & 0x80, 0);
        assert_eq!(events[7][13], 0x8a);
        assert_eq!(events[7][14..16], 960_u16.to_be_bytes());
        let sound = packets.iter().filter(|p| payload(p) == Some(8)).count();
        assert_eq!(sound, 20 - 12);
        // The time went on meanwhile.
        let last = packets.last().unwrap();
        assert_eq!(number(last).1.wrapping_sub(number(&packets[0]).1), 19 * 160);
    }

    #[test]
    fn without_keys_on_the_other_side() {
        let mut packer = Packer::new();
        packer.press('5');
        let packets = packer.pack(&[0; PIECE * 2], 9, None);
        assert!(packets.iter().all(|p| payload(p) == Some(9)));
        assert_eq!(packets.len(), 2);
    }

    #[test]
    fn knows_a_packet() {
        assert_eq!(payload(&[]), None);
        assert_eq!(payload(&[0; 20]), None);
        assert_eq!(payload(&[0x80; 12]), None);
    }
}

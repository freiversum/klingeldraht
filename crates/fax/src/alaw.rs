//! Sound as the phone network carries it: G.711 A-law, 8000 samples a
//! second. CAPI wants the bits of every byte in reverse order.

pub fn encode(sample: i16) -> u8 {
    let (sign, value) = if sample >= 0 {
        (0x80, i32::from(sample))
    } else {
        // One's complement, as in the reference tables.
        (0, !i32::from(sample))
    };
    let value = value >> 3;
    let code = if value < 32 {
        value >> 1
    } else {
        let exponent = value.ilog2() as i32 - 4;
        (exponent << 4) | ((value >> exponent) & 0x0f)
    };
    ((code as u8 | sign) ^ 0x55).reverse_bits()
}

pub fn decode(byte: u8) -> i16 {
    let code = byte.reverse_bits() ^ 0x55;
    let mantissa = i32::from(code & 0x0f);
    let value = match i32::from((code >> 4) & 7) {
        0 => (mantissa << 4) + 8,
        exponent => ((mantissa << 4) + 0x108) << (exponent - 1),
    };
    (if code & 0x80 != 0 { value } else { -value }) as i16
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_values() {
        // From the tables of G.711, before the bits are reversed.
        assert_eq!(encode(0).reverse_bits(), 0xd5);
        assert_eq!(encode(-1).reverse_bits(), 0x55);
        assert_eq!(encode(i16::MAX).reverse_bits(), 0xaa);
        assert_eq!(encode(i16::MIN).reverse_bits(), 0x2a);
        assert_eq!(decode(0xd5u8.reverse_bits()), 8);
        assert_eq!(decode(0xaau8.reverse_bits()), 32256);
    }

    #[test]
    fn there_and_back() {
        for byte in 0..=255 {
            assert_eq!(encode(decode(byte)), byte);
        }
        for sample in (-32768..=32767).step_by(7) {
            let back = i32::from(decode(encode(sample as i16)));
            assert!(
                (back - sample).abs() <= 8 + sample.abs() / 30,
                "{sample} {back}"
            );
        }
    }
}

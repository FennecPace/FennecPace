//! The FIT CRC-16 (the nibble table of the FIT protocol; the same as CRC-16/ARC).

const TABLE: [u16; 16] = [
    0x0000, 0xCC01, 0xD801, 0x1400, 0xF001, 0x3C00, 0x2800, 0xE401, 0xA001, 0x6C00, 0x7800, 0xB401,
    0x5000, 0x9C01, 0x8801, 0x4400,
];

/// Feeds one byte into a running CRC.
#[must_use]
pub const fn crc16_update(crc: u16, byte: u8) -> u16 {
    // Lower four bits.
    let tmp = TABLE[(crc & 0xF) as usize];
    let crc = (crc >> 4) & 0x0FFF;
    let crc = crc ^ tmp ^ TABLE[(byte & 0xF) as usize];
    // Upper four bits.
    let tmp = TABLE[(crc & 0xF) as usize];
    let crc = (crc >> 4) & 0x0FFF;
    crc ^ tmp ^ TABLE[((byte >> 4) & 0xF) as usize]
}

/// The FIT CRC-16 of `bytes`, starting from 0.
#[must_use]
pub fn crc16(bytes: &[u8]) -> u16 {
    bytes.iter().fold(0, |crc, &b| crc16_update(crc, b))
}

#[cfg(test)]
mod tests {
    use super::crc16;

    // Expected values computed with the CRC of the official FIT SDK for Python.

    #[test]
    fn empty_input_is_zero() {
        assert_eq!(crc16(&[]), 0x0000);
    }

    #[test]
    fn check_string() {
        assert_eq!(crc16(b"123456789"), 0xBB3D);
    }

    #[test]
    fn header_vector() {
        let header = [0x0E, 0x20, 0x8B, 0x08, 0, 0, 0, 0, b'.', b'F', b'I', b'T'];
        assert_eq!(crc16(&header), 0x488D);
    }

    #[test]
    fn all_byte_values() {
        let bytes: Vec<u8> = (0..=255).collect();
        assert_eq!(crc16(&bytes), 0xBAD3);
    }

    #[test]
    fn appending_the_crc_gives_zero() {
        let mut bytes = b"123456789".to_vec();
        bytes.extend_from_slice(&crc16(&bytes).to_le_bytes());
        assert_eq!(crc16(&bytes), 0);
    }
}

//! The two checksums the protocols use.

/// CRC-16/XMODEM: polynomial 0x1021, start value 0.
pub(super) fn crc16(bytes: &[u8]) -> u16 {
    crc16_update(0, bytes)
}

pub(super) fn crc16_update(crc: u16, bytes: &[u8]) -> u16 {
    bytes.iter().fold(crc, |crc, &byte| TABLE_16[usize::from((crc >> 8) as u8 ^ byte)] ^ (crc << 8))
}

/// CRC-32 as in Ethernet and ZIP.
pub(super) fn crc32(bytes: &[u8]) -> u32 {
    !crc32_update(CRC32_START, bytes)
}

pub(super) const CRC32_START: u32 = 0xFFFF_FFFF;

/// Continues a CRC-32 from `CRC32_START`. The finished checksum is the complement of the last value.
pub(super) fn crc32_update(crc: u32, bytes: &[u8]) -> u32 {
    bytes.iter().fold(crc, |crc, &byte| TABLE_32[usize::from(crc as u8 ^ byte)] ^ (crc >> 8))
}

const TABLE_16: [u16; 256] = {
    let mut table = [0; 256];
    let mut index = 0;
    while index < 256 {
        let mut crc = (index as u16) << 8;
        let mut bit = 0;
        while bit < 8 {
            crc = if crc & 0x8000 != 0 { (crc << 1) ^ 0x1021 } else { crc << 1 };
            bit += 1;
        }
        table[index] = crc;
        index += 1;
    }
    table
};

const TABLE_32: [u32; 256] = {
    let mut table = [0; 256];
    let mut index = 0;
    while index < 256 {
        let mut crc = index as u32;
        let mut bit = 0;
        while bit < 8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
            bit += 1;
        }
        table[index] = crc;
        index += 1;
    }
    table
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checksums_match_their_published_check_values() {
        assert_eq!(crc16(b"123456789"), 0x31C3);
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn a_checksum_can_be_continued() {
        assert_eq!(crc16_update(crc16(b"1234"), b"56789"), 0x31C3);
        assert_eq!(!crc32_update(crc32_update(CRC32_START, b"1234"), b"56789"), 0xCBF4_3926);
    }
}

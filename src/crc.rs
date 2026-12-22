// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (c) 2023-2025 Jarkko Sakkinen <jarkko.sakkinen@iki.fi>

use crate::error::Error;
use crate::header::Encoding;

/// Computes the checksums for a [`Sender`](crate::Sender) or
/// [`Receiver`](crate::Receiver).
///
/// Each call covers the unescaped `data` followed by `end`, the terminator of
/// a subpacket, if present. Return the checksum as a number; the session
/// encodes it. The default methods compute it in software, so override
/// either one to use a CRC peripheral. Pass `&mut provider` to keep the
/// provider after the session.
///
/// ```
/// use zmodem2::{Crc, Sender, SoftwareCrc};
///
/// struct CountHeaders(usize);
/// impl Crc for CountHeaders {
///     fn crc16(&mut self, data: &[u8], end: Option<u8>) -> u16 {
///         if end.is_none() {
///             self.0 += 1;
///         }
///         SoftwareCrc.crc16(data, end)
///     }
/// }
///
/// # fn main() -> Result<(), zmodem2::Error> {
/// let mut provider = CountHeaders(0);
/// let _sender = Sender::with_crc(&mut provider)?;
/// assert_eq!(provider.0, 1); // ZRQINIT
/// assert_eq!(provider.crc32(b"12345678", Some(b'9')), 0xcbf4_3926);
/// # Ok(())
/// # }
/// ```
pub trait Crc {
    /// Returns the CRC-16/XMODEM: polynomial 0x1021, initial value 0, no
    /// reflection or final XOR. The CRC of `b"123456789"` is 0x31C3.
    fn crc16(&mut self, data: &[u8], end: Option<u8>) -> u16 {
        data.iter().copied().chain(end).fold(0, crc16_update)
    }

    /// Returns the CRC-32/ISO-HDLC: reflected polynomial 0xEDB88320, initial
    /// value and final XOR 0xFFFFFFFF. The CRC of `b"123456789"` is
    /// 0xCBF43926.
    fn crc32(&mut self, data: &[u8], end: Option<u8>) -> u32 {
        !data.iter().copied().chain(end).fold(u32::MAX, crc32_update)
    }
}

impl<C: Crc + ?Sized> Crc for &mut C {
    fn crc16(&mut self, data: &[u8], end: Option<u8>) -> u16 {
        C::crc16(self, data, end)
    }

    fn crc32(&mut self, data: &[u8], end: Option<u8>) -> u32 {
        C::crc32(self, data, end)
    }
}

/// The default [`Crc`], which uses tables generated at compile time.
#[derive(Clone, Copy, Debug, Default)]
pub struct SoftwareCrc;

impl Crc for SoftwareCrc {}

/// A checksum in wire byte order, before escaping.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Checksum {
    Crc16([u8; 2]),
    Crc32([u8; 4]),
}

impl Checksum {
    pub(crate) fn compute(
        crc: &mut impl Crc,
        encoding: Encoding,
        data: &[u8],
        end: Option<u8>,
    ) -> Self {
        match encoding {
            Encoding::ZBIN32 => Self::Crc32(crc.crc32(data, end).to_le_bytes()),
            Encoding::ZBIN | Encoding::ZHEX => Self::Crc16(crc.crc16(data, end).to_be_bytes()),
        }
    }

    pub(crate) fn as_bytes(&self) -> &[u8] {
        match self {
            Self::Crc16(bytes) => bytes,
            Self::Crc32(bytes) => bytes,
        }
    }

    pub(crate) fn verify(self, received: &[u8]) -> Result<(), Error> {
        if self.as_bytes() == received {
            return Ok(());
        }
        Err(match self {
            Self::Crc16(_) => Error::UnexpectedCrc16,
            Self::Crc32(_) => Error::UnexpectedCrc32,
        })
    }
}

// Generate the tables at compile time without allocating or changing the Crc provider API.
const CRC16_TABLE: [u16; 256] = {
    let mut table = [0; 256];
    let mut byte = 0u8;
    loop {
        table[byte as usize] = crc16_bitwise(0, byte);
        if byte == u8::MAX {
            break;
        }
        byte += 1;
    }
    table
};

const CRC32_TABLE: [u32; 256] = {
    let mut table = [0; 256];
    let mut byte = 0u8;
    loop {
        table[byte as usize] = crc32_bitwise(0, byte);
        if byte == u8::MAX {
            break;
        }
        byte += 1;
    }
    table
};

/// Performs a single byte update for CRC-16-XMODEM.
const fn crc16_update(crc: u16, byte: u8) -> u16 {
    (crc << 8) ^ CRC16_TABLE[((crc >> 8) ^ byte as u16) as usize]
}

/// Performs a single byte update for CRC-32-ISO-HDLC.
const fn crc32_update(crc: u32, byte: u8) -> u32 {
    (crc >> 8) ^ CRC32_TABLE[((crc ^ byte as u32) & 0xff) as usize]
}

const fn crc16_bitwise(mut crc: u16, byte: u8) -> u16 {
    crc ^= (byte as u16) << 8;
    let mut i = 0;
    while i < 8 {
        if (crc & 0x8000) != 0 {
            crc = (crc << 1) ^ 0x1021;
        } else {
            crc <<= 1;
        }
        i += 1;
    }
    crc
}

const fn crc32_bitwise(mut crc: u32, byte: u8) -> u32 {
    crc ^= byte as u32;
    let mut i = 0;
    while i < 8 {
        if (crc & 1) != 0 {
            crc = (crc >> 1) ^ 0xEDB8_8320;
        } else {
            crc >>= 1;
        }
        i += 1;
    }
    crc
}

#[cfg(test)]
mod tests {
    use super::{Crc, SoftwareCrc, crc16_bitwise, crc16_update, crc32_bitwise, crc32_update};

    #[test]
    fn software_crc_includes_the_optional_subpacket_terminator() {
        for (data, end) in [(b"123456789".as_slice(), None), (b"12345678", Some(b'9'))] {
            assert_eq!(SoftwareCrc.crc16(data, end), 0x31c3);
            assert_eq!(SoftwareCrc.crc32(data, end), 0xcbf4_3926);
        }
        assert_eq!(SoftwareCrc.crc16(b"", None), 0);
        assert_eq!(SoftwareCrc.crc32(b"", None), 0);
    }

    #[test]
    fn every_byte_matches_bitwise_updates_across_crc_states() {
        for byte in 0..=u8::MAX {
            for state in [0, 1, 0x1021, 0x8000, 0x5555, 0xaaaa, u16::MAX] {
                assert_eq!(crc16_update(state, byte), crc16_bitwise(state, byte));
            }
            for state in [
                0,
                1,
                0xedb8_8320,
                0x8000_0000,
                0x5555_5555,
                0xaaaa_aaaa,
                u32::MAX,
            ] {
                assert_eq!(crc32_update(state, byte), crc32_bitwise(state, byte));
            }
        }
    }

    #[test]
    fn binary_subpackets_match_bitwise_checksums() {
        let mut data = [0u8; 4099];
        for (byte, value) in data.iter_mut().zip((0..=u8::MAX).cycle()) {
            *byte = value;
        }
        for size in [0, 1, 3, 255, 1024, 4099] {
            let payload = &data[..size];
            for end in [None, Some(0x68), Some(0x69), Some(0x6a), Some(0x6b)] {
                let bytes = payload.iter().copied().chain(end);
                let expected16 = bytes.clone().fold(0, crc16_bitwise);
                let expected32 = !bytes.fold(u32::MAX, crc32_bitwise);
                assert_eq!(SoftwareCrc.crc16(payload, end), expected16);
                assert_eq!(SoftwareCrc.crc32(payload, end), expected32);
            }
        }
    }
}

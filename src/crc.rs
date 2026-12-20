// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (c) 2023-2025 Jarkko Sakkinen <jarkko.sakkinen@iki.fi>

use crate::error::Error;
use crate::header::Encoding;

/// Per-session checksum provider for [`crate::Sender`] and [`crate::Receiver`].
///
/// Override either method to use a CRC peripheral. Each call starts a fresh
/// checksum over the unescaped `data`, followed by the single `end` byte if
/// present. Headers have no end byte. Return the final numeric checksum; the
/// protocol handles byte order and escaping. Both methods default to software.
///
/// Pass a provider by value or lend it with `&mut` to reuse it after the
/// session ends.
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
    /// CRC-16/XMODEM: polynomial 0x1021, initial value 0, no reflection or
    /// final XOR. The checksum of `b"123456789"` is 0x31C3.
    fn crc16(&mut self, data: &[u8], end: Option<u8>) -> u16 {
        data.iter().copied().chain(end).fold(0, crc16_update)
    }

    /// CRC-32/ISO-HDLC: reflected polynomial 0xEDB88320, initial value and
    /// final XOR 0xFFFFFFFF. The checksum of `b"123456789"` is 0xCBF43926.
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

/// Built-in, heapless checksum provider used by the default constructors.
#[derive(Clone, Copy, Debug, Default)]
pub struct SoftwareCrc;

impl Crc for SoftwareCrc {}

/// A finalized checksum in wire byte order, before escaping.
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

/// Performs a single byte update for CRC-16-XMODEM.
const fn crc16_update(mut crc: u16, byte: u8) -> u16 {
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

/// Performs a single byte update for CRC-32-ISO-HDLC.
const fn crc32_update(mut crc: u32, byte: u8) -> u32 {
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

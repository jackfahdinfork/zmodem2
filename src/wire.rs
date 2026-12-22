// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (c) 2017-2020 Alexey Arbuzov
// Copyright (c) 2023-2026 Jarkko Sakkinen

//! Incremental decoding and encoding of headers and subpackets.

use crate::buffer::Buffer;
use crate::crc::{Checksum, Crc};
use crate::error::Error;
use crate::header::{
    Encoding, Frame, HEADER_PAYLOAD_SIZE, HEADER_SIZE, Header, write_slice_escaped,
};
use crate::zdle;
use crate::{ZDLE, ZPAD};

/// Maximum length of a subpacket, and of the data in one [`Action::ReadFile`]
/// or [`Action::WriteFile`].
///
/// [`Action::ReadFile`]: crate::Action::ReadFile
/// [`Action::WriteFile`]: crate::Action::WriteFile
pub const SUBPACKET_MAX_SIZE: usize = 1024;
pub(crate) const SUBPACKET_PER_ACK: usize = 10;
// Four framing bytes and nine escaped bytes, or 14 hexadecimal digits with
// CR, LF and XON. The 20-byte cancel sequence also fits.
pub(crate) const MAX_HEADER_ESCAPED: usize = 4 + 2 * (HEADER_PAYLOAD_SIZE + 4);
pub(crate) const MAX_SUBPACKET_ESCAPED: usize = SUBPACKET_MAX_SIZE * 2 + 2 + 8;
pub(crate) const WIRE_BUF_SIZE: usize = MAX_HEADER_ESCAPED + MAX_SUBPACKET_ESCAPED;

/// Subpacket terminator, which selects whether the frame continues and
/// whether the receiver acknowledges.
#[repr(u8)]
#[allow(clippy::upper_case_acronyms)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SubpacketType {
    ZCRCE = 0x68,
    ZCRCG = 0x69,
    ZCRCQ = 0x6a,
    ZCRCW = 0x6b,
}

impl TryFrom<u8> for SubpacketType {
    type Error = Error;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            0x68 => Ok(SubpacketType::ZCRCE),
            0x69 => Ok(SubpacketType::ZCRCG),
            0x6a => Ok(SubpacketType::ZCRCQ),
            0x6b => Ok(SubpacketType::ZCRCW),
            _ => Err(Error::MalformedPacket(value)),
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum WireByte {
    Plain(u8),
    Escaped(u8),
}

impl WireByte {
    pub(crate) fn decoded(self) -> u8 {
        match self {
            Self::Plain(byte) => byte,
            Self::Escaped(byte) => zdle::UNZDLE_TABLE[usize::from(byte)],
        }
    }
}

#[derive(Clone, Copy)]
enum HeaderState {
    Seeking,
    Padded,
    Data(Encoding),
}

/// The same escape sequence can straddle two calls to `submit_wire`.
pub(crate) struct Decoder {
    state: HeaderState,
    buf: Buffer<HEADER_SIZE>,
    can_run: u8,
    resyncing: bool,
}

impl Decoder {
    pub(crate) const fn new() -> Self {
        Self {
            state: HeaderState::Seeking,
            buf: Buffer::new(),
            can_run: 0,
            resyncing: false,
        }
    }

    /// Five consecutive CAN bytes cancel the session (ZMODEM section 8.4).
    pub(crate) fn cancelled(&self) -> bool {
        self.can_run == 5
    }

    pub(crate) fn read_byte(&mut self, input: &mut &[u8]) -> Option<WireByte> {
        while !self.cancelled() {
            let (&byte, rest) = input.split_first()?;
            *input = rest;
            if byte == ZDLE {
                self.can_run += 1;
            } else if self.can_run == 0 {
                return Some(WireByte::Plain(byte));
            } else {
                self.can_run = 0;
                return Some(WireByte::Escaped(byte));
            }
        }
        None
    }

    /// Data still in flight after `ZRPOS` can look like a header.
    pub(crate) fn enter_resync(&mut self) {
        self.resyncing = true;
    }

    pub(crate) fn read_header(
        &mut self,
        input: &mut &[u8],
        crc: &mut impl Crc,
    ) -> Result<Option<Header>, Error> {
        while let Some(byte) = self.read_byte(input) {
            match (self.state, byte) {
                (HeaderState::Data(encoding), _) => {
                    self.buf.push(byte.decoded())?;
                    if self.buf.len() == Header::read_size(encoding) {
                        let result = decode_header(encoding, &self.buf, crc);
                        self.buf.clear();
                        self.state = HeaderState::Seeking;
                        if self.resyncing && result.is_err() {
                            continue;
                        }
                        self.resyncing = false;
                        return result.map(Some);
                    }
                }
                (_, WireByte::Plain(ZPAD)) => self.state = HeaderState::Padded,
                (HeaderState::Padded, WireByte::Escaped(code)) => {
                    self.state = HeaderState::Seeking;
                    match Encoding::try_from(code) {
                        Ok(encoding) => self.state = HeaderState::Data(encoding),
                        Err(_) if self.resyncing => {}
                        Err(err) => return Err(err),
                    }
                }
                _ => self.state = HeaderState::Seeking,
            }
        }
        Ok(None)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct RxCrc {
    expected: Checksum,
    buf: [u8; 4],
    bytes_read: u8,
}

impl RxCrc {
    pub(crate) fn new(expected: Checksum) -> Self {
        Self {
            expected,
            buf: [0; 4],
            bytes_read: 0,
        }
    }

    pub(crate) fn read_and_verify(
        &mut self,
        decoder: &mut Decoder,
        input: &mut &[u8],
    ) -> Result<Option<()>, Error> {
        let len = self.expected.as_bytes().len();
        while usize::from(self.bytes_read) < len {
            let Some(byte) = decoder.read_byte(input) else {
                return Ok(None);
            };
            self.buf[usize::from(self.bytes_read)] = byte.decoded();
            self.bytes_read += 1;
        }
        self.expected.verify(&self.buf[..len])?;
        Ok(Some(()))
    }
}

fn decode_header(encoding: Encoding, data: &[u8], crc: &mut impl Crc) -> Result<Header, Error> {
    if data.len() != Header::read_size(encoding) {
        return Err(Error::MalformedHeader);
    }
    let mut decoded = [0; HEADER_SIZE / 2];
    let bytes = if encoding == Encoding::ZHEX {
        hex::decode_to_slice(data, &mut decoded).map_err(|_| Error::MalformedHeader)?;
        &decoded[..]
    } else {
        data
    };
    let (payload, crc_bytes) = bytes.split_at(HEADER_PAYLOAD_SIZE);
    Checksum::compute(crc, encoding, payload, None).verify(crc_bytes)?;
    let frame = Frame::try_from(payload[0])?;
    let flags = payload[1..]
        .try_into()
        .map_err(|_| Error::MalformedHeader)?;
    Ok(Header::new(encoding, frame, flags))
}

pub(crate) fn write_subpacket<const N: usize>(
    out: &mut Buffer<N>,
    crc: &mut impl Crc,
    encoding: Encoding,
    kind: SubpacketType,
    data: &[u8],
    escape_control: bool,
) -> Result<(), Error> {
    let kind = kind as u8;
    write_slice_escaped(out, data, escape_control)?;
    out.extend_from_slice(&[ZDLE, kind])?;
    let checksum = Checksum::compute(crc, encoding, data, Some(kind));
    write_slice_escaped(out, checksum.as_bytes(), escape_control)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_zbin32_header() {
        let data = [
            Frame::ZRINIT as u8,
            0x0a,
            0x0b,
            0x0c,
            0x0d,
            0x99,
            0xe2,
            0xae,
            0x4a,
        ];
        let header = decode_header(Encoding::ZBIN32, &data, &mut crate::SoftwareCrc).unwrap();

        assert_eq!(header.encoding(), Encoding::ZBIN32);
        assert_eq!(header.frame(), Frame::ZRINIT);
        assert_eq!(header.count(), u32::from_le_bytes([0x0a, 0x0b, 0x0c, 0x0d]));
    }

    #[test]
    fn decode_zbin32_bad_crc() {
        let data = [Frame::ZRINIT as u8, 0x0a, 0x0b, 0x0c, 0x0d, 0, 0, 0, 0];

        assert!(matches!(
            decode_header(Encoding::ZBIN32, &data, &mut crate::SoftwareCrc),
            Err(Error::UnexpectedCrc32)
        ));
    }
}

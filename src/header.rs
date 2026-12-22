// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (c) 2017-2020 Alexey Arbuzov
// Copyright (c) 2023-2025 Jarkko Sakkinen

//! Frame headers and their encoding.

use crate::buffer::Buffer;
use crate::crc::{Checksum, Crc};
use crate::error::Error;
use crate::zdle;
use crate::{XON, ZDLE, ZPAD};
use bitflags::bitflags;

/// Frame type and four flag bytes.
pub(crate) const HEADER_PAYLOAD_SIZE: usize = 5;
/// The longest unescaped header is a hexadecimal CRC-16 header.
pub(crate) const HEADER_SIZE: usize = Header::read_size(Encoding::ZHEX);

pub(crate) const ZACK_HEADER: Header = Header::new(Encoding::ZHEX, Frame::ZACK, [0; 4]);
pub(crate) const ZFIN_HEADER: Header = Header::new(Encoding::ZHEX, Frame::ZFIN, [0; 4]);
pub(crate) const ZNAK_HEADER: Header = Header::new(Encoding::ZHEX, Frame::ZNAK, [0; 4]);
pub(crate) const ZRPOS_HEADER: Header = Header::new(Encoding::ZHEX, Frame::ZRPOS, [0; 4]);
pub(crate) const ZRQINIT_HEADER: Header = Header::new(Encoding::ZHEX, Frame::ZRQINIT, [0; 4]);

/// The header that starts a frame. Subpackets can follow it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Header {
    encoding: Encoding,
    frame: Frame,
    flags: [u8; 4],
}

impl Header {
    #[must_use]
    pub const fn new(encoding: Encoding, frame: Frame, flags: [u8; 4]) -> Self {
        Self {
            encoding,
            frame,
            flags,
        }
    }

    #[must_use]
    pub const fn encoding(self) -> Encoding {
        self.encoding
    }

    #[must_use]
    pub const fn frame(self) -> Frame {
        self.frame
    }

    /// Returns the flags as a little-endian number, such as a file offset.
    #[must_use]
    pub const fn count(self) -> u32 {
        u32::from_le_bytes(self.flags)
    }

    pub(crate) fn write<const N: usize>(
        self,
        out: &mut Buffer<N>,
        crc: &mut impl Crc,
        escape_control: bool,
    ) -> Result<(), Error> {
        let [a, b, c, d] = self.flags;
        let payload = [self.frame as u8, a, b, c, d];
        let checksum = Checksum::compute(crc, self.encoding, &payload, None);
        if self.encoding == Encoding::ZHEX {
            out.extend_from_slice(&[ZPAD, ZPAD, ZDLE, self.encoding as u8])?;
            let mut digits = [0; HEADER_SIZE];
            let (body, check) = digits.split_at_mut(2 * HEADER_PAYLOAD_SIZE);
            hex::encode_to_slice(payload, body).map_err(|_| Error::OutOfMemory)?;
            hex::encode_to_slice(checksum.as_bytes(), check).map_err(|_| Error::OutOfMemory)?;
            out.extend_from_slice(&digits)?;
            out.extend_from_slice(b"\r\n")?;
            if !matches!(self.frame, Frame::ZACK | Frame::ZFIN) {
                out.push(XON)?;
            }
            Ok(())
        } else {
            out.extend_from_slice(&[ZPAD, ZDLE, self.encoding as u8])?;
            write_slice_escaped(out, &payload, escape_control)?;
            write_slice_escaped(out, checksum.as_bytes(), escape_control)
        }
    }

    pub(crate) fn zrinit(buffer_len: u16, overlapped_io: bool) -> Self {
        let mut caps = Zrinit::CANFDX | Zrinit::CANFC32;
        caps.set(Zrinit::CANOVIO, overlapped_io);
        let [lo, hi] = buffer_len.to_le_bytes();
        Self::new(Encoding::ZHEX, Frame::ZRINIT, [lo, hi, 0, caps.bits()])
    }

    pub(crate) fn receiver_caps(self) -> (u16, Zrinit) {
        let [lo, hi, _, caps] = self.flags;
        (u16::from_le_bytes([lo, hi]), Zrinit::from_bits_retain(caps))
    }

    /// Returns the header with `count` as its flags. See [`Header::count`].
    #[must_use]
    pub const fn with_count(self, count: u32) -> Self {
        Header::new(self.encoding, self.frame, count.to_le_bytes())
    }

    /// Returns the length of the payload and checksum after the encoding
    /// byte, once unescaped.
    pub(crate) const fn read_size(encoding: Encoding) -> usize {
        match encoding {
            Encoding::ZBIN => HEADER_PAYLOAD_SIZE + 2,
            Encoding::ZBIN32 => HEADER_PAYLOAD_SIZE + 4,
            Encoding::ZHEX => (HEADER_PAYLOAD_SIZE + 2) * 2,
        }
    }
}

/// Header encoding: binary with CRC-16 or CRC-32, or hexadecimal with
/// CRC-16.
#[repr(u8)]
#[allow(clippy::upper_case_acronyms)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Encoding {
    ZBIN = 0x41,
    ZHEX = 0x42,
    ZBIN32 = 0x43,
}

impl TryFrom<u8> for Encoding {
    type Error = Error;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            0x41 => Ok(Encoding::ZBIN),
            0x42 => Ok(Encoding::ZHEX),
            0x43 => Ok(Encoding::ZBIN32),
            _ => Err(Error::MalformedEncoding(value)),
        }
    }
}

#[repr(u8)]
#[allow(clippy::upper_case_acronyms)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Frame {
    /// Sender requests `ZRINIT`.
    ZRQINIT = 0,
    /// Receiver capabilities and buffer length.
    ZRINIT = 1,
    /// Sender options, followed by a subpacket.
    ZSINIT = 2,
    /// Acknowledges `ZSINIT` or a subpacket.
    ZACK = 3,
    /// File offer, followed by a subpacket.
    ZFILE = 4,
    /// Receiver declines the offer.
    ZSKIP = 5,
    /// The last header was corrupt.
    ZNAK = 6,
    /// Abort the batch.
    ZABORT = 7,
    /// End the session.
    ZFIN = 8,
    /// Receiver requests data from an offset.
    ZRPOS = 9,
    /// File data from an offset, in the subpackets that follow.
    ZDATA = 10,
    /// End of the file at an offset.
    ZEOF = 11,
    /// Fatal I/O error.
    ZFERR = 12,
    /// File CRC request or response.
    ZCRC = 13,
    /// Receiver's challenge.
    ZCHALLENGE = 14,
    /// Command completed.
    ZCOMPL = 15,
    /// The peer sent five CAN bytes.
    ZCAN = 16,
    /// Request for free storage space.
    ZFREECNT = 17,
    /// Command for the receiver to run.
    ZCOMMAND = 18,
    /// Text for standard error, in the subpacket that follows.
    ZSTDERR = 19,
}

impl TryFrom<u8> for Frame {
    type Error = Error;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            0 => Ok(Frame::ZRQINIT),
            1 => Ok(Frame::ZRINIT),
            2 => Ok(Frame::ZSINIT),
            3 => Ok(Frame::ZACK),
            4 => Ok(Frame::ZFILE),
            5 => Ok(Frame::ZSKIP),
            6 => Ok(Frame::ZNAK),
            7 => Ok(Frame::ZABORT),
            8 => Ok(Frame::ZFIN),
            9 => Ok(Frame::ZRPOS),
            10 => Ok(Frame::ZDATA),
            11 => Ok(Frame::ZEOF),
            12 => Ok(Frame::ZFERR),
            13 => Ok(Frame::ZCRC),
            14 => Ok(Frame::ZCHALLENGE),
            15 => Ok(Frame::ZCOMPL),
            16 => Ok(Frame::ZCAN),
            17 => Ok(Frame::ZFREECNT),
            18 => Ok(Frame::ZCOMMAND),
            19 => Ok(Frame::ZSTDERR),
            _ => Err(Error::MalformedFrame(value)),
        }
    }
}

bitflags! {
    /// `ZRINIT` capability flags.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
    pub struct Zrinit: u8 {
        /// Full duplex.
        const CANFDX = 0x01;
        /// Receives data while writing to storage.
        const CANOVIO = 0x02;
        /// Sends a break signal.
        const CANBRK = 0x04;
        /// Decrypts.
        const CANCRY = 0x08;
        /// Decompresses.
        const CANLZW = 0x10;
        /// Supports CRC-32.
        const CANFC32 = 0x20;
        /// Requires escaped control characters.
        const ESCCTL = 0x40;
        /// Requires escaped bytes with the eighth bit set.
        const ESC8 = 0x80;
    }
}

pub(crate) fn write_slice_escaped<const N: usize>(
    out: &mut Buffer<N>,
    bytes: &[u8],
    escape_control: bool,
) -> Result<(), Error> {
    for &byte in bytes {
        let escaped = if escape_control && byte & 0x60 == 0 {
            byte ^ 0x40
        } else {
            zdle::ZDLE_TABLE[usize::from(byte)]
        };
        if escaped != byte {
            out.push(ZDLE)?;
        }
        out.push(escaped)?;
    }
    Ok(())
}

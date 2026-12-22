// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (c) 2017-2020 Alexey Arbuzov
// Copyright (c) 2023-2026 Jarkko Sakkinen

//! Encoding and parsing of `ZFILE` offers.

use crate::api::FileInfo;
use crate::buffer::Buffer;
use crate::crc::Crc;
use crate::error::Error;
use crate::header::{Encoding, Frame, Header};
use crate::wire::{SubpacketType, write_subpacket};
use core::fmt::Write as _;

const NAME_CAP: usize = 256;
// The name, two NULs, a decimal size and two octal fields with spaces.
pub(crate) type Metadata = Buffer<{ NAME_CAP + 2 + 10 + 2 * 12 }>;

fn parse_unsigned(bytes: &[u8], radix: u32) -> Option<u32> {
    let digits = core::str::from_utf8(bytes).ok()?;
    if digits.starts_with('+') {
        return None;
    }
    u32::from_str_radix(digits, radix).ok()
}

pub(crate) fn parse_octal(bytes: &[u8]) -> Option<u32> {
    parse_unsigned(bytes, 8)
}

pub(crate) fn parse_file_size(bytes: &[u8]) -> Result<u32, Error> {
    if bytes.is_empty() {
        return Ok(0);
    }
    parse_unsigned(bytes, 10).ok_or(Error::MalformedFileSize)
}

/// Encodes `info` as a `ZFILE` subpacket payload and returns the file size.
pub(crate) fn encode_metadata(buf: &mut Metadata, info: FileInfo<'_>) -> Result<u32, Error> {
    let size = info.size.ok_or(Error::UnsupportedFeature)?.get();
    if info.name.is_empty() || info.name.len() > NAME_CAP || info.name.contains(&0) {
        return Err(Error::MalformedFileName);
    }
    buf.clear();
    buf.extend_from_slice(info.name)?;
    write!(buf, "\0{size}").map_err(|_| Error::OutOfMemory)?;
    if info.modified.is_some() || info.mode.is_some() {
        // The mode follows the modification time, so zero fills a missing
        // time.
        write!(buf, " {:o}", info.modified.unwrap_or(0)).map_err(|_| Error::OutOfMemory)?;
    }
    if let Some(mode) = info.mode {
        write!(buf, " {mode:o}").map_err(|_| Error::OutOfMemory)?;
    }
    buf.push(0)?;
    Ok(size)
}

pub(crate) fn write_zfile<const N: usize>(
    out: &mut Buffer<N>,
    crc: &mut impl Crc,
    encoding: Encoding,
    metadata: &[u8],
    escape_control: bool,
) -> Result<(), Error> {
    Header::new(encoding, Frame::ZFILE, [0; 4]).write(out, crc, escape_control)?;
    write_subpacket(
        out,
        crc,
        encoding,
        SubpacketType::ZCRCW,
        metadata,
        escape_control,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_octal_fields() {
        assert_eq!(parse_octal(b"100644"), Some(0o100_644));
        assert_eq!(parse_octal(b"0"), Some(0));
        assert_eq!(parse_octal(b""), None);
        assert_eq!(parse_octal(b"8"), None);
        assert_eq!(parse_octal(b"37777777777777"), None);
    }

    #[test]
    fn parse_empty_file_size_as_zero() {
        assert_eq!(parse_file_size(b""), Ok(0));
    }

    #[test]
    fn reject_bad_file_size() {
        assert_eq!(parse_file_size(b"12x"), Err(Error::MalformedFileSize));
    }
}

// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (c) 2023-2025 Jarkko Sakkinen

/// Errors from [`Sender`](crate::Sender) and [`Receiver`](crate::Receiver).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "std", derive(thiserror::Error))]
pub enum Error {
    /// A header has an unknown encoding byte.
    #[cfg_attr(feature = "std", error("malformed encoding type: {0:#02x}"))]
    MalformedEncoding(u8),
    /// An offer has an invalid size, or the receiver requested an offset
    /// beyond the end of the file.
    #[cfg_attr(feature = "std", error("malformed file size"))]
    MalformedFileSize,
    /// A file name is empty, unterminated, contains NUL or is longer than 256
    /// bytes.
    #[cfg_attr(feature = "std", error("malformed filename"))]
    MalformedFileName,
    /// A header has an unknown frame type.
    #[cfg_attr(feature = "std", error("malformed frame type: {0:#02x}"))]
    MalformedFrame(u8),
    /// A header has an invalid length or hexadecimal digits.
    #[cfg_attr(feature = "std", error("malformed header"))]
    MalformedHeader,
    /// A subpacket has an unknown terminator.
    #[cfg_attr(feature = "std", error("malformed packet type: {0:#02x}"))]
    MalformedPacket(u8),
    /// The call is invalid in the current state of the session.
    #[cfg_attr(feature = "std", error("invalid state"))]
    InvalidState,
    /// Output is pending. Write it and retry.
    #[cfg_attr(feature = "std", error("backpressure"))]
    Backpressure,
    /// A buffer or a 32-bit file position overflowed.
    #[cfg_attr(feature = "std", error("out of memory"))]
    OutOfMemory,
    /// A CRC-16 does not match the data.
    #[cfg_attr(feature = "std", error("unexpected CRC-16"))]
    UnexpectedCrc16,
    /// A CRC-32 does not match the data.
    #[cfg_attr(feature = "std", error("unexpected CRC-32"))]
    UnexpectedCrc32,
    /// The file data is empty or longer than requested.
    #[cfg_attr(feature = "std", error("unexpected EOF"))]
    UnexpectedEof,
    /// The offer has no file size.
    #[cfg_attr(feature = "std", error("unsupported feature"))]
    UnsupportedFeature,
}

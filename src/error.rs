// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (c) 2023-2025 Jarkko Sakkinen

/// Protocol, storage-capacity and caller sequencing errors.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "std", derive(thiserror::Error))]
pub enum Error {
    /// Unknown header encoding byte.
    #[cfg_attr(feature = "std", error("malformed encoding type: {0:#02x}"))]
    MalformedEncoding(u8),
    /// Invalid decimal size or a requested position beyond the file.
    #[cfg_attr(feature = "std", error("malformed file size"))]
    MalformedFileSize,
    /// Empty, unterminated or invalid filename.
    #[cfg_attr(feature = "std", error("malformed filename"))]
    MalformedFileName,
    /// Unknown frame type byte.
    #[cfg_attr(feature = "std", error("malformed frame type: {0:#02x}"))]
    MalformedFrame(u8),
    /// Invalid header length or contents.
    #[cfg_attr(feature = "std", error("malformed header"))]
    MalformedHeader,
    /// Unknown subpacket terminator.
    #[cfg_attr(feature = "std", error("malformed packet type: {0:#02x}"))]
    MalformedPacket(u8),
    /// The current session phase rejects this operation.
    #[cfg_attr(feature = "std", error("invalid state"))]
    InvalidState,
    /// Drain pending output before retrying.
    #[cfg_attr(feature = "std", error("backpressure"))]
    Backpressure,
    /// A fixed buffer or a 32-bit file position reached its limit.
    #[cfg_attr(feature = "std", error("out of memory"))]
    OutOfMemory,
    /// The received CRC-16 differs from the computed checksum.
    #[cfg_attr(feature = "std", error("unexpected CRC-16"))]
    UnexpectedCrc16,
    /// The received CRC-32 differs from the computed checksum.
    #[cfg_attr(feature = "std", error("unexpected CRC-32"))]
    UnexpectedCrc32,
    /// The submitted file chunk is empty or exceeds the requested length.
    #[cfg_attr(feature = "std", error("unexpected EOF"))]
    UnexpectedEof,
    /// The requested operation requires an unsupported protocol feature.
    #[cfg_attr(feature = "std", error("unsupported feature"))]
    UnsupportedFeature,
}

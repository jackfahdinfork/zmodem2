// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (c) 2023-2025 Jarkko Sakkinen

//! Output shared by the sender and receiver.

use crate::buffer::Buffer;
use crate::header::Header;
use crate::{Crc, Error};

/// One encoded frame, retained until the caller has written all of it.
pub(crate) struct Output<const N: usize> {
    buf: Buffer<N>,
    offset: usize,
}

impl<const N: usize> Output<N> {
    pub(crate) const fn new() -> Self {
        Self {
            buf: Buffer::new(),
            offset: 0,
        }
    }

    pub(crate) fn pending(&self) -> &[u8] {
        &self.buf[self.offset..]
    }

    pub(crate) fn consume(&mut self, n: usize) {
        if n >= self.pending().len() {
            self.buf.clear();
            self.offset = 0;
        } else {
            self.offset += n;
        }
    }

    pub(crate) fn replace<const M: usize>(&mut self, bytes: &[u8; M]) {
        self.buf.replace(bytes);
        self.offset = 0;
    }

    pub(crate) fn header(&mut self, header: Header, crc: &mut impl Crc) -> Result<(), Error> {
        self.queue(|buf| header.write(buf, crc))
    }

    /// Never expose a partially encoded frame to the caller.
    pub(crate) fn queue(
        &mut self,
        encode: impl FnOnce(&mut Buffer<N>) -> Result<(), Error>,
    ) -> Result<(), Error> {
        if !self.buf.is_empty() {
            return Err(Error::Backpressure);
        }
        encode(&mut self.buf).inspect_err(|_| self.buf.clear())
    }
}

/// Read operations.
pub(crate) trait Read {
    /// Reads a single byte from the source. Returns `Ok(None)` if no byte is
    /// available.
    ///
    /// # Errors
    ///
    /// Propagates protocol errors from the source.
    fn read_byte(&mut self) -> Result<Option<u8>, Error>;
}

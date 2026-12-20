// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (c) 2023-2025 Jarkko Sakkinen

use crate::Error;
use core::{fmt, ops::Deref};

/// A byte buffer with `CAP` bytes of inline storage.
pub(crate) struct Buffer<const CAP: usize> {
    bytes: [u8; CAP],
    len: usize,
}

impl<const CAP: usize> Buffer<CAP> {
    pub(crate) const fn new() -> Self {
        Self {
            bytes: [0; CAP],
            len: 0,
        }
    }

    pub(crate) fn clear(&mut self) {
        self.len = 0;
    }

    pub(crate) fn replace<const N: usize>(&mut self, frame: &[u8; N]) {
        const { assert!(N <= CAP) };
        self.bytes[..N].copy_from_slice(frame);
        self.len = N;
    }

    pub(crate) fn push(&mut self, value: u8) -> Result<(), Error> {
        *self.bytes.get_mut(self.len).ok_or(Error::OutOfMemory)? = value;
        self.len += 1;
        Ok(())
    }

    /// Appends all of `slice` or nothing.
    pub(crate) fn extend_from_slice(&mut self, slice: &[u8]) -> Result<(), Error> {
        let dest = self.bytes[self.len..]
            .get_mut(..slice.len())
            .ok_or(Error::OutOfMemory)?;
        dest.copy_from_slice(slice);
        self.len += slice.len();
        Ok(())
    }
}

impl<const CAP: usize> fmt::Write for Buffer<CAP> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        self.extend_from_slice(s.as_bytes()).map_err(|_| fmt::Error)
    }
}

impl<const CAP: usize> Deref for Buffer<CAP> {
    type Target = [u8];

    fn deref(&self) -> &Self::Target {
        &self.bytes[..self.len]
    }
}

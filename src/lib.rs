// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (c) 2017-2020 Alexey Arbuzov
// Copyright (c) 2023-2026 Jarkko Sakkinen

//! ZMODEM file transfer over a byte stream supplied by the caller.
//!
//! [`Sender`] and [`Receiver`] are state machines with inline buffers. They do
//! no I/O and keep no time. Without the default `std` feature, the crate needs
//! only `core`.
//!
//! Call `poll` and perform the returned [`Action`] until
//! [`Event::SessionCompleted`] or [`Event::Aborted`]. On [`Action::Idle`],
//! pass the next transport input to `submit_wire`, which returns the number
//! of bytes consumed, and keep the rest for the next call. If the peer stays
//! silent, call `timeout`.
//!
//! # Example
//!
//! Transfer a file between a sender and a receiver connected in memory:
//!
//! ```
//! use zmodem2::{Action, Error, Event, FileInfo, Position, Receiver, Sender};
//!
//! # fn main() -> Result<(), Error> {
//! let input = b"ZMODEM\x18\x00";
//! let mut output = Vec::new();
//! let mut tx = Sender::new()?;
//! let mut rx = Receiver::new()?;
//! let size = Position::new(input.len() as u32);
//! tx.start_file(FileInfo::new(b"sample.bin", Some(size)))?;
//! tx.finish()?;
//! let (mut to_tx, mut to_rx) = (Vec::new(), Vec::new());
//! let (mut tx_done, mut rx_done) = (false, false);
//! loop {
//!     let mut tx_progress = true;
//!     match tx.poll() {
//!         Action::WriteWire(bytes) => {
//!             to_rx.extend_from_slice(bytes);
//!             let n = bytes.len();
//!             tx.wire_written(n);
//!         }
//!         Action::ReadFile { offset, max_len } => {
//!             let start = offset.get() as usize;
//!             tx.submit_file(&input[start..start + max_len])?;
//!         }
//!         Action::Event(Event::FileCompleted) => {}
//!         Action::Event(Event::SessionCompleted) => tx_done = true,
//!         Action::Idle => {
//!             let n = tx.submit_wire(&to_tx)?;
//!             to_tx.drain(..n);
//!             tx_progress = n > 0;
//!         }
//!         action => panic!("sender: {action:?}"),
//!     }
//!     match rx.poll() {
//!         Action::WriteWire(bytes) => {
//!             to_tx.extend_from_slice(bytes);
//!             let n = bytes.len();
//!             rx.wire_written(n);
//!         }
//!         Action::WriteFile(bytes) => {
//!             output.extend_from_slice(bytes);
//!             let n = bytes.len();
//!             rx.file_written(n)?;
//!         }
//!         Action::Event(Event::FileStarted(info)) => assert_eq!(info.size, Some(size)),
//!         Action::Event(Event::FileCompleted) => assert_eq!(output, input),
//!         Action::Event(Event::SessionCompleted) => rx_done = true,
//!         Action::Idle => {
//!             let n = rx.submit_wire(&to_rx)?;
//!             to_rx.drain(..n);
//!             if !tx_progress && n == 0 {
//!                 break;
//!             }
//!         }
//!         action => panic!("receiver: {action:?}"),
//!     }
//! }
//! assert!(tx_done && rx_done);
//! assert!(to_rx.is_empty());
//! assert_eq!(output, input);
//! # Ok(())
//! # }
//! ```

#![deny(clippy::all)]
#![deny(clippy::pedantic)]
#![allow(clippy::result_large_err)]
#![cfg_attr(not(feature = "std"), no_std)]

mod api;
mod buffer;
mod crc;
mod error;
mod file;
mod header;
mod io;
mod receiver;
mod sender;
mod session;
#[cfg(test)]
mod tests;
mod wire;
mod zdle;

pub use api::*;
pub use crc::{Crc, SoftwareCrc};
pub use error::*;
pub use receiver::Receiver;
pub use sender::Sender;
pub use wire::SUBPACKET_MAX_SIZE;

pub(crate) const ZPAD: u8 = b'*';
pub(crate) const ZDLE: u8 = 0x18;
pub(crate) const XON: u8 = 0x11;

/// Ten CAN bytes, which cancel the session at the peer, followed by ten
/// backspaces, which erase them from a terminal. lrzsz sends the same bytes.
pub(crate) const ABORT_SEQUENCE: [u8; 20] = [
    ZDLE, ZDLE, ZDLE, ZDLE, ZDLE, ZDLE, ZDLE, ZDLE, ZDLE, ZDLE, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08,
    0x08, 0x08, 0x08, 0x08,
];

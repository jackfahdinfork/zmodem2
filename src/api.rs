// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (c) 2026 Jarkko Sakkinen

//! Types exchanged between the caller and the state machines.

/// Byte offset within a file. ZMODEM limits offsets to 32 bits.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct Position(u32);

impl Position {
    /// Start of a file.
    pub const ZERO: Self = Self(0);

    /// Creates a position at `offset`.
    #[must_use]
    pub const fn new(offset: u32) -> Self {
        Self(offset)
    }

    /// Returns the byte offset.
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }

    pub(crate) fn advance(self, len: usize) -> Result<Self, crate::Error> {
        let len = u32::try_from(len).map_err(|_| crate::Error::OutOfMemory)?;
        self.0
            .checked_add(len)
            .map(Self)
            .ok_or(crate::Error::OutOfMemory)
    }
}

impl From<u32> for Position {
    fn from(offset: u32) -> Self {
        Self::new(offset)
    }
}

impl From<Position> for u32 {
    fn from(position: Position) -> Self {
        position.get()
    }
}

/// File metadata in a `ZFILE` offer.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct FileInfo<'a> {
    /// Name as sent, without the terminating NUL. A received name can contain
    /// directory components.
    pub name: &'a [u8],
    /// Size in bytes. [`Sender::start_file`](crate::Sender::start_file)
    /// requires it.
    pub size: Option<Position>,
    /// Modification time in seconds since the Unix epoch. A received zero
    /// becomes `None`.
    pub modified: Option<u32>,
    /// Unix file type and permissions, such as `0o100_644`. A received zero
    /// becomes `None`.
    pub mode: Option<u32>,
}

impl<'a> FileInfo<'a> {
    /// Creates metadata without a modification time or mode.
    #[must_use]
    pub const fn new(name: &'a [u8], size: Option<Position>) -> Self {
        Self {
            name,
            size,
            modified: None,
            mode: None,
        }
    }

    /// Sets the modification time in seconds since the Unix epoch.
    #[must_use]
    pub const fn with_modified(mut self, modified: u32) -> Self {
        self.modified = Some(modified);
        self
    }

    /// Sets the Unix file type and permissions.
    #[must_use]
    pub const fn with_mode(mut self, mode: u32) -> Self {
        self.mode = Some(mode);
        self
    }
}

/// Work for the caller, returned by [`Sender::poll`](crate::Sender::poll)
/// and [`Receiver::poll`](crate::Receiver::poll).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Action<'a> {
    /// Write a prefix of the bytes to the transport and pass its length to
    /// `wire_written`.
    WriteWire(&'a [u8]),
    /// Read up to `max_len` bytes of the file at `offset` and pass them to
    /// [`Sender::submit_file`](crate::Sender::submit_file).
    ReadFile { offset: Position, max_len: usize },
    /// Append a prefix of the bytes to the file and pass its length to
    /// [`Receiver::file_written`](crate::Receiver::file_written).
    WriteFile(&'a [u8]),
    /// A file or the session changed state.
    Event(Event<'a>),
    /// Pass transport input to `submit_wire`, or call `timeout` if the peer
    /// has been silent too long.
    Idle,
}

/// A state change reported through [`Action::Event`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Event<'a> {
    /// The receiver got an offer. Unless manual acceptance is enabled with
    /// [`Receiver::set_manual_file_accept`], it has accepted the file from
    /// offset zero.
    ///
    /// [`Receiver::set_manual_file_accept`]:
    ///     crate::Receiver::set_manual_file_accept
    FileStarted(FileInfo<'a>),
    /// The file ended. The receiver reports it when all data has arrived, and
    /// the sender when the receiver has acknowledged the end or skipped the
    /// file. Use [`Sender::last_file_skipped`](crate::Sender::last_file_skipped)
    /// to distinguish the two.
    FileCompleted,
    /// The session ended normally. The sender reports it after `poll` has
    /// returned the final `OO`. The receiver normally waits for that pair;
    /// see [`Receiver::set_external_finish`](crate::Receiver::set_external_finish)
    /// for transports that handle it themselves.
    SessionCompleted,
    /// The peer or the caller cancelled the session. The cancel sequence
    /// queued by `abort` precedes this event.
    Aborted,
}

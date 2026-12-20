// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (c) 2017-2020 Alexey Arbuzov
// Copyright (c) 2023-2026 Jarkko Sakkinen

//! States and pending events of the sender and the receiver.

use crate::Position;
use crate::header::Encoding;
use crate::wire::{RxCrc, SubpacketType};

/// File data to request from the caller.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct FileRequest {
    pub offset: Position,
    pub packets_left: usize,
    pub needs_header: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum SenderEvent {
    FileComplete,
    SessionComplete,
    Aborted,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum ReceiverEvent {
    FileStart {
        name_len: usize,
        size: Option<crate::Position>,
        modified: Option<u32>,
        mode: Option<u32>,
    },
    FileComplete,
    SessionComplete,
    Aborted,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Payload {
    SenderInit,
    Metadata,
    Data,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum SubpacketPhase {
    /// Skipping the CR, LF and XON between a hexadecimal header and its
    /// subpacket.
    SkipTrailer,
    Reading,
    Crc(SubpacketType, RxCrc),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum SenderPhase {
    WaitReceiverInit,
    ReadyForFile,
    WaitFilePos,
    NeedFileData(FileRequest),
    WaitFileAck(Position),
    WaitFileDone,
    WaitFinish,
    Done,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum ReceiverPhase {
    SessionBegin,
    FileBegin,
    FileAcceptPending,
    FileWaitingSubpacket,
    Subpacket {
        payload: Payload,
        encoding: Encoding,
        phase: SubpacketPhase,
    },
    Writing {
        packet: SubpacketType,
        encoding: Encoding,
        offset: usize,
    },
    WaitOverAndOut {
        first_o: bool,
    },
    SessionEnd,
}

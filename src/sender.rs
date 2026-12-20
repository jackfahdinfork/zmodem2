// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (c) 2017-2020 Alexey Arbuzov
// Copyright (c) 2023-2026 Jarkko Sakkinen

//! ZMODEM sender state machine.

use crate::ABORT_SEQUENCE;
use crate::api::{Action, Event, FileInfo, Position};
use crate::crc::{Crc, SoftwareCrc};
use crate::error::Error;
use crate::file::{Metadata, encode_metadata, write_zfile};
use crate::header::{
    Encoding, Frame, Header, ZDATA_HEADER, ZEOF_HEADER, ZFIN_HEADER, ZNAK_HEADER, ZRQINIT_HEADER,
    Zrinit,
};
use crate::io::Output;
use crate::session::{FileRequest, SenderEvent, SenderPhase};
use crate::wire::{
    Decoder, SUBPACKET_MAX_SIZE, SUBPACKET_PER_ACK, SubpacketType, WIRE_BUF_SIZE, write_subpacket,
};
use core::cmp::min;

/// ZMODEM sender state machine.
pub struct Sender<C = SoftwareCrc> {
    crc: C,
    state: SenderPhase,
    metadata: Metadata,
    file_size: u32,
    max_subpacket_size: usize,
    max_subpackets_per_ack: usize,
    outgoing: Output<WIRE_BUF_SIZE>,
    decoder: Decoder,
    pending_event: Option<SenderEvent>,
    pending_finish: bool,
    streaming_window: usize,
    streaming_window_enabled: bool,
}

impl Sender {
    /// Create a new sender instance.
    ///
    /// # Errors
    ///
    /// * [`OutOfMemory`](crate::Error::OutOfMemory) when the outgoing buffer cannot hold the handshake
    pub fn new() -> Result<Self, Error> {
        Self::with_crc(SoftwareCrc)
    }
}

impl<C: Crc> Sender<C> {
    /// Create a sender using `crc` for all headers and subpackets.
    ///
    /// # Errors
    ///
    /// Returns [`Error::OutOfMemory`] if the handshake does not fit.
    pub fn with_crc(crc: C) -> Result<Self, Error> {
        let mut sender = Self {
            crc,
            state: SenderPhase::WaitReceiverInit,
            metadata: Metadata::new(),
            file_size: 0,
            max_subpacket_size: SUBPACKET_MAX_SIZE,
            max_subpackets_per_ack: SUBPACKET_PER_ACK,
            outgoing: Output::new(),
            decoder: Decoder::new(),
            pending_event: None,
            pending_finish: false,
            streaming_window: SUBPACKET_PER_ACK,
            streaming_window_enabled: false,
        };
        sender.queue_header(ZRQINIT_HEADER)?;
        Ok(sender)
    }

    /// Set the number of subpackets per acknowledgement for a receiver
    /// advertising `CANOVIO` and a zero buffer length. The default is ten.
    /// A window of one waits after each subpacket. `usize::MAX` streams
    /// through the end of the file. Bounded receivers set their own limit.
    pub fn set_streaming_window(&mut self, subpackets: usize) {
        self.streaming_window = subpackets.max(1);
        if self.streaming_window_enabled {
            self.max_subpackets_per_ack = self.streaming_window;
        }
    }

    /// Offer a file before the handshake or after [`Event::FileCompleted`].
    /// The sender copies the metadata and requests file data by offset.
    ///
    /// # Errors
    ///
    /// * [`UnsupportedFeature`](crate::Error::UnsupportedFeature) when the size is unknown
    /// * [`Error::MalformedFileName`] for an empty name, an embedded NUL or a name over 256 bytes
    /// * [`Backpressure`](crate::Error::Backpressure) when outgoing bytes are still pending
    /// * [`InvalidState`](crate::Error::InvalidState) when a transfer is already in progress
    pub fn start_file(&mut self, info: FileInfo) -> Result<(), Error> {
        if self.pending_finish
            || !self.metadata.is_empty()
            || !matches!(
                self.state,
                SenderPhase::WaitReceiverInit | SenderPhase::ReadyForFile
            )
        {
            return Err(Error::InvalidState);
        }
        if self.state == SenderPhase::ReadyForFile && !self.outgoing.pending().is_empty() {
            return Err(Error::Backpressure);
        }
        self.file_size = encode_metadata(&mut self.metadata, info)?;
        if self.state == SenderPhase::ReadyForFile {
            self.queue_zfile()?;
            self.state = SenderPhase::WaitFilePos;
        }
        Ok(())
    }

    /// Requests to finish the session after the current file completes.
    ///
    /// # Errors
    ///
    /// * [`Backpressure`](crate::Error::Backpressure) when outgoing bytes are still pending
    pub fn finish(&mut self) -> Result<(), Error> {
        if self.state == SenderPhase::ReadyForFile {
            self.queue_header(ZFIN_HEADER)?;
            self.state = SenderPhase::WaitFinish;
        }
        self.pending_finish = true;
        Ok(())
    }

    /// Provides a chunk of file data for the current [`Action::ReadFile`] request.
    ///
    /// # Errors
    ///
    /// * [`InvalidState`](crate::Error::InvalidState) when no read request is pending
    /// * [`UnexpectedEof`](crate::Error::UnexpectedEof) when the chunk is empty or too large
    /// * [`Backpressure`](crate::Error::Backpressure) when outgoing bytes are still pending
    pub fn submit_file(&mut self, data: &[u8]) -> Result<(), Error> {
        let SenderPhase::NeedFileData(request) = self.state else {
            return Err(Error::InvalidState);
        };
        if data.is_empty() || data.len() > request.len {
            return Err(Error::UnexpectedEof);
        }
        let offset = request.offset;
        let next_offset = offset
            .checked_add(u32::try_from(data.len()).map_err(|_| Error::OutOfMemory)?)
            .ok_or(Error::OutOfMemory)?;
        let remaining_after = self.file_size.saturating_sub(next_offset);
        let max_len = self.request_len(remaining_after);
        let is_last_in_frame =
            request.packets_left <= 1 || data.len() < request.len || remaining_after == 0;
        let kind = if is_last_in_frame {
            SubpacketType::ZCRCW
        } else {
            SubpacketType::ZCRCG
        };

        self.outgoing.queue(|out| {
            if request.needs_header {
                ZDATA_HEADER.with_count(offset).write(out, &mut self.crc)?;
            }
            write_subpacket(out, &mut self.crc, Encoding::ZBIN32, kind, data)
        })?;
        if is_last_in_frame {
            self.state = SenderPhase::WaitFileAck;
        } else {
            self.state = SenderPhase::NeedFileData(FileRequest {
                offset: next_offset,
                len: max_len,
                packets_left: request.packets_left - 1,
                needs_header: false,
            });
        }
        Ok(())
    }

    /// Consumes a prefix of `input` and returns its length. The sender stops
    /// consuming when it has work for `poll`, so keep the rest of `input` for
    /// the next [`Action::Idle`].
    ///
    /// # Errors
    ///
    /// - [`Error::MalformedEncoding`], [`Error::MalformedFrame`],
    ///   [`Error::MalformedHeader`], [`Error::UnexpectedCrc16`] or
    ///   [`Error::UnexpectedCrc32`] for a corrupt header. The sender queues
    ///   `ZNAK`.
    /// - [`Error::MalformedFileSize`] if the receiver requests an offset
    ///   beyond the end of the file.
    pub fn submit_wire(&mut self, input: &[u8]) -> Result<usize, Error> {
        let mut rest = input;
        while self.outgoing.pending().is_empty()
            && self.pending_event.is_none()
            && !matches!(self.state, SenderPhase::Done | SenderPhase::NeedFileData(_))
        {
            match self.decoder.read_header(&mut rest, &mut self.crc) {
                Ok(Some(header)) => self.handle_header(header)?,
                Ok(None) => {
                    if self.decoder.cancelled() {
                        self.on_abort();
                    }
                    break;
                }
                Err(err) => {
                    self.queue_header(ZNAK_HEADER)?;
                    return Err(err);
                }
            }
        }
        Ok(input.len() - rest.len())
    }

    /// Marks the first `n` bytes of the last [`Action::WriteWire`] as
    /// written.
    pub fn wire_written(&mut self, n: usize) {
        self.outgoing.consume(n);
    }

    /// Resends `ZRQINIT` if the receiver has not answered it and no output is
    /// pending. Call it when the receiver has been silent too long.
    ///
    /// # Errors
    ///
    /// Returns [`Error::OutOfMemory`] if `ZRQINIT` does not fit in the output
    /// buffer.
    pub fn timeout(&mut self) -> Result<(), Error> {
        if self.state == SenderPhase::WaitReceiverInit && self.outgoing.pending().is_empty() {
            self.queue_header(ZRQINIT_HEADER)?;
        }
        Ok(())
    }

    /// Cancels the session. The sender drops pending output and queues ten
    /// CAN bytes and ten backspaces, which `poll` returns before
    /// [`Event::Aborted`].
    pub fn abort(&mut self) {
        self.on_abort();
        self.outgoing.replace(&ABORT_SEQUENCE);
    }

    /// Returns the next [`Action`].
    pub fn poll(&mut self) -> Action<'_> {
        let pending = self.outgoing.pending();
        if self.state == SenderPhase::Done && !pending.is_empty() {
            return Action::WriteWire(pending);
        }
        if let Some(event) = self.pending_event.take() {
            return Action::Event(match event {
                SenderEvent::FileComplete => Event::FileCompleted,
                SenderEvent::SessionComplete => Event::SessionCompleted,
                SenderEvent::Aborted => Event::Aborted,
            });
        }

        if !pending.is_empty() {
            return Action::WriteWire(pending);
        }

        if let SenderPhase::NeedFileData(request) = self.state {
            return Action::ReadFile {
                offset: Position::new(request.offset),
                max_len: request.len,
            };
        }

        Action::Idle
    }

    fn queue_header(&mut self, header: Header) -> Result<(), Error> {
        self.outgoing.header(header, &mut self.crc)
    }

    fn queue_zfile(&mut self) -> Result<(), Error> {
        self.outgoing
            .queue(|out| write_zfile(out, &mut self.crc, Encoding::ZBIN32, &self.metadata))
    }

    fn queue_zeof(&mut self, offset: u32) -> Result<(), Error> {
        self.queue_header(ZEOF_HEADER.with_count(offset))
    }

    fn handle_header(&mut self, header: Header) -> Result<(), Error> {
        match header.frame() {
            Frame::ZRINIT => self.on_zrinit(header),
            Frame::ZRPOS | Frame::ZACK => self.on_zrpos(header.count()),
            Frame::ZSKIP
                if matches!(
                    self.state,
                    SenderPhase::WaitFilePos | SenderPhase::WaitFileAck | SenderPhase::WaitFileDone
                ) =>
            {
                self.complete_file()
            }
            Frame::ZABORT | Frame::ZCAN => {
                self.on_abort();
                Ok(())
            }
            Frame::ZFIN if self.state == SenderPhase::WaitFinish => {
                self.outgoing.replace(b"OO");
                self.state = SenderPhase::Done;
                self.pending_event = Some(SenderEvent::SessionComplete);
                Ok(())
            }
            _ => {
                if self.state == SenderPhase::WaitReceiverInit {
                    self.queue_header(ZRQINIT_HEADER)?;
                }
                Ok(())
            }
        }
    }

    fn on_zrinit(&mut self, header: Header) -> Result<(), Error> {
        self.update_receiver_caps(header);
        match self.state {
            SenderPhase::WaitReceiverInit => {
                if self.metadata.is_empty() {
                    self.state = SenderPhase::ReadyForFile;
                    if self.pending_finish {
                        self.finish()?;
                    }
                } else {
                    self.queue_zfile()?;
                    self.state = SenderPhase::WaitFilePos;
                }
            }
            SenderPhase::WaitFileDone => self.complete_file()?,
            _ => {}
        }
        Ok(())
    }

    fn update_receiver_caps(&mut self, header: Header) {
        let flags = header.count().to_le_bytes();
        let rx_buf_size = u16::from_le_bytes([flags[0], flags[1]]) as usize;
        let caps = flags[3];
        let can_ovio = (caps & Zrinit::CANOVIO.bits()) != 0;

        // Receiver can receive and write data simultaneously and sender does
        // not have to cap to its buffer size.
        self.streaming_window_enabled = rx_buf_size == 0 && can_ovio;

        if rx_buf_size == 0 {
            self.max_subpacket_size = SUBPACKET_MAX_SIZE;
            self.max_subpackets_per_ack = if can_ovio { self.streaming_window } else { 1 };
            return;
        }

        self.max_subpacket_size = min(SUBPACKET_MAX_SIZE, rx_buf_size);
        if !can_ovio {
            self.max_subpackets_per_ack = 1;
            return;
        }

        let subpackets = rx_buf_size / self.max_subpacket_size;
        self.max_subpackets_per_ack = if subpackets == 0 { 1 } else { subpackets };
    }

    fn on_zrpos(&mut self, offset: u32) -> Result<(), Error> {
        match self.state {
            SenderPhase::WaitReceiverInit => {
                self.queue_header(ZRQINIT_HEADER)?;
            }
            SenderPhase::WaitFilePos | SenderPhase::WaitFileAck => {
                let remaining = self
                    .file_size
                    .checked_sub(offset)
                    .ok_or(Error::MalformedFileSize)?;
                if remaining == 0 {
                    self.queue_zeof(offset)?;
                    self.state = SenderPhase::WaitFileDone;
                } else {
                    self.state = SenderPhase::NeedFileData(FileRequest {
                        offset,
                        len: self.request_len(remaining),
                        packets_left: self.max_subpackets_per_ack,
                        needs_header: true,
                    });
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn request_len(&self, remaining: u32) -> usize {
        let remaining = usize::try_from(remaining).unwrap_or(usize::MAX);
        min(self.max_subpacket_size, remaining)
    }

    fn complete_file(&mut self) -> Result<(), Error> {
        self.metadata.clear();
        self.pending_event = Some(SenderEvent::FileComplete);
        self.state = SenderPhase::ReadyForFile;
        if self.pending_finish {
            self.finish()?;
        }
        Ok(())
    }

    fn on_abort(&mut self) {
        self.state = SenderPhase::Done;
        self.pending_event = Some(SenderEvent::Aborted);
    }
}

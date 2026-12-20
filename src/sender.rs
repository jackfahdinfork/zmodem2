// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (c) 2017-2020 Alexey Arbuzov
// Copyright (c) 2023-2026 Jarkko Sakkinen

//! ZMODEM sender state machine.

use crate::ABORT_SEQUENCE;
use crate::api::{Action, Event, FileInfo, Position};
use crate::buffer::Buffer;
use crate::crc::{Crc, SoftwareCrc};
use crate::error::Error;
use crate::file::{Metadata, encode_metadata, write_zfile};
use crate::header::{
    Encoding, Frame, Header, ZDATA_HEADER, ZEOF_HEADER, ZFIN_HEADER, ZNAK_HEADER, ZRQINIT_HEADER,
    Zrinit,
};
use crate::session::{FileRequest, SenderEvent, SenderPhase};
use crate::wire::{
    BufferWriter, HeaderReader, SUBPACKET_MAX_SIZE, SUBPACKET_PER_ACK, SliceReader, SubpacketType,
    WIRE_BUF_SIZE, write_subpacket,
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
    outgoing: Buffer<WIRE_BUF_SIZE>,
    outgoing_offset: usize,
    header_reader: HeaderReader,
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
            outgoing: Buffer::<WIRE_BUF_SIZE>::new(),
            outgoing_offset: 0,
            header_reader: HeaderReader::new(),
            pending_event: None,
            pending_finish: false,
            streaming_window: SUBPACKET_PER_ACK,
            streaming_window_enabled: false,
        };
        sender.queue_zrqinit()?;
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
        if self.state == SenderPhase::ReadyForFile && self.outgoing() {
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
            self.queue_zfin()?;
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
        if self.outgoing() {
            return Err(Error::Backpressure);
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

        self.queue_zdata(offset, data, kind, request.needs_header)?;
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

    /// Consume a prefix of `input`. Retain the suffix and call [`Self::poll`]
    /// before submitting it. Pending output, events or file requests can
    /// reduce the consumed count to zero.
    ///
    /// # Errors
    ///
    /// Returns a framing or CRC error for a malformed header, or
    /// [`Error::MalformedFileSize`] for an offset beyond the offered size.
    pub fn submit_wire(&mut self, input: &[u8]) -> Result<usize, Error> {
        let mut reader = SliceReader::new(input);

        loop {
            if self.outgoing()
                || self.pending_event.is_some()
                || matches!(self.state, SenderPhase::Done | SenderPhase::NeedFileData(_))
            {
                break;
            }

            let before = reader.consumed();
            let header = match self.header_reader.read(&mut reader, &mut self.crc) {
                Ok(Some(header)) => header,
                Ok(None) => break,
                Err(e) => {
                    self.queue_nak()?;
                    return Err(e);
                }
            };

            self.handle_header(header)?;

            if reader.consumed() == before || reader.consumed() == input.len() {
                break;
            }
        }

        Ok(reader.consumed())
    }

    /// Returns pending outgoing bytes.
    fn drain_outgoing(&self) -> &[u8] {
        &self.outgoing[self.outgoing_offset..]
    }

    /// Reports that `n` outgoing bytes from the last [`Action::WriteWire`] were
    /// written to the transport.
    pub fn wire_written(&mut self, n: usize) {
        let remaining = self.outgoing.len().saturating_sub(self.outgoing_offset);
        let n = min(n, remaining);
        self.outgoing_offset += n;
        if self.outgoing_offset >= self.outgoing.len() {
            self.outgoing.clear();
            self.outgoing_offset = 0;
        }
    }

    /// Signals that the protocol response timeout expired.
    ///
    /// While still waiting for the receiver to initialize, this re-queues the
    /// `ZRQINIT` handshake.
    ///
    /// # Errors
    ///
    /// Returns [`Error::OutOfMemory`] if the handshake exceeds the wire buffer.
    pub fn timeout(&mut self) -> Result<(), Error> {
        if self.state == SenderPhase::WaitReceiverInit && !self.outgoing() {
            self.queue_zrqinit()?;
        }
        Ok(())
    }

    /// Aborts the current session.
    ///
    /// Outgoing bytes not yet written are dropped and the cancel sequence
    /// (ten CAN, then ten backspaces, as lrzsz sends it) is queued, so the
    /// other end stops too: [`poll`](Self::poll) returns it as
    /// [`Action::WriteWire`] before [`Event::Aborted`].
    pub fn abort(&mut self) {
        self.state = SenderPhase::Done;
        self.outgoing.replace(&ABORT_SEQUENCE);
        self.outgoing_offset = 0;
        self.pending_event = Some(SenderEvent::Aborted);
    }

    /// Returns the next action the caller must perform.
    ///
    /// Write the final `OO` or cancellation sequence before reporting the
    /// terminal event. File events precede the next frame.
    pub fn poll(&mut self) -> Action<'_> {
        if self.state == SenderPhase::Done && self.outgoing() {
            return Action::WriteWire(self.drain_outgoing());
        }
        if let Some(event) = self.pending_event.take() {
            return Action::Event(match event {
                SenderEvent::FileComplete => Event::FileCompleted,
                SenderEvent::SessionComplete => Event::SessionCompleted,
                SenderEvent::Aborted => Event::Aborted,
            });
        }

        if self.outgoing() {
            return Action::WriteWire(self.drain_outgoing());
        }

        if let SenderPhase::NeedFileData(request) = self.state {
            return Action::ReadFile {
                offset: Position::new(request.offset),
                max_len: request.len,
            };
        }

        Action::Idle
    }

    fn outgoing(&self) -> bool {
        self.outgoing_offset < self.outgoing.len()
    }

    fn queue_writer(&mut self) -> Result<(BufferWriter<'_, WIRE_BUF_SIZE>, &mut C), Error> {
        if self.outgoing() {
            return Err(Error::Backpressure);
        }
        Ok((BufferWriter::new(&mut self.outgoing), &mut self.crc))
    }

    fn queue_header(&mut self, header: Header) -> Result<(), Error> {
        let (mut writer, crc) = self.queue_writer()?;
        if header.write(&mut writer, crc)?.is_none() {
            return Err(Error::OutOfMemory);
        }
        Ok(())
    }

    fn queue_zrqinit(&mut self) -> Result<(), Error> {
        self.queue_header(ZRQINIT_HEADER)
    }

    fn queue_zfile(&mut self) -> Result<(), Error> {
        let mut writer = BufferWriter::new(&mut self.outgoing);
        write_zfile(&mut writer, &mut self.crc, &self.metadata)?.ok_or(Error::OutOfMemory)
    }

    fn queue_zdata(
        &mut self,
        offset: u32,
        data: &[u8],
        kind: SubpacketType,
        include_header: bool,
    ) -> Result<(), Error> {
        let (mut writer, crc) = self.queue_writer()?;
        if include_header
            && ZDATA_HEADER
                .with_count(offset)
                .write(&mut writer, crc)?
                .is_none()
        {
            return Err(Error::OutOfMemory);
        }
        if write_subpacket(&mut writer, crc, Encoding::ZBIN32, kind, data)?.is_none() {
            return Err(Error::OutOfMemory);
        }
        Ok(())
    }

    fn queue_zeof(&mut self, offset: u32) -> Result<(), Error> {
        self.queue_header(ZEOF_HEADER.with_count(offset))
    }

    fn queue_zfin(&mut self) -> Result<(), Error> {
        self.queue_header(ZFIN_HEADER)
    }

    fn queue_nak(&mut self) -> Result<(), Error> {
        self.queue_header(ZNAK_HEADER)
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
                    self.queue_zrqinit()?;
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
                self.queue_zrqinit()?;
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

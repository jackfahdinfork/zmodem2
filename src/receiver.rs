// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (c) 2017-2020 Alexey Arbuzov
// Copyright (c) 2023-2026 Jarkko Sakkinen

//! ZMODEM receiver state machine.

use crate::api::{Action, Event, FileInfo, Position};
use crate::buffer::Buffer;
use crate::crc::{Checksum, Crc, SoftwareCrc};
use crate::error::Error;
use crate::file::{parse_file_size, parse_octal};
use crate::header::{Encoding, Frame, Header, ZACK_HEADER, ZFIN_HEADER, ZNAK_HEADER, ZRPOS_HEADER};
use crate::io::Read;
use crate::session::{ReceiverEvent, ReceiverPhase, SubpacketPhase};
use crate::wire::{
    BufferWriter, HeaderReader, MAX_HEADER_ESCAPED, RxCrc, SUBPACKET_MAX_SIZE, SliceReader,
    SubpacketType, write_zrinit,
};
use crate::{ABORT_SEQUENCE, ZDLE, zdle};
use core::cmp::min;

/// Receive one batch using a single payload buffer for metadata and file data.
pub struct Receiver<C = SoftwareCrc> {
    state: ReceiverPhase,
    count: u32,
    buf: Buffer<SUBPACKET_MAX_SIZE>,
    buf_write_offset: usize,
    data_encoding: Encoding,
    header_reader: HeaderReader,
    subpacket_state: SubpacketPhase,
    crc: C,
    outgoing: Buffer<MAX_HEADER_ESCAPED>,
    outgoing_offset: usize,
    pending_event: Option<ReceiverEvent>,
    buffer_len: u16,
    overlapped_io: bool,
    manual_accept: bool,
    zrpos_retries: u8,
}

/// Maximum retransmission requests at one file offset.
pub(crate) const MAX_ZRPOS_RETRIES: u8 = 10;

impl Receiver {
    /// Advertise a 1024-byte buffer. The sender waits for an acknowledgement
    /// after each subpacket, giving the caller time to write it to storage.
    ///
    /// # Errors
    ///
    /// * [`OutOfMemory`](crate::Error::OutOfMemory) when the outgoing buffer cannot hold the handshake
    pub fn new() -> Result<Self, Error> {
        Self::with_crc(SoftwareCrc)
    }

    /// Advertise a receive window of `buffer_len` bytes. Set `overlapped_io`
    /// when the transport can receive bytes during storage writes. A zero
    /// window with overlapped I/O allows continuous streaming. Each
    /// [`Action::WriteFile`] still holds at most [`SUBPACKET_MAX_SIZE`] bytes.
    ///
    /// # Errors
    ///
    /// * [`OutOfMemory`](crate::Error::OutOfMemory) when the outgoing buffer cannot hold the handshake
    pub fn with_flow_control(buffer_len: u16, overlapped_io: bool) -> Result<Self, Error> {
        Self::with_flow_control_and_crc(buffer_len, overlapped_io, SoftwareCrc)
    }
}

impl<C: Crc> Receiver<C> {
    /// Like [`Receiver::new`], using `crc` for all headers and subpackets.
    ///
    /// # Errors
    ///
    /// Returns [`Error::OutOfMemory`] if the handshake does not fit.
    pub fn with_crc(crc: C) -> Result<Self, Error> {
        let buffer_len =
            u16::try_from(SUBPACKET_MAX_SIZE).map_err(|_| Error::UnsupportedFeature)?;
        Self::with_flow_control_and_crc(buffer_len, false, crc)
    }

    /// Like [`Receiver::with_flow_control`], using `crc` for all headers and subpackets.
    ///
    /// # Errors
    ///
    /// Returns [`Error::OutOfMemory`] if the handshake does not fit.
    pub fn with_flow_control_and_crc(
        buffer_len: u16,
        overlapped_io: bool,
        crc: C,
    ) -> Result<Self, Error> {
        let mut receiver = Self {
            state: ReceiverPhase::SessionBegin,
            count: 0,
            buf: Buffer::<SUBPACKET_MAX_SIZE>::new(),
            buf_write_offset: 0,
            data_encoding: Encoding::ZBIN,
            header_reader: HeaderReader::new(),
            subpacket_state: SubpacketPhase::Idle,
            crc,
            outgoing: Buffer::new(),
            outgoing_offset: 0,
            pending_event: None,
            buffer_len,
            overlapped_io,
            manual_accept: false,
            zrpos_retries: 0,
        };
        receiver.queue_zrinit()?;
        Ok(receiver)
    }

    /// Pause on each [`Event::FileStarted`] until [`Self::accept_file_at`]
    /// or [`Self::skip_file`] supplies a decision. While paused, `poll()`
    /// returns [`Action::Idle`] and `submit_wire()` consumes zero bytes.
    /// The default accepts every offer at offset zero.
    pub fn set_manual_file_accept(&mut self, manual: bool) {
        self.manual_accept = manual;
    }

    /// Accepts the file announced by the pending [`Event::FileStarted`]
    /// and asks the sender to start at `offset` (ZRPOS).
    ///
    /// Zero requests the whole file; a nonzero offset resumes a
    /// partial transfer, and the caller is responsible for appending
    /// the incoming data to its existing `offset` bytes.
    ///
    /// # Errors
    ///
    /// * [`InvalidState`](crate::Error::InvalidState) when no file is awaiting acceptance
    /// * [`Backpressure`](crate::Error::Backpressure) when outgoing bytes are still
    ///   pending (drain and retry; the acceptance state is unchanged)
    pub fn accept_file_at(&mut self, offset: u32) -> Result<(), Error> {
        if self.state != ReceiverPhase::FileAcceptPending {
            return Err(Error::InvalidState);
        }
        self.queue_zrpos(offset)?;
        self.count = offset;
        self.state = ReceiverPhase::FileWaitingSubpacket;
        Ok(())
    }

    /// Declines the file announced by the pending [`Event::FileStarted`]
    /// (ZSKIP); the sender moves on to its next file or finishes.
    ///
    /// # Errors
    ///
    /// * [`InvalidState`](crate::Error::InvalidState) when no file is awaiting acceptance
    /// * [`Backpressure`](crate::Error::Backpressure) when outgoing bytes are still
    ///   pending (drain and retry; the acceptance state is unchanged)
    pub fn skip_file(&mut self) -> Result<(), Error> {
        if self.state != ReceiverPhase::FileAcceptPending {
            return Err(Error::InvalidState);
        }
        self.queue_header(Header::new(Encoding::ZHEX, Frame::ZSKIP, [0; 4]))?;
        self.state = ReceiverPhase::FileBegin;
        Ok(())
    }

    /// Consume a prefix of `input`. Retain the suffix until [`Self::poll`]
    /// returns [`Action::Idle`]. A pending file decision blocks input.
    /// The receiver requests retransmission at the last committed offset
    /// for up to ten consecutive data CRC failures.
    ///
    /// # Errors
    ///
    /// Returns a framing or metadata error for malformed input,
    /// [`Error::OutOfMemory`] for an oversized payload, or a CRC error for
    /// a corrupt header, metadata packet or exhausted retries.
    pub fn submit_wire(&mut self, input: &[u8]) -> Result<usize, Error> {
        let mut reader = SliceReader::new(input);

        while !self.blocked() {
            if let ReceiverPhase::WaitOverAndOut { first_o } = &mut self.state {
                // The peer still needs the return channel for its final OO.
                let Some(byte) = reader.read_byte()? else {
                    break;
                };
                let is_o = byte == b'O';
                if *first_o && is_o {
                    self.state = ReceiverPhase::SessionEnd;
                    self.pending_event = Some(ReceiverEvent::SessionComplete);
                } else {
                    *first_o = is_o;
                }
            } else if matches!(
                self.state,
                ReceiverPhase::FileReadingSubpacket
                    | ReceiverPhase::FileReadingMetadata
                    | ReceiverPhase::SinitReadingData
            ) {
                if self.process_subpacket(&mut reader)?.is_none() {
                    break;
                }
            } else {
                match self.header_reader.read(&mut reader, &mut self.crc) {
                    Ok(Some(header)) => self.handle_header(header)?,
                    Ok(None) => break,
                    Err(err) => {
                        self.queue_nak()?;
                        return Err(err);
                    }
                }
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

    /// Returns pending file data bytes.
    fn drain_file(&self) -> &[u8] {
        match self.subpacket_state {
            SubpacketPhase::Writing(_) => &self.buf[self.buf_write_offset..],
            _ => &[],
        }
    }

    /// Reports that `n` file bytes from the last [`Action::WriteFile`] were
    /// persisted to storage.
    ///
    /// # Errors
    ///
    /// Returns [`Error::OutOfMemory`] on 32-bit file position overflow or
    /// [`Error::Backpressure`] if the acknowledgement cannot be queued.
    pub fn file_written(&mut self, n: usize) -> Result<(), Error> {
        let SubpacketPhase::Writing(packet) = self.subpacket_state else {
            return Ok(());
        };

        self.buf_write_offset += min(n, self.drain_file().len());

        if self.buf_write_offset < self.buf.len() {
            return Ok(());
        }

        self.finish_subpacket(packet)
    }

    /// Signals that the protocol response timeout expired.
    ///
    /// Retry `ZRINIT` while waiting for an offer, or `ZFIN` while waiting
    /// for the sender's final `OO`. A pending write takes priority.
    ///
    /// # Errors
    ///
    /// Returns [`Error::OutOfMemory`] if the handshake exceeds the wire buffer.
    pub fn timeout(&mut self) -> Result<(), Error> {
        if self.outgoing() {
            return Ok(());
        }
        match self.state {
            ReceiverPhase::SessionBegin | ReceiverPhase::FileBegin => self.queue_zrinit(),
            ReceiverPhase::WaitOverAndOut { .. } => self.queue_zfin(),
            _ => Ok(()),
        }
    }

    /// Aborts the current session.
    ///
    /// Outgoing bytes not yet written are dropped and the cancel sequence
    /// (ten CAN, then ten backspaces, as lrzsz sends it) is queued, so the
    /// other end stops too: [`poll`](Self::poll) returns it as
    /// [`Action::WriteWire`] before [`Event::Aborted`].
    ///
    /// # Errors
    ///
    /// Returns [`Error::OutOfMemory`] if the cancel sequence exceeds the wire buffer.
    pub fn abort(&mut self) -> Result<(), Error> {
        self.state = ReceiverPhase::SessionEnd;
        self.subpacket_state = SubpacketPhase::Idle;
        self.outgoing.clear();
        self.outgoing_offset = 0;
        self.outgoing
            .extend_from_slice(&ABORT_SEQUENCE)
            .map_err(|_| Error::OutOfMemory)?;
        self.pending_event = Some(ReceiverEvent::Aborted);
        Ok(())
    }

    /// Returns the next action the caller must perform.
    ///
    /// Pending events take priority, followed by outgoing wire bytes, then
    /// received file bytes, and finally [`Action::Idle`] when there is no
    /// immediate work.
    pub fn poll(&mut self) -> Action<'_> {
        if self.pending_event == Some(ReceiverEvent::Aborted) && self.outgoing() {
            return Action::WriteWire(self.drain_outgoing());
        }
        if let Some(event) = self.pending_event.take() {
            return Action::Event(match event {
                ReceiverEvent::FileStart {
                    name_len,
                    size,
                    modified,
                    mode,
                } => Event::FileStarted(FileInfo {
                    name: &self.buf[..name_len],
                    size,
                    modified,
                    mode,
                }),
                ReceiverEvent::FileComplete => Event::FileCompleted,
                ReceiverEvent::SessionComplete => Event::SessionCompleted,
                ReceiverEvent::Aborted => Event::Aborted,
            });
        }

        if self.outgoing() {
            return Action::WriteWire(self.drain_outgoing());
        }

        if !self.drain_file().is_empty() {
            return Action::WriteFile(self.drain_file());
        }

        Action::Idle
    }

    fn outgoing(&self) -> bool {
        self.outgoing_offset < self.outgoing.len()
    }

    /// Returns `true` when no further wire input can be consumed until the
    /// caller drains outgoing bytes, persists file data, or pops events.
    fn blocked(&self) -> bool {
        self.outgoing()
            || self.pending_event.is_some()
            || !self.drain_file().is_empty()
            || matches!(
                self.state,
                ReceiverPhase::FileAcceptPending | ReceiverPhase::SessionEnd
            )
    }

    fn queue_writer(&mut self) -> Result<(BufferWriter<'_, MAX_HEADER_ESCAPED>, &mut C), Error> {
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

    fn queue_zrinit(&mut self) -> Result<(), Error> {
        let (buffer_len, overlapped_io) = (self.buffer_len, self.overlapped_io);
        let (mut writer, crc) = self.queue_writer()?;
        if write_zrinit(&mut writer, crc, buffer_len, overlapped_io)?.is_none() {
            return Err(Error::OutOfMemory);
        }
        Ok(())
    }

    fn queue_zrpos(&mut self, count: u32) -> Result<(), Error> {
        self.queue_header(ZRPOS_HEADER.with_count(count))
    }

    fn queue_zack(&mut self) -> Result<(), Error> {
        self.queue_header(ZACK_HEADER.with_count(self.count))
    }

    fn queue_zfin(&mut self) -> Result<(), Error> {
        self.queue_header(ZFIN_HEADER)
    }

    fn queue_nak(&mut self) -> Result<(), Error> {
        self.queue_header(ZNAK_HEADER)
    }

    fn handle_header(&mut self, header: Header) -> Result<(), Error> {
        match header.frame() {
            Frame::ZRQINIT | Frame::ZDATA if self.state == ReceiverPhase::SessionBegin => {
                self.queue_zrinit()?;
            }
            Frame::ZSINIT if self.state == ReceiverPhase::SessionBegin => {
                self.begin_subpacket(ReceiverPhase::SinitReadingData, header.encoding());
            }
            Frame::ZFILE
                if matches!(
                    self.state,
                    ReceiverPhase::SessionBegin | ReceiverPhase::FileBegin
                ) =>
            {
                self.begin_subpacket(ReceiverPhase::FileReadingMetadata, header.encoding());
            }
            Frame::ZDATA if self.state == ReceiverPhase::FileWaitingSubpacket => {
                if header.count() == self.count {
                    self.begin_subpacket(ReceiverPhase::FileReadingSubpacket, header.encoding());
                } else {
                    self.queue_zrpos(self.count)?;
                }
            }
            Frame::ZEOF if self.state == ReceiverPhase::FileWaitingSubpacket => {
                if header.count() != self.count {
                    return self.queue_zrpos(self.count);
                }
                self.queue_zrinit()?;
                self.state = ReceiverPhase::FileBegin;
                self.pending_event = Some(ReceiverEvent::FileComplete);
            }
            Frame::ZABORT | Frame::ZCAN => {
                self.state = ReceiverPhase::SessionEnd;
                self.pending_event = Some(ReceiverEvent::Aborted);
            }
            Frame::ZFIN
                if matches!(
                    self.state,
                    ReceiverPhase::SessionBegin | ReceiverPhase::FileBegin
                ) =>
            {
                self.queue_zfin()?;
                self.state = ReceiverPhase::WaitOverAndOut { first_o: false };
            }
            _ => {}
        }
        Ok(())
    }

    fn begin_subpacket(&mut self, phase: ReceiverPhase, encoding: Encoding) {
        self.state = phase;
        self.buf.clear();
        self.buf_write_offset = 0;
        self.data_encoding = encoding;
        self.subpacket_state = if encoding == Encoding::ZHEX {
            // Hex headers precede binary CRC-16 payloads with CR LF XON.
            SubpacketPhase::SkipTrailer
        } else {
            SubpacketPhase::Reading
        };
    }

    fn handle_escape(&mut self, byte: u8) -> Result<(), Error> {
        if let Ok(packet) = SubpacketType::try_from(byte) {
            let expected =
                Checksum::compute(&mut self.crc, self.data_encoding, &self.buf, Some(byte));
            self.subpacket_state = SubpacketPhase::Crc(packet, RxCrc::new(expected));
        } else {
            self.buf
                .push(zdle::UNZDLE_TABLE[byte as usize])
                .map_err(|_| Error::OutOfMemory)?;
            self.subpacket_state = SubpacketPhase::Reading;
        }
        Ok(())
    }

    fn parse_zfile_buf(&self) -> Result<ReceiverEvent, Error> {
        let mut fields = self.buf.split(|&b| b == 0);
        let name = fields
            .next()
            .filter(|n| !n.is_empty())
            .ok_or(Error::MalformedFileName)?;
        let attributes = fields.next().ok_or(Error::MalformedFileName)?;
        let mut attributes = attributes.split(|&b| b == b' ');
        let size = match attributes.next() {
            None | Some([]) => None,
            Some(bytes) => Some(Position::new(parse_file_size(bytes)?)),
        };
        // Zero marks an unknown timestamp or mode.
        let mut next_octal = || attributes.next().and_then(parse_octal).filter(|&n| n != 0);
        Ok(ReceiverEvent::FileStart {
            name_len: name.len(),
            size,
            modified: next_octal(),
            mode: next_octal(),
        })
    }

    fn process_subpacket<P>(&mut self, port: &mut P) -> Result<Option<()>, Error>
    where
        P: Read + ?Sized,
    {
        match self.subpacket_state {
            SubpacketPhase::Reading | SubpacketPhase::SkipTrailer | SubpacketPhase::Escaped => {
                let Some(byte) = port.read_byte()? else {
                    return Ok(None);
                };
                match self.subpacket_state {
                    SubpacketPhase::SkipTrailer
                        if matches!(byte & 0x7f, 0x0d | 0x0a | 0x11 | 0x13) => {}
                    SubpacketPhase::Escaped => self.handle_escape(byte)?,
                    _ if byte == ZDLE => self.subpacket_state = SubpacketPhase::Escaped,
                    _ => {
                        self.buf.push(byte).map_err(|_| Error::OutOfMemory)?;
                        self.subpacket_state = SubpacketPhase::Reading;
                    }
                }
                Ok(Some(()))
            }
            SubpacketPhase::Crc(packet, ref mut trailer) => {
                match trailer.read_and_verify(port) {
                    Ok(Some(())) => {}
                    Ok(None) => return Ok(None),
                    // Only file data has an offset to request again.
                    Err(e @ (Error::UnexpectedCrc16 | Error::UnexpectedCrc32))
                        if self.state == ReceiverPhase::FileReadingSubpacket =>
                    {
                        return self.recover_corrupt_subpacket(e);
                    }
                    Err(e) => return Err(e),
                }

                if self.state == ReceiverPhase::FileReadingMetadata {
                    // Keep the name in the payload buffer until poll consumes the event.
                    let offer = self.parse_zfile_buf()?;
                    self.count = 0;
                    self.state = ReceiverPhase::FileAcceptPending;
                    if !self.manual_accept {
                        self.accept_file_at(0)?;
                    }
                    self.subpacket_state = SubpacketPhase::Idle;
                    self.pending_event = Some(offer);
                } else if self.state == ReceiverPhase::SinitReadingData {
                    self.buf.clear();

                    self.queue_header(ZACK_HEADER)?;

                    self.state = ReceiverPhase::SessionBegin;
                    self.subpacket_state = SubpacketPhase::Idle;
                } else {
                    self.subpacket_state = SubpacketPhase::Writing(packet);
                    self.buf_write_offset = 0;
                    if self.buf.is_empty() {
                        self.finish_subpacket(packet)?;
                    }
                }
                Ok(Some(()))
            }
            SubpacketPhase::Writing(_) => Ok(None),
            SubpacketPhase::Idle => Err(Error::InvalidState),
        }
    }

    fn finish_subpacket(&mut self, packet: SubpacketType) -> Result<(), Error> {
        let len = u32::try_from(self.buf.len()).map_err(|_| Error::OutOfMemory)?;
        self.count = self.count.checked_add(len).ok_or(Error::OutOfMemory)?;
        self.buf.clear();
        self.buf_write_offset = 0;
        if len != 0 {
            self.zrpos_retries = 0;
        }
        if matches!(packet, SubpacketType::ZCRCW | SubpacketType::ZCRCQ) {
            self.queue_zack()?;
        }
        match packet {
            SubpacketType::ZCRCQ | SubpacketType::ZCRCG => {
                self.subpacket_state = SubpacketPhase::Reading;
            }
            SubpacketType::ZCRCW | SubpacketType::ZCRCE => {
                self.state = ReceiverPhase::FileWaitingSubpacket;
                self.subpacket_state = SubpacketPhase::Idle;
            }
        }
        Ok(())
    }

    /// Request the last committed offset and discard the old streaming window.
    fn recover_corrupt_subpacket(&mut self, err: Error) -> Result<Option<()>, Error> {
        self.zrpos_retries = self.zrpos_retries.saturating_add(1);
        if self.zrpos_retries > MAX_ZRPOS_RETRIES {
            return Err(err);
        }
        self.buf.clear();
        self.buf_write_offset = 0;
        self.queue_zrpos(self.count)?;
        self.state = ReceiverPhase::FileWaitingSubpacket;
        self.subpacket_state = SubpacketPhase::Idle;
        self.header_reader.enter_resync();
        Ok(Some(()))
    }
}

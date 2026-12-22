// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (c) 2017-2020 Alexey Arbuzov
// Copyright (c) 2023-2026 Jarkko Sakkinen

//! Receiving side of a session.

use crate::ABORT_SEQUENCE;
use crate::api::{Action, Event, FileInfo, Position};
use crate::buffer::Buffer;
use crate::crc::{Checksum, Crc, SoftwareCrc};
use crate::error::Error;
use crate::file::{parse_file_size, parse_octal};
use crate::header::{Encoding, Frame, Header, ZACK_HEADER, ZFIN_HEADER, ZNAK_HEADER, ZRPOS_HEADER};
use crate::io::Output;
use crate::session::{Payload, ReceiverEvent, ReceiverPhase, SubpacketPhase};
use crate::wire::{
    Decoder, MAX_HEADER_ESCAPED, RxCrc, SUBPACKET_MAX_SIZE, SubpacketType, WireByte,
};

/// Receives a batch of files.
///
/// The receiver decodes each subpacket into one
/// [`SUBPACKET_MAX_SIZE`]-byte buffer and returns it with
/// [`Action::WriteFile`]. It accepts each offer from offset zero unless
/// [`Receiver::set_manual_file_accept`] is enabled. After a corrupt data
/// subpacket, it requests the data again from the end of the last good one,
/// up to ten times in a row. `C` computes the checksums.
pub struct Receiver<C = SoftwareCrc> {
    state: ReceiverPhase,
    count: Position,
    buf: Buffer<SUBPACKET_MAX_SIZE>,
    decoder: Decoder,
    crc: C,
    outgoing: Output<MAX_HEADER_ESCAPED>,
    pending_event: Option<ReceiverEvent>,
    buffer_len: u16,
    overlapped_io: bool,
    manual_accept: bool,
    external_finish: bool,
    zrpos_retries: u8,
}

/// Retransmission requests allowed in a row.
pub(crate) const MAX_ZRPOS_RETRIES: u8 = 10;

impl Receiver {
    /// Creates a receiver that uses [`SoftwareCrc`] and advertises a
    /// [`SUBPACKET_MAX_SIZE`]-byte buffer without `CANOVIO`, so the sender
    /// waits for an acknowledgement after each subpacket.
    ///
    /// # Errors
    ///
    /// Returns [`Error::OutOfMemory`] if `ZRINIT` does not fit in the output
    /// buffer.
    pub fn new() -> Result<Self, Error> {
        Self::with_crc(SoftwareCrc)
    }

    /// Creates a receiver that uses [`SoftwareCrc`] and advertises a
    /// `buffer_len`-byte buffer, where zero means no limit. Set
    /// `overlapped_io` to advertise `CANOVIO` if the transport buffers input
    /// while the caller writes to storage.
    ///
    /// With `CANOVIO`, the sender sends as many subpackets per acknowledgement
    /// as fit in `buffer_len`, or as
    /// [`Sender::set_streaming_window`](crate::Sender::set_streaming_window)
    /// allows if `buffer_len` is zero. Without it, the sender waits after
    /// each subpacket. A `buffer_len` below [`SUBPACKET_MAX_SIZE`] also limits
    /// the subpacket size.
    ///
    /// # Errors
    ///
    /// Returns [`Error::OutOfMemory`] if `ZRINIT` does not fit in the output
    /// buffer.
    pub fn with_flow_control(buffer_len: u16, overlapped_io: bool) -> Result<Self, Error> {
        Self::with_flow_control_and_crc(buffer_len, overlapped_io, SoftwareCrc)
    }
}

impl<C: Crc> Receiver<C> {
    /// Like [`Receiver::new`], but uses `crc`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::OutOfMemory`] if `ZRINIT` does not fit in the output
    /// buffer.
    pub fn with_crc(crc: C) -> Result<Self, Error> {
        let buffer_len =
            u16::try_from(SUBPACKET_MAX_SIZE).map_err(|_| Error::UnsupportedFeature)?;
        Self::with_flow_control_and_crc(buffer_len, false, crc)
    }

    /// Like [`Receiver::with_flow_control`], but uses `crc`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::OutOfMemory`] if `ZRINIT` does not fit in the output
    /// buffer.
    pub fn with_flow_control_and_crc(
        buffer_len: u16,
        overlapped_io: bool,
        crc: C,
    ) -> Result<Self, Error> {
        let mut receiver = Self {
            state: ReceiverPhase::SessionBegin,
            count: Position::ZERO,
            buf: Buffer::new(),
            decoder: Decoder::new(),
            crc,
            outgoing: Output::new(),
            pending_event: None,
            buffer_len,
            overlapped_io,
            manual_accept: false,
            external_finish: false,
            zrpos_retries: 0,
        };
        receiver.queue_zrinit()?;
        Ok(receiver)
    }

    /// Lets a terminal transport handle the trailing CR/LF and final `OO`.
    ///
    /// Set this before feeding input. When enabled, the receiver stops at the
    /// end of the peer's `ZFIN` checksum and reports [`Event::SessionCompleted`]
    /// once the reply has been written. The caller must handle the unconsumed
    /// suffix, including any prompt sharing the same read. By default the
    /// receiver waits for and consumes `OO` itself.
    pub fn set_external_finish(&mut self, external: bool) {
        self.external_finish = external;
    }

    /// If `manual` is set, the receiver stops after each
    /// [`Event::FileStarted`] until the caller calls
    /// [`Receiver::accept_file_at`] or [`Receiver::skip_file`]. Until then,
    /// `poll` returns [`Action::Idle`] and `submit_wire` consumes nothing.
    pub fn set_manual_file_accept(&mut self, manual: bool) {
        self.manual_accept = manual;
    }

    /// Accepts the pending offer and requests the data from `offset`. To
    /// resume a partial file, pass the length of the data already stored.
    ///
    /// # Errors
    ///
    /// - [`Error::InvalidState`] if no offer is pending.
    /// - [`Error::Backpressure`] if output is pending. The offer stays
    ///   pending.
    pub fn accept_file_at(&mut self, offset: u32) -> Result<(), Error> {
        if self.state != ReceiverPhase::FileAcceptPending {
            return Err(Error::InvalidState);
        }
        self.queue_zrpos(offset)?;
        self.count = Position::new(offset);
        self.state = ReceiverPhase::FileWaitingSubpacket;
        Ok(())
    }

    /// Skips the pending offer. The sender continues with its next file or
    /// ends the session.
    ///
    /// # Errors
    ///
    /// - [`Error::InvalidState`] if no offer is pending.
    /// - [`Error::Backpressure`] if output is pending. The offer stays
    ///   pending.
    pub fn skip_file(&mut self) -> Result<(), Error> {
        if self.state != ReceiverPhase::FileAcceptPending {
            return Err(Error::InvalidState);
        }
        self.queue_header(Header::new(Encoding::ZHEX, Frame::ZSKIP, [0; 4]))?;
        self.state = ReceiverPhase::FileBegin;
        Ok(())
    }

    /// Consumes a prefix of `input` and returns its length. The receiver stops
    /// consuming when it has work for `poll`, so keep the rest of `input` for
    /// the next [`Action::Idle`].
    ///
    /// # Errors
    ///
    /// - [`Error::MalformedEncoding`], [`Error::MalformedFrame`],
    ///   [`Error::MalformedHeader`], [`Error::UnexpectedCrc16`] or
    ///   [`Error::UnexpectedCrc32`] for a corrupt header. The receiver queues
    ///   `ZNAK`.
    /// - [`Error::MalformedPacket`] for an unknown subpacket terminator.
    /// - [`Error::MalformedFileName`] or [`Error::MalformedFileSize`] for an
    ///   invalid offer.
    /// - [`Error::UnexpectedCrc16`] or [`Error::UnexpectedCrc32`] for a
    ///   corrupt offer, or for the eleventh corrupt data subpacket in a row.
    /// - [`Error::OutOfMemory`] for a subpacket longer than
    ///   [`SUBPACKET_MAX_SIZE`].
    pub fn submit_wire(&mut self, input: &[u8]) -> Result<usize, Error> {
        let mut rest = input;
        while !self.blocked() {
            match self.state {
                ReceiverPhase::WaitOverAndOut { first_o } => {
                    let Some(byte) = self.decoder.read_byte(&mut rest) else {
                        break;
                    };
                    let is_o = byte == WireByte::Plain(b'O');
                    if first_o && is_o {
                        self.state = ReceiverPhase::SessionEnd;
                        self.pending_event = Some(ReceiverEvent::SessionComplete);
                    } else {
                        self.state = ReceiverPhase::WaitOverAndOut { first_o: is_o };
                    }
                }
                ReceiverPhase::Subpacket { .. } => {
                    if self.process_subpacket(&mut rest)?.is_none() {
                        break;
                    }
                }
                _ => match self.decoder.read_header(&mut rest, &mut self.crc) {
                    Ok(Some(header)) => self.handle_header(header)?,
                    Ok(None) => break,
                    Err(err) => {
                        self.queue_header(ZNAK_HEADER)?;
                        return Err(err);
                    }
                },
            }
        }
        if self.decoder.cancelled() && self.state != ReceiverPhase::SessionEnd {
            self.on_abort();
        }
        Ok(input.len() - rest.len())
    }

    /// Marks the first `n` bytes of the last [`Action::WriteWire`] as
    /// written.
    pub fn wire_written(&mut self, n: usize) {
        self.outgoing.consume(n);
    }

    /// Marks the first `n` bytes of the last [`Action::WriteFile`] as stored.
    /// Once the whole subpacket is stored, the receiver acknowledges it if
    /// the sender asked for an acknowledgement.
    ///
    /// # Errors
    ///
    /// - [`Error::OutOfMemory`] if the file position overflows 32 bits.
    /// - [`Error::Backpressure`] if output is pending.
    pub fn file_written(&mut self, n: usize) -> Result<(), Error> {
        let ReceiverPhase::Writing {
            packet,
            encoding,
            ref mut offset,
        } = self.state
        else {
            return Ok(());
        };
        if n < self.buf.len() - *offset {
            *offset += n;
            return Ok(());
        }
        self.finish_subpacket(packet, encoding)
    }

    /// Resends `ZRINIT` while waiting for an offer, or `ZFIN` while waiting
    /// for the final `OO`, unless output is pending. Call it when the sender
    /// has been silent too long.
    ///
    /// # Errors
    ///
    /// Returns [`Error::OutOfMemory`] if the frame does not fit in the output
    /// buffer.
    pub fn timeout(&mut self) -> Result<(), Error> {
        if !self.outgoing.pending().is_empty() {
            return Ok(());
        }
        match self.state {
            ReceiverPhase::SessionBegin | ReceiverPhase::FileBegin => self.queue_zrinit(),
            ReceiverPhase::WaitOverAndOut { .. } => self.queue_header(ZFIN_HEADER),
            _ => Ok(()),
        }
    }

    /// Cancels the session. The receiver drops pending output and queues ten
    /// CAN bytes and ten backspaces, which `poll` returns before
    /// [`Event::Aborted`].
    ///
    /// # Errors
    ///
    /// This operation is infallible. The result is kept for compatibility.
    pub fn abort(&mut self) -> Result<(), Error> {
        self.on_abort();
        self.outgoing.replace(&ABORT_SEQUENCE);
        Ok(())
    }

    /// Returns the next [`Action`].
    pub fn poll(&mut self) -> Action<'_> {
        let pending = self.outgoing.pending();
        if self.state == ReceiverPhase::SessionEnd && !pending.is_empty() {
            return Action::WriteWire(pending);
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

        if !pending.is_empty() {
            return Action::WriteWire(pending);
        }
        if let ReceiverPhase::Writing { offset, .. } = self.state {
            return Action::WriteFile(&self.buf[offset..]);
        }
        Action::Idle
    }

    fn on_abort(&mut self) {
        self.state = ReceiverPhase::SessionEnd;
        self.pending_event = Some(ReceiverEvent::Aborted);
    }

    /// Returns `true` while `poll` has work or an offer awaits a decision.
    fn blocked(&self) -> bool {
        !self.outgoing.pending().is_empty()
            || self.pending_event.is_some()
            || matches!(
                self.state,
                ReceiverPhase::Writing { .. }
                    | ReceiverPhase::FileAcceptPending
                    | ReceiverPhase::SessionEnd
            )
    }

    fn queue_header(&mut self, header: Header) -> Result<(), Error> {
        self.outgoing.header(header, &mut self.crc, false)
    }

    fn queue_zrinit(&mut self) -> Result<(), Error> {
        self.queue_header(Header::zrinit(self.buffer_len, self.overlapped_io))
    }

    fn queue_zrpos(&mut self, count: u32) -> Result<(), Error> {
        self.queue_header(ZRPOS_HEADER.with_count(count))
    }

    fn handle_header(&mut self, header: Header) -> Result<(), Error> {
        match header.frame() {
            Frame::ZRQINIT | Frame::ZDATA if self.state == ReceiverPhase::SessionBegin => {
                self.queue_zrinit()?;
            }
            Frame::ZSINIT if self.state == ReceiverPhase::SessionBegin => {
                self.begin_subpacket(Payload::SenderInit, header.encoding());
            }
            Frame::ZFILE
                if matches!(
                    self.state,
                    ReceiverPhase::SessionBegin | ReceiverPhase::FileBegin
                ) =>
            {
                self.begin_subpacket(Payload::Metadata, header.encoding());
            }
            Frame::ZDATA if self.state == ReceiverPhase::FileWaitingSubpacket => {
                if header.count() == self.count.get() {
                    self.begin_subpacket(Payload::Data, header.encoding());
                } else {
                    self.decoder.enter_resync();
                    self.queue_zrpos(self.count.get())?;
                }
            }
            Frame::ZEOF if self.state == ReceiverPhase::FileWaitingSubpacket => {
                if header.count() != self.count.get() {
                    return self.queue_zrpos(self.count.get());
                }
                self.queue_zrinit()?;
                self.state = ReceiverPhase::FileBegin;
                self.pending_event = Some(ReceiverEvent::FileComplete);
            }
            Frame::ZABORT | Frame::ZCAN => self.on_abort(),
            Frame::ZFIN
                if matches!(
                    self.state,
                    ReceiverPhase::SessionBegin | ReceiverPhase::FileBegin
                ) =>
            {
                self.queue_header(ZFIN_HEADER)?;
                if self.external_finish {
                    self.state = ReceiverPhase::SessionEnd;
                    self.pending_event = Some(ReceiverEvent::SessionComplete);
                } else {
                    self.state = ReceiverPhase::WaitOverAndOut { first_o: false };
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn begin_subpacket(&mut self, payload: Payload, encoding: Encoding) {
        self.buf.clear();
        let phase = if encoding == Encoding::ZHEX {
            SubpacketPhase::SkipTrailer
        } else {
            SubpacketPhase::Reading
        };
        self.state = ReceiverPhase::Subpacket {
            payload,
            encoding,
            phase,
        };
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

    fn process_subpacket(&mut self, input: &mut &[u8]) -> Result<Option<()>, Error> {
        let ReceiverPhase::Subpacket {
            payload,
            encoding,
            ref mut phase,
        } = self.state
        else {
            return Err(Error::InvalidState);
        };
        loop {
            match phase {
                SubpacketPhase::Reading | SubpacketPhase::SkipTrailer => {
                    let Some(byte) = self.decoder.read_byte(input) else {
                        return Ok(None);
                    };
                    match byte {
                        WireByte::Plain(b)
                            if *phase == SubpacketPhase::SkipTrailer
                                && matches!(b & 0x7f, 0x0d | 0x0a | 0x11 | 0x13) =>
                        {
                            continue;
                        }
                        WireByte::Escaped(b) => {
                            if let Ok(packet) = SubpacketType::try_from(b) {
                                let checksum =
                                    Checksum::compute(&mut self.crc, encoding, &self.buf, Some(b));
                                *phase = SubpacketPhase::Crc(packet, RxCrc::new(checksum));
                                continue;
                            }
                        }
                        WireByte::Plain(_) => {}
                    }
                    self.buf.push(byte.decoded())?;
                    *phase = SubpacketPhase::Reading;
                }
                SubpacketPhase::Crc(packet, trailer) => {
                    let packet = *packet;
                    match trailer.read_and_verify(&mut self.decoder, input) {
                        Ok(Some(())) => self.accept_subpacket(payload, encoding, packet)?,
                        Ok(None) => return Ok(None),
                        Err(err) if payload == Payload::Data => {
                            return self.recover_corrupt_subpacket(err);
                        }
                        Err(err) => return Err(err),
                    }
                    return Ok(Some(()));
                }
            }
        }
    }

    fn accept_subpacket(
        &mut self,
        payload: Payload,
        encoding: Encoding,
        packet: SubpacketType,
    ) -> Result<(), Error> {
        match payload {
            Payload::Metadata => {
                // The event borrows the name from the payload buffer.
                let offer = self.parse_zfile_buf()?;
                self.count = Position::ZERO;
                self.zrpos_retries = 0;
                self.state = ReceiverPhase::FileAcceptPending;
                if !self.manual_accept {
                    self.accept_file_at(0)?;
                }
                self.pending_event = Some(offer);
            }
            Payload::SenderInit => {
                self.queue_header(ZACK_HEADER)?;
                self.state = ReceiverPhase::SessionBegin;
            }
            Payload::Data if self.buf.is_empty() => self.finish_subpacket(packet, encoding)?,
            Payload::Data => {
                self.state = ReceiverPhase::Writing {
                    packet,
                    encoding,
                    offset: 0,
                };
            }
        }
        Ok(())
    }

    fn finish_subpacket(&mut self, packet: SubpacketType, encoding: Encoding) -> Result<(), Error> {
        let next = self.count.advance(self.buf.len())?;
        if matches!(packet, SubpacketType::ZCRCW | SubpacketType::ZCRCQ) {
            self.queue_header(ZACK_HEADER.with_count(next.get()))?;
        }
        if next != self.count {
            self.zrpos_retries = 0;
        }
        self.count = next;
        self.buf.clear();
        self.state = match packet {
            SubpacketType::ZCRCQ | SubpacketType::ZCRCG => ReceiverPhase::Subpacket {
                payload: Payload::Data,
                encoding,
                phase: SubpacketPhase::Reading,
            },
            SubpacketType::ZCRCW | SubpacketType::ZCRCE => ReceiverPhase::FileWaitingSubpacket,
        };
        Ok(())
    }

    /// Discards the subpacket, requests the data again from the end of the
    /// last good one, and skips input until the next valid header.
    fn recover_corrupt_subpacket(&mut self, err: Error) -> Result<Option<()>, Error> {
        self.zrpos_retries = self.zrpos_retries.saturating_add(1);
        if self.zrpos_retries > MAX_ZRPOS_RETRIES {
            return Err(err);
        }
        self.buf.clear();
        self.queue_zrpos(self.count.get())?;
        self.state = ReceiverPhase::FileWaitingSubpacket;
        self.decoder.enter_resync();
        Ok(Some(()))
    }
}

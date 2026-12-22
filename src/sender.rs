// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (c) 2017-2020 Alexey Arbuzov
// Copyright (c) 2023-2026 Jarkko Sakkinen

//! Sending side of a session.

use crate::ABORT_SEQUENCE;
use crate::api::{Action, Event, FileInfo, Position};
use crate::crc::{Crc, SoftwareCrc};
use crate::error::Error;
use crate::file::{Metadata, encode_metadata, write_zfile};
use crate::header::{Encoding, Frame, Header, ZFIN_HEADER, ZNAK_HEADER, ZRQINIT_HEADER, Zrinit};
use crate::io::Output;
use crate::session::{FileRequest, SenderEvent, SenderPhase};
use crate::wire::{
    Decoder, SUBPACKET_MAX_SIZE, SUBPACKET_PER_ACK, SubpacketType, WIRE_BUF_SIZE, write_subpacket,
};

/// Transfer limits negotiated in `ZRINIT`. A zero buffer length means no limit.
struct ReceiverCaps {
    buffer_len: u16,
    overlapped_io: bool,
    encoding: Encoding,
    escape_control: bool,
}

impl ReceiverCaps {
    fn update(&mut self, header: Header) {
        let (buffer_len, flags) = header.receiver_caps();
        self.buffer_len = buffer_len;
        self.overlapped_io = flags.contains(Zrinit::CANOVIO);
        self.encoding = if flags.contains(Zrinit::CANFC32) {
            Encoding::ZBIN32
        } else {
            Encoding::ZBIN
        };
        // Once requested, protect the link even if later ZRINITs omit ESCCTL.
        self.escape_control |= flags.contains(Zrinit::ESCCTL);
    }

    fn packet_size(&self) -> usize {
        match self.buffer_len {
            0 => SUBPACKET_MAX_SIZE,
            n => SUBPACKET_MAX_SIZE.min(usize::from(n)),
        }
    }

    fn window(&self, streaming_window: usize) -> usize {
        match (self.overlapped_io, self.buffer_len) {
            (false, _) => 1,
            (true, 0) => streaming_window,
            (true, n) => usize::from(n) / self.packet_size(),
        }
    }
}

/// Sends a batch of files.
///
/// Offer each file with [`Sender::start_file`] and call [`Sender::finish`]
/// after the last one. The sender requests the data with
/// [`Action::ReadFile`] and sends it in subpackets of up to
/// [`SUBPACKET_MAX_SIZE`](crate::SUBPACKET_MAX_SIZE) bytes, as many per
/// acknowledgement as the receiver allows. `C` computes the checksums.
pub struct Sender<C = SoftwareCrc> {
    crc: C,
    state: SenderPhase,
    metadata: Metadata,
    file_size: u32,
    caps: ReceiverCaps,
    outgoing: Output<WIRE_BUF_SIZE>,
    decoder: Decoder,
    pending_event: Option<SenderEvent>,
    pending_finish: bool,
    last_file_skipped: bool,
    streaming_window: usize,
}

impl Sender {
    /// Creates a sender that uses [`SoftwareCrc`] and queues `ZRQINIT`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::OutOfMemory`] if `ZRQINIT` does not fit in the output
    /// buffer.
    pub fn new() -> Result<Self, Error> {
        Self::with_crc(SoftwareCrc)
    }
}

impl<C: Crc> Sender<C> {
    /// Creates a sender that uses `crc` and queues `ZRQINIT`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::OutOfMemory`] if `ZRQINIT` does not fit in the output
    /// buffer.
    pub fn with_crc(crc: C) -> Result<Self, Error> {
        let mut sender = Self {
            crc,
            state: SenderPhase::WaitReceiverInit,
            metadata: Metadata::new(),
            file_size: 0,
            caps: ReceiverCaps {
                buffer_len: 0,
                overlapped_io: false,
                encoding: Encoding::ZBIN,
                escape_control: false,
            },
            outgoing: Output::new(),
            decoder: Decoder::new(),
            pending_event: None,
            pending_finish: false,
            last_file_skipped: false,
            streaming_window: SUBPACKET_PER_ACK,
        };
        sender.queue_header(ZRQINIT_HEADER)?;
        Ok(sender)
    }

    /// Sets the number of subpackets sent per acknowledgement to a receiver
    /// that advertises `CANOVIO` and no buffer limit. The default is ten, and
    /// zero counts as one. A receiver with a buffer limit sets its own.
    pub fn set_streaming_window(&mut self, subpackets: usize) {
        self.streaming_window = subpackets.max(1);
    }

    /// Returns whether the receiver skipped the last file reported by
    /// [`Event::FileCompleted`]. Returns `false` before the first completion.
    pub fn last_file_skipped(&self) -> bool {
        self.last_file_skipped
    }

    /// Offers a file, either before the receiver has answered `ZRQINIT` or
    /// after [`Event::FileCompleted`]. The sender copies `info`.
    ///
    /// # Errors
    ///
    /// - [`Error::InvalidState`] if a file is in progress or
    ///   [`Sender::finish`] has been called.
    /// - [`Error::Backpressure`] if output is pending.
    /// - [`Error::UnsupportedFeature`] if `info.size` is `None`.
    /// - [`Error::MalformedFileName`] if the name is empty, contains NUL or is
    ///   longer than 256 bytes.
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

    /// Ends the session after the current file, or now if no file is in
    /// progress.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Backpressure`] if no file is in progress and output is
    /// pending.
    pub fn finish(&mut self) -> Result<(), Error> {
        if self.state == SenderPhase::ReadyForFile {
            self.queue_header(ZFIN_HEADER)?;
            self.state = SenderPhase::WaitFinish;
        }
        self.pending_finish = true;
        Ok(())
    }

    /// Sends `data` as the file data requested by [`Action::ReadFile`].
    ///
    /// # Errors
    ///
    /// - [`Error::InvalidState`] if no data was requested.
    /// - [`Error::UnexpectedEof`] if `data` is empty or longer than requested.
    /// - [`Error::Backpressure`] if output is pending.
    /// - [`Error::OutOfMemory`] if the file position overflows 32 bits.
    pub fn submit_file(&mut self, data: &[u8]) -> Result<(), Error> {
        let SenderPhase::NeedFileData(request) = self.state else {
            return Err(Error::InvalidState);
        };
        let max_len = self.request_len(request.offset);
        if data.is_empty() || data.len() > max_len {
            return Err(Error::UnexpectedEof);
        }
        let next = request.offset.advance(data.len())?;
        let last =
            request.packets_left == 1 || data.len() < max_len || next.get() == self.file_size;
        let kind = if last {
            SubpacketType::ZCRCW
        } else {
            SubpacketType::ZCRCG
        };
        let encoding = self.caps.encoding;
        self.outgoing.queue(|out| {
            if request.needs_header {
                Header::new(encoding, Frame::ZDATA, request.offset.get().to_le_bytes()).write(
                    out,
                    &mut self.crc,
                    self.caps.escape_control,
                )?;
            }
            write_subpacket(
                out,
                &mut self.crc,
                encoding,
                kind,
                data,
                self.caps.escape_control,
            )
        })?;
        self.state = if last {
            SenderPhase::WaitFileAck(next)
        } else {
            SenderPhase::NeedFileData(FileRequest {
                offset: next,
                packets_left: request.packets_left - 1,
                needs_header: false,
            })
        };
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
                offset: request.offset,
                max_len: self.request_len(request.offset),
            };
        }

        Action::Idle
    }

    fn queue_header(&mut self, header: Header) -> Result<(), Error> {
        self.outgoing
            .header(header, &mut self.crc, self.caps.escape_control)
    }

    fn queue_zfile(&mut self) -> Result<(), Error> {
        self.outgoing.queue(|out| {
            write_zfile(
                out,
                &mut self.crc,
                self.caps.encoding,
                &self.metadata,
                self.caps.escape_control,
            )
        })
    }

    fn handle_header(&mut self, header: Header) -> Result<(), Error> {
        match header.frame() {
            Frame::ZRINIT => self.on_zrinit(header),
            Frame::ZRPOS => self.on_zrpos(header.count()),
            Frame::ZACK
                if self.state == SenderPhase::WaitFileAck(Position::new(header.count())) =>
            {
                self.on_zrpos(header.count())
            }
            Frame::ZNAK if self.state == SenderPhase::WaitFilePos => self.queue_zfile(),
            Frame::ZSKIP
                if matches!(
                    self.state,
                    SenderPhase::WaitFilePos
                        | SenderPhase::WaitFileAck(_)
                        | SenderPhase::WaitFileDone
                ) =>
            {
                self.complete_file(header.frame())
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
        if matches!(
            self.state,
            SenderPhase::WaitReceiverInit | SenderPhase::ReadyForFile | SenderPhase::WaitFileDone
        ) {
            self.caps.update(header);
        }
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
            SenderPhase::WaitFileDone => self.complete_file(header.frame())?,
            _ => {}
        }
        Ok(())
    }

    fn on_zrpos(&mut self, offset: u32) -> Result<(), Error> {
        match self.state {
            SenderPhase::WaitReceiverInit => self.queue_header(ZRQINIT_HEADER)?,
            SenderPhase::WaitFilePos | SenderPhase::WaitFileAck(_) | SenderPhase::WaitFileDone => {
                if offset > self.file_size {
                    return Err(Error::MalformedFileSize);
                }
                if offset == self.file_size {
                    self.queue_header(Header::new(
                        self.caps.encoding,
                        Frame::ZEOF,
                        offset.to_le_bytes(),
                    ))?;
                    self.state = SenderPhase::WaitFileDone;
                } else {
                    self.state = SenderPhase::NeedFileData(FileRequest {
                        offset: Position::new(offset),
                        packets_left: self.caps.window(self.streaming_window),
                        needs_header: true,
                    });
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn request_len(&self, offset: Position) -> usize {
        let remaining = self.file_size - offset.get();
        self.caps
            .packet_size()
            .min(usize::try_from(remaining).unwrap_or(usize::MAX))
    }

    fn complete_file(&mut self, response: Frame) -> Result<(), Error> {
        self.last_file_skipped = response == Frame::ZSKIP;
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

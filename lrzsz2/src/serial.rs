// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2017-2020 Alexey Arbuzov
// Copyright (c) 2023-2026 Jarkko Sakkinen

//! Binary device and standard-stream transport.

use anyhow::{Context, Result, ensure};
use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, IsTerminal, Write};

#[cfg(unix)]
use nix::sys::termios::{self, SetArg, Termios};

enum Stream {
    Device(BufReader<File>),
    Stdio(io::Stdin),
}

impl Stream {
    fn device(file: File) -> Self {
        Self::Device(BufReader::with_capacity(zmodem2::SUBPACKET_MAX_SIZE, file))
    }
}

/// Blocking connection to the peer. Call [`Wire::feed`] only on
/// [`zmodem2::Action::Idle`], after writing all pending output.
pub struct Wire {
    stream: Stream,
    #[cfg(unix)]
    saved: Option<Termios>,
}

impl Wire {
    /// Opens the serial device `path`, or standard input and output if `path`
    /// is `None`.
    ///
    /// # Errors
    ///
    /// Returns the error from opening or configuring the device.
    pub fn open(path: Option<&str>) -> Result<Self> {
        Self::open_port(path)
            .with_context(|| format!("open {}", path.unwrap_or("standard streams")))
    }

    #[cfg(unix)]
    fn open_port(path: Option<&str>) -> io::Result<Self> {
        let stream = match path {
            Some(path) => Stream::device(OpenOptions::new().read(true).write(true).open(path)?),
            None => Stream::Stdio(io::stdin()),
        };
        let mut port = Self {
            stream,
            saved: None,
        };
        if path.is_some() || port.fd().is_terminal() {
            let original = termios::tcgetattr(port.fd())?;
            let mut raw = original.clone();
            termios::cfmakeraw(&mut raw);
            termios::tcsetattr(port.fd(), SetArg::TCSANOW, &raw)?;
            port.saved = Some(original);
        }
        Ok(port)
    }

    #[cfg(unix)]
    fn fd(&self) -> std::os::fd::BorrowedFd<'_> {
        use std::os::fd::AsFd;
        match &self.stream {
            Stream::Device(file) => file.get_ref().as_fd(),
            Stream::Stdio(stdin) => stdin.as_fd(),
        }
    }

    #[cfg(windows)]
    fn open_port(path: Option<&str>) -> io::Result<Self> {
        use std::num::NonZeroU32;
        use std::os::windows::fs::OpenOptionsExt;
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Devices::Communication::{
            COMMTIMEOUTS, DCB, GetCommState, NOPARITY, ONESTOPBIT, SetCommState, SetCommTimeouts,
        };
        let Some(path) = path else {
            if io::stdin().is_terminal() || io::stdout().is_terminal() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "use --port COM3 or redirect both standard streams to binary pipes",
                ));
            }
            return Ok(Self {
                stream: Stream::Stdio(io::stdin()),
            });
        };
        let name = path
            .strip_prefix(r"\\?\")
            .or_else(|| path.strip_prefix(r"\\.\"))
            .unwrap_or(path);
        let number = name
            .split_at_checked(3)
            .filter(|(prefix, _)| prefix.eq_ignore_ascii_case("COM"))
            .and_then(|(_, digits)| digits.parse::<NonZeroU32>().ok())
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "expected COM port, e.g. COM12")
            })?;
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(0)
            .open(format!(r"\\.\COM{number}"))?;
        let handle = file.as_raw_handle();
        let mut dcb = DCB {
            DCBlength: size_of::<DCB>() as u32,
            ..Default::default()
        };
        // SAFETY: file owns the handle throughout each synchronous call. The
        // DCB and timeouts are initialized and live until the calls return.
        unsafe {
            if GetCommState(handle, &mut dcb) == 0 {
                return Err(io::Error::last_os_error());
            }
            // Preserve the configured baud rate. Enable binary mode, DTR and RTS.
            dcb._bitfield = 1 | (1 << 4) | (1 << 12);
            dcb.ByteSize = 8;
            dcb.Parity = NOPARITY;
            dcb.StopBits = ONESTOPBIT;
            if SetCommState(handle, &dcb) == 0 {
                return Err(io::Error::last_os_error());
            }
            // Return buffered data immediately or wait for the first byte.
            let timeouts = COMMTIMEOUTS {
                ReadIntervalTimeout: u32::MAX,
                ReadTotalTimeoutMultiplier: u32::MAX,
                ReadTotalTimeoutConstant: 10_000,
                WriteTotalTimeoutMultiplier: 0,
                WriteTotalTimeoutConstant: 30_000,
            };
            if SetCommTimeouts(handle, &timeouts) == 0 {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(Self {
            stream: Stream::device(file),
        })
    }

    /// Passes buffered input to `submit` and retains any unconsumed suffix.
    ///
    /// # Errors
    ///
    /// Returns an error on EOF, a failed read or submission, or if `submit`
    /// reports zero bytes or more than it received.
    pub fn feed(
        &mut self,
        submit: impl FnOnce(&[u8]) -> Result<usize, zmodem2::Error>,
    ) -> Result<()> {
        #[cfg(windows)]
        let is_device = matches!(self.stream, Stream::Device(_));
        let mut lock;
        let reader: &mut dyn BufRead = match &mut self.stream {
            Stream::Device(file) => file,
            Stream::Stdio(stdin) => {
                lock = stdin.lock();
                &mut lock
            }
        };
        let pending = loop {
            match reader.fill_buf() {
                Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
                result => break result.context("read wire data")?,
            }
        };
        #[cfg(windows)]
        if is_device && pending.is_empty() {
            return Err(io::Error::from(io::ErrorKind::TimedOut)).context("read wire data");
        }
        ensure!(
            !pending.is_empty(),
            "peer closed the connection during transfer"
        );
        let consumed = submit(pending)?;
        ensure!(
            (1..=pending.len()).contains(&consumed),
            "invalid wire progress: {consumed}"
        );
        reader.consume(consumed);
        Ok(())
    }

    /// Writes all of `data` and returns its length for `wire_written`.
    ///
    /// # Errors
    ///
    /// Returns the first write or flush error.
    pub fn write(&mut self, data: &[u8]) -> Result<usize> {
        match &mut self.stream {
            Stream::Device(file) => file.get_mut().write_all(data),
            Stream::Stdio(_) => {
                let mut out = io::stdout().lock();
                out.write_all(data).and_then(|()| out.flush())
            }
        }
        .context("write wire data")?;
        Ok(data.len())
    }

    /// Writes the action queued by `abort` and returns the original error,
    /// adding context if the peer could not be notified.
    pub fn cancel(&mut self, action: zmodem2::Action<'_>, cause: anyhow::Error) -> anyhow::Error {
        let zmodem2::Action::WriteWire(bytes) = action else {
            return cause.context("missing cancel sequence");
        };
        match self.write(bytes) {
            Ok(_) => cause,
            Err(err) => cause.context(format!("failed to cancel transfer: {err:#}")),
        }
    }
}

#[cfg(unix)]
impl Drop for Wire {
    fn drop(&mut self) {
        if let Some(saved) = &self.saved {
            if let Err(err) = termios::tcsetattr(self.fd(), SetArg::TCSANOW, saved) {
                eprintln!("restore terminal: {err}");
            }
        }
    }
}

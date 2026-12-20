// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2017-2020 Alexey Arbuzov
// Copyright (c) 2023-2026 Jarkko Sakkinen

//! Binary device and standard-stream transport.

use std::fs::{File, OpenOptions};
use std::io::{self, IsTerminal, Read, Write};

#[cfg(unix)]
use nix::sys::termios::{self, SetArg, Termios};

pub(crate) struct Port {
    device: Option<File>,
    stdin: io::Stdin,
    #[cfg(unix)]
    saved: Option<Termios>,
}

impl Port {
    #[cfg(unix)]
    pub(crate) fn open(path: Option<&str>) -> io::Result<Self> {
        let device = path
            .map(|p| OpenOptions::new().read(true).write(true).open(p))
            .transpose()?;
        let mut port = Self {
            device,
            stdin: io::stdin(),
            saved: None,
        };
        if port.device.is_some() || port.stdin.is_terminal() {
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
        match &self.device {
            Some(file) => file.as_fd(),
            None => self.stdin.as_fd(),
        }
    }

    #[cfg(windows)]
    pub(crate) fn open(path: Option<&str>) -> io::Result<Self> {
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
                device: None,
                stdin: io::stdin(),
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
            device: Some(file),
            stdin: io::stdin(),
        })
    }

    pub(crate) fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let Some(file) = &mut self.device else {
            return self.stdin.read(buf);
        };
        let n = file.read(buf)?;
        #[cfg(windows)]
        if n == 0 {
            return Err(io::ErrorKind::TimedOut.into());
        }
        Ok(n)
    }

    pub(crate) fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        match &mut self.device {
            Some(file) => file.write_all(bytes),
            None => {
                let mut out = io::stdout().lock();
                out.write_all(bytes)?;
                out.flush()
            }
        }
    }
}

#[cfg(unix)]
impl Drop for Port {
    fn drop(&mut self) {
        if let Some(saved) = &self.saved {
            if let Err(err) = termios::tcsetattr(self.fd(), SetArg::TCSANOW, saved) {
                eprintln!("restore terminal: {err}");
            }
        }
    }
}

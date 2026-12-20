// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2017-2020 Alexey Arbuzov
// Copyright (c) 2023-2026 Jarkko Sakkinen

//! Transport and progress reporting for `rz2` and `sz2`.

mod serial;

use anyhow::{Context, Result, ensure};
use indicatif::{ProgressBar, ProgressStyle};
use std::io::{self, IsTerminal};
use std::ops::Range;
use std::path::Path;

const INPUT_CAPACITY: usize = 4096;

/// A blocking connection with one bounded read buffer. Read only on
/// [`zmodem2::Action::Idle`] so both peers can send their initial header.
pub struct Wire {
    port: serial::Port,
    input: [u8; INPUT_CAPACITY],
    pending: Range<usize>,
}

impl Wire {
    /// Open a serial device or use standard input and output for `None`.
    ///
    /// # Errors
    ///
    /// Returns the OS error if opening or configuring the port fails.
    pub fn open(path: Option<&str>) -> Result<Self> {
        let port = serial::Port::open(path)
            .with_context(|| format!("open {}", path.unwrap_or("standard streams")))?;
        Ok(Self {
            port,
            input: [0; INPUT_CAPACITY],
            pending: 0..0,
        })
    }

    /// Write the entire frame and return its length for `wire_written`.
    ///
    /// # Errors
    ///
    /// Returns the first write or flush error.
    pub fn write(&mut self, data: &[u8]) -> Result<usize> {
        self.port.write(data).context("write wire data")?;
        Ok(data.len())
    }

    /// Submit buffered bytes, reading only when the previous input is consumed.
    ///
    /// # Errors
    ///
    /// Returns an error on EOF, a failed read, or invalid protocol progress.
    pub fn feed(
        &mut self,
        submit: impl FnOnce(&[u8]) -> Result<usize, zmodem2::Error>,
    ) -> Result<()> {
        if self.pending.is_empty() {
            let n = loop {
                match self.port.read(&mut self.input) {
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    result => break result.context("read wire data")?,
                }
            };
            ensure!(n != 0, "peer closed the connection during transfer");
            self.pending = 0..n;
        }
        let pending = &self.input[self.pending.clone()];
        let consumed = submit(pending)?;
        ensure!(
            (1..=pending.len()).contains(&consumed),
            "invalid wire progress: {consumed}"
        );
        self.pending.start += consumed;
        Ok(())
    }
}

/// Report progress on standard error when it is a terminal.
///
/// # Errors
///
/// Returns an error if the progress bar template is invalid.
pub fn progress(path: &Path, size: u64, hide: bool) -> Result<ProgressBar> {
    if hide || !io::stderr().is_terminal() {
        return Ok(ProgressBar::hidden());
    }
    let style = ProgressStyle::with_template(
        "{spinner} [{elapsed_precise}] {msg} [{bar:40}] {bytes}/{total_bytes} ({eta})",
    )?
    .progress_chars("=>-");
    Ok(ProgressBar::new(size)
        .with_style(style)
        .with_message(path.display().to_string()))
}

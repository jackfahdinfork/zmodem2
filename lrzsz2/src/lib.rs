// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2017-2020 Alexey Arbuzov
// Copyright (c) 2023-2026 Jarkko Sakkinen

//! Transport and progress reporting for `rz2` and `sz2`.

mod serial;

use anyhow::Result;
use indicatif::{ProgressBar, ProgressStyle};
pub use serial::Wire;
use std::io::{self, IsTerminal};
use std::path::Path;

/// Returns a progress bar for `path` on standard error, or a hidden one if
/// `hide` is set or standard error is not a terminal.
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
        .with_message(format!("{:?}", path.as_os_str())))
}

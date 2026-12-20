// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2017-2020 Alexey Arbuzov
// Copyright (c) 2023-2026 Jarkko Sakkinen

//! Receive a ZMODEM batch into a single directory.

use anyhow::{Context, Result, bail, ensure};
use argh::FromArgs;
use indicatif::ProgressBar;
use lrzsz2::{Wire, progress};
use std::io::Write;
use std::path::{Path, PathBuf};
use tempfile::NamedTempFile;
use zmodem2::{Action, Event, FileInfo, Receiver};

#[derive(FromArgs)]
/// Receive files using ZMODEM.
struct Arguments {
    /// serial device or COM port [default: stdin/stdout]
    #[argh(option, short = 'p')]
    port: Option<String>,
    /// replace existing destination files after a complete transfer
    #[argh(switch)]
    overwrite: bool,
    /// disable progress bars
    #[argh(switch)]
    no_progress: bool,
    /// print version information and exit
    #[argh(switch)]
    version: bool,
    /// destination directory [default: current directory]
    #[argh(positional)]
    path: Option<PathBuf>,
}

#[cfg(windows)]
fn is_reserved_device(name: &str) -> bool {
    let stem = name.split_once('.').map_or(name, |(stem, _)| stem);
    let stem = stem.trim_end().to_ascii_uppercase();
    match stem.as_str() {
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$" => true,
        _ => stem
            .strip_prefix("COM")
            .or_else(|| stem.strip_prefix("LPT"))
            .is_some_and(|suffix| {
                matches!(suffix.as_bytes(), [b'0'..=b'9']) || matches!(suffix, "¹" | "²" | "³")
            }),
    }
}

fn destination(dir: &Path, bytes: &[u8]) -> Result<PathBuf> {
    #[cfg(unix)]
    let path = {
        use std::os::unix::ffi::OsStrExt;
        Path::new(std::ffi::OsStr::from_bytes(bytes))
    };
    #[cfg(windows)]
    let path = Path::new(std::str::from_utf8(bytes).context("invalid UTF-8 filename")?);
    let name = path.file_name().context("missing filename")?;
    #[cfg(windows)]
    {
        let text = name.to_str().context("invalid Windows filename")?;
        ensure!(
            !is_reserved_device(text)
                && !text.contains([':', '<', '>', '"', '|', '?', '*'])
                && !text.ends_with([' ', '.'])
                && !text.chars().any(char::is_control),
            "invalid Windows filename: {text:?}"
        );
    }
    Ok(dir.join(name))
}

struct Download {
    file: NamedTempFile,
    path: PathBuf,
    bar: ProgressBar,
    expected: Option<u64>,
    written: u64,
    overwrite: bool,
}

impl Download {
    fn begin(dir: &Path, info: FileInfo<'_>, args: &Arguments) -> Result<Self> {
        let path = destination(dir, info.name)?;
        ensure!(
            args.overwrite || !path.try_exists()?,
            "{:?} already exists",
            path.as_os_str()
        );
        let file = NamedTempFile::new_in(dir)
            .with_context(|| format!("create file in {}", dir.display()))?;
        let expected = info.size.map(|size| u64::from(size.get()));
        let bar = progress(&path, expected.unwrap_or(0), args.no_progress)?;
        Ok(Self {
            file,
            path,
            bar,
            expected,
            written: 0,
            overwrite: args.overwrite,
        })
    }

    fn write_chunk(&mut self, bytes: &[u8]) -> Result<()> {
        let end = self.written + bytes.len() as u64;
        ensure!(
            self.expected.is_none_or(|size| end <= size),
            "{:?} exceeds advertised size",
            self.path.as_os_str()
        );
        self.file
            .write_all(bytes)
            .with_context(|| format!("write {:?}", self.path.as_os_str()))?;
        self.written = end;
        self.bar.set_position(end);
        Ok(())
    }

    fn complete(self) -> Result<()> {
        if let Some(size) = self.expected {
            ensure!(
                self.written == size,
                "{:?}: expected {size} bytes, got {}",
                self.path.as_os_str(),
                self.written
            );
        }
        self.file
            .as_file()
            .sync_all()
            .with_context(|| format!("sync {:?}", self.path.as_os_str()))?;
        if self.overwrite {
            self.file.persist(&self.path)
        } else {
            self.file.persist_noclobber(&self.path)
        }
        .with_context(|| format!("save {:?}", self.path.as_os_str()))?;
        self.bar.finish_and_clear();
        eprintln!("Received {:?}", self.path.as_os_str());
        Ok(())
    }
}

fn main() -> Result<()> {
    let args: Arguments = argh::from_env();
    if args.version {
        println!(concat!(
            env!("CARGO_BIN_NAME"),
            " ",
            env!("CARGO_PKG_VERSION")
        ));
        return Ok(());
    }
    let dir = args.path.as_deref().unwrap_or(Path::new("."));
    ensure!(dir.is_dir(), "{} is not a directory", dir.display());
    let mut wire = Wire::open(args.port.as_deref())?;
    let mut receiver = Receiver::new()?;
    let mut download: Option<Download> = None;
    loop {
        let result = match receiver.poll() {
            Action::WriteWire(bytes) => {
                let written = wire.write(bytes)?;
                receiver.wire_written(written);
                continue;
            }
            Action::WriteFile(bytes) => {
                let n = bytes.len();
                let file = download.as_mut().context("data without a file offer")?;
                file.write_chunk(bytes)
                    .and_then(|()| receiver.file_written(n).map_err(Into::into))
            }
            Action::Event(Event::FileStarted(info)) => {
                ensure!(download.is_none(), "overlapping file offers");
                Download::begin(dir, info, &args).map(|file| download = Some(file))
            }
            Action::Event(Event::FileCompleted) => download
                .take()
                .context("completion without a file offer")?
                .complete(),
            Action::Event(Event::SessionCompleted) => {
                ensure!(download.is_none(), "session ended during file transfer");
                return Ok(());
            }
            Action::Event(Event::Aborted) => bail!("peer aborted transfer"),
            Action::Idle => wire.feed(|input| receiver.submit_wire(input)),
            action => bail!("unexpected receiver action: {action:?}"),
        };
        if let Err(err) = result {
            receiver.abort()?;
            return Err(wire.cancel(receiver.poll(), err));
        }
    }
}

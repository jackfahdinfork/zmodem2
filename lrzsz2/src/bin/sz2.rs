// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2017-2020 Alexey Arbuzov
// Copyright (c) 2023-2026 Jarkko Sakkinen

//! Send a batch of regular files over ZMODEM.

use anyhow::{Context, Result, bail, ensure};
use argh::FromArgs;
use indicatif::ProgressBar;
use lrzsz2::{Wire, progress};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use zmodem2::{Action, Event, FileInfo, Position, SUBPACKET_MAX_SIZE, Sender};

#[derive(FromArgs)]
/// Send files using ZMODEM.
struct Arguments {
    /// serial device or COM port [default: stdin/stdout]
    #[argh(option, short = 'p')]
    port: Option<String>,
    /// disable progress bars
    #[argh(switch)]
    no_progress: bool,
    /// print version information and exit
    #[argh(switch)]
    version: bool,
    /// files to send in order
    #[argh(positional)]
    paths: Vec<String>,
}

struct Upload {
    file: File,
    path: String,
    offset: u64,
    bar: ProgressBar,
}

impl Upload {
    fn begin(sender: &mut Sender, path: String, hide: bool) -> Result<Self> {
        let mut options = File::options();
        options.read(true);
        #[cfg(unix)]
        {
            // Opening a FIFO must not wait for a writer before we can reject it.
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(nix::libc::O_NONBLOCK);
        }
        let file = options
            .open(&path)
            .with_context(|| format!("open {path:?}"))?;
        let metadata = file.metadata().with_context(|| format!("stat {path:?}"))?;
        ensure!(metadata.is_file(), "{path:?} is not a regular file");
        let size = u32::try_from(metadata.len())
            .with_context(|| format!("{path:?} exceeds {} bytes", u32::MAX))?;
        let name = Path::new(&path).file_name().context("missing filename")?;
        let info = FileInfo::new(name.as_encoded_bytes(), Some(Position::new(size)));
        sender
            .start_file(info)
            .with_context(|| format!("offer {path:?}"))?;
        let bar = progress(Path::new(name), metadata.len(), hide)?;
        Ok(Self {
            file,
            path,
            offset: 0,
            bar,
        })
    }

    fn read(&mut self, offset: Position, data: &mut [u8]) -> Result<()> {
        let start = u64::from(offset.get());
        if self.offset != start {
            self.file
                .seek(SeekFrom::Start(start))
                .with_context(|| format!("seek {:?} to {start}", self.path))?;
        }
        self.file
            .read_exact(data)
            .with_context(|| format!("read {:?} at {start}", self.path))?;
        self.offset = start + data.len() as u64;
        self.bar.set_position(self.offset);
        Ok(())
    }

    fn complete(self, skipped: bool) {
        self.bar.finish_and_clear();
        let status = if skipped { "Skipped" } else { "Sent" };
        eprintln!("{status} {:?}", self.path);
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
    let mut paths = args.paths.into_iter();
    let Some(first) = paths.next() else {
        eprintln!("sz2: specify at least one file");
        std::process::exit(2);
    };
    let mut sender = Sender::new()?;
    let mut upload = Some(Upload::begin(&mut sender, first, args.no_progress)?);
    let mut wire = Wire::open(args.port.as_deref())?;
    let mut buf = [0; SUBPACKET_MAX_SIZE];
    loop {
        let result = match sender.poll() {
            Action::WriteWire(bytes) => {
                let written = wire.write(bytes)?;
                sender.wire_written(written);
                continue;
            }
            Action::ReadFile { offset, max_len } => {
                let data = &mut buf[..max_len];
                upload
                    .as_mut()
                    .context("read without a file offer")?
                    .read(offset, data)
                    .and_then(|()| sender.submit_file(data).map_err(Into::into))
            }
            Action::Event(Event::FileCompleted) => {
                upload
                    .take()
                    .context("completion without a file offer")?
                    .complete(sender.last_file_skipped());
                if let Some(path) = paths.next() {
                    Upload::begin(&mut sender, path, args.no_progress)
                        .map(|file| upload = Some(file))
                } else {
                    sender.finish().map_err(Into::into)
                }
            }
            Action::Event(Event::SessionCompleted) => return Ok(()),
            Action::Event(Event::Aborted) => bail!("peer aborted transfer"),
            Action::Idle => wire.feed(|input| sender.submit_wire(input)),
            action => bail!("unexpected sender action: {action:?}"),
        };
        if let Err(err) = result {
            sender.abort();
            return Err(wire.cancel(sender.poll(), err));
        }
    }
}

// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2017-2020 Alexey Arbuzov
// Copyright (c) 2023-2025 Jarkko Sakkinen

//! Transfer a batch between two pseudo-terminals connected by socat.

#![cfg(unix)]

use std::cmp::min;
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::thread;
use std::time::{Duration, Instant};
use tempfile::TempDir;

const FILE_COUNT: usize = 10;
const FILE_SIZE: usize = 500 * 1024;

const TEST_TIMEOUT_SECS: u64 = 30;

const NAME_PREFIX: &[&str] = &["Laser", "Neon", "Chrome", "Cosmic", "Turbo"];
const NAME_POSTFIX: &[&str] = &["Rider", "Funk", "Dream", "Grid", "System"];
const EXTENSIONS: &[&str] = &["dat", "BIN", "log", "TMP", "txt"];

/// Writes `size_bytes` of a repeating 0 to 255 byte pattern to `path`.
fn create_test_file(path: &Path, size_bytes: usize) {
    let mut file = File::create(path).unwrap();
    let mut buffer = [0u8; 1024];
    for (i, item) in buffer.iter_mut().enumerate() {
        *item = (i % 256) as u8;
    }

    let mut bytes_written = 0;
    while bytes_written < size_bytes {
        let to_write = min(buffer.len(), size_bytes - bytes_written);
        file.write_all(&buffer[..to_write]).unwrap();
        bytes_written += to_write;
    }
}

fn assert_files_equal(path1: &Path, path2: &Path) {
    let mut source = File::open(path1).unwrap();
    let mut dest = File::open(path2).unwrap();
    assert_eq!(
        source.metadata().unwrap().len(),
        dest.metadata().unwrap().len()
    );
    let mut expected = [0; 8192];
    let mut actual = [0; 8192];
    loop {
        let n = source.read(&mut expected).unwrap();
        if n == 0 {
            break;
        }
        dest.read_exact(&mut actual[..n]).unwrap();
        assert_eq!(&expected[..n], &actual[..n], "{}", path2.display());
    }
}

/// Source files, deleted with `dir`.
struct TestFiles {
    _dir: TempDir,
    paths: Vec<PathBuf>,
}

impl TestFiles {
    fn new() -> Self {
        let dir = tempfile::Builder::new()
            .prefix("lrzsz2_test_src_")
            .tempdir()
            .unwrap();
        let mut paths = Vec::new();
        for i in 0..FILE_COUNT {
            let prefix = NAME_PREFIX[i % NAME_PREFIX.len()];
            let postfix = NAME_POSTFIX[i % NAME_POSTFIX.len()];
            let ext = EXTENSIONS[i % EXTENSIONS.len()];
            let filename = format!("{prefix}{postfix}_{i}.{ext}");
            let path = dir.path().join(filename);

            create_test_file(&path, FILE_SIZE);
            paths.push(path);
        }
        Self { _dir: dir, paths }
    }
}

/// Reap all three processes even if an assertion fails.
struct Process(Child);

impl Process {
    fn finished(&mut self, name: &str) -> bool {
        let Some(status) = self.0.try_wait().unwrap() else {
            return false;
        };
        assert!(status.success(), "{name} exited with {status}");
        true
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        if let Err(err) = self.0.kill() {
            eprintln!("kill child: {err}");
        }
        if let Err(err) = self.0.wait() {
            eprintln!("wait for child: {err}");
        }
    }
}

#[test]
fn test_sz2_to_rz2() {
    if let Err(err) = Command::new("socat").arg("-V").output() {
        assert_eq!(err.kind(), std::io::ErrorKind::NotFound, "socat: {err}");
        eprintln!("socat not found, skipping test");
        return;
    }

    let test_files = TestFiles::new();
    let dest_dir = tempfile::Builder::new()
        .prefix("lrzsz2_test_dest_")
        .tempdir()
        .unwrap();

    let pty_dir = tempfile::Builder::new()
        .prefix("lrzsz2_test_pty_")
        .tempdir()
        .unwrap();

    let pty1 = pty_dir.path().join("pty1");
    let pty2 = pty_dir.path().join("pty2");

    let mut socat = Process(
        Command::new("socat")
            .arg(format!("pty,link={},raw,echo=0", pty1.display()))
            .arg(format!("pty,link={},raw,echo=0", pty2.display()))
            .spawn()
            .expect("spawn socat"),
    );
    let deadline = Instant::now() + Duration::from_secs(TEST_TIMEOUT_SECS);
    while !pty1.exists() || !pty2.exists() {
        assert!(
            !socat.finished("socat"),
            "socat exited before creating PTYs"
        );
        assert!(Instant::now() < deadline, "timed out waiting for PTYs");
        thread::sleep(Duration::from_millis(10));
    }

    let mut rz2 = Process(
        Command::new(env!("CARGO_BIN_EXE_rz2"))
            .arg("-p")
            .arg(&pty2)
            .arg(dest_dir.path())
            .spawn()
            .expect("spawn rz2"),
    );
    let mut sz2 = Process(
        Command::new(env!("CARGO_BIN_EXE_sz2"))
            .arg("-p")
            .arg(&pty1)
            .args(&test_files.paths)
            .spawn()
            .expect("spawn sz2"),
    );

    loop {
        let sent = sz2.finished("sz2");
        let received = rz2.finished("rz2");
        if sent && received {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "transfer timed out: sz2 exited={sent}, rz2 exited={received}"
        );
        thread::sleep(Duration::from_millis(10));
    }

    for path in &test_files.paths {
        let filename = path.file_name().unwrap();
        let received_path = dest_dir.path().join(filename);
        assert!(
            received_path.exists(),
            "File '{}' was not received",
            received_path.display()
        );
        assert_files_equal(path, &received_path);
    }
}

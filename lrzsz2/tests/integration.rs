// SPDX-License-Identifier: GPL-3-0-or-later
// Copyright (c) 2017-2020 Alexey Arbuzov
// Copyright (c) 2023-2025 Jarkko Sakkinen

//! Transfer a batch between two pseudo-terminals connected by socat.

#![cfg(unix)]

use std::cmp::min;
use std::fs::File;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::Duration;
use tempfile::TempDir;

const FILE_COUNT: usize = 10;
const FILE_SIZE: usize = 500 * 1024;

const TEST_TIMEOUT_SECS: u64 = 30;

const NAME_PREFIX: &[&str] = &["Laser", "Neon", "Chrome", "Cosmic", "Turbo"];
const NAME_POSTFIX: &[&str] = &["Rider", "Funk", "Dream", "Grid", "System"];
const EXTENSIONS: &[&str] = &["dat", "BIN", "log", "TMP", "txt"];

/// Creates a temporary file with a predictable, patterned content.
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

/// Asserts that two files have the same size and content.
fn assert_files_equal(path1: &Path, path2: &Path) {
    let meta1 = path1.metadata().unwrap();
    let meta2 = path2.metadata().unwrap();
    assert_eq!(
        meta1.len(),
        meta2.len(),
        "File sizes do not match: {} vs {}",
        meta1.len(),
        meta2.len()
    );

    let mut f1 = BufReader::new(File::open(path1).unwrap());
    let mut f2 = BufReader::new(File::open(path2).unwrap());

    loop {
        let buf1 = f1.fill_buf().unwrap();
        let buf2 = f2.fill_buf().unwrap();

        if buf1.is_empty() && buf2.is_empty() {
            break;
        }

        assert_eq!(buf1, buf2, "File contents do not match");

        let len1 = buf1.len();
        let len2 = buf2.len();
        f1.consume(len1);
        f2.consume(len2);
    }
}

/// Manages a set of temporary files for a test run.
struct TestFiles {
    #[allow(dead_code)]
    dir: TempDir,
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
        Self { dir, paths }
    }
}

/// Test that sz2 can send files to rz2 using socat virtual serial ports
///
/// This test requires `socat` to be installed. It creates virtual serial port pairs
/// and runs sz2 and rz2 to verify end-to-end file transfer functionality.
#[test]
#[allow(clippy::zombie_processes)]
fn test_sz2_to_rz2() {
    if Command::new("socat").arg("-V").output().is_err() {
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

    let mut socat_process = Command::new("socat")
        .arg(format!("pty,link={},raw,echo=0", pty1.display()))
        .arg(format!("pty,link={},raw,echo=0", pty2.display()))
        .spawn()
        .expect("Failed to spawn socat");

    thread::sleep(Duration::from_secs(1));

    let mut retries = 10;
    while retries > 0 && (!pty1.exists() || !pty2.exists()) {
        thread::sleep(Duration::from_millis(100));
        retries -= 1;
    }

    if !pty1.exists() || !pty2.exists() {
        let _ = socat_process.kill();
        panic!("socat failed to create PTY symlinks");
    }

    let rz2_dest = dest_dir.path().to_owned();
    let rz2_pty = pty2.clone();

    let rz2_thread = thread::spawn(move || {
        Command::new(env!("CARGO_BIN_EXE_rz2"))
            .arg(&rz2_dest)
            .arg("-p")
            .arg(&rz2_pty)
            .spawn()
            .expect("Failed to spawn rz2")
    });

    thread::sleep(Duration::from_secs(2));

    let sz2_pty = pty1.clone();
    let sz2_paths = test_files.paths.clone();

    let sz2_thread = thread::spawn(move || {
        Command::new(env!("CARGO_BIN_EXE_sz2"))
            .args(&sz2_paths)
            .arg("-p")
            .arg(&sz2_pty)
            .spawn()
            .expect("Failed to spawn sz2")
    });

    let mut rz2_process = rz2_thread.join().unwrap();
    let mut sz2_process = sz2_thread.join().unwrap();

    let timeout = Duration::from_secs(TEST_TIMEOUT_SECS);
    let start = std::time::Instant::now();

    let mut sz2_done = false;
    let mut rz2_done = false;
    let mut files_transferred = false;

    while start.elapsed() < timeout && (!files_transferred || (!sz2_done || !rz2_done)) {
        if !files_transferred {
            let all_files_complete = test_files.paths.iter().all(|path| {
                let filename = path.file_name().unwrap();
                let received_path = dest_dir.path().join(filename);
                if !received_path.exists() {
                    return false;
                }
                let src_size = path.metadata().map(|m| m.len()).unwrap_or(0);
                let dst_size = received_path.metadata().map(|m| m.len()).unwrap_or(0);
                src_size == dst_size && src_size > 0
            });

            if all_files_complete {
                eprintln!(
                    "✓ All {} files transferred successfully",
                    test_files.paths.len()
                );
                files_transferred = true;
                thread::sleep(Duration::from_millis(500));
            }
        }

        if !sz2_done {
            match sz2_process.try_wait() {
                Ok(Some(status)) => {
                    if !status.success() {
                        eprintln!("sz2 exited with status: {}", status);
                    }
                    sz2_done = true;
                }
                Ok(None) => {}
                Err(e) => {
                    eprintln!("Error checking sz2: {}", e);
                    sz2_done = true;
                }
            }
        }

        if !rz2_done {
            match rz2_process.try_wait() {
                Ok(Some(status)) => {
                    if !status.success() {
                        eprintln!("rz2 exited with status: {}", status);
                    }
                    rz2_done = true;
                }
                Ok(None) => {}
                Err(e) => {
                    eprintln!("Error checking rz2: {}", e);
                    rz2_done = true;
                }
            }
        }

        if files_transferred && start.elapsed() > Duration::from_secs(2) {
            eprintln!("Files transferred successfully, forcibly terminating processes");
            break;
        }

        if !sz2_done || !rz2_done {
            thread::sleep(Duration::from_millis(100));
        }
    }

    if !sz2_done {
        let _ = sz2_process.kill();
        let _ = sz2_process.wait();
    }
    if !rz2_done {
        let _ = rz2_process.kill();
        let _ = rz2_process.wait();
    }
    let _ = socat_process.kill();
    let _ = socat_process.wait();

    if !files_transferred {
        panic!("Files were not transferred within timeout");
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

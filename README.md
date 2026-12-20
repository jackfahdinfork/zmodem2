# zmodem2

Rust implementation of the [ZMODEM protocol] and two command-line programs
for Linux and Windows. [sz2(1)] sends a batch of files. [rz2(1)] receives it.
See [lrzsz2] for installation and a serial transfer between Linux and Windows.

## Library

`Sender` and `Receiver` run on a caller-supplied byte stream. Each session
stores its buffers inline. Disable default features for `no_std` targets:

```sh
cargo add zmodem2 --no-default-features
```

Pass a basename and a known size (up to 4,294,967,295 bytes) to
`Sender::start_file`. Call `finish` after the last offer.
The [API documentation] includes a complete transfer in memory.

| `poll()` action | Caller operation |
| --- | --- |
| `WriteWire` | Write a prefix and report its length with `wire_written`. |
| `ReadFile` | Read at the requested offset and call `submit_file`. |
| `WriteFile` | Store the bytes and report the count with `file_written`. |
| `Event` | Handle the file offer, completion or cancellation. |
| `Idle` | Call `submit_wire` and retain the unconsumed suffix. |

`Receiver::new()` acknowledges each subpacket of up to 1,024 bytes.
On a flow-controlled transport, use `Receiver::with_flow_control(0, true)`
for streaming. `Sender::set_streaming_window` sets the number of subpackets
between acknowledgements. The default is ten.

`Receiver::set_manual_file_accept(true)` pauses at `FileStarted`. Call
`accept_file_at(offset)` to resume after a verified prefix, or `skip_file()`
to decline the offer. Keep the stream open until `SessionCompleted`.

`SoftwareCrc` implements CRC-16/XMODEM and CRC-32/ISO-HDLC. Implement `Crc`
to route either checksum to hardware. Pass the provider by value or mutable
reference to `Sender::with_crc` or `Receiver::with_crc`. Each call covers the
unescaped bytes followed by the optional subpacket terminator.

## Build and test

The workspace requires Rust 1.85 or later. On Debian, install `build-essential`,
`lrzsz`, `socat`, `shellcheck` and `mandoc` for the local CI checks.

```sh
rustup component add clippy rustfmt
make
make ci
```

`make ci` checks formatting, Clippy, manuals and README line lengths. It runs
the protocol tests, transfers files with `rz` and `sz`, and connects `rz2`
and `sz2` through two pseudo-terminals. `make docs` builds the API reference
and runs the examples with and without the library's `std` feature.

Woodpecker also checks both Windows targets. To run the same checks locally:

```sh
rustup target add x86_64-pc-windows-gnu aarch64-pc-windows-gnullvm
make ci CI_WINDOWS=1
```

## Releases

Both crates share one version. From a clean `main` branch, run
`make release VERSION=x.y.z` with the next version. The script uses Python 3
to update the manifests and manuals, refreshes `Cargo.lock`, runs CI, commits
the release with a sign-off and signs the Git tag.

Push the commit and tag. Publish `zmodem2` to crates.io before `lrzsz2`.
From the clean tagged checkout, build and inspect the release packages:

```sh
make package
ls target/artifacts
```

| `PLATFORMS` | Output per architecture | Build tools |
| --- | --- | --- |
| `linux-x64 linux-arm64` | Two AppImages | Docker and binfmt for cross builds |
| `win32-x64 win32-arm64` | One ZIP | Zig, cargo-zigbuild, LLVM, zip, unzip |

The default builds all four targets. Set `CONTAINER` to select the container
runtime. Windows builds require the two Rust targets above. Packaging checks
the PE architecture and COM imports. Use the [serial example][lrzsz2] to test
a physical port. Apple Silicon hosts can also select `darwin-arm64` for a
native tarball.

`make ci CI_PACKAGE=1 PLATFORMS='win32-x64 win32-arm64'` builds and verifies
just the Windows packages after CI. Each package has `.sha256` and `.commit`
sidecars. Keep the same `PLATFORMS` selection for `make publish`.

Set `CODEBERG_TOKEN` with repository write access and run `make publish`.
The script verifies the signed tag, remote tag, commit IDs and checksums,
uploads the packages and sidecars to a draft, then publishes it on Codeberg.

## Contributing

Run `make ci` before submitting changes. Keep each commit to one logical
change, follow [Conventional Commits] and sign off with `git commit -s`.
Document public interfaces with runnable examples. Wrap Markdown at 80 columns.

## License

`zmodem2` is available under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE).
It builds on Aleksei Arbuzov's [zmodem] crate. The commands use
[GPL-3.0-or-later](lrzsz2/LICENSE).

[API documentation]: https://docs.rs/zmodem2
[Conventional Commits]: https://www.conventionalcommits.org/en/v1.0.0/
[lrzsz2]: lrzsz2/README.md
[rz2(1)]: man/man1/rz2.1
[sz2(1)]: man/man1/sz2.1
[zmodem]: https://github.com/lexxvir/zmodem
[ZMODEM protocol]: docs/zmodem.txt

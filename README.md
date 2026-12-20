# zmodem2

`zmodem2` implements the [ZMODEM] file transfer protocol in Rust. The sender
and receiver keep their buffers inline and leave the transport, storage and
timers to the caller. Without the default `std` feature, the crate needs only
`core`. The [API documentation] includes a complete transfer.

[lrzsz2] provides the [sz2(1)] and [rz2(1)] commands for Linux and Windows.

## Build and test

The workspace requires Rust 1.85.

```sh
make
make ci
```

Besides formatting, Clippy and the tests, `make ci` repeats the library tests
and examples without `std`, transfers files to and from `rz` and `sz`, and runs
`sz2` against `rz2` over `socat` pseudo-terminals. On Debian, install `lrzsz`,
`socat`, `shellcheck` and `mandoc` for it.

To also lint the Windows code:

```sh
rustup target add x86_64-pc-windows-gnu aarch64-pc-windows-gnullvm
make ci CI_WINDOWS=1
```

## Contributing

Run `make ci` before sending a [pull request][prs]. Keep each commit to one
logical change, follow [Conventional Commits] and sign off with
`git commit -s`. Document every public item and list the error variants it
returns under `# Errors`.

## Releases

Enable Releases in the [Codeberg repository settings][settings] and run
`berg auth login` with a token that has repository write access.

Both crates share a version. On a clean `main` branch, `make release
VERSION=x.y.z` sets the version in the manifests and manuals, runs `make ci`,
commits the change and signs a tag. It requires Python 3 and a Git signing
key. Push the commit and the tag, then publish `zmodem2` to crates.io before
`lrzsz2`.

From a clean checkout of the tag, `make package` writes these packages to
`target/artifacts`, each with a `.sha256` and a `.commit` file:

| System  | x64                      | ARM64                      |
| ------- | ------------------------ | -------------------------- |
| Linux   | `rz2-linux-x64.AppImage` | `rz2-linux-arm64.AppImage` |
|         | `sz2-linux-x64.AppImage` | `sz2-linux-arm64.AppImage` |
| Windows | `lrzsz2-win32-x64.zip`   | `lrzsz2-win32-arm64.zip`   |

`PLATFORMS` selects a space-separated subset of `linux-x64`, `linux-arm64`,
`win32-x64` and `win32-arm64`. On Apple Silicon, `darwin-arm64` builds
`lrzsz2-darwin-arm64.tar.gz`.

The Linux packages build in a container. `CONTAINER` selects the runtime, which
defaults to `docker`, or to `container` on macOS. A foreign architecture
requires binfmt emulation. The Windows packages require Zig, `cargo-zigbuild`,
`llvm-readobj`, `zip`, `unzip` and the two Rust targets above.

`make publish` checks the signed tag, the remote tag and each package's commit
and checksum. It uses the `berg` login, `curl` and `jq` to upload the selected
packages to a draft release on Codeberg, then publishes the release.

## License

`zmodem2` is available under [MIT](LICENSE-MIT) or
[Apache-2.0](LICENSE-APACHE), and `lrzsz2` under
[GPL-3.0-or-later](lrzsz2/LICENSE). Both derive from Alexey Arbuzov's [zmodem]
crate.

[API documentation]: https://docs.rs/zmodem2
[Conventional Commits]: https://www.conventionalcommits.org/en/v1.0.0/
[lrzsz2]: lrzsz2/README.md
[prs]: https://codeberg.org/jarkko/zmodem2/pulls
[rz2(1)]: man/man1/rz2.1
[settings]: https://codeberg.org/jarkko/zmodem2/settings
[sz2(1)]: man/man1/sz2.1
[zmodem]: https://github.com/lexxvir/zmodem
[ZMODEM]: docs/zmodem.txt

# lrzsz2

[sz2(1)] sends regular files over ZMODEM. [rz2(1)] receives a batch into an
existing directory. Both commands use the [zmodem2] Rust library.

## Installation

Download the packages for your architecture and their `.sha256` files from
[releases]. On Linux, save both AppImages and checksums in the same directory.
For x86-64:

```sh
sha256sum -c rz2-linux-x64.AppImage.sha256 sz2-linux-x64.AppImage.sha256
install -Dm755 rz2-linux-x64.AppImage "$HOME/.local/bin/rz2"
install -Dm755 sz2-linux-x64.AppImage "$HOME/.local/bin/sz2"
```

On Windows, verify the x64 or ARM64 ZIP before extracting it. For x64,
compare the hash with `lrzsz2-win32-x64.zip.sha256`:

```powershell
Get-FileHash .\lrzsz2-win32-x64.zip -Algorithm SHA256
Expand-Archive .\lrzsz2-win32-x64.zip -DestinationPath .
cd lrzsz2
.\rz2.exe --version
.\sz2.exe --version
```

To build both programs from the workspace root on Linux or Windows:

```sh
cargo build --locked --release -p lrzsz2 --bins
```

Cargo writes the programs to `target/release`. On Unix, `make install`
installs both commands and their manuals under `/usr/local`. Set `PREFIX` to
change the installation directory and `DESTDIR` to stage a package.

## Serial transfer

Connect two serial ports and configure both ends for the same speed, eight
data bits, no parity and one stop bit. Start the receiver first. For example,
receive on Linux at 115200 baud:

```sh
mkdir -p incoming
stty -F /dev/ttyUSB0 115200 cs8 -cstopb -parenb -crtscts
rz2 --port /dev/ttyUSB0 incoming
```

Send two files from Windows in PowerShell:

```powershell
mode.com COM3: BAUD=115200 PARITY=n DATA=8 STOP=1
.\sz2.exe --port COM3 kernel.img config.txt
```

Both commands preserve the configured port speed. The Windows driver opens the
COM port exclusively, enables DTR and RTS, and times out after 10 seconds
without input. On Unix, the commands restore terminal settings on return.

`rz2` writes one temporary file at a time. It checks the advertised length
before installing the file under its basename. Use `--overwrite` to replace
existing destinations. Files completed before an error remain in place.

## Standard streams

Omit `--port` for a bidirectional binary connection. Connect each process's
standard output to its peer's standard input. The return stream carries
acknowledgements, retransmission requests and the closing handshake. On
Windows, redirect both streams. Diagnostics and progress go to standard error.
Use `--no-progress` to suppress progress bars.

## License

GPL-3.0-or-later. See [LICENSE](LICENSE).

[releases]: https://codeberg.org/jarkko/zmodem2/releases
[rz2(1)]: https://codeberg.org/jarkko/zmodem2/src/branch/main/man/man1/rz2.1
[sz2(1)]: https://codeberg.org/jarkko/zmodem2/src/branch/main/man/man1/sz2.1
[zmodem2]: https://codeberg.org/jarkko/zmodem2

# lrzsz2

[sz2(1)] sends files over ZMODEM and [rz2(1)] receives them, through a serial
port or standard input and output. Both run on Linux and Windows and use the
[zmodem2] library.

## Installation

### Linux

Download the x64 or ARM64 AppImages and their `.sha256` files from the
[releases]. For x64:

```sh
sha256sum -c rz2-linux-x64.AppImage.sha256 sz2-linux-x64.AppImage.sha256
install -Dm755 rz2-linux-x64.AppImage "$HOME/.local/bin/rz2"
install -Dm755 sz2-linux-x64.AppImage "$HOME/.local/bin/sz2"
```

To build from the workspace root instead, run:

```sh
make install PREFIX="$HOME/.local"
```

`make install` writes `bin/rz2`, `bin/sz2` and their manuals under `PREFIX`,
which defaults to `/usr/local`. `cargo install lrzsz2` installs only the
executables.

### Windows

Use the ZIP and `.sha256` file from the same release. For ARM64, replace `x64`
with `arm64` in the filename.

```powershell
$zip = 'lrzsz2-win32-x64.zip'
$expected = (Get-Content "$zip.sha256").Split(' ')[0]
if ((Get-FileHash $zip).Hash -ne $expected) { throw 'Checksum mismatch' }
Expand-Archive $zip -DestinationPath .
Set-Location lrzsz2
.\rz2.exe --version
```

## Usage

Set both serial ports to the same speed. To receive into an existing directory
on Linux:

```sh
stty -F /dev/ttyUSB0 115200
rz2 -p /dev/ttyUSB0 incoming
```

To send two files from Windows:

```powershell
mode.com COM3 BAUD=115200
.\sz2.exe -p COM3 kernel.img config.txt
```

Without `-p`, the commands use standard input and output. To send a file over
SSH:

```sh
mkfifo reply
sz2 kernel.img < reply | ssh host rz2 incoming > reply
```

[rz2(1)] describes how files are stored and [sz2(1)] which files can be sent.

## License

[GPL-3.0-or-later](LICENSE)

[releases]: https://codeberg.org/jarkko/zmodem2/releases
[rz2(1)]: https://codeberg.org/jarkko/zmodem2/src/branch/main/man/man1/rz2.1
[sz2(1)]: https://codeberg.org/jarkko/zmodem2/src/branch/main/man/man1/sz2.1
[zmodem2]: https://codeberg.org/jarkko/zmodem2

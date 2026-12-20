#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Copyright (c) 2026 Jarkko Sakkinen
# Run inside the target container from the read-only source archive.

set -euo pipefail
umask 022

platform=$1
host=$2
case "$platform:$(dpkg --print-architecture)" in
	linux-arm64:arm64)
		arch=aarch64
		runtime_sha=00cbdfcf917cc6c0ff6d3347d59e0ca1f7f45a6df1a428a0d6d8a78664d87444
		;;
	linux-x64:amd64)
		arch=x86_64
		runtime_sha=2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d
		;;
	*) echo "wrong container architecture for $platform" >&2; exit 1 ;;
esac

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
url=https://github.com/AppImage/type2-runtime/releases/download/20251108
curl -fsSL --retry 3 "$url/runtime-$arch" -o "$work/runtime"
printf '%s  %s\n' "$runtime_sha" "$work/runtime" | sha256sum -c -

RUSTFLAGS="-C link-arg=-Wl,-rpath,\$ORIGIN/../lib" \
  cargo build --locked --release -p lrzsz2 --bins --target-dir "$work/target"

app=$work/AppDir
licenses=$app/usr/share/licenses/lrzsz2
mkdir -p "$app/usr/bin" "$app/usr/lib" "$licenses" "$app/usr/share/man/man1"
install -m 644 "$(gcc -print-file-name=libgcc_s.so.1)" "$app/usr/lib/"
cp lrzsz2/LICENSE LICENSE-{APACHE,MIT} /usr/share/doc/libgcc-s1/copyright "$licenses/"
cp /usr/share/common-licenses/GPL-3 "$licenses/"
cp lrzsz2/README.md "$app/usr/share/"
cat >"$licenses/AppImage-runtime.LICENSE" <<'EOF'
MIT License

Copyright (c) 2004-23 probonopd

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.

The AppImage runtime executable contains statically linked code from
the following third party libraries, which are licensed under
the following terms:

* musl libc, licensed under the terms of
  https://git.musl-libc.org/cgit/musl/tree/COPYRIGHT
* libfuse, licensed under the terms of
  https://github.com/libfuse/libfuse/blob/master/LGPL2.txt
* squashfuse, licensed under the terms of
  https://github.com/vasi/squashfuse/blob/master/LICENSE
* libzstd, licensed under the terms of
  https://github.com/facebook/zstd/blob/dev/LICENSE
* zlib, licensed under the terms of
  https://zlib.net/zlib_license.html
EOF

[[ $host == arm64 ]] && host=aarch64
for bin in rz2 sz2; do
  install -m 755 "$work/target/release/$bin" "$app/usr/bin/"
  install -m 644 "man/man1/$bin.1" "$app/usr/share/man/man1/"
  ln -s "usr/bin/$bin" "$app/AppRun"
  cat >"$app/$bin.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=$bin
Exec=$bin
Icon=lrzsz2
Categories=Utility;
Terminal=true
EOF
  cat >"$app/lrzsz2.svg" <<'EOF'
<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32">
  <path stroke="#245" stroke-width="3" fill="none" d="M3 9h24l-5-5m7 19H5l5 5"/>
</svg>
EOF
  ln -sf lrzsz2.svg "$app/.DirIcon"
  image=$work/$bin-$platform.AppImage
  mksquashfs "$app" "$work/root.squashfs" -noappend -all-root -no-progress
  cat "$work/runtime" "$work/root.squashfs" > "$image"
  chmod 755 "$image"
  if [[ $host == "$arch" ]]; then
    version=$(APPIMAGE_EXTRACT_AND_RUN=1 "$image" --version)
  else
    # QEMU and Rosetta cannot launch the AppImage runtime's ELF header.
    unsquashfs -no-progress -offset "$(stat -c %s "$work/runtime")" \
      -d "$work/$bin" "$image"
    version=$("$work/$bin/AppRun" --version)
  fi
  [[ $version == "$bin "* ]] || { echo "Bad version: $version" >&2; exit 1; }
  echo "$version"
  install -m 755 "$image" /out/
  rm "$app/AppRun" "$app/$bin.desktop" "$app/usr/bin/$bin" "$app/usr/share/man/man1/$bin.1"
done

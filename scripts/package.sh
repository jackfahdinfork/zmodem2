#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Copyright (c) 2026 Jarkko Sakkinen
set -euo pipefail
cd "$(dirname "$0")/.."
source scripts/platforms.sh
require tar mktemp
CONTAINER=${CONTAINER:-docker}
zigbuild=${CARGO_ZIGBUILD:-cargo-zigbuild}
for platform in "${platforms[@]}"; do
  case $platform in
    linux-*) require "$CONTAINER" ;;
    win32-*) require "$zigbuild" "${ZIG:-zig}" llvm-readobj zip unzip ;;
    darwin-*)
      [[ $(uname -sm) == 'Darwin arm64' ]] || die 'Requires Apple Silicon.'
      require "${CARGO:-cargo}" codesign ;;
  esac
done
mkdir -p target/artifacts
work=$(mktemp -d "$PWD/target/package.XXXXXXXX")
trap 'rm -rf "$work"' EXIT
src=$work/source
out=$work/artifacts
mkdir "$src" "$out"
git archive "$commit" | tar -xf - -C "$src"
export CARGO_TARGET_DIR=$work/build

package_linux() {
  local arch=amd64 image=lrzsz2-package-$platform:local
  if [[ $platform == linux-arm64 ]]; then arch=arm64; fi
  "$CONTAINER" build --platform "linux/$arch" -t "$image" \
    -f "$src/scripts/Containerfile.package-linux" "$src/scripts"
  "$CONTAINER" run --rm --platform "linux/$arch" -u "$(id -u):$(id -g)" \
    -v "$src:/src:ro" -v "$out:/out" "$image" \
    bash scripts/make-appimage.sh "$platform" "$(uname -m)"
}

package_windows() {
  local target=x86_64-pc-windows-gnu machine=AMD64 exe
  if [[ $platform == win32-arm64 ]]; then
    target=aarch64-pc-windows-gnullvm
    machine=ARM64
    export CARGO_TARGET_AARCH64_PC_WINDOWS_GNULLVM_RUSTFLAGS='-C link-arg=-lunwind'
  fi
  CARGO_ZIGBUILD_ZIG_PATH=$(command -v "${ZIG:-zig}")
  export CARGO_ZIGBUILD_ZIG_PATH
  "$zigbuild" clippy --locked --target "$target" --workspace --all-targets -- -D warnings
  "$zigbuild" zigbuild --locked --release --target "$target" -p lrzsz2 --bins
  for exe in rz2.exe sz2.exe; do
    cp "$CARGO_TARGET_DIR/$target/release/$exe" "$bundle/"
    llvm-readobj --file-headers --coff-imports "$bundle/$exe" > "$work/headers"
    grep -Fq "Machine: IMAGE_FILE_MACHINE_$machine " "$work/headers"
    grep -Fq 'Symbol: SetCommState ' "$work/headers"
    grep -Fq 'Symbol: SetCommTimeouts ' "$work/headers"
    if grep -Ei 'Name: lib(gcc|winpthread|stdc\+\+|unwind)' "$work/headers"; then
      die "Unexpected runtime dependency in $exe"
    fi
  done
  (cd "$work/$platform" && zip -qr "$out/lrzsz2-$platform.zip" lrzsz2)
  unzip -tq "$out/lrzsz2-$platform.zip"
}

cd "$src"
for platform in "${platforms[@]}"; do
  echo "==> $platform ($commit)"
  if [[ $platform == linux-* ]]; then
    package_linux
    continue
  fi
  bundle=$work/$platform/lrzsz2
  mkdir -p "$bundle"
  cp lrzsz2/{README.md,LICENSE} LICENSE-{MIT,APACHE} man/man1/{rz2,sz2}.1 "$bundle/"
  if [[ $platform == win32-* ]]; then
    package_windows
  else
    "${CARGO:-cargo}" build --release --locked -p lrzsz2 --bins
    for bin in rz2 sz2; do
      cp "$CARGO_TARGET_DIR/release/$bin" "$bundle/"
      codesign --verify "$bundle/$bin"
      "$bundle/$bin" --version
    done
    COPYFILE_DISABLE=1 tar -czf "$out/lrzsz2-$platform.tar.gz" -C "$work/$platform" lrzsz2
  fi
done
cd "$out"
for file in "${artifacts[@]}"; do
  [[ -s $file ]] || die "Missing package: $file"
  shasum -a 256 "$file" > "$file.sha256"
  printf '%s\n' "$commit" > "$file.commit"
  verify "$file"
done
cd "$work/../.."
[[ $(git rev-parse HEAD) == "$commit" ]] || die 'HEAD changed during packaging.'
mv "$out"/* target/artifacts/

# SPDX-License-Identifier: GPL-3.0-or-later
# Copyright (c) 2026 Jarkko Sakkinen
# shellcheck shell=bash

die() {
  echo "$*" >&2
  exit 1
}

require() {
  local tool
  for tool; do
    command -v "$tool" >/dev/null || die "Missing command: $tool"
  done
}

require git shasum cmp
cd "$(git rev-parse --show-toplevel)" || exit 1
commit=$(git rev-parse HEAD)
status=$(git status --porcelain)
[[ -z $status ]] || die 'Commit changes first: packages are built from HEAD.'
read -r -a platforms <<< "${PLATFORMS:-linux-x64 linux-arm64 win32-x64 win32-arm64}"
[[ ${#platforms[@]} -gt 0 && ${PLATFORMS:-} != *$'\n'* ]] || die 'Expected a space-separated platform list.'
artifacts=()
for platform in "${platforms[@]}"; do
  case $platform in
    linux-x64|linux-arm64) artifacts+=("rz2-$platform.AppImage" "sz2-$platform.AppImage") ;;
    win32-x64|win32-arm64) artifacts+=("lrzsz2-$platform.zip") ;;
    darwin-arm64) artifacts+=("lrzsz2-$platform.tar.gz") ;;
    *) die "Unsupported platform: $platform" ;;
  esac
done
unique=$(printf '%s\n' "${platforms[@]}" | sort -u | wc -l)
(( unique == ${#platforms[@]} )) || die 'Duplicate platform.'

verify() {
  local file=$1
  printf '%s\n' "$commit" | cmp -s - "$file.commit" || die "Wrong commit: $file"
  shasum -a 256 "$file" | cmp -s - "$file.sha256" || die "Wrong digest: $file"
}

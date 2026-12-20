#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Copyright (c) 2026 Jarkko Sakkinen
set -euo pipefail
cd "$(dirname "$0")/.."
CARGO=${CARGO:-cargo}
for tool in "$CARGO" make awk shellcheck mandoc rz sz socat; do
  command -v "$tool" >/dev/null || { echo "Missing command: $tool" >&2; exit 1; }
done
awk 'length > 80 { print FILENAME ":" FNR ": exceeds 80 columns"; bad=1 }
  END { exit bad }' README.md lrzsz2/README.md
shellcheck -x scripts/*.sh
mandoc -T lint man/man1/*.1
"$CARGO" fmt --all -- --check
make all check clippy test docs
if [[ ${CI_WINDOWS:-0} == 1 ]]; then
  for target in x86_64-pc-windows-gnu aarch64-pc-windows-gnullvm; do
    "$CARGO" clippy --locked --workspace --all-targets --target "$target" -- -D warnings
  done
fi
if [[ ${CI_PACKAGE:-0} == 1 ]]; then
  ./scripts/package.sh
fi

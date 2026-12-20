#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Copyright (c) 2026 Jarkko Sakkinen
set -euo pipefail
cd "$(dirname "$0")/.."
CARGO=${CARGO:-cargo}

die() { echo "$*" >&2; exit 1; }
for tool in git python3 "$CARGO"; do
  command -v "$tool" >/dev/null || die "Missing command: $tool"
done
[[ $# == 1 && $1 =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || die 'usage: scripts/release.sh x.y.z'
next=$1
[[ $(git branch --show-current) == main ]] || die 'Release from main.'
status=$(git status --porcelain)
[[ -z $status ]] || die 'Release from a clean checkout.'
[[ -z $(git tag -l "$next") ]] || die "Tag already exists: $next"
package=$("$CARGO" pkgid --locked -p zmodem2)
current=${package##*[@#]}
notes=$(git log --first-parent --format='- %s (%an)' "$current..HEAD")
files=(Cargo.toml lrzsz2/Cargo.toml Cargo.lock man/man1/rz2.1 man/man1/sz2.1)

# Test signing before changing any tracked file.
probe="zmodem2-signing-check-$$"
git tag -s "$probe" -m 'Check release signing'
trap 'git tag -d "$probe" >/dev/null' EXIT
git verify-tag "$probe"
git tag -d "$probe" >/dev/null
trap - EXIT

# Restore only release files if validation fails before the commit.
trap 'git restore --worktree -- "${files[@]}"' EXIT
python3 - "$current" "$next" <<'PY'
import datetime, pathlib, re, sys

old, new = sys.argv[1:]
def parts(version):
    fields = tuple(map(int, version.split('.')))
    if '.'.join(map(str, fields)) != version:
        raise SystemExit(f'invalid version: {version}')
    return fields

if parts(new) <= parts(old):
    raise SystemExit(f'{new} must be greater than {old}')

def replace(file, pattern, replacement):
    path = pathlib.Path(file)
    text, count = re.subn(pattern, replacement, path.read_text(), flags=re.M)
    if count != 1:
        raise SystemExit(f'unexpected release metadata in {file}')
    path.write_text(text)

replace('Cargo.toml', rf'^version = "{re.escape(old)}"$', f'version = "{new}"')
replace('lrzsz2/Cargo.toml', rf'^(zmodem2 = .*version = "){re.escape(old)}"',
        rf'\g<1>{new}"')
for cmd in ('rz2', 'sz2'):
    replace(f'man/man1/{cmd}.1', rf'^\.TH .* "lrzsz2 {re.escape(old)}" "User Commands"$',
            f'.TH {cmd.upper()} 1 "{datetime.date.today()}" "lrzsz2 {new}" "User Commands"')
PY
"$CARGO" metadata --format-version 1 >/dev/null
CI_PACKAGE=0 ./scripts/ci.sh
git commit -s -m "chore(release): Prepare zmodem2 and lrzsz2 $next" \
  -m "Set the workspace version, CLI dependency and manual pages to $next." \
  -- "${files[@]}"
trap - EXIT
sob="Signed-off-by: $(git config user.name) <$(git config user.email)>"
printf 'zmodem2 %s\n\n%s\n\n%s\n' "$next" "$notes" "$sob" | git tag -s "$next" -F -
git verify-tag "$next"
echo "Signed $next. Push the commit and tag before running make publish."

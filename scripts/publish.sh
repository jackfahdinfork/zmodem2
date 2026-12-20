#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Copyright (c) 2026 Jarkko Sakkinen
set -euo pipefail
cd "$(dirname "$0")/.."
source scripts/platforms.sh
require "${CARGO:-cargo}" curl jq mktemp
repo=${CODEBERG_REPO:-jarkko/zmodem2}
[[ $repo =~ ^[[:alnum:]_-]+/[[:alnum:]_.-]+$ ]] || die 'Expected CODEBERG_REPO=OWNER/REPO.'
# berg stores one token per Forgejo instance. Its release command cannot
# upload assets, so use the same login for the Codeberg API.
data_home=${XDG_DATA_HOME:-$HOME/.local/share}
if [[ $data_home != /* ]]; then data_home=$HOME/.local/share; fi
token_file=$data_home/berg-cli/codeberg.org/TOKEN
[[ -f $token_file && -r $token_file && -s $token_file ]] ||
  die 'Log in to codeberg.org with berg auth login before publishing.'
package=$("${CARGO:-cargo}" pkgid --locked -p zmodem2)
version=${package##*[@#]}
ref=refs/tags/$version
git verify-tag "$ref"
[[ $(git rev-parse "$ref^{commit}") == "$commit" ]] || die "Check out $version first."
tag=$(git rev-parse "$ref")
check_tag() {
  local remote
  remote=$(git ls-remote --refs "https://codeberg.org/$repo.git" "$ref")
  [[ $remote == "$tag"$'\t'"$ref" ]] || die "Remote tag differs from $version."
}

mkdir -p target/artifacts
work=$(mktemp -d "$PWD/target/publish.XXXXXXXX")
trap 'rm -rf "$work"' EXIT
for file in "${artifacts[@]}"; do
  for name in "$file" "$file.sha256" "$file.commit"; do
    src=target/artifacts/$name
    [[ -s $src && -f $src && ! -L $src ]] || die "Missing or invalid $src; run make package."
    cp "$src" "$work/"
  done
  (cd "$work" && verify "$file")
done
check_tag
set +x
token=$(<"$token_file")
[[ -n $token && $token != *[[:space:]]* ]] || die 'Invalid Codeberg token; run berg auth login.'
response=$work/response
api() {
  local method=$1 path=$2 status
  shift 2
  status=$(printf 'Authorization: token %s\n' "$token" |
    curl -q --silent --show-error --header @- --request "$method" \
      --output "$response" --write-out '%{http_code}' \
      "https://codeberg.org/api/v1/repos/$repo$path" "$@")
  if [[ $status != 2?? ]]; then
    echo "Codeberg: $method /repos/$repo$path returned HTTP $status" >&2
    jq -Rs 'fromjson? | .message // empty' "$response" >&2
    exit 1
  fi
}

api GET ''
case $(jq -r '.has_releases' "$response") in
  true) ;;
  false) die "Enable Releases at https://codeberg.org/$repo/settings before publishing." ;;
  *) die "Cannot determine whether Releases is enabled for $repo." ;;
esac

git for-each-ref --format='%(contents:subject)%0a%0a%(contents:body)' "$ref" > "$work/notes"
jq -n --arg tag "$version" --rawfile notes "$work/notes" \
  '{tag_name:$tag,name:("zmodem2 "+$tag),body:$notes,draft:true}' > "$work/request"
api POST /releases -H 'Content-Type: application/json' --data-binary "@$work/request"
id=$(jq -er 'select(.draft == true) | .id' "$response")
[[ $id =~ ^[0-9]+$ ]] || die 'Expected a draft release ID.'
echo "Uploading to draft $id"
for file in "${artifacts[@]}"; do
  for name in "$file" "$file.sha256" "$file.commit"; do
    api POST "/releases/$id/assets?name=$name" -F "attachment=@$work/$name"
    jq -e --arg name "$name" '.name == $name and .size > 0' "$response" >/dev/null
  done
done
api GET "/releases/$id"
jq -e --arg tag "$version" --argjson count "$((${#artifacts[@]} * 3))" \
  '.draft and .tag_name == $tag and (.assets | length == $count)' "$response" >/dev/null
check_tag
api PATCH "/releases/$id" -H 'Content-Type: application/json' -d '{"draft":false}'
jq -er 'select(.draft == false) | .html_url' "$response"

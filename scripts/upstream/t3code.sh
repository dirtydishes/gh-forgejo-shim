#!/usr/bin/env bash
# Check that the gateway answers what the newest T3 Code build asks a Forgejo host.
#
# T3 Code ships several builds a day and fails a whole pull request when the gateway refuses one of
# its GraphQL documents. This downloads the newest build, nightlies included, reads its documents
# out as text, running none of it, and holds them to `the_newest_t3_code_is_answered`. The failure
# names each document and field: serve the field, or, if null is right for it, add it to `T3_NULLS`
# in crates/fga-core/src/graphql/tests.rs.
#
# Usage: scripts/upstream/t3code.sh [t3 executable]
#   With an executable, checks that one and downloads nothing. Needs gh, curl, node and cargo.
set -euo pipefail

root="$(cd "$(dirname "$0")/../.." && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

if [ $# -gt 0 ]; then
  t3="$1"
else
  repo=pingdotgg/t3code
  # Newest first, prereleases included. A release whose Linux build is still uploading is skipped.
  tag="$(gh api "repos/$repo/releases?per_page=10" --jq '
    [.[] | select(.draft | not)
         | select(any(.assets[]; .name | test("^t3-.*-linux-x64\\.tar\\.gz$")))
         | select(any(.assets[]; .name == "SHA256SUMS"))][0].tag_name // empty')"
  [ -n "$tag" ] || { echo "::error::no T3 Code release has a Linux build" >&2; exit 1; }
  archive="t3-${tag#v}-linux-x64.tar.gz"
  echo "T3 Code ${tag#v}"
  mkdir "$work/download" "$work/build"
  for file in SHA256SUMS "$archive"; do
    curl -fsSL --retry 5 --retry-delay 30 --retry-all-errors \
      -o "$work/download/$file" "https://github.com/$repo/releases/download/$tag/$file"
  done
  (cd "$work/download" && grep -F "  $archive" SHA256SUMS | sha256sum -c -)
  tar -xzf "$work/download/$archive" -C "$work/build"
  t3="$(find "$work/build" -type f -name t3 -size +10M -print -quit)"
  [ -n "$t3" ] || { echo "::error::$archive holds no t3 executable" >&2; exit 1; }
fi

# The gateway knows T3 Code by this header (`NULL_TOLERANT_CLIENT` in crates/fga-server/src/lib.rs).
if ! grep -aqF '"user-agent":`t3code`' "$t3"; then
  echo "::error::T3 Code no longer names itself t3code, so the gateway refuses unserved fields" >&2
  exit 1
fi

node "$root/scripts/capture/t3code-documents.mjs" "$t3" "$work/documents"
cd "$root"
T3_DOCUMENTS="$work/documents" cargo test --locked -p fga-core --lib \
  the_newest_t3_code_is_answered -- --ignored

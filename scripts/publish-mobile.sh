#!/usr/bin/env bash
# Attach one phone app to the release of a tag. How the mobile workflows call it: mobile/RELEASE.md.
#
#   scripts/publish-mobile.sh [--dry-run] <tag> <folder>
#
# The folder holds one kratos-*.apk or kratos-*.ipa and its .sha256. Everything else (tag ==
# Cargo version, checksum, creating the release when this job is the first) is publish-release.sh.
# With --dry-run the tag may be empty: the current version is used and nothing is uploaded.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
dry=()
if [[ "${1:-}" == --dry-run ]]; then dry=(--dry-run); shift; fi
[[ $# -eq 2 ]] || { echo "usage: publish-mobile.sh [--dry-run] <tag> <folder>" >&2; exit 2; }
tag=$1 folder=$2
if [[ -z "$tag" && ${#dry[@]} -gt 0 ]]; then
  tag=v$(tr -d '\r' < "$here/../Cargo.toml" | sed -n '/^\[workspace\.package\]/,/^\[/s/^version *= *"\([^"]*\)".*/\1/p')
fi

shopt -s nullglob
packages=("$folder"/kratos-*.apk "$folder"/kratos-*.ipa)
[[ ${#packages[@]} -eq 1 ]] || { echo "expected one kratos-*.apk or kratos-*.ipa in '$folder', found ${#packages[@]}" >&2; exit 1; }
exec bash "$here/publish-release.sh" ${dry[@]+"${dry[@]}"} "$tag" - "${packages[0]}" "${packages[0]}.sha256"

#!/usr/bin/env bash
# Publish release assets for a tag. Shared by the Windows, Android and iOS release jobs, which
# may run in any order and at the same time.
#
#   scripts/publish-release.sh [--dry-run] <tag> <notes-file or -> <asset>...
#
# Refuses unless the tag is v<Cargo workspace version> and every asset is covered by a checksum:
# its own <asset>.sha256, or a SHA256SUMS, passed along with it. Creates the release when it is
# missing and uploads (replacing same-named assets). It starts as a prerelease, so "latest" keeps
# pointing at the old version; the call with a notes file (Windows) sets the notes and makes it the
# latest release once its files are there.
# Needs GH_TOKEN and GH_REPO, except with --dry-run.
set -euo pipefail

dry=false
if [[ "${1:-}" == --dry-run ]]; then dry=true; shift; fi
[[ $# -ge 3 ]] || { echo "usage: publish-release.sh [--dry-run] <tag> <notes-file|-> <asset>..." >&2; exit 2; }
tag=$1 notes=$2
shift 2

root=$(cd "$(dirname "$0")/.." && pwd)
version=$(tr -d '\r' < "$root/Cargo.toml" | sed -n '/^\[workspace\.package\]/,/^\[/s/^version *= *"\([^"]*\)".*/\1/p')
[[ -n "$version" ]] || { echo "no [workspace.package] version in Cargo.toml" >&2; exit 1; }
[[ "$tag" == "v$version" ]] || { echo "tag '$tag' does not match the Cargo version $version; not releasing" >&2; exit 1; }
[[ "$notes" == - || -s "$notes" ]] || { echo "notes file '$notes' is missing or empty" >&2; exit 1; }

# Checksums first: a damaged or uncovered asset must never be uploaded.
covered=" "
for file in "$@"; do
  [[ -s "$file" ]] || { echo "asset '$file' is missing or empty" >&2; exit 1; }
  case "$(basename "$file")" in
    SHA256SUMS | *.sha256)
      (cd "$(dirname "$file")" && sha256sum --check --strict "$(basename "$file")")
      covered+="$(tr -d '\r' < "$file" | awk '{ sub(/^\*/, "", $2); printf "%s ", $2 }')"
      ;;
  esac
done
for file in "$@"; do
  name=$(basename "$file")
  [[ "$name" == SHA256SUMS || "$name" == *.sha256 || "$covered" == *" $name "* ]] ||
    { echo "no checksum covers '$name'; not releasing" >&2; exit 1; }
done

pre=false
[[ "$version" == *-* ]] && pre=true
if $dry; then
  echo "dry run: would publish $tag (prerelease=$pre, notes=$notes):"
  ls -l "$@"
  exit 0
fi

# Another job may have created the release already, or be creating it right now.
if ! gh release view "$tag" > /dev/null 2>&1; then
  if [[ "$notes" == - ]]; then text=(--notes "KRATOS $version"); else text=(--notes-file "$notes"); fi
  gh release create "$tag" --verify-tag --prerelease --title "KRATOS $version" "${text[@]}" ||
    gh release view "$tag" > /dev/null
fi
gh release upload "$tag" "$@" --clobber
if [[ "$notes" != - ]]; then
  if $pre; then state=(--prerelease); else state=(--prerelease=false --latest); fi
  gh release edit "$tag" "${state[@]}" --title "KRATOS $version" --notes-file "$notes"
fi
gh release view "$tag" --json url,assets --jq '.url, (.assets[] | "\(.name)  \(.size)")'

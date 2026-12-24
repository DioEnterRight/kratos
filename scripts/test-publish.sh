#!/usr/bin/env bash
# Tests publish-release.sh and publish-mobile.sh against a stand-in for gh. Uploads nothing.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
version=$(tr -d '\r' < "$here/../Cargo.toml" | sed -n '/^\[workspace\.package\]/,/^\[/s/^version *= *"\([^"]*\)".*/\1/p')

# Records its arguments; `release view` answers whether $work/exists is there, `create` makes it.
mkdir "$work/bin"
cat > "$work/bin/gh" <<STUB
#!/usr/bin/env bash
printf '%s\n' "\$*" >> "$work/calls"
case "\$1 \$2" in
  "release view") [[ -e "$work/exists" ]] ;;
  "release create") touch "$work/exists" ;;
esac
STUB
chmod +x "$work/bin/gh"
export PATH="$work/bin:$PATH"

expect() { # expect <ok|refused> <name> <command...>
  local want=$1 name=$2 got=ok
  shift 2
  : > "$work/calls"
  "$@" > "$work/out" 2>&1 || got=refused
  [[ "$got" == "$want" ]] || { echo "FAIL: $name: $got, wanted $want"; cat "$work/out"; exit 1; }
  if [[ "$want" == refused && -s "$work/calls" ]]; then echo "FAIL: $name: called gh although it refused"; cat "$work/calls"; exit 1; fi
  echo "  ok: $name"
}
called() { grep -qF -- "$1" "$work/calls" || { echo "FAIL: gh was not called with '$1'"; cat "$work/calls"; exit 1; }; }
not_called() { ! grep -qF -- "$1" "$work/calls" || { echo "FAIL: gh was called with '$1'"; exit 1; }; }

package() { # package <folder> <file>
  mkdir -p "$work/$1"
  echo "content of $2" > "$work/$1/$2"
  (cd "$work/$1" && sha256sum "$2" > "$2.sha256")
}
mobile() { bash "$here/publish-mobile.sh" "$@"; }

package android kratos-android-debugsigned.apk
expect ok "the first job creates the release" mobile "v$version" "$work/android"
called "release create v$version"
called "--prerelease"
not_called "--prerelease=false"
not_called "--latest"
called "kratos-android-debugsigned.apk.sha256"
package ios kratos-ios-unsigned.ipa
expect ok "a later job only uploads" mobile "v$version" "$work/ios"
not_called "release create"
not_called "release edit"
called "release upload v$version"

echo "notes" > "$work/notes.md"
expect ok "the Windows job sets the notes" bash "$here/publish-release.sh" "v$version" "$work/notes.md" "$work"/android/*
called "--notes-file $work/notes.md"
[[ "$version" == *-* ]] || called "--prerelease=false --latest"
grep -n -m1 "release upload" "$work/calls" | cut -d: -f1 > "$work/upload"
grep -n -m1 "release edit" "$work/calls" | cut -d: -f1 > "$work/edit"
[[ $(< "$work/upload") -lt $(< "$work/edit") ]] || { echo "FAIL: the release was made the latest before its files were there"; exit 1; }
rm "$work/exists"
expect ok "the Windows job creates the release when it is first" bash "$here/publish-release.sh" "v$version" "$work/notes.md" "$work"/android/*
called "release create v$version --verify-tag --prerelease --title"

expect ok "dry run without a tag" mobile --dry-run "" "$work/ios"
[[ ! -s "$work/calls" ]] || { echo "FAIL: a dry run called gh"; exit 1; }

expect refused "a tag that is not the Cargo version" mobile v999.0.0 "$work/android"
expect refused "an empty tag" mobile "" "$work/android"
package damaged kratos-android.apk
echo "changed" >> "$work/damaged/kratos-android.apk"
expect refused "a package that does not match its checksum" mobile "v$version" "$work/damaged"
package bare kratos-ios-unsigned.ipa
rm "$work/bare/kratos-ios-unsigned.ipa.sha256"
expect refused "a package without a checksum" mobile "v$version" "$work/bare"
package two kratos-android.apk
package two kratos-android-debugsigned.apk
expect refused "two packages in one folder" mobile "v$version" "$work/two"
mkdir "$work/none"
expect refused "an empty folder" mobile "v$version" "$work/none"
echo "publish scripts: all passed"

# prune-caches.sh: a stand-in with one cache of a branch that is gone and one of a live branch.
cat > "$work/bin/gh" <<STUB
#!/usr/bin/env bash
printf '%s\n' "\$*" >> "$work/calls"
case "\$*" in
  *DELETE*) if [[ -e "$work/delete" ]]; then cat "$work/delete" >&2; exit 1; fi ;;
  *actions/caches*) echo '{"id":1,"size_in_bytes":2097152,"ref":"refs/heads/gone","key":"a","created_at":"1"}'
    echo '{"id":2,"size_in_bytes":1048576,"ref":"refs/heads/main","key":"b","created_at":"1"}' ;;
  */branches*) [[ ! -e "$work/no-branches" ]] || exit 1; echo refs/heads/main ;;
  */pulls*) echo refs/pull/7/merge ;;
esac
STUB
export GH_REPO=owner/name
printed() { grep -qF -- "$1" "$work/out" || { echo "FAIL: did not print '$1'"; cat "$work/out"; exit 1; }; }
prune() { # prune <ok|refused> <name>
  local got=ok
  : > "$work/calls"
  bash "$here/prune-caches.sh" > "$work/out" 2>&1 || got=refused
  [[ "$got" == "$1" ]] || { echo "FAIL: $2: $got, wanted $1"; cat "$work/out"; exit 1; }
  echo "  ok: $2"
}
prune ok "only the cache of the branch that is gone is deleted"
called "DELETE repos/owner/name/actions/caches/1"
not_called "actions/caches/2"
printed "1 MB kept, 2 MB freed"
echo "gh: Not Found (HTTP 404)" > "$work/delete"
prune ok "a cache another run deleted is no failure"
printed "already gone"
echo "gh: Resource not accessible by integration (HTTP 403)" > "$work/delete"
prune refused "a cache that cannot be deleted is reported"
printed "3 MB kept, 0 MB freed"
rm "$work/delete"
touch "$work/no-branches"
prune refused "no answer about the branches deletes nothing"
not_called DELETE
echo "cache prune: all passed"

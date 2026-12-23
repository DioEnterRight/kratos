#!/usr/bin/env bash
# Keep the Actions cache under GitHub's 10 GB per repository: delete caches of branches and pull
# requests that are gone, and all but the newest cache of each kind on a branch (every change of
# Cargo.lock leaves the previous one behind). Needs GH_TOKEN with actions: write and GH_REPO.
#
#   scripts/prune-caches.sh [--dry-run]
set -euo pipefail

dry=false
[[ "${1:-}" != --dry-run ]] || dry=true

caches=$(gh api --paginate "repos/$GH_REPO/actions/caches?per_page=100" --jq '.actions_caches[]' | jq -s .)
live=$( { gh api --paginate "repos/$GH_REPO/branches?per_page=100" --jq '.[] | "refs/heads/" + .name'
  gh api --paginate "repos/$GH_REPO/pulls?state=open&per_page=100" --jq '.[] | "refs/pull/\(.number)/merge"'; } | jq -R . | jq -s .)
[[ "$live" != "[]" ]] || { echo "no live branches found: not pruning" >&2; exit 1; }

# A rust-cache key ends in two hashes (environment, lock file); the rest names the kind.
doomed=$(jq -r --argjson live "$live" '
  (map(select(.ref as $r | $live | index($r) | not)) | map(. + {why: "branch is gone"})) as $gone
  | (map(select(.ref as $r | $live | index($r)))
     | group_by([.ref, (.key | sub("-[0-9a-f]{8}-[0-9a-f]{8}$"; ""))])
     | map(sort_by(.created_at) | .[:-1][]) | map(. + {why: "replaced by a newer one"})) as $old
  | ($gone + $old)[] | [.id, .size_in_bytes, .ref, .why, .key] | @tsv' <<< "$caches")

freed=0
while IFS=$'\t' read -r id size ref why key; do
  [[ -n "$id" ]] || continue
  echo "delete $((size / 1048576)) MB  $ref  $key  ($why)"
  # Another run may have deleted it first.
  $dry || gh api -X DELETE "repos/$GH_REPO/actions/caches/$id" > /dev/null || echo "  already gone"
  freed=$((freed + size))
done <<< "$doomed"
total=$(jq 'map(.size_in_bytes) | add // 0' <<< "$caches")
echo "Actions cache: $(((total - freed) / 1048576)) MB kept, $((freed / 1048576)) MB freed, limit 10240 MB"

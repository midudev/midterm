#!/usr/bin/env bash
# Attaches files to a release concurrently, replacing any existing ones:
#
#   scripts/upload-release.sh vX.Y.Z FILE…
#
# Used by .github/workflows/release.yml. Roughly one in six connections to uploads.github.com stalls
# at 0.7 MB/s while others upload 12 MB in 2 s: any upload that misses its deadline is aborted and
# retried so it usually lands on a faster connection.
set -euo pipefail
tag=$1
shift
repo=${GH_REPO:?Falta GH_REPO}
release=$(gh release view "$tag" --json databaseId --jq .databaseId)

# An interrupted upload still leaves the asset name taken.
remove() {
  gh api --paginate "repos/$repo/releases/$release/assets" --jq ".[] | select(.name == \"$1\") | .id" |
    while read -r id; do gh api --silent -X DELETE "repos/$repo/releases/assets/$id"; done
}

upload() {
  local file=$1 name=${1##*/} seconds
  # With --speed-limit it takes up to 8 s to notice because queued data counts as sent.
  for seconds in 2.5 3 4 6 300; do
    remove "$name"
    # Pass the token via stdin so other processes cannot read it from argv.
    if curl --config - --fail --silent --show-error --output /dev/null --max-time "$seconds" \
      --write-out "$name: %{time_total} s of $seconds\n" --header 'Content-Type: application/octet-stream' \
      --data-binary "@$file" "https://uploads.github.com/repos/$repo/releases/$release/assets?name=$name" \
      <<<"header = \"Authorization: Bearer ${GH_TOKEN:?Falta GH_TOKEN}\""; then
      return
    fi
  done
  return 1
}

pids=()
for file in "$@"; do
  upload "$file" &
  pids+=("$!")
done
failed=0
for pid in "${pids[@]}"; do wait "$pid" || failed=1; done
exit "$failed"

#!/usr/bin/env bash
# Adjunta ficheros a una release, todos a la vez, y sustituye los que ya estén:
#
#   scripts/upload-release.sh vX.Y.Z FICHERO…
#
# Lo usa .github/workflows/release.yml. Una de cada seis conexiones con uploads.github.com se queda en
# 0,7 MB/s, cuando las demás suben 12 MB en 2 s: la que se pasa de plazo se corta y se repite, que suele
# tocar en otra.
set -euo pipefail
tag=$1
shift
repo=${GH_REPO:?Falta GH_REPO}
release=$(gh release view "$tag" --json databaseId --jq .databaseId)

# Un corte a medias también deja el nombre ocupado.
remove() {
  gh api --paginate "repos/$repo/releases/$release/assets" --jq ".[] | select(.name == \"$1\") | .id" |
    while read -r id; do gh api --silent -X DELETE "repos/$repo/releases/assets/$id"; done
}

upload() {
  local file=$1 name=${1##*/} seconds
  # Con --speed-limit tarda hasta 8 s en darse cuenta: cuenta como enviado lo que aún está en la cola.
  for seconds in 2.5 3 4 6 300; do
    remove "$name"
    # La clave, por la entrada: en los argumentos la vería cualquier proceso.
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

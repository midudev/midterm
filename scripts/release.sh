#!/usr/bin/env bash
# Publica Midterm desde el Mac del mantenedor. Las credenciales de Apple se quedan en el llavero.
set -euo pipefail
cd "$(dirname "$0")/.."
source scripts/macos.sh
TAP_REPO=${MIDTERM_TAP_REPO:-midudev/homebrew-tap}
POLL=${MIDTERM_POLL:-3}

die() { echo "Error: $*" >&2; exit 1; }
usage() {
  cat <<'HELP'
./scripts/release.sh --dry-run       Firma, notariza y empaqueta en target/dist/
./scripts/release.sh X.Y.Z           Publica macOS, Linux, Windows y Homebrew
./scripts/release.sh --draft X.Y.Z   Deja la release en borrador con todos los paquetes
./scripts/release.sh --publish X.Y.Z   Publica el borrador y actualiza Homebrew
./scripts/release.sh --tap X.Y.Z     Regenera el cask desde la release publicada

Con --macos-only al final, --draft y --publish no esperan a Linux ni a Windows.
HELP
}

macos_only=false
if [ "$#" = 3 ] && [ "$3" = --macos-only ] && [[ "$1" =~ ^--(draft|publish)$ ]]; then
  macos_only=true
  set -- "$1" "$2"
fi
case "$#:${1:-}" in
  1:--dry-run) exec ./scripts/package-macos.sh ;;
  1:--help|1:-h) usage; exit 0 ;;
  2:--draft|2:--publish|2:--tap) mode=$1; version=$2 ;;
  1:*) mode=release; version=$1 ;;
  *) usage >&2; exit 2 ;;
esac
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.]+)?$ ]] || die "versión no válida: $version"
tag="v$version"
branch="release/$tag"
zip="Midterm-$version-macos-arm64.zip"
dist=target/dist
preview=false
if [[ "$version" = *-* ]]; then preview=true; fi

# Clonar en un directorio temporal permite crear el primer cask y reintentar sin cambios.
update_tap() (
  tap=$(mktemp -d)
  trap 'rm -rf "$tap"' EXIT
  gh repo clone "$TAP_REPO" "$tap" -- --quiet --depth 1
  mkdir -p "$tap/Casks"
  render_cask "$version" "$1" > "$tap/Casks/midterm.rb"
  git -C "$tap" add Casks/midterm.rb
  if ! git -C "$tap" diff --cached --quiet; then
    git -C "$tap" commit --quiet -m "midterm $version"
    git -C "$tap" push --quiet
  fi
  echo "✓ $TAP_REPO apunta a Midterm $version"
)

# El cask debe apuntar exactamente al archivo que descargará Homebrew. Se comprueba
# de nuevo la firma, incluso al retomar una publicación desde otro Mac.
verify_download() (
  # Bash 3 desactiva errexit en las sustituciones de comando.
  set -e
  tmp=$(mktemp -d)
  trap 'rm -rf "$tmp"' EXIT
  gh release download "$tag" --dir "$tmp" --pattern "$zip" --pattern "$zip.sha256"
  cd "$tmp"
  sum=$(shasum -a 256 "$zip")
  [ "$(cat "$zip.sha256")" = "$sum" ] || die "SHA-256 incorrecto para $zip"
  ditto -x -k "$zip" .
  verify_macos_app Midterm.app "$version" >&2
  echo "${sum%% *}"
)

# A veces una máquina de Actions deja de responder, y GitHub tarda más de diez minutos en darla por
# perdida. Ningún trabajo llega a seis: el que se pasa se corta y se repite una vez.
watch_run() {
  local run=$1 state retried=false
  while true; do
    state=$(gh run view "$run" --json status,conclusion,jobs --jq 'if .status == "completed" then .conclusion
      elif any(.jobs[]; .status == "in_progress" and now - (.startedAt | fromdate) > 360) then "stuck"
      else "running" end') || state=running
    case "$state" in
      success) return ;;
      running) ;;
      stuck)
        if [ "$retried" = true ]; then
          echo "La ejecución $run ha vuelto a quedarse colgada" >&2
          return 1
        fi
        retried=true
        echo "Una máquina no responde. Se repite lo que no ha terminado…"
        gh api --silent -X POST "repos/{owner}/{repo}/actions/runs/$run/force-cancel" || true
        for _ in {1..30}; do
          sleep "$POLL"
          gh run rerun "$run" --failed 2>/dev/null && break
        done ;;
      *)
        gh run view "$run" || true
        return 1 ;;
    esac
    sleep "$POLL"
  done
}

wait_for_workflow() {
  local workflow=$1 ref=$2 run
  echo "Esperando a GitHub Actions ($workflow, $ref)…"
  # La ejecución puede tardar unos segundos en aparecer después del push.
  for _ in {1..75}; do
    run=$(gh run list --workflow "$workflow" --event push --commit "$release_commit" \
      --limit 10 --json databaseId,headBranch --jq "map(select(.headBranch == \"$ref\"))[0].databaseId // empty")
    if [ -n "$run" ]; then
      watch_run "$run"
      return
    fi
    sleep 2
  done
  die "no ha arrancado $workflow para $ref"
}

check_packages() (
  local assets arch deb name tmp
  local patterns=()
  assets=$(gh release view "$tag" --json assets --jq '.assets[].name')
  for arch in x86_64 aarch64; do
    if [ "$arch" = x86_64 ]; then deb=amd64; else deb=arm64; fi
    for name in "midterm_${version}-1_$deb.deb" "midterm-$version-1.$arch.rpm" \
      "midterm-$version-1-$arch.pkg.tar.zst" "midterm-$version-1-$arch.pkg.tar.zst.sig" \
      "Midterm-$version-$arch.AppImage" "midterm-$version-linux-$arch.tar.gz"; do
      grep -Fxq "$name" <<<"$assets" || die "falta $name en $tag"
      patterns+=(--pattern "$name")
    done
  done
  for name in SHA256SUMS SHA256SUMS.asc SHA256SUMS-windows SHA256SUMS-windows.asc \
    "Midterm-$version-windows-"{x64,arm64}.{exe,msi}; do
    grep -Fxq "$name" <<<"$assets" || die "falta $name en $tag"
    patterns+=(--pattern "$name")
  done
  tmp=$(mktemp -d)
  trap 'rm -rf "$tmp"' EXIT
  gh release download "$tag" --dir "$tmp" "${patterns[@]}"
  scripts/verify-packages.sh "$version" "$tmp"
)

# Se arma antes de tocar la versión. Tras subir la etiqueta, el borrador se puede retomar
# con --publish y ya no se reescribe el historial local.
undo() {
  # shellcheck disable=SC2046
  kill $(jobs -p) 2>/dev/null || true
  if [ "$building" = true ]; then
    git push --quiet origin ":refs/heads/$branch" || echo "Borra la rama $branch de GitHub" >&2
  fi
  if [ -z "$release_commit" ]; then
    git restore --staged --worktree -- Cargo.toml assets/Info.plist
  elif [ "$(git rev-parse HEAD)" = "$release_commit" ]; then
    if [ "$(git rev-parse -q --verify "refs/tags/$tag" || true)" = "$release_commit" ]; then
      git tag -d "$tag" >/dev/null
    fi
    git reset --quiet --keep "$base" || echo "Revisa el commit $release_commit" >&2
  fi
}

create_draft() {
  [ -z "$(git status --porcelain)" ] || die "hay cambios sin commit"
  [ "$(git branch --show-current)" = main ] || die "las releases salen de main"
  git fetch --quiet --tags origin main
  git merge-base --is-ancestor origin/main HEAD || die "main va por detrás de origin/main"
  git rev-parse -q --verify "refs/tags/$tag" >/dev/null && die "la versión $tag ya existe"
  check_signing

  base=$(git rev-parse HEAD)
  release_commit=
  building=false
  trap undo EXIT
  trap 'exit 130' INT TERM
  if [ "$version" != "$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)" ]; then
    sed -i '' "1,/^version = /s/^version = \".*\"/version = \"$version\"/" Cargo.toml
    sed -i '' '/<key>CFBundleShortVersionString<\/key>/{n;s|<string>.*</string>|<string>'"$version"'</string>|;}' assets/Info.plist
    git add Cargo.toml assets/Info.plist
  fi
  git commit --quiet --allow-empty -m "chore(release): $tag"
  release_commit=$(git rev-parse HEAD)

  # GitHub compila y prueba este commit mientras aquí se prueba, se firma y se notariza. La
  # etiqueta, que ya no se puede mover, solo se crea si sale bien todo.
  building=true
  git push --quiet --force origin "$release_commit:refs/heads/$branch"
  local tests tests_log
  tests_log=$(mktemp)
  cargo test --locked --workspace --no-fail-fast >"$tests_log" 2>&1 &
  tests=$!
  NO_BUILD=0 NO_NOTARIZE=0 ./scripts/package-macos.sh
  # Compilar a la vez puede agotar el plazo de alguna prueba: si falla, se repiten solas.
  if ! wait "$tests"; then
    grep -E '^test .* FAILED$|panicked at|^error' "$tests_log" >&2 || tail -40 "$tests_log" >&2
    cargo test --locked --workspace --no-fail-fast
  fi
  rm -f "$tests_log"
  xcrun stapler validate "$dist/Midterm.app" >/dev/null
  [ "$(git rev-parse HEAD)" = "$release_commit" ] && [ -z "$(git status --porcelain)" ] ||
    die "ha cambiado el código durante la compilación"
  local workflow workflows=(checks.yml) waits=()
  [ "$macos_only" = true ] || workflows+=(linux-checks.yml windows-checks.yml packages.yml)
  # A la vez: cuando el Mac acaba suelen estar todos, y preguntar por cada uno cuesta casi dos segundos.
  for workflow in "${workflows[@]}"; do
    wait_for_workflow "$workflow" "$branch" &
    waits+=("$!")
  done
  for workflow in "${waits[@]}"; do wait "$workflow"; done
  git tag "$tag" "$release_commit"
  git push --quiet --atomic origin main "refs/tags/$tag" ":refs/heads/$branch"
  trap - EXIT INT TERM

  # release.yml puede crear el borrador entre la consulta y el alta.
  if ! gh release view "$tag" >/dev/null 2>&1; then
    gh release create "$tag" --draft --verify-tag --title "Midterm $version" --notes-file "$dist/release-notes.md" ||
      gh release view "$tag" >/dev/null
  fi
  [ "$(gh release view "$tag" --json isDraft --jq .isDraft)" = true ] || die "$tag ya está publicada"
  if [ "$preview" = true ]; then
    gh release edit "$tag" --notes-file "$dist/release-notes.md" --prerelease
  else
    gh release edit "$tag" --notes-file "$dist/release-notes.md"
  fi
  [ "$(gh release view "$tag" --json isDraft --jq .isDraft)" = true ] || die "$tag ya está publicada"
  gh release upload "$tag" "$dist/$zip" "$dist/$zip.sha256" --clobber
}

gh auth status >/dev/null 2>&1 || die "inicia sesión con gh auth login"
private=$(gh repo view --json isPrivate --jq .isPrivate)
if [ "$mode" = --tap ] && [ "$private" != false ]; then
  die "Homebrew necesita una URL de descarga pública. El repositorio es privado."
fi
if [ "$mode" != --draft ] && [ "$mode" != release ]; then
  # También puede haber un borrador marcado como preliminar desde la interfaz web.
  prerelease=$(gh release view "$tag" --json isPrerelease --jq .isPrerelease)
  if [ "$prerelease" = true ]; then preview=true; fi
fi
if [ "$preview" = true ]; then
  [ "$mode" != --tap ] || die "Homebrew solo se actualiza con versiones estables"
elif [ "$private" = true ]; then
  echo "El repositorio es privado. Publicar una versión estable activa la distribución pública de Linux en pkg.midudev.com. Para revisarla antes, usa --draft." >&2
elif [ "$mode" != --draft ]; then
  [ "$(gh api "repos/$TAP_REPO" --jq .permissions.push)" = true ] || die "gh no puede escribir en $TAP_REPO"
fi

if [ "$mode" = release ] || [ "$mode" = --draft ]; then
  command -v gpg >/dev/null && command -v gpgv >/dev/null || die "instala GnuPG para verificar los paquetes"
  create_draft
fi

packages=
draft=$(gh release view "$tag" --json isDraft --jq .isDraft)
if [ "$draft" = true ]; then
  [ "$mode" != --tap ] || die "primero publica el borrador con ./scripts/release.sh --publish $version"
  # Al retomar un borrador, main o la copia local pueden apuntar a otro commit.
  # Usar el commit de la etiqueta remota, también si es una etiqueta anotada.
  if [ "$mode" = --publish ]; then
    release_commit=$(git ls-remote --exit-code --tags origin "refs/tags/$tag" "refs/tags/$tag^{}" |
      awk 'NR == 1 || /\^\{\}$/ {sha = $1} END {print sha}') || die "no se pudo consultar la etiqueta $tag"
    [ -n "$release_commit" ] || die "falta la etiqueta $tag"
  fi
  # release.yml firma y adjunta los paquetes solo si los demás flujos han pasado en la rama.
  if [ "$macos_only" = true ]; then
    wait_for_workflow checks.yml "$branch"
  else
    wait_for_workflow release.yml "$tag"
    check_packages &
    packages=$!
  fi
fi
sha=$(verify_download)
[ -z "$packages" ] || wait "$packages"
if [ "$mode" = --draft ]; then
  echo "✓ Borrador $tag listo. Para publicarlo, ./scripts/release.sh --publish $version"
  exit 0
fi
if [ "$preview" = true ]; then
  if [ "$draft" = true ]; then
    gh release edit "$tag" --draft=false --prerelease --latest=false
    echo "✓ Publicada la versión preliminar $tag"
  fi
  exit 0
fi
if [ "$draft" = true ]; then
  gh release edit "$tag" --draft=false
  echo "✓ Publicada $tag. Para reintentar solo Homebrew, ./scripts/release.sh --tap $version"
fi
if [ "$private" = false ]; then
  update_tap "$sha"
else
  echo "El repositorio es privado. Cuando sea público, ejecuta ./scripts/release.sh --tap $version"
fi

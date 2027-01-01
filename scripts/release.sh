#!/usr/bin/env bash
# Publica Midterm desde el Mac del mantenedor. Las credenciales de Apple se quedan en el llavero.
set -euo pipefail
cd "$(dirname "$0")/.."
source scripts/macos.sh
TAP_REPO=${MIDTERM_TAP_REPO:-midudev/homebrew-tap}

die() { echo "Error: $*" >&2; exit 1; }
usage() {
  cat <<'HELP'
./scripts/release.sh --dry-run       Firma, notariza y empaqueta en target/dist/
./scripts/release.sh X.Y.Z           Publica macOS, Linux, Windows y Homebrew
./scripts/release.sh --draft X.Y.Z   Deja la release en borrador mientras se compilan Linux y Windows
./scripts/release.sh --publish X.Y.Z [--macos-only]   Publica el borrador y actualiza Homebrew
./scripts/release.sh --tap X.Y.Z     Regenera el cask desde la release publicada
HELP
}

case "$#:${1:-}" in
  1:--dry-run) exec ./scripts/package-macos.sh ;;
  1:--help|1:-h) usage; exit 0 ;;
  2:--draft|2:--publish|2:--tap) mode=$1; version=$2 ;;
  3:--publish) [ "$3" = --macos-only ] || die "opción desconocida: $3"; mode=$3; version=$2 ;;
  1:*) mode=release; version=$1 ;;
  *) usage >&2; exit 2 ;;
esac
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.]+)?$ ]] || die "versión no válida: $version"
tag="v$version"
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

wait_for_workflow() {
  local workflow="$1" run
  echo "Esperando a GitHub Actions ($workflow, $tag)…"
  # La ejecución puede tardar unos segundos en aparecer después del push.
  for _ in {1..30}; do
    run=$(gh run list --workflow "$workflow" --event push --commit "$release_commit" \
      --limit 10 --json databaseId,headBranch --jq "map(select(.headBranch == \"$tag\"))[0].databaseId // empty")
    if [ -n "$run" ]; then
      gh run watch "$run" --exit-status --interval 15
      return
    fi
    sleep 5
  done
  die "no ha arrancado $workflow para $tag"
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

# Se arma antes de tocar la versión. Tras el push, el borrador se puede retomar
# con --publish y ya no se reescribe el historial local.
undo() {
  if [ -z "$release_commit" ]; then
    local files=(Cargo.toml Cargo.lock assets/Info.plist) toml
    for toml in crates/*/Cargo.toml; do
      [ -f "$toml" ] && files+=("$toml")
    done
    git restore --staged --worktree -- "${files[@]}"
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
  cargo test --locked --workspace --no-fail-fast
  [ -z "$(git status --porcelain)" ] || die "ha cambiado el código durante las pruebas"

  base=$(git rev-parse HEAD)
  release_commit=
  trap undo EXIT
  trap 'exit 130' INT TERM
  if [ "$version" != "$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)" ]; then
    local toml
    for toml in Cargo.toml crates/*/Cargo.toml; do
      [ -f "$toml" ] || continue
      sed -i '' "1,/^version = /s/^version = \".*\"/version = \"$version\"/" "$toml"
    done
    sed -i '' '/<key>CFBundleShortVersionString<\/key>/{n;s|<string>.*</string>|<string>'"$version"'</string>|;}' assets/Info.plist
    cargo update --workspace --quiet
    git add Cargo.toml Cargo.lock assets/Info.plist
    for toml in crates/*/Cargo.toml; do
      [ -f "$toml" ] && git add "$toml"
    done
  fi
  git commit --quiet --allow-empty -m "chore(release): $tag"
  release_commit=$(git rev-parse HEAD)

  NO_BUILD=0 NO_NOTARIZE=0 ./scripts/package-macos.sh
  xcrun stapler validate "$dist/Midterm.app" >/dev/null
  [ "$(git rev-parse HEAD)" = "$release_commit" ] && [ -z "$(git status --porcelain)" ] ||
    die "ha cambiado el código durante la compilación"
  git tag "$tag" "$release_commit"
  git push --quiet --atomic origin main "refs/tags/$tag"
  trap - EXIT INT TERM

  # Linux o Windows pueden crear el borrador entre la consulta y el alta.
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
  echo "✓ Borrador $tag listo. Para continuar manualmente, ./scripts/release.sh --publish $version"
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
  [ "$mode" != --draft ] || exit 0
fi

draft=$(gh release view "$tag" --json isDraft --jq .isDraft)
if [ "$draft" = true ]; then
  [ "$mode" != --tap ] || die "primero publica el borrador con ./scripts/release.sh --publish $version"
  # Al retomar un borrador, main o la copia local pueden apuntar a otro commit.
  # Usar el commit de la etiqueta remota, también si es una etiqueta anotada.
  if [ "$mode" != release ]; then
    release_commit=$(git ls-remote --exit-code --tags origin "refs/tags/$tag" "refs/tags/$tag^{}" |
      awk 'NR == 1 || /\^\{\}$/ {sha = $1} END {print sha}') || die "no se pudo consultar la etiqueta $tag"
    [ -n "$release_commit" ] || die "falta la etiqueta $tag"
  fi
  wait_for_workflow checks.yml
  if [ "$mode" != --macos-only ]; then
    wait_for_workflow linux-packages.yml
    wait_for_workflow windows-packages.yml
    check_packages
  fi
fi
sha=$(verify_download)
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

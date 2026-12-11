#!/usr/bin/env bash
# Publica una versión nueva de midterm desde este Mac y actualiza el tap de Homebrew
# (midudev/homebrew-tap). La firma y la notarización de macOS ocurren aquí: el certificado
# y la clave de notarización no salen del llavero.
#
#   ./scripts/release.sh --dry-run                 compila, firma, notariza y empaqueta en target/dist/
#   ./scripts/release.sh X.Y.Z                     crea commit/etiqueta vX.Y.Z, sube el zip de macOS
#                                                  a la release en borrador y dispara la build de Linux
#   ./scripts/release.sh --publish X.Y.Z           publica la release (disparando linux-repo.yml) y
#                                                  actualiza Casks/midterm.rb en midudev/homebrew-tap
#   ./scripts/release.sh --publish X.Y.Z --macos-only  igual, sin esperar a los paquetes de Linux
#   ./scripts/release.sh --tap X.Y.Z               actualiza solo Casks/midterm.rb desde la release vX.Y.Z
#
# Necesita:
# - Certificado «Developer ID Application» en el llavero
# - Credenciales de notarytool en el perfil MIDTERM_NOTARY_PROFILE (por defecto «midulive»)
# - `gh` con la sesión iniciada y permiso de escritura en midudev/midterm y midudev/homebrew-tap
set -euo pipefail
cd "$(dirname "$0")/.."

TAP_REPO="${MIDTERM_TAP_REPO:-midudev/homebrew-tap}"
export MIDTERM_NOTARY_PROFILE="${MIDTERM_NOTARY_PROFILE:-midulive}"

die() { echo "Error: $*" >&2; exit 1; }

valid_version() {
  echo "$1" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.]+)?$' || die "versión no válida: $1"
}

check_gh_and_tap() {
  gh auth status >/dev/null 2>&1 || die "gh no tiene la sesión iniciada (gh auth login)"
  [ "$(gh api "repos/$TAP_REPO" --jq .permissions.push 2>/dev/null)" = true ] ||
    die "gh no puede escribir en $TAP_REPO (el tap de Homebrew)"
}

# Actualiza (o crea la primera vez) Casks/midterm.rb en midudev/homebrew-tap.
update_tap() {
  local version=$1 sha256=$2
  (
    tap=$(mktemp -d)
    trap 'rm -rf "$tap"' EXIT

    gh repo clone "$TAP_REPO" "$tap" -- --quiet --depth 1
    mkdir -p "$tap/Casks"
    cask="$tap/Casks/midterm.rb"

    if [ -f "$cask" ]; then
      msg="midterm $version"
    else
      msg="midterm $version (new cask)"
    fi

    sed -e "s/^  version \".*\"/  version \"$version\"/" \
        -e "s/^  sha256 \".*\"/  sha256 \"$sha256\"/" \
        assets/homebrew/midterm.rb > "$cask"

    git -C "$tap" add Casks/midterm.rb
    if git -C "$tap" diff --cached --quiet; then
      echo "El cask de Homebrew ya apuntaba a midterm $version."
      exit 0
    fi

    git -C "$tap" commit --quiet -m "$msg"
    git -C "$tap" push --quiet
    echo "✓ Cask actualizado en $TAP_REPO ($msg)"
  )
}

sha256_from_release() {
  local tag=$1 version=$2
  (
    tmp=$(mktemp -d)
    trap 'rm -rf "$tmp"' EXIT
    gh release download "$tag" --dir "$tmp" --pattern "Midterm-$version-macos-arm64.zip.sha256" >/dev/null 2>&1 ||
      die "la release $tag no tiene Midterm-$version-macos-arm64.zip.sha256"
    sha=$(awk '{print $1; exit}' "$tmp/Midterm-$version-macos-arm64.zip.sha256")
    echo "$sha" | grep -Eq '^[0-9a-f]{64}$' || die "SHA-256 no válido en la release $tag: $sha"
    echo "$sha"
  )
}

cmd_publish() {
  local version=$1 macos_only=${2:-0}
  valid_version "$version"
  check_gh_and_tap

  local tag="v$version" assets is_draft sha
  assets=$(gh release view "$tag" --json assets,isDraft --jq '.assets[].name') ||
    die "no existe la release $tag en GitHub"

  echo "$assets" | grep -qx "Midterm-$version-macos-arm64.zip" ||
    die "falta Midterm-$version-macos-arm64.zip en la release $tag"
  echo "$assets" | grep -qx "Midterm-$version-macos-arm64.zip.sha256" ||
    die "falta Midterm-$version-macos-arm64.zip.sha256 en la release $tag"

  if [ "$macos_only" != 1 ] && ! echo "$assets" | grep -qx "SHA256SUMS.asc"; then
    die "todavía faltan los paquetes de Linux (SHA256SUMS.asc) en la release $tag.
Espera a que termine .github/workflows/linux-packages.yml o usa --macos-only."
  fi

  sha=$(sha256_from_release "$tag" "$version")
  is_draft=$(gh release view "$tag" --json isDraft --jq .isDraft)
  if [ "$is_draft" = true ]; then
    gh release edit "$tag" --draft=false
    echo "✓ Release $tag publicada (linux-repo.yml actualizará pkg.midudev.com)"
  fi

  update_tap "$version" "$sha"
}

cmd_tap() {
  local version=$1
  valid_version "$version"
  check_gh_and_tap

  local tag="v$version" is_draft sha
  is_draft=$(gh release view "$tag" --json isDraft --jq .isDraft 2>/dev/null) ||
    die "no existe la release $tag en GitHub"
  [ "$is_draft" = false ] ||
    die "la release $tag sigue en borrador: publícala antes con ./scripts/release.sh --publish $version"

  sha=$(sha256_from_release "$tag" "$version")
  update_tap "$version" "$sha"
}

cmd_draft() {
  local version=$1
  valid_version "$version"
  local tag="v$version"

  [ -z "$(git status --porcelain)" ] || die "hay cambios sin commit"
  [ "$(git rev-parse --abbrev-ref HEAD)" = main ] || die "las releases salen de main"
  git fetch --quiet --tags origin main
  git merge-base --is-ancestor origin/main HEAD || die "main va por detrás de origin/main"
  git rev-parse -q --verify "refs/tags/$tag" >/dev/null && die "la versión $tag ya existe"
  check_gh_and_tap
  security find-identity -v -p codesigning | grep -q '"Developer ID Application' ||
    die "falta el certificado «Developer ID Application» en el llavero"
  xcrun notarytool history --keychain-profile "$MIDTERM_NOTARY_PROFILE" >/dev/null 2>&1 ||
    die "notarytool no tiene credenciales válidas en el perfil «$MIDTERM_NOTARY_PROFILE»"

  local current release_commit
  current=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
  if [ "$version" != "$current" ]; then
    sed -i '' "1,/^version = /s/^version = \".*\"/version = \"$version\"/" Cargo.toml
    /usr/libexec/PlistBuddy -c "Set :CFBundleShortVersionString $version" assets/Info.plist
    cargo update --workspace --quiet
    git add Cargo.toml Cargo.lock assets/Info.plist
    git commit --quiet -m "chore(release): $tag"
  else
    git commit --quiet --allow-empty -m "chore(release): $tag"
  fi
  release_commit=$(git rev-parse HEAD)

  # Hasta que el commit está subido, un fallo (o Ctrl-C) lo deshace sin tocar otros cambios.
  undo() {
    git tag -d "$tag" >/dev/null 2>&1 || true
    if [ "$(git rev-parse HEAD)" = "$release_commit" ] && git reset --quiet --keep HEAD~1; then
      echo "Se ha deshecho el commit de release; no se ha subido nada." >&2
    else
      echo "Deshaz el commit de release a mano: git reset --keep $release_commit~1" >&2
    fi
  }
  trap 'status=$?; [ "$status" = 0 ] || undo' EXIT
  trap 'exit 130' INT TERM

  ./scripts/package-macos.sh
  xcrun stapler validate target/dist/Midterm.app >/dev/null || die "la app no ha salido notarizada"

  local zip="target/dist/Midterm-$version-macos-arm64.zip"
  local notes="target/dist/release-notes.md"

  git tag "$tag"
  git push --quiet --atomic origin main "refs/tags/$tag"
  trap - EXIT INT TERM

  # Se crea en borrador: linux-packages.yml adjuntará los paquetes de Linux a esta misma release.
  if gh release view "$tag" >/dev/null 2>&1; then
    gh release edit "$tag" --notes-file "$notes"
  else
    gh release create "$tag" --draft --verify-tag --title "Midterm $version" --notes-file "$notes"
  fi
  gh release upload "$tag" "$zip" "$zip.sha256" --clobber

  echo ""
  echo "✓ Borrador $tag listo con el paquete de macOS notarizado."
  echo "  GitHub Actions (.github/workflows/linux-packages.yml) está compilando los paquetes de Linux."
  echo "  Cuando termine, publica la release y actualiza Homebrew con:"
  echo ""
  echo "    ./scripts/release.sh --publish $version"
}

case "${1:-}" in
  --dry-run)
    exec ./scripts/package-macos.sh ;;
  --publish)
    [ $# -ge 2 ] || die "uso: ./scripts/release.sh --publish X.Y.Z [--macos-only]"
    macos_only=0
    [ "${3:-}" = "--macos-only" ] && macos_only=1
    cmd_publish "$2" "$macos_only" ;;
  --tap)
    [ $# -eq 2 ] || die "uso: ./scripts/release.sh --tap X.Y.Z"
    cmd_tap "$2" ;;
  "" | -h | --help)
    echo "Uso:" >&2
    echo "  ./scripts/release.sh --dry-run" >&2
    echo "  ./scripts/release.sh X.Y.Z" >&2
    echo "  ./scripts/release.sh --publish X.Y.Z [--macos-only]" >&2
    echo "  ./scripts/release.sh --tap X.Y.Z" >&2
    exit 2 ;;
  -*)
    die "opción desconocida: $1" ;;
  *)
    [ $# -eq 1 ] || die "uso: ./scripts/release.sh X.Y.Z"
    cmd_draft "$1" ;;
esac

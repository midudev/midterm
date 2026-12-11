#!/usr/bin/env bash
# Compila, firma, notariza y empaqueta la versión de Cargo.toml para macOS en target/dist:
#
#   target/dist/Midterm.app                       la app firmada y notarizada
#   target/dist/Midterm-X.Y.Z-macos-arm64.zip     el archivo para GitHub Releases y Homebrew
#   target/dist/Midterm-X.Y.Z-macos-arm64.zip.sha256  su suma SHA-256
#   target/dist/release-notes.md                  novedades desde la versión anterior
#
#   scripts/package-macos.sh              compila, firma, notariza y empaqueta
#   NO_BUILD=1 scripts/package-macos.sh   reutiliza target/Midterm.app si ya existe
#   NO_NOTARIZE=1 scripts/package-macos.sh  empaqueta sin enviar a Apple (para pruebas)
#
# Firma y notarización: con un certificado «Developer ID Application» en el llavero y
# credenciales de notarytool en el perfil MIDTERM_NOTARY_PROFILE (por defecto «midulive»,
# guardado con `xcrun notarytool store-credentials`), la app se firma con hardened runtime,
# se notariza y se grapa para abrir sin avisos en cualquier Mac. Si falta algo, se queda sin
# notarizar y scripts/release.sh no la publica.
set -euo pipefail
cd "$(dirname "$0")/.."

[ "$(uname -s)" = Darwin ] || { echo "Error: esto es para macOS" >&2; exit 1; }
[ "$(uname -m)" = arm64 ] || { echo "Error: midterm para macOS requiere Apple Silicon (arm64)" >&2; exit 1; }

VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
DIST="target/dist"
APP="$DIST/Midterm.app"
ZIP="$DIST/Midterm-$VERSION-macos-arm64.zip"
NOTES="$DIST/release-notes.md"

if [ -z "${NO_BUILD:-}" ] || [ ! -d target/Midterm.app ]; then
  ./scripts/bundle.sh
fi

mkdir -p "$DIST"
rm -rf "$APP" "$ZIP" "$ZIP.sha256"
ditto target/Midterm.app "$APP"

DEVID=$(security find-identity -v -p codesigning \
  | sed -n 's/^ *[0-9]*) \([0-9A-F]\{40\}\) "Developer ID Application.*/\1/p' | head -1)
PROFILE="${MIDTERM_NOTARY_PROFILE:-midulive}"

if [ -z "${NO_NOTARIZE:-}" ] && [ -n "$DEVID" ] && xcrun notarytool history --keychain-profile "$PROFILE" >/dev/null 2>&1; then
  codesign --force --deep --options runtime --timestamp \
    --sign "$DEVID" --entitlements assets/entitlements.plist "$APP"
  codesign --verify --strict --deep "$APP"

  ditto -c -k --keepParent "$APP" "$ZIP"
  ID=$(xcrun notarytool submit "$ZIP" --keychain-profile "$PROFILE" --output-format json \
    | plutil -extract id raw -o - -)
  echo "Notarizando ($ID)…"

  # Apple tarda unos minutos; un corte puntual de red no pierde el envío.
  attempt=1
  while :; do
    RESULT=$(xcrun notarytool wait "$ID" --keychain-profile "$PROFILE" --output-format json || true)
    STATUS=$(echo "$RESULT" | plutil -extract status raw -o - - 2>/dev/null || true)
    [ -z "$STATUS" ] || break
    [ "$attempt" -lt 5 ] || { echo "Error: no se ha podido seguir la notarización $ID" >&2; exit 1; }
    attempt=$((attempt + 1))
    sleep 30
  done

  if [ "$STATUS" != Accepted ]; then
    echo "Error: Apple no ha aceptado la notarización ($STATUS). Informe:" >&2
    xcrun notarytool log "$ID" --keychain-profile "$PROFILE" >&2 || true
    exit 1
  fi

  xcrun stapler staple "$APP"
  xcrun stapler validate "$APP"
  spctl --assess --type execute --verbose "$APP"
  rm -f "$ZIP"
elif [ -n "$DEVID" ]; then
  codesign --force --deep --options runtime --timestamp \
    --sign "$DEVID" --entitlements assets/entitlements.plist "$APP"
  codesign --verify --strict --deep "$APP"
  echo "Aviso: app firmada con Developer ID, pero sin notarizar." >&2
else
  echo "Aviso: sin Developer ID o sin perfil «$PROFILE» de notarytool la app no va notarizada." >&2
fi

ditto -c -k --keepParent "$APP" "$ZIP"
(cd "$DIST" && shasum -a 256 "$(basename "$ZIP")" > "$(basename "$ZIP").sha256")

# Notas: commits desde la etiqueta anterior, agrupados por tipo.
PREVIOUS=$(git describe --tags --abbrev=0 --match 'v[0-9]*' --exclude "v$VERSION" HEAD 2>/dev/null || true)
RANGE=${PREVIOUS:+$PREVIOUS..}HEAD
: > "$NOTES"
section() {
  local lines
  lines=$(git log --format=%s "$RANGE" | grep -E "^$1(\(|!?:)" | sed -E 's/^[a-z]+(\([^)]*\))?!?: /- /' || true)
  [ -n "$lines" ] && printf '## %s\n\n%s\n\n' "$2" "$lines" >> "$NOTES"
  return 0
}
section feat "New"
section fix "Fixes"
section perf "Performance"
cat >> "$NOTES" <<'EOF'
## Install

### macOS

```sh
brew install --cask midudev/tap/midterm
```

Or unzip `Midterm-*-macos-arm64.zip` and move **Midterm.app** to `/Applications`. Requires macOS 27 or later on Apple Silicon.

### Linux and WSL2

Install from the signed `apt`, `dnf`, `zypper`, or `pacman` repositories at `pkg.midudev.com` (see [`docs/linux.md`](https://github.com/midudev/midterm/blob/main/docs/linux.md)), or download the `.deb`, `.rpm`, `.pkg.tar.zst`, `.AppImage`, or `.tar.gz` attached below.
EOF

echo ""
echo "✓ Paquete: $ZIP"
echo "✓ SHA-256: $(cat "$ZIP.sha256")"
echo "✓ Notas:   $NOTES"

#!/usr/bin/env bash
# Builds, signs, notarizes, and packages the Cargo.toml version for macOS into target/dist:
#
#   target/dist/Midterm.app                       the signed and notarized app
#   target/dist/Midterm-X.Y.Z-macos-arm64.zip     archive for GitHub Releases and Homebrew
#   target/dist/Midterm-X.Y.Z-macos-arm64.zip.sha256  its SHA-256 checksum
#   target/dist/release-notes.md                  changes since the previous version
#
#   scripts/package-macos.sh              builds, signs, notarizes, and packages
#   NO_BUILD=1 scripts/package-macos.sh   reuses target/Midterm.app if it already exists
#   NO_NOTARIZE=1 scripts/package-macos.sh  packages without submitting to Apple (for testing)
#
# Only NO_NOTARIZE=1 allows producing an unnotarized test package.
set -euo pipefail
cd "$(dirname "$0")/.."

source scripts/macos.sh
die() { echo "Error: $*" >&2; exit 1; }

[ "$(uname -s)" = Darwin ] || { echo "Error: esto es para macOS" >&2; exit 1; }
[ "$(uname -m)" = arm64 ] || { echo "Error: midterm para macOS requiere Apple Silicon (arm64)" >&2; exit 1; }

VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
DIST="target/dist"
APP="$DIST/Midterm.app"
ZIP="$DIST/Midterm-$VERSION-macos-arm64.zip"
NOTES="$DIST/release-notes.md"

DEVID=$(signing_identity)
if [ "${NO_NOTARIZE:-0}" != 1 ]; then
  check_signing
fi

mkdir -p "$DIST"
if [ "${NO_BUILD:-0}" = 1 ]; then
  [ -d target/Midterm.app ] || die "falta target/Midterm.app"
  rm -rf "$APP"
  ditto target/Midterm.app "$APP"
else
  ./scripts/bundle.sh --dist
fi

BIN="$APP/Contents/MacOS/midterm"
[ "$(lipo -archs "$BIN")" = arm64 ] || die "el binario no es arm64"
[ "$("$BIN" --version)" = "midterm $VERSION" ] || die "la versión del binario no coincide con Cargo.toml"
MINOS=$(vtool -show-build "$BIN" | awk '$1 == "minos" { print $2 }')
[ "$MINOS" = "$(plutil -extract LSMinimumSystemVersion raw "$APP/Contents/Info.plist")" ] || die "el binario pide macOS $MINOS, distinto del Info.plist"
cmp -s assets/file-icons/LICENSE "$APP/Contents/Resources/LICENSE-File-Icons.txt" || die "falta la licencia de los iconos"
rm -f "$ZIP" "$ZIP.sha256" "$DIST/midterm.rb"
if [ -n "$DEVID" ]; then
  sign_bundle "$APP" "$DEVID" assets/entitlements.plist
else
  codesign --force --options runtime --sign - --entitlements assets/entitlements.plist "$APP"
  codesign --verify --strict --deep "$APP"
fi

if [ "${NO_NOTARIZE:-0}" != 1 ]; then
  notarize_bundle "$APP"
  verify_macos_app "$APP" "$VERSION"
else
  echo "Aviso: paquete de prueba sin notarizar." >&2
fi

zip_bundle "$APP" "$ZIP"
if [ "${NO_NOTARIZE:-0}" != 1 ]; then
  render_cask "$VERSION" "$(cut -d' ' -f1 "$ZIP.sha256")" > "$DIST/midterm.rb"
fi

# Release notes: commits since the previous tag, grouped by type.
PREVIOUS=$(git describe --tags --abbrev=0 --match 'v[0-9]*' --exclude "v$VERSION" HEAD 2>/dev/null || true)
RANGE=${PREVIOUS:+$PREVIOUS..}HEAD
: > "$NOTES"
section() {
  local lines
  lines=$(git log --format=%s "$RANGE" -- . ':(exclude)web/' | grep -E "^$1(\(|!?:)" | sed -E 's/^[a-z]+(\([^)]*\))?!?: /- /' || true)
  [ -n "$lines" ] && printf '## %s\n\n%s\n\n' "$2" "$lines" >> "$NOTES"
  return 0
}
section feat "New"
section fix "Fixes"
section perf "Performance"
cat >> "$NOTES" <<EOF
## Install

### macOS

\`\`\`sh
brew install --cask midudev/tap/midterm
\`\`\`

Or unzip \`Midterm-$VERSION-macos-arm64.zip\` and move **Midterm.app** to \`/Applications\`. Requires macOS 15 (Sequoia) or later on Apple Silicon.

### Windows

Choose the \`.msi\` installer or the portable \`.exe\` for **x64** or **ARM64**. Requires Windows 10 version 1809 or later. See [Windows setup](https://github.com/midudev/midterm/blob/main/docs/windows.md) for PowerShell, CMD, Git Bash, WSL and verification of the signed checksums. The Windows files do not carry an Authenticode signature.

### Linux and WSL2

Install from the signed \`apt\`, \`dnf\`, \`zypper\`, or \`pacman\` repositories at \`pkg.midudev.com\` (see [\`docs/linux.md\`](https://github.com/midudev/midterm/blob/main/docs/linux.md)), or download the \`.deb\`, \`.rpm\`, \`.pkg.tar.zst\`, \`.AppImage\`, or \`.tar.gz\` attached below.
EOF

echo ""
echo "✓ Paquete: $ZIP"
echo "✓ SHA-256: $(cat "$ZIP.sha256")"
echo "✓ Notas:   $NOTES"

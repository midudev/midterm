#!/usr/bin/env bash
# Compila midterm y crea Midterm.app (firmada localmente) en target/.
set -euo pipefail
cd "$(dirname "$0")/.."

cargo build --release

APP="target/Midterm.app"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp target/release/midterm "$APP/Contents/MacOS/midterm"
cp assets/Info.plist "$APP/Contents/Info.plist"

# Icono (.icns) a partir del PNG de 1024 px
ICONSET="target/midterm.iconset"
rm -rf "$ICONSET" && mkdir -p "$ICONSET"
for s in 16 32 128 256 512; do
  sips -z $s $s assets/icon-1024.png --out "$ICONSET/icon_${s}x${s}.png" >/dev/null
  sips -z $((s * 2)) $((s * 2)) assets/icon-1024.png --out "$ICONSET/icon_${s}x${s}@2x.png" >/dev/null
done
iconutil -c icns "$ICONSET" -o "$APP/Contents/Resources/midterm.icns"
rm -rf "$ICONSET"

# Firma ad-hoc para que Gatekeeper no la bloquee en este Mac
codesign --force --deep --sign - "$APP" >/dev/null

echo ""
echo "✓ $APP"
echo "  Instálala con:  cp -R $APP /Applications/"

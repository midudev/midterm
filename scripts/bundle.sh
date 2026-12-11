#!/usr/bin/env bash
# Compila midterm y crea Midterm.app (firmada localmente) en target/.
set -euo pipefail
cd "$(dirname "$0")/.."

case "$#:${1:-}" in
  0:) profile=release ;;
  1:--dev) profile=dev-fast ;;
  *) echo "Uso: $0 [--dev]" >&2; exit 2 ;;
esac
cargo build --profile "$profile"

APP="target/Midterm.app"
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources/fonts"
cp "target/$profile/midterm" "$APP/Contents/MacOS/midterm"
cp assets/Info.plist "$APP/Contents/Info.plist"
/usr/libexec/PlistBuddy -c "Set :CFBundleShortVersionString $VERSION" "$APP/Contents/Info.plist"
# Textos traducidos del Info.plist (los de los permisos del dictado por voz)
cp -R assets/*.lproj "$APP/Contents/Resources/"
# Fuente Hack y licencias: viajan dentro del bundle para cualquier Mac.
cp assets/fonts/*.ttf assets/fonts/LICENSE-Hack.md "$APP/Contents/Resources/fonts/"
cp LICENSE "$APP/Contents/Resources/LICENSE"

# Icono (.icns) a partir del PNG de 1024 px
ICONSET="target/midterm.iconset"
rm -rf "$ICONSET" && mkdir -p "$ICONSET"
for s in 16 32 128 256 512; do
  sips -z $s $s assets/icon-1024.png --out "$ICONSET/icon_${s}x${s}.png" >/dev/null
  sips -z $((s * 2)) $((s * 2)) assets/icon-1024.png --out "$ICONSET/icon_${s}x${s}@2x.png" >/dev/null
done
iconutil -c icns "$ICONSET" -o "$APP/Contents/Resources/midterm.icns"
rm -rf "$ICONSET"

# Firma con un certificado (no ad-hoc) para que macOS conserve los permisos
# (TCC) entre compilaciones. Con firma ad-hoc el requisito designado es el hash
# del binario, que cambia en cada build; con certificado depende solo del
# bundle id y del certificado. Se puede forzar con MIDTERM_SIGN_IDENTITY.
IDENTITY="${MIDTERM_SIGN_IDENTITY:-$(security find-identity -v -p codesigning \
  | awk -F'"' '/Apple Development|Developer ID Application/ { print $2; exit }')}"
if [ -n "$IDENTITY" ]; then
  codesign --force --deep --sign "$IDENTITY" "$APP" >/dev/null
else
  echo "⚠ Sin certificado de firma: firma ad-hoc (los permisos se perderán en cada build)" >&2
  codesign --force --deep --sign - "$APP" >/dev/null
fi

echo ""
echo "✓ $APP"
echo "  Instálala con:  cp -R $APP /Applications/"

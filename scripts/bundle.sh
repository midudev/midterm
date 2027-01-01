#!/usr/bin/env bash
# Compila midterm y crea Midterm.app (firmada localmente) en target/.
set -euo pipefail
cd "$(dirname "$0")/.."

source scripts/macos.sh
out=target
case "$#:${1:-}" in
  0:) profile=release ;;
  1:--dev) profile=dev-fast ;;
  1:--dist) profile=production; out=target/dist ;;
  *) echo "Uso: $0 [--dev | --dist]" >&2; exit 2 ;;
esac
if [ "$out" = target/dist ]; then
  cargo build --locked --profile "$profile" --bin midterm
else
  cargo build --profile "$profile" --bin midterm
fi

APP="$out/Midterm.app"
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources/fonts"
cp -c "target/$profile/midterm" "$APP/Contents/MacOS/midterm" 2>/dev/null || cp "target/$profile/midterm" "$APP/Contents/MacOS/midterm"
cp assets/Info.plist "$APP/Contents/Info.plist"
/usr/libexec/PlistBuddy -c "Set :CFBundleShortVersionString $VERSION" "$APP/Contents/Info.plist"
# Textos traducidos del Info.plist (los de los permisos del dictado por voz)
cp -cR assets/*.lproj "$APP/Contents/Resources/" 2>/dev/null || cp -R assets/*.lproj "$APP/Contents/Resources/"
# Fuente Hack y licencias: viajan dentro del bundle para cualquier Mac.
cp -c assets/fonts/*.ttf assets/fonts/LICENSE-Hack.md "$APP/Contents/Resources/fonts/" 2>/dev/null ||
  cp assets/fonts/*.ttf assets/fonts/LICENSE-Hack.md "$APP/Contents/Resources/fonts/"
cp LICENSE "$APP/Contents/Resources/LICENSE"
cp assets/file-icons/LICENSE "$APP/Contents/Resources/LICENSE-File-Icons.txt"

# Se comparten los tamaños entre perfiles. Solo se regenera al cambiar el PNG.
# El directorio temporal permite dos builds simultáneas sin compartir el iconset.
icon="target/midterm-$(shasum -a 256 assets/icon-1024.png | cut -d' ' -f1).icns"
if [ ! -s "$icon" ]; then
  (
    tmp=$(mktemp -d target/icon.XXXXXX)
    trap 'rm -rf "$tmp"' EXIT
    setdir="$tmp/midterm.iconset"
    mkdir "$setdir"
    for s in 16 32 64 128 256 512 1024; do
      sips -z "$s" "$s" assets/icon-1024.png --out "$tmp/$s.png" >/dev/null
    done
    for s in 16 32 128 256 512; do
      cp "$tmp/$s.png" "$setdir/icon_${s}x${s}.png"
      cp "$tmp/$((s * 2)).png" "$setdir/icon_${s}x${s}@2x.png"
    done
    iconutil -c icns "$setdir" -o "$tmp/midterm.icns"
    mv "$tmp/midterm.icns" "$icon"
  )
fi
cp "$icon" "$APP/Contents/Resources/midterm.icns"

# package-macos.sh firma la copia de distribución con timestamp y hardened runtime.
# El vigilante sigue montando su propia app en target/, sin pisar la release.
[ "$out" = target ] || exit 0

# Mantener la misma identidad que la release conserva los permisos entre compilaciones.
IDENTITY="${MIDTERM_SIGN_IDENTITY:-$(signing_identity local)}"
if [ -z "$IDENTITY" ]; then
  echo "Aviso: firma ad-hoc, los permisos se perderán en cada build" >&2
  IDENTITY=-
fi
# El vigilante conserva el Developer ID y evita la consulta de sellado de tiempo al guardar.
set -- --force --options runtime --sign "$IDENTITY" --entitlements assets/entitlements.plist
if [ "$profile" = dev-fast ]; then set -- "$@" --timestamp=none; fi
codesign "$@" "$APP"
echo "✓ $APP"

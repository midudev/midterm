#!/usr/bin/env bash
# Compila Midterm.app y la instala (o la actualiza) en /Applications.
# El cambio no rompe una Midterm que esté abierta: sigue con la versión anterior
# hasta que la cierres y la vuelvas a abrir.
set -euo pipefail
cd "$(dirname "$0")/.."
export PATH="$HOME/.cargo/bin:$PATH"

./scripts/bundle.sh "$@"

DEST="/Applications/Midterm.app"
NEW="$DEST.new"
OLD="$DEST.old"

rm -rf "$NEW" "$OLD"
ditto target/Midterm.app "$NEW"
# Se sustituye el bundle entero (ficheros nuevos, no sobrescritos): si se
# reescribiera el binario en su sitio, macOS mataría la app abierta al
# invalidarse su firma.
[ -d "$DEST" ] && mv "$DEST" "$OLD"
mv "$NEW" "$DEST"
rm -rf "$OLD"

# Que Finder, el Dock y Spotlight vean el icono y la versión nuevos
/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister -f "$DEST" >/dev/null 2>&1 || true

echo "✓ Instalada en $DEST"

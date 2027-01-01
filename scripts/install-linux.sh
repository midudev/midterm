#!/usr/bin/env bash
# Compila midterm para Linux (también WSL2) y lo instala para el usuario, sin root:
#
#   ~/.local/bin/midterm                          el programa
#   ~/.local/share/midterm/fonts/                 Hack, la fuente por defecto (la busca ahí)
#   ~/.local/share/applications/midterm.desktop   para el menú de aplicaciones
#   ~/.local/share/icons/hicolor/…/midterm.png    el icono
#
#   ./scripts/install-linux.sh                     perfil release en ~/.local
#   PREFIX=/usr/local sudo -E ./scripts/install-linux.sh
#   ./scripts/install-linux.sh --uninstall
#
# En WSL, el menú Inicio de Windows (WSLg) solo lee las entradas de /usr/share/applications y
# /usr/local/share/applications, y los iconos de /usr/share/icons o con ruta absoluta: la entrada
# se copia además a /usr/local/share/applications (con sudo) y lleva la ruta del icono.
#
# Para compilar hacen falta Rust y las cabeceras de fontconfig, FreeType y OpenSSL (en Debian y
# Ubuntu: build-essential pkg-config libfontconfig-dev libfreetype-dev libssl-dev). Ver
# docs/linux.md.
set -euo pipefail
cd "$(dirname "$0")/.."
[ "$(uname -s)" = Linux ] || { echo "Esto es para Linux (en macOS: scripts/install.sh)" >&2; exit 1; }

PREFIX=${PREFIX:-$HOME/.local}
if [[ "$PREFIX" != /* || "$PREFIX" =~ [[:cntrl:]] ]]; then
  echo "PREFIX debe ser una ruta absoluta sin caracteres de control" >&2
  exit 1
fi
BIN="$PREFIX/bin/midterm"
SHARE="$PREFIX/share"
DESKTOP="$SHARE/applications/midterm.desktop"
ICONS="$SHARE/icons/hicolor"
START_MENU=/usr/local/share/applications/midterm.desktop
WSL=
if [ -n "${WSL_DISTRO_NAME:-}" ] || grep -qi microsoft /proc/sys/kernel/osrelease 2>/dev/null; then WSL=1; fi
# ¿Hace falta copiar la entrada para el menú Inicio? (en WSL y fuera de las carpetas que lee)
COPY_START=
case "$DESKTOP" in /usr/share/applications/* | /usr/local/share/applications/*) ;; *) COPY_START=$WSL ;; esac

# Exec se interpreta dos veces: primero como valor .desktop y luego como argumentos.
# Un % literal se escribe %%, para que no se convierta en un código de campo.
EXEC=$BIN
if [[ "$BIN" == *[!a-zA-Z0-9_./-]* ]]; then
  escaped=$(printf '%s' "$BIN" | sed -e 's/["\\`$]/\\&/g' -e 's/\\/\\\\/g' -e 's/%/%%/g')
  EXEC="\"$escaped\""
fi

if [ "${1:-}" = --uninstall ]; then
  rm -f "$BIN" "$DESKTOP"
  # ~/.local/share/midterm también contiene las sesiones y los datos del usuario.
  for font in assets/fonts/*.ttf assets/fonts/LICENSE-Hack.md; do
    rm -f "$SHARE/midterm/fonts/${font##*/}"
  done
  rm -f "$SHARE/licenses/midterm/LICENSE" "$SHARE/licenses/midterm/LICENSE-File-Icons.txt"
  rmdir "$SHARE/midterm/fonts" "$SHARE/midterm" "$SHARE/licenses/midterm" 2>/dev/null || true
  for s in 512 256 128 64 48; do
    rm -f "$ICONS/${s}x$s/apps/midterm.png"
  done
  if [ -n "$COPY_START" ] && grep -qsxF -e "Exec=$EXEC" -e "Exec=$BIN" "$START_MENU"; then
    sudo rm -f "$START_MENU"
  fi
  echo "✓ Desinstalado de $PREFIX"
  exit 0
fi

export PATH="$HOME/.cargo/bin:$PATH"
# Con sudo (para instalar en /usr/local), se compila como tu usuario: como root correrían los
# build.rs y las macros de todas las dependencias, y target/ y ~/.cargo quedarían de root.
if [ "$(id -u)" = 0 ] && [ -n "${SUDO_USER:-}" ] && [ "$SUDO_USER" != root ]; then
  sudo -u "$SUDO_USER" env PATH="$PATH" HOME="$(getent passwd "$SUDO_USER" | cut -d: -f6)" \
    ${CARGO_TARGET_DIR:+CARGO_TARGET_DIR="$CARGO_TARGET_DIR"} cargo build --release --locked
else
  cargo build --release --locked
fi
TARGET=${CARGO_TARGET_DIR:-target}

install -Dm755 "$TARGET/release/midterm" "$BIN"
mkdir -p "$SHARE"
if [ ! -d "$SHARE/midterm" ]; then
  if [ "$(id -u)" = 0 ]; then mkdir -m755 "$SHARE/midterm"; else mkdir -m700 "$SHARE/midterm"; fi
fi
mkdir -p "$SHARE/midterm/fonts"
install -m644 assets/fonts/*.ttf assets/fonts/LICENSE-Hack.md "$SHARE/midterm/fonts/"
install -Dm644 LICENSE "$SHARE/licenses/midterm/LICENSE"
install -Dm644 assets/file-icons/LICENSE "$SHARE/licenses/midterm/LICENSE-File-Icons.txt"

# El icono a los tamaños de siempre si hay ImageMagick; si no, el grande (los escritorios lo escalan).
if command -v convert >/dev/null 2>&1; then
  for s in 512 256 128 64 48; do
    mkdir -p "$ICONS/${s}x$s/apps"
    convert assets/icon-1024.png -resize "${s}x$s" "$ICONS/${s}x$s/apps/midterm.png"
  done
  ICON_FILE="$ICONS/256x256/apps/midterm.png"
else
  install -Dm644 assets/icon-1024.png "$ICONS/512x512/apps/midterm.png"
  ICON_FILE="$ICONS/512x512/apps/midterm.png"
fi
# WSLg no busca en el tema de iconos de ~/.local ni de /usr/local: la ruta entera.
ICON=midterm
[ -n "$WSL" ] && ICON="$ICON_FILE"

# La entrada de los paquetes, con la ruta del programa y la del icono.
mkdir -p "$(dirname "$DESKTOP")"
while IFS= read -r line; do
  case "$line" in
    Exec=*) printf 'Exec=%s\n' "$EXEC" ;;
    Icon=*) printf 'Icon=%s\n' "${ICON//\\/\\\\}" ;;
    *) printf '%s\n' "$line" ;;
  esac
done <assets/linux/midterm.desktop >"$DESKTOP"

if [ -n "$COPY_START" ]; then
  echo "En WSL, el menú Inicio de Windows solo lee $(dirname "$START_MENU") (y /usr/share/applications):"
  echo "  copio ahí la entrada, con sudo."
  sudo install -Dm644 "$DESKTOP" "$START_MENU" || echo "  No se ha podido: midterm no saldrá en el menú Inicio."
fi

command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database -q "$SHARE/applications" || true
command -v gtk-update-icon-cache >/dev/null 2>&1 && gtk-update-icon-cache -q -t "$ICONS" 2>/dev/null || true

echo "✓ Instalado en $BIN"
case ":$PATH:" in *":$PREFIX/bin:"*) ;; *) echo "  (añade $PREFIX/bin al PATH para lanzarlo como «midterm»)" ;; esac

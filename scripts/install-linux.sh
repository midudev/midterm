#!/usr/bin/env bash
# Builds midterm for Linux (including WSL2) and installs it for the current user, without root:
#
#   ~/.local/bin/midterm                          the binary
#   ~/.local/share/midterm/fonts/                 Hack, the default font (looked up there)
#   ~/.local/share/applications/midterm.desktop   for the application menu
#   ~/.local/share/icons/hicolor/…/midterm.png    the icon
#
#   ./scripts/install-linux.sh                     release profile in ~/.local
#   PREFIX=/usr/local sudo -E ./scripts/install-linux.sh
#   ./scripts/install-linux.sh --uninstall
#
# On WSL, the Windows Start menu (WSLg) only reads entries from /usr/share/applications and
# /usr/local/share/applications, and icons from /usr/share/icons or via an absolute path: the entry
# is also copied to /usr/local/share/applications (with sudo) and uses the full icon path.
#
# Building requires Rust and the fontconfig, FreeType, and OpenSSL headers (on Debian and Ubuntu:
# build-essential pkg-config libfontconfig-dev libfreetype-dev libssl-dev). See docs/linux.md.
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
# Do we need to copy the entry for the Start menu? (on WSL and outside the directories it reads)
COPY_START=
case "$DESKTOP" in /usr/share/applications/* | /usr/local/share/applications/*) ;; *) COPY_START=$WSL ;; esac

# Exec is parsed twice: first as a .desktop value and then as arguments.
# A literal % is written as %% so it is not interpreted as a field code.
EXEC=$BIN
if [[ "$BIN" == *[!a-zA-Z0-9_./-]* ]]; then
  escaped=$(printf '%s' "$BIN" | sed -e 's/["\\`$]/\\&/g' -e 's/\\/\\\\/g' -e 's/%/%%/g')
  EXEC="\"$escaped\""
fi

if [ "${1:-}" = --uninstall ]; then
  rm -f "$BIN" "$DESKTOP"
  # ~/.local/share/midterm also holds user sessions and data.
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
# Under sudo (to install into /usr/local), build as your user: as root, build.rs scripts and
# macros from all dependencies would run as root, leaving target/ and ~/.cargo owned by root.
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

# Standard icon sizes if ImageMagick is available; otherwise the large one (desktops scale it).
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
# WSLg does not search the icon theme in ~/.local or /usr/local: use the full path.
ICON=midterm
[ -n "$WSL" ] && ICON="$ICON_FILE"

# Desktop entry from packaging assets, with the binary and icon paths filled in.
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

#!/usr/bin/env bash
# Compila Midterm.app y la instala (o la actualiza) en /Applications.
#
# Nunca cambia el bundle con Midterm abierta: macOS comprueba la firma de una app
# abierta contra lo que hay en disco y, si ya no coinciden, le deniega los permisos
# (Automatización, accesibilidad…) sin preguntar hasta que se reabre. Si está abierta,
# la compilación queda en target/pending/ y un proceso aparte la instala en cuanto
# cierras Midterm: al reabrirla ya es la nueva.
#
#   ./scripts/install.sh            perfil release
#   ./scripts/install.sh --dev      perfil dev-fast (lo usa scripts/watch.sh)
#   ./scripts/install.sh --pending  instala ya lo pendiente, si Midterm está cerrada
set -euo pipefail
cd "$(dirname "$0")/.."
export PATH="$HOME/.cargo/bin:$PATH"
SELF="$PWD/scripts/install.sh"

NAME="Midterm"
DEST="/Applications/$NAME.app"
BIN="$DEST/Contents/MacOS/midterm"
BUILT="target/$NAME.app"
PENDING_DIR="target/pending"
PENDING="$PENDING_DIR/$NAME.app"
WAITER_PID="$PENDING_DIR/waiter.pid"
INSTALLED=0 OPEN=10 NOTHING=11  # resultados de install_pending

# ¿Está abierta? Cuenta la app, no los `midterm mcp` que lanzan los agentes con el mismo binario.
is_open() {
  ps -axo command= | grep -E "^$BIN( |$)" | grep -vE "^$BIN mcp( |$)" >/dev/null
}

notify() {
  osascript -e 'on run argv' -e 'display notification (item 1 of argv) with title (item 2 of argv)' -e 'end run' -- "$1" "$NAME" >/dev/null 2>&1 || true
}

# Todo lo que toca /Applications o target/pending va bajo un candado: el vigilante, el que
# espera al cierre y una instalación a mano no se pisan.
locked() { mkdir -p "$PENDING_DIR"; lockf -k "$PENDING_DIR/.lock" "$SELF" --locked "$@"; }

install_pending() {
  [ -d "$PENDING" ] || return $NOTHING
  is_open && return $OPEN
  local new="$DEST.new" old="$DEST.old"
  # Errores comprobados a mano: llamada con `||`, `set -e` no actúa aquí dentro
  rm -rf "$new" "$old"
  mv "$PENDING" "$new" || return 1
  # Se sustituye el bundle entero: si se reescribiera el binario en su sitio, macOS
  # mataría la app al invalidarse su firma.
  if [ -d "$DEST" ]; then mv "$DEST" "$old" || return 1; fi
  if ! mv "$new" "$DEST"; then
    [ -d "$old" ] && mv "$old" "$DEST"
    return 1
  fi
  rm -rf "$old"
  # Que Finder, el Dock y Spotlight vean el icono y la versión nuevos
  /System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister -f "$DEST" >/dev/null 2>&1 || true
  echo "✓ Instalada en $DEST"
  return $INSTALLED
}

stage_and_install() {
  rm -rf "$PENDING"
  cp -cR "$BUILT" "$PENDING" 2>/dev/null || { rm -rf "$PENDING"; ditto "$BUILT" "$PENDING"; }
  local status=0
  install_pending || status=$?
  [ $status = $OPEN ] || return $status
  echo "⏸ $NAME está abierta: la instalo en cuanto la cierres"
  start_waiter
}

start_waiter() {
  if [ -f "$WAITER_PID" ] && kill -0 "$(cat "$WAITER_PID")" 2>/dev/null; then return 0; fi
  # En su propia sesión (setsid): al cerrar Midterm se cierran sus terminales, y con ellas
  # quien lanzó esto, justo cuando el que espera tiene que seguir vivo.
  nohup /usr/bin/python3 -I -c 'import os, sys; os.setsid(); os.execv(sys.argv[1], sys.argv[1:])' \
    "$SELF" --wait >>"$PENDING_DIR/wait.log" 2>&1 </dev/null &
  echo $! >"$WAITER_PID"
}

wait_and_install() {
  echo $$ >"$WAITER_PID"
  trap 'rm -f "$WAITER_PID"' EXIT
  local status
  while [ -d "$PENDING" ]; do
    if ! is_open; then
      status=0
      locked install_pending || status=$?
      case $status in
        "$INSTALLED")
          echo "[$(date '+%F %T')] instalada al cerrar $NAME"
          notify "Nueva versión instalada: ya puedes abrir $NAME."
          return 0 ;;
        "$OPEN") ;;            # se reabrió justo ahora: a seguir esperando
        "$NOTHING") return 0 ;; # ya la instaló otro
        *) echo "[$(date '+%F %T')] ✗ falló la instalación ($status)"; return 1 ;;
      esac
    fi
    sleep 0.3
  done
}

case "${1:-}" in
  --locked)
    case "${2:-}" in
      install_pending|stage_and_install) "$2"; exit ;;
      *) echo "Subcomando interno no permitido: ${2:-}" >&2; exit 2 ;;
    esac ;;
  --wait) wait_and_install; exit ;;
  --pending)
    status=0
    locked install_pending || status=$?
    case $status in
      "$INSTALLED"|"$NOTHING") exit 0 ;;
      "$OPEN") echo "$NAME sigue abierta: no la instalo" >&2; exit 1 ;;
      *) exit $status ;;
    esac ;;
esac

[ "${1:-}" != --dist ] || { echo "Usa scripts/package-macos.sh para distribución" >&2; exit 2; }
./scripts/bundle.sh "$@"
locked stage_and_install

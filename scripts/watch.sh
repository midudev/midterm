#!/usr/bin/env bash
# Reinstala Midterm.app en /Applications cada vez que cambia el código.
#
#   ./scripts/watch.sh          vigila en primer plano (Ctrl+C para salir)
#   ./scripts/watch.sh start    vigila en segundo plano, también tras reiniciar (LaunchAgent)
#   ./scripts/watch.sh stop     deja de vigilar
#   ./scripts/watch.sh status   ¿está activo?
#   ./scripts/watch.sh log      sigue el log del modo en segundo plano
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
export PATH="$HOME/.cargo/bin:/opt/homebrew/bin:/usr/local/bin:$PATH"

LABEL="dev.midu.midterm.watch"
PLIST="$HOME/Library/LaunchAgents/$LABEL.plist"
LOG="$HOME/Library/Logs/midterm-watch.log"
DOMAIN="gui/$(id -u)"
APP_BIN="/Applications/Midterm.app/Contents/MacOS/midterm"
STAMP="target/.watch-stamp"
WATCHED=(src crates assets Cargo.toml Cargo.lock .cargo/config.toml scripts/bundle.sh scripts/install.sh)

log() { echo "[$(date '+%H:%M:%S')] $*"; }

notify() {
  osascript -e "display notification \"$1\" with title \"Midterm\"" >/dev/null 2>&1 || true
}

# ¿Algún fichero vigilado es más reciente que $1? Si $1 no existe (`cargo clean` borra target/
# y con él $STAMP), sí: con `find -newer` de un fichero que falta no se vería nunca un cambio.
newer_than() {
  [ ! -e "$1" ] || [ -n "$(find "${WATCHED[@]}" -newer "$1" ! -name .DS_Store -print -quit 2>/dev/null)" ]
}

build() {
  log "Cambios detectados → compilando…"
  local t0=$SECONDS
  if ./scripts/install.sh --dev; then
    # Con Midterm abierta no se toca /Applications (macOS le quitaría los permisos): queda
    # pendiente y se instala sola al cerrarla
    if [ -d target/pending/Midterm.app ]; then
      log "✓ Compilada en $((SECONDS - t0)) s; se instalará al cerrar Midterm"
      notify "Nueva versión lista: se instala al cerrar Midterm."
    else
      log "✓ Midterm.app actualizada en $((SECONDS - t0)) s"
      notify "Nueva versión instalada."
    fi
  else
    log "✗ Falló la compilación; /Applications sigue con la versión anterior"
    notify "Falló la compilación (ver $LOG)"
  fi
}

watch() {
  mkdir -p target
  touch "$STAMP"
  log "Vigilando ${WATCHED[*]}"
  # Al arrancar, ponerse al día si la app instalada falta o es más antigua que el código
  if [ ! -e "$APP_BIN" ] || newer_than "$APP_BIN"; then build; fi
  while true; do
    sleep 1
    newer_than "$STAMP" || continue
    # Esperar a que pase 1 s sin cambios (guardados en ráfaga, varios ficheros…)
    while mkdir -p target; touch "$STAMP"; sleep 1; newer_than "$STAMP"; do :; done
    # Lo que cambie durante la compilación queda más nuevo que $STAMP y dispara otra
    build
  done
}

case "${1:-}" in
  "") watch ;;
  start)
    mkdir -p "$(dirname "$PLIST")" "$(dirname "$LOG")"
    cat >"$PLIST" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key><string>$LABEL</string>
    <key>ProgramArguments</key>
    <array><string>/bin/bash</string><string>$ROOT/scripts/watch.sh</string></array>
    <key>WorkingDirectory</key><string>$ROOT</string>
    <key>RunAtLoad</key><true/>
    <key>KeepAlive</key><true/>
    <key>StandardOutPath</key><string>$LOG</string>
    <key>StandardErrorPath</key><string>$LOG</string>
</dict>
</plist>
EOF
    launchctl bootout "$DOMAIN/$LABEL" 2>/dev/null || true
    launchctl bootstrap "$DOMAIN" "$PLIST"
    echo "✓ Vigilando en segundo plano. Log: $LOG"
    ;;
  stop)
    launchctl bootout "$DOMAIN/$LABEL" 2>/dev/null || true
    rm -f "$PLIST"
    echo "✓ Parado"
    ;;
  status)
    if launchctl print "$DOMAIN/$LABEL" >/dev/null 2>&1; then echo "Activo (log: $LOG)"; else echo "Parado"; fi
    ;;
  log) tail -n 40 -f "$LOG" ;;
  *) sed -n '2,9p' "$0"; exit 1 ;;
esac

#!/usr/bin/env bash
# Reinstalls Midterm.app in /Applications whenever the code changes.
#
#   ./scripts/watch.sh          watch in the foreground (Ctrl+C to quit)
#   ./scripts/watch.sh start    watch in the background, including after reboot (LaunchAgent)
#   ./scripts/watch.sh stop     stop watching
#   ./scripts/watch.sh status   check whether it is active
#   ./scripts/watch.sh log      follow the background mode log
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
export PATH="$HOME/.cargo/bin:/opt/homebrew/bin:/usr/local/bin:$PATH"

LABEL="dev.midu.midterm.watch"
PLIST="$HOME/Library/LaunchAgents/$LABEL.plist"
LOG="$HOME/Library/Logs/midterm-watch.log"
DOMAIN="gui/$(id -u)"
APP_BIN="/Applications/Midterm.app/Contents/MacOS/midterm"
WATCHED=(src crates assets LICENSE Cargo.toml Cargo.lock .cargo/config.toml scripts/bundle.sh scripts/macos.sh scripts/macos-sign.sh scripts/install.sh)

log() { echo "[$(date '+%H:%M:%S')] $*"; }

notify() {
  osascript -e 'on run argv' -e 'display notification (item 1 of argv) with title "Midterm"' -e 'end run' -- "$1" >/dev/null 2>&1 || true
}

xml_escape() {
  local s=$1
  s=${s//&/&amp;}
  s=${s//</&lt;}
  s=${s//>/&gt;}
  printf '%s' "$s"
}

newer_than() {
  [ ! -e "$1" ] || [ -n "$(find "${WATCHED[@]}" -newer "$1" ! -name .DS_Store -print -quit 2>/dev/null)" ]
}

build() {
  log "Cambios detectados → compilando…"
  local t0=$SECONDS
  if ./scripts/install.sh --dev; then
    # While Midterm is open, /Applications is not modified (macOS would strip its permissions):
    # it stays pending and installs automatically on quit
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
  log "Vigilando ${WATCHED[*]}"
  local watcher=target/midterm-watch
  if [ ! -x "$watcher" ] || [ scripts/watch.swift -nt "$watcher" ]; then
    swiftc scripts/watch.swift -o "$watcher"
  fi
  exec "$watcher" "${WATCHED[@]}"
}

case "${1:-}" in
  --initial)
    if newer_than "$APP_BIN"; then build; fi ;;
  --build) build ;;
  "") watch ;;
  start)
    mkdir -p "$(dirname "$PLIST")" "$(dirname "$LOG")"
    root_xml=$(xml_escape "$ROOT")
    log_xml=$(xml_escape "$LOG")
    cat >"$PLIST" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key><string>$LABEL</string>
    <key>ProgramArguments</key>
    <array><string>/bin/bash</string><string>$root_xml/scripts/watch.sh</string></array>
    <key>WorkingDirectory</key><string>$root_xml</string>
    <key>RunAtLoad</key><true/>
    <key>KeepAlive</key><true/>
    <key>StandardOutPath</key><string>$log_xml</string>
    <key>StandardErrorPath</key><string>$log_xml</string>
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

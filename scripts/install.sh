#!/usr/bin/env bash
# Builds Midterm.app and installs (or updates) it in /Applications.
#
# Never replaces the bundle while Midterm is open: macOS checks a running app's
# signature against what is on disk and, if they no longer match, silently denies
# permissions (Automation, Accessibility, ...) until it is reopened. If it is open,
# the build is staged in target/pending/ and a separate process installs it as soon
# as Midterm quits, so the next launch runs the new version.
#
#   ./scripts/install.sh            release profile
#   ./scripts/install.sh --dev      dev-fast profile (used by scripts/watch.sh)
#   ./scripts/install.sh --pending  install any pending build now, if Midterm is closed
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
INSTALLED=0 OPEN=10 NOTHING=11  # return codes for install_pending

# Is it open? Count the app itself, not `midterm mcp` processes launched by agents with the same binary.
is_open() {
  ps -axo command= | grep -E "^$BIN( |$)" | grep -vE "^$BIN mcp( |$)" >/dev/null
}

notify() {
  osascript -e 'on run argv' -e 'display notification (item 1 of argv) with title (item 2 of argv)' -e 'end run' -- "$1" "$NAME" >/dev/null 2>&1 || true
}

# Anything touching /Applications or target/pending runs under a lock so the watcher, the
# quit-waiter, and a manual install never step on each other.
locked() { mkdir -p "$PENDING_DIR"; lockf -k "$PENDING_DIR/.lock" "$SELF" --locked "$@"; }

install_pending() {
  [ -d "$PENDING" ] || return $NOTHING
  is_open && return $OPEN
  local new="$DEST.new" old="$DEST.old"
  # Errors are checked manually: called with `||`, so `set -e` does not apply inside here
  rm -rf "$new" "$old"
  mv "$PENDING" "$new" || return 1
  # Replace the entire bundle: overwriting the binary in place would cause macOS
  # to kill the app once its signature becomes invalid.
  if [ -d "$DEST" ]; then mv "$DEST" "$old" || return 1; fi
  if ! mv "$new" "$DEST"; then
    [ -d "$old" ] && mv "$old" "$DEST"
    return 1
  fi
  rm -rf "$old"
  # Let Finder, the Dock, and Spotlight pick up the new icon and version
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
  # Run in its own session (setsid): quitting Midterm closes its terminals and whoever
  # launched this, right when the waiter needs to stay alive.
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
        "$OPEN") ;;            # reopened just now: keep waiting
        "$NOTHING") return 0 ;; # already installed by another process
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

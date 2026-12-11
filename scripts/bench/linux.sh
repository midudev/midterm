#!/usr/bin/env bash
# Compara los píxeles enviados al compositor con un repintado completo en cada frame.
# Requiere un binario con --features bench, Xvfb, xdotool, ImageMagick y Weston. No usa el escritorio del usuario.
set -euo pipefail
bin=$(realpath "${1:?linux.sh RUTA_AL_BINARIO}")
root=$(cd "$(dirname "$0")/../.." && pwd)
tmp=$(mktemp -d)
cleanup() {
  for pid in "${app:-}" "${server:-}"; do
    if [ -n "$pid" ]; then kill "$pid" 2>/dev/null || true; wait "$pid" 2>/dev/null || true; fi
  done
  if [ "$1" -eq 0 ]; then rm -rf "$tmp"; else echo "Registros en $tmp" >&2; fi
}
trap 'cleanup $?' EXIT
export XDG_RUNTIME_DIR="$tmp" HOME="$tmp/home" BENCH_FLOOD="$root/src/main.rs"
mkdir -p "$HOME/.config/midterm"
printf 'shell = "%s/scripts/bench/shell.sh"\nshell_integration = false\nagent_tools = false\ncursor_blink = false\nrestore_session = false\n' "$root" > "$HOME/.config/midterm/config.toml"
await_file() {
  for _ in {1..250}; do
    [ -e "$1" ] && return
    sleep .04
  done
  echo "No apareció $1" >&2
  return 1
}
for platform in x11 wayland; do
  unset DISPLAY WAYLAND_DISPLAY WAYLAND_SOCKET
  export BENCH_OUT="$tmp/$platform"
  mkdir "$BENCH_OUT"
  if [ "$platform" = x11 ]; then
    Xvfb -displayfd 1 -screen 0 1800x1100x24 -nolisten tcp > "$tmp/display" 2>"$tmp/xvfb.log" &
    server=$!
    for _ in {1..100}; do [ -s "$tmp/display" ] && break; sleep .05; done
    export DISPLAY=":$(cat "$tmp/display")"
    age=1
  else
    export WAYLAND_DISPLAY=wayland-test
    weston --backend=headless --renderer=pixman --width=1800 --height=1100 --socket="$WAYLAND_DISPLAY" --idle-time=0 > "$tmp/weston.log" 2>&1 &
    server=$!
    await_file "$tmp/$WAYLAND_DISPLAY"
    age=2
  fi
  log="$BENCH_OUT/log"
  MIDTERM_RENDER=verify MIDTERM_BENCH_SIZE=1120x700 BENCH_MODE=scene "$bin" >"$log" 2>&1 &
  app=$!
  await_file "$BENCH_OUT/ready"
  if [ "$platform" = x11 ]; then
    # El contenido del buffer puede ser correcto aunque X11 haya perdido los píxeles.
    wid=$(timeout 10 xdotool search --sync --class midterm | head -1)
    xdotool windowfocus "$wid"
    sleep 1
    import -window "$wid" "$tmp/before.png"
    xdotool windowunmap --sync "$wid"
    xdotool windowmap --sync "$wid"
    xdotool windowfocus "$wid"
    sleep 1
    import -window "$wid" "$tmp/after.png"
    compare -metric AE "$tmp/before.png" "$tmp/after.png" null: 2>"$tmp/difference"
    echo "X11 al restaurar: $(cat "$tmp/difference") píxeles distintos"
  fi
  for action in 'do split' 'do splitdown' 'do float' 'do maximize' 'do newspace' 'do prevtab' 'do files' 'do files' 'do theme' 'do zoomin' 'do selectall' 'resize 5' 'do prefs' 'do prefs' 'do agents' 'do ports' 'do procs' 'do changes' 'do find'; do
    rm -f "$BENCH_OUT/cmd-done"
    echo "$action" >"$BENCH_OUT/next"
    mv "$BENCH_OUT/next" "$BENCH_OUT/cmd"
    await_file "$BENCH_OUT/cmd-done"
    sleep .25
  done
  kill "$app"; wait "$app" || true; app=
  kill "$server"; wait "$server" || true; server=
  echo "$platform: $(grep -c '^verify:' "$log") frames"
  grep -q "^verify: 0 distintos (age=$age," "$log"
  if grep -E '^verify: [1-9]|panicked' "$log"; then exit 1; fi
done

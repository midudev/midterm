#!/usr/bin/env bash
# Ensaya el reemplazo y el arranque en dos directorios temporales, sin FUSE ni sesión gráfica.
set -euo pipefail
[[ $(uname -s) == Linux ]] || exit 1
cd "$(dirname "$0")/.."
if [[ ${1:-} != --xvfb ]]; then
  exec env -i PATH=/usr/bin:/bin LANG=C.UTF-8 timeout 100 xvfb-run -a \
    -s '-screen 0 1280x800x24 -extension GLX' scripts/test-update-linux.sh --xvfb "${1:-target/dist}"
fi
dist=$(realpath "$2")
arch=$(uname -m)
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
pids=()
for kind in linux-tarball linux-appimage; do (
  tmp=$(mktemp -d)
  trap 'rm -rf "$tmp"' EXIT
  trap 'echo "$kind $arch: error en la línea $LINENO" >&2' ERR
  export HOME="$tmp/profile" XDG_CACHE_HOME="$tmp/cache" XDG_CONFIG_HOME="$tmp/config" XDG_DATA_HOME="$tmp/data"
  export XDG_RUNTIME_DIR="$tmp/run" SHELL=/bin/bash MIDTERM_HOME=0 MIDTERM_RENDER=cpu APPIMAGE_EXTRACT_AND_RUN=1
  export MIDTERM_SCREENSHOT_NOW="$tmp/screen.ppm"
  unset WAYLAND_DISPLAY DBUS_SESSION_BUS_ADDRESS APPDIR APPIMAGE
  stage="$XDG_CACHE_HOME/midterm/Update/midterm-test01"
  umask 077
  mkdir -p "$stage" "$HOME" "$XDG_RUNTIME_DIR" "$XDG_CONFIG_HOME/midterm" "$tmp/Test install"
  printf '%s\n' 'check_updates = false' 'agent_tools = false' 'update_agents = false' 'agent_quotas = false' \
    'restore_session = false' >"$XDG_CONFIG_HOME/midterm/config.toml"
  # La shell confirma el arranque y espera a que el primer frame esté listo antes de salir.
  printf '%s\n' 'echo "$PPID" >"$HOME/launched"' 'while [[ -d "$HOME" && ! -e "$HOME/done" ]]; do sleep 0.05; done' \
    'exit 0' >"$HOME/.bashrc"
  cp "$HOME/.bashrc" "$HOME/.bash_profile"
  cd "$tmp/Test install"
  if [[ "$kind" == linux-tarball ]]; then
    pkg="$dist/midterm-$version-linux-$arch.tar.gz"
    tar -xzf "$pkg" --strip-components=1
    tar -C "$stage" -xzf "$pkg"
    target="$PWD/bin/midterm"
    staged="$stage/midterm-$version-linux-$arch/bin/midterm"
  else
    pkg="$dist/Midterm-$version-$arch.AppImage"
    target="$PWD/midterm.AppImage"
    staged="$stage/midterm.AppImage"
    cp "$pkg" "$target"
    cp "$pkg" "$staged"
    # Al volver a una versión anterior debe conservar el estado que no entiende.
    session="$XDG_DATA_HOME/midterm/session"
    mkdir -p "$session"
    printf 'version = 999\n' >"$session/session.toml"
    printf 'keep this terminal\n' >"$session/1.ans"
  fi
  before=$(stat -c%i "$target")
  # El ayudante debe esperar al proceso anterior y sustituir el fichero en su sitio.
  sleep 0.25 &
  parent=$!
  printf %s "$parent" >"$stage/.midterm-stage"
  "$target" --finish-update "$parent" "$kind" "$staged" "$target"
  wait "$parent"
  test ! -d "$stage"
  test "$before" != "$(stat -c%i "$target")"
  test ! -e "$XDG_CACHE_HOME/midterm/update-failed.txt"
  for _ in {1..400}; do
    if [[ -s "$MIDTERM_SCREENSHOT_NOW" && -s "$HOME/launched" ]]; then break; fi
    sleep 0.05
  done
  test -s "$HOME/launched"
  app=$(cat "$HOME/launched")
  [[ "$app" =~ ^[0-9]+$ ]]
  touch "$HOME/done"
  for _ in {1..200}; do test ! -e "/proc/$app/exe" && break; sleep 0.05; done
  test ! -e "/proc/$app/exe"
  # Cada repintado trunca el PPM. Comprobar el último frame cuando el proceso ya ha salido.
  frame=$MIDTERM_SCREENSHOT_NOW
  { read -r magic; read -r width height; read -r max; } <"$frame"
  [[ $magic == P6 && $max == 255 && $width =~ ^[0-9]+$ && $height =~ ^[0-9]+$ ]]
  header=$(printf 'P6\n%s %s\n255\n' "$width" "$height" | wc -c)
  (( width * height >= 10000 ))
  test "$(stat -c%s "$frame")" -eq "$((header + width * height * 3))"
  if [[ "$kind" == linux-appimage ]]; then
    test "$(cat "$session/session.toml")" = 'version = 999'
    test "$(cat "$session/1.ans")" = 'keep this terminal'
  fi
  echo "$kind $arch OK"
) &
pids+=("$!")
done
failed=0
for pid in "${pids[@]}"; do wait "$pid" || failed=1; done
exit "$failed"

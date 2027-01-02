#!/usr/bin/env bash
# Tests FSEvents in a temporary project without installing or opening Midterm.
set -euo pipefail
cd "$(dirname "$0")/.."
tmp=$(mktemp -d)
pid=
cleanup() {
  local result=$?
  if [ "$result" -ne 0 ] && [ -f "$tmp/calls" ]; then
    echo "Llamadas recibidas por el vigilante:" >&2
    cat "$tmp/calls" >&2
  fi
  if [ -n "$pid" ]; then
    kill "$pid" 2>/dev/null || true
    wait "$pid" 2>/dev/null || true
  fi
  rm -rf "$tmp"
}
trap cleanup EXIT
# Set up the tree before building to separate directory creation events from
# the changes under test. On macOS 26 they may arrive in the first FSEvents batch.
mkdir -p "$tmp/scripts" "$tmp/src/nested" "$tmp/target/production" "$tmp/bin"
touch "$tmp/src/.DS_Store"
# Exercises real resource copying without compiling or signing the app.
cp -R assets Cargo.toml LICENSE "$tmp/"
cp scripts/{bundle,macos,macos-sign}.sh "$tmp/scripts/"
printf '#!/bin/sh\nexit 0\n' >"$tmp/bin/cargo"
chmod +x "$tmp/bin/cargo"
printf 'midterm' >"$tmp/target/production/midterm"
printf 'icon' >"$tmp/target/midterm-$(shasum -a 256 assets/icon-1024.png | cut -d' ' -f1).icns"
cat >"$tmp/scripts/watch.sh" <<'EOF'
echo "$1" >>calls
if [ "$1" = --build ]; then
  while [ -d scripts ] && [ ! -f done ]; do sleep 0.02; done
fi
EOF
swiftc scripts/watch.swift -o "$tmp/watch"
cd "$tmp"

wait_for() {
  for ((i=0; i<500; i++)); do
    if [ -f calls ] && [ "$(wc -l <calls)" -ge "$1" ]; then return 0; fi
    if ! kill -0 "$pid" 2>/dev/null; then
      echo "El vigilante terminó antes de la llamada $1" >&2
      exit 1
    fi
    sleep 0.02
  done
  echo "El vigilante no llegó a la llamada $1" >&2
  exit 1
}

./watch src assets Cargo.toml &
pid=$!
wait_for 1
# Cloning resources with cp -c also emits events on the source on APFS.
# Bundling without editing anything must not re-invoke the watcher.
PATH="$PWD/bin:$PATH" scripts/bundle.sh --dist
resources=target/dist/Midterm.app/Contents/Resources
cmp assets/fonts/Hack-Regular.ttf "$resources/fonts/Hack-Regular.ttf"
cmp assets/es.lproj/InfoPlist.strings "$resources/es.lproj/InfoPlist.strings"
touch target/output src/.DS_Store
sleep 0.4
diff -u <(echo --initial) calls

# Multiple atomic saves and other changes while the first build is still running.
for i in 1 2 3 4 5; do
  echo "$i" >temp
  mv temp src/nested/app.rs
done
wait_for 2
rm src/nested/app.rs
touch Cargo.toml
sleep 0.2
touch "done"
wait_for 3
sleep 0.25
diff -u <(printf '%s\n' --initial --build --build) calls
echo "✓ El vigilante ignora el empaquetado, agrupa guardados y conserva los cambios durante la compilación"

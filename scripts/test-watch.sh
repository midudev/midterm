#!/usr/bin/env bash
# Comprueba FSEvents en un proyecto temporal sin instalar ni abrir Midterm.
set -euo pipefail
cd "$(dirname "$0")/.."
tmp=$(mktemp -d)
pid=
cleanup() {
  if [ -n "$pid" ]; then
    kill "$pid" 2>/dev/null || true
    wait "$pid" 2>/dev/null || true
  fi
  rm -rf "$tmp"
}
trap cleanup EXIT
mkdir -p target
watcher=target/midterm-watch
if [ ! -x "$watcher" ] || [ scripts/watch.swift -nt "$watcher" ]; then
  swiftc scripts/watch.swift -o "$watcher"
fi
cp "$watcher" "$tmp/watch"
cd "$tmp"
mkdir -p scripts src/nested target
cat >scripts/watch.sh <<'EOF'
echo "$1" >>calls
if [ "$1" = --build ]; then
  while [ -d scripts ] && [ ! -f done ]; do sleep 0.02; done
fi
EOF

wait_for() {
  for ((i=0; i<500; i++)); do
    if [ -f calls ] && [ "$(wc -l <calls)" -ge "$1" ]; then return; fi
    sleep 0.02
  done
  echo "El vigilante no llegó a la llamada $1" >&2
  exit 1
}

./watch src Cargo.toml &
pid=$!
wait_for 1
touch target/output src/.DS_Store
sleep 0.25
[ "$(cat calls)" = --initial ]

# Varios guardados atómicos y otros cambios mientras sigue la primera compilación.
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
echo "✓ El vigilante agrupa los guardados y conserva los cambios durante la compilación"

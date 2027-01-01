#!/usr/bin/env bash
# Comprueba FSEvents en un proyecto temporal sin instalar ni abrir Midterm.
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
# Preparar el árbol antes de compilar para separar los eventos de creación de directorios
# de los cambios bajo prueba. En macOS 26 pueden llegar en el primer lote de FSEvents.
mkdir -p "$tmp/scripts" "$tmp/src/nested" "$tmp/target/production" "$tmp/bin"
touch "$tmp/src/.DS_Store"
# Ejercita la copia de recursos real sin compilar ni firmar la aplicación.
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
# Clonar los recursos con cp -c también emite eventos en el origen en APFS.
# Empaquetar sin editar nada no debe volver a invocar al vigilante.
PATH="$PWD/bin:$PATH" scripts/bundle.sh --dist
resources=target/dist/Midterm.app/Contents/Resources
cmp assets/fonts/Hack-Regular.ttf "$resources/fonts/Hack-Regular.ttf"
cmp assets/es.lproj/InfoPlist.strings "$resources/es.lproj/InfoPlist.strings"
touch target/output src/.DS_Store
sleep 0.4
diff -u <(echo --initial) calls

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
echo "✓ El vigilante ignora el empaquetado, agrupa guardados y conserva los cambios durante la compilación"

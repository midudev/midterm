#!/usr/bin/env bash
# Guarda lo que packages.yml acaba de compilar en target/NOMBRE.target.tar.zst, y los crates y su índice
# en target/NOMBRE.registry.tar.zst, para la próxima release (.github/actions/release-build):
#
#   scripts/pack-release-build.sh NOMBRE CARPETA…
#
# Los crates propios se quedan fuera: cambian de versión en cada release y se compilan siempre.
set -euo pipefail
cd "$(dirname "$0")/.."
name=$1
shift
home=$HOME/.cargo
if [ -n "${CARGO_HOME:-}" ]; then home=$(cygpath "$CARGO_HOME"); fi
mkdir -p target/package-tools
tar -C "$home" --zstd -cf "target/$name.registry.tar.zst" registry &
registry=$!
tar --exclude='*/build/midterm*' --exclude='*/production/midterm*' --exclude='*/production/libmidterm*' \
  --zstd -cf "target/$name.target.tar.zst" target/ci-files target/package-tools "$@"
wait "$registry"
ls -l target/"$name".*

#!/bin/sh
# Cargo en la máquina Linux de OrbStack, con su propia carpeta target (la del Mac no se toca).
#
#   scripts/linux.sh setup                                      crea la máquina e instala Rust
#   scripts/linux.sh test -p midterm-ffi -p midterm-platform    lo que ya compila en Linux
#   scripts/linux.sh check                                      la app entera (el mapa del port)
#   scripts/linux.sh run python3 scripts/test-bash.py           cualquier orden dentro
#
# La máquina es Ubuntu 24.04 (la de WSL por defecto) en arm64 y ve el Mac en las mismas rutas.
# Con MIDTERM_LINUX_MACHINE=midterm-linux-x86 MIDTERM_LINUX_ARCH=amd64, otra en x86_64 (la de
# casi todos los WSL2), con Rosetta. Ver docs/linux.md.
set -e
MACHINE=${MIDTERM_LINUX_MACHINE:-midterm-linux}
ROOT=$(cd "$(dirname "$0")/.." && pwd)

case "$1" in
setup)
  orb list | grep -q "^$MACHINE " || orb create ${MIDTERM_LINUX_ARCH:+--arch "$MIDTERM_LINUX_ARCH"} ubuntu:noble "$MACHINE"
  orb -m "$MACHINE" sh -c '
    set -e
    sudo DEBIAN_FRONTEND=noninteractive apt-get update -qq
    sudo DEBIAN_FRONTEND=noninteractive apt-get install -y -qq build-essential pkg-config curl git \
      libfontconfig-dev libfreetype-dev libssl-dev libxkbcommon-dev python3 zsh >/dev/null
    [ -x "$HOME/.cargo/bin/cargo" ] || curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal -c clippy >/dev/null
    "$HOME/.cargo/bin/rustc" --version'
  ;;
run)
  shift
  exec orb -m "$MACHINE" sh -c 'cd "$1" && shift && exec "$@"' sh "$ROOT" "$@"
  ;;
*)
  exec orb -m "$MACHINE" sh -c '
    cd "$1" && shift
    export CARGO_TARGET_DIR="$HOME/target" PATH="$HOME/.cargo/bin:$PATH"
    exec nice -n 10 cargo "$@"' sh "$ROOT" "$@"
  ;;
esac

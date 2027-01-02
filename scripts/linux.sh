#!/bin/sh
# Runs Cargo inside the OrbStack Linux VM with its own target dir (leaving the Mac one untouched).
#
#   scripts/linux.sh setup                                      creates the VM and installs Rust
#   scripts/linux.sh test -p midterm-ffi -p midterm-platform    what already compiles on Linux
#   scripts/linux.sh check                                      the whole app (port status map)
#   scripts/linux.sh run python3 scripts/test-bash.py           any command inside the VM
#
# The VM is Ubuntu 24.04 (the WSL default) on arm64 and mounts the Mac at the same paths.
# With MIDTERM_LINUX_MACHINE=midterm-linux-x86 MIDTERM_LINUX_ARCH=amd64, creates an x86_64 VM
# (matching most WSL2 setups) via Rosetta. See docs/linux.md.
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

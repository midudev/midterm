#!/usr/bin/env bash
# Saves what packages.yml just built into target/NAME.target.tar.zst, and the crates and index
# into target/NAME.registry.tar.zst, for subsequent runs (.github/actions/release-build):
#
#   scripts/pack-release-build.sh NAME DIR…
set -euo pipefail
cd "$(dirname "$0")/.."
name=$1
shift
home=$HOME/.cargo
if [ -n "${CARGO_HOME:-}" ]; then home=$(cygpath "$CARGO_HOME"); fi
mkdir -p target/package-tools
tar -C "$home" --zstd -cf "target/$name.registry.tar.zst" registry &
registry=$!
tar --exclude='*/production/midterm*' --zstd -cf "target/$name.target.tar.zst" target/ci-files target/package-tools target/lto-cache "$@"
wait "$registry"
ls -l target/"$name".*

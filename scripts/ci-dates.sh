#!/usr/bin/env bash
# Cargo decides what to recompile from file mtimes, and in CI checkout stamps every file with
# today's date. Files identical to those from when target/ was cached are reset to an old timestamp.
set -euo pipefail
cd "$(dirname "$0")/.."
export LC_ALL=C
mkdir -p target
list=target/ci-files
git -c core.quotePath=false ls-files -s -- src crates assets LICENSE Cargo.toml Cargo.lock | sort >"$list.new"
if [ -f "$list" ]; then
  comm -12 "$list" "$list.new" | cut -f2- | tr '\n' '\0' | xargs -0 touch -t 202001010000
  echo "Changed since the cached build: $(comm -13 "$list" "$list.new" | wc -l | tr -d ' ') files"
fi
mv "$list.new" "$list"

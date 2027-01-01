#!/usr/bin/env bash
# Cargo decide qué recompilar por la fecha de los ficheros, y en CI el checkout los deja todos con
# la de hoy. Los que son idénticos a los que había al guardar target/ vuelven a una fecha antigua.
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

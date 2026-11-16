#!/bin/bash
# check.sh BIN → pinta cada frame por Metal y por CPU (MIDTERM_RENDER=check) recorriendo las
# pantallas de la app y cuenta los píxeles que no coinciden. No enseña nada en la ventana.
. "$(dirname "$0")/lib.sh"
BENCH_ENV="MIDTERM_RENDER=check" launch "$1" scene || exit 1
step() { sleep 1; n=$(grep -c '^check' "$O/stderr"); cmd "$@"; sleep 1.5
  tail -n +$((n + 1)) "$O/stderr" | grep '^check' | awk -v s="$*" '{f++; if ($2 > 0) {bad++; if ($2 > mx) mx = $2; if ($5 > md) md = $5}} END {printf "%-22s %3d frames, %d con diferencias (máx %d píxeles, diferencia máx %d)\n", s, f, bad, mx, md}'; }
sleep 1; grep '^check' "$O/stderr" | awk '{f++; if ($2 > 0) bad++} END {printf "%-22s %3d frames, %d con diferencias\n", "inicio", f, bad}'
step "do split"; step "do splitdown"; step tab; step palette; step "do prefs"; step "do prefs"; step "do agents"; step "do ports"; step "do procs"
step "do changes"; step "do find"; step "do theme"; step "do zoomin"; step "do selectall"; step "resize 6"
stop

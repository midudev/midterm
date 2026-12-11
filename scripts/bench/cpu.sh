#!/bin/bash
# cpu.sh BIN ETIQUETA [escenario…] → CPU del proceso (ms de CPU por segundo: 10 = 1 % de un núcleo)
# por escenario, en $BENCH_DIR/out/cpu-ETIQUETA.tsv.
# Escenarios por defecto: idle busy spinner hidden panels tick agent split. Opcional: dense.
# BENCH_SECS: segundos que se mide (15). BENCH_SAMPLE=1: además, `sample` del tramo en out/.
. "$(dirname "$0")/lib.sh"
BIN=$1; TAG=$2; shift 2
export BENCH_ENV="MIDTERM_BENCH_UNOCCLUDED=1 ${BENCH_ENV:-}"
[ $# -eq 0 ] && set -- idle busy spinner hidden panels tick agent split
SECS=${BENCH_SECS:-15}
TSV="$BENCH_DIR/out/cpu-$TAG.tsv"; : > "$TSV"
# Tiempo de CPU acumulado (usuario + sistema), en ms.
cpu_ms() { ps -o time= -p "$PID" | awk -F'[:.,]' '{n=NF; printf "%d", (($(n-2)*60+$(n-1))*100+$n)*10 + (n>3 ? $(n-3)*3600000 : 0)}'; }
# span ESCENARIO → mide SECS segundos
span() {
  local a b f0 f1
  a=$(cpu_ms); f0=$(awk '/^frames/{f+=$2} END{print f+0}' "$O/stderr")
  if [ -n "${BENCH_SAMPLE:-}" ]; then sample "$PID" "$SECS" -file "$BENCH_DIR/out/sample-$TAG-$1.txt" > /dev/null 2>&1; else sleep "$SECS"; fi
  b=$(cpu_ms); f1=$(awk '/^frames/{f+=$2} END{print f+0}' "$O/stderr")
  printf '%s\t%s ms/s\t%d frames\n' "$1" "$(LC_ALL=C awk -v a="$a" -v b="$b" -v s="$SECS" 'BEGIN{printf "%.1f", (b-a)/s}')" $((f1 - f0)) | tee -a "$TSV"
}
for s in "$@"; do
  case $s in
    idle|busy|spinner|dense|tick) launch "$BIN" $s || continue; sleep 4; span $s ;;
    hidden) launch "$BIN" hidden || continue; sleep 2; cmd "do newspace"; sleep 3; span $s ;;
    panels) launch "$BIN" idle || continue; sleep 2; cmd "do agents"; cmd "do ports"; cmd "do procs"; sleep 3; span $s ;;
    agent) # el tramo del agente de la reproducción (spinner, texto a trozos, ráfagas)
      launch "$BIN" replay || continue; sleep 2; touch "$O/go"; sleep 9; SECS=15 span $s ;;
    split) # lo mismo en dos paneles: el que no tiene el foco va atenuado (un velo translúcido)
      launch "$BIN" replay || continue; sleep 1; cmd "do split"; sleep 1; touch "$O/go"; sleep 9; SECS=15 span $s ;;
    *) echo "escenario desconocido: $s" >&2; continue ;;
  esac
  stop
done

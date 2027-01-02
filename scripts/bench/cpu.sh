#!/bin/bash
# cpu.sh BIN TAG [scenario…] → process CPU (ms of CPU per second: 10 = 1% of one core)
# per scenario, in $BENCH_DIR/out/cpu-TAG.tsv.
# Default scenarios: idle busy spinner hidden panels tick agent split. Optional: dense.
# BENCH_SECS: measurement duration in seconds (15). BENCH_SAMPLE=1: also runs `sample` on the span into out/.
. "$(dirname "$0")/lib.sh"
BIN=$1; TAG=$2; shift 2
export BENCH_ENV="MIDTERM_BENCH_UNOCCLUDED=1 ${BENCH_ENV:-}"
[ $# -eq 0 ] && set -- idle busy spinner hidden panels tick agent split
SECS=${BENCH_SECS:-15}
TSV="$BENCH_DIR/out/cpu-$TAG.tsv"; : > "$TSV"
# Accumulated CPU time (user + system), in ms.
cpu_ms() { ps -o time= -p "$PID" | awk -F'[:.,]' '{n=NF; printf "%d", (($(n-2)*60+$(n-1))*100+$n)*10 + (n>3 ? $(n-3)*3600000 : 0)}'; }
# span SCENARIO → measures for SECS seconds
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
    agent) # the agent phase of the replay (spinner, chunked text, bursts)
      launch "$BIN" replay || continue; sleep 2; touch "$O/go"; sleep 9; SECS=15 span $s ;;
    split) # same in two panes: the unfocused one is dimmed (a translucent veil)
      launch "$BIN" replay || continue; sleep 1; cmd "do split"; sleep 1; touch "$O/go"; sleep 9; SECS=15 span $s ;;
    *) echo "escenario desconocido: $s" >&2; continue ;;
  esac
  stop
done

#!/bin/bash
# mem.sh BIN TAG [scenario…] → footprint and breakdown per scenario, in $BENCH_DIR/out/TAG.tsv
# Scenarios (all if omitted): idle busy spinner flood churn resize tabs windows panels hidden replay.
# With BENCH_VISIBLE=1 the window takes focus (focused idle, cursor blink); without it, it does not steal focus.
. "$(dirname "$0")/lib.sh"
BIN=$1; TAG=$2; shift 2
[ $# -eq 0 ] && set -- idle busy spinner flood churn resize tabs windows panels hidden replay
export BENCH_TSV="$BENCH_DIR/out/$TAG.tsv"; : > "$BENCH_TSV"
printf 'escenario\tfootprint\tpool\tbloques8M\tIOSurface\tmalloc_sucio\tmalloc_vivo\tresto\n'
for s in "$@"; do
  case $s in
    idle|busy|spinner) # idle / busy tab / spinner: after 20 s
      launch "$BIN" $s || continue; sleep 20; measure $TAG-$s; echo "# $s: $(fps)" ;;
    flood) # 300 MB at full speed: right after and after 15 s
      launch "$BIN" flood || continue; sleep 2; touch "$O/go"; wait_file done 900
      read a b < "$O/done"; measure $TAG-flood-0s; sleep 15; measure $TAG-flood-15s
      echo "# flood: $(echo "scale=1; 300/($b-$a)" | bc) MB/s $(fps)" ;;
    churn) # fill and clear scrollback ×3: after 15 s
      launch "$BIN" churn || continue; sleep 2; touch "$O/go"; wait_file done 300; sleep 15; measure $TAG-churn-15s ;;
    resize) # full scrollback, then 20 resizes: 15 s after each
      launch "$BIN" fill || continue; sleep 2; touch "$O/go"; wait_file done 300; sleep 15; measure $TAG-lleno-15s
      cmd "resize 20"; sleep 15; measure $TAG-resize-15s ;;
    tabs) # idle, open 5 tabs that fill their scrollback, close them: after 15 s
      launch "$BIN" tabs || continue; sleep 10; measure $TAG-tabs-antes
      for i in 1 2 3 4 5; do cmd "do newspace"; sleep 1.5; done; sleep 3; measure $TAG-tabs-abiertas
      [ "$(wc -l < "$O/filled")" -eq 5 ] || echo "# tabs: solo $(wc -l < "$O/filled") pestañas llenas"
      for i in 1 2 3 4 5; do cmd closetab; sleep 0.3; done; sleep 15; measure $TAG-tabs-cerradas ;;
    windows) # two idle windows: after 20 s
      launch "$BIN" idle || continue; sleep 2; cmd window; sleep 20; measure $TAG-2ventanas ;;
    panels) # all three smart panels open (refreshing every 1–3 s): after 20 s
      launch "$BIN" idle || continue; sleep 2; cmd "do agents"; cmd "do ports"; cmd "do procs"; sleep 20; measure $TAG-paneles; echo "# panels: $(fps)" ;;
    hidden) # a spinner in a hidden tab: must not paint frames
      launch "$BIN" hidden || continue; sleep 3; cmd "do newspace"; sleep 3; n=$(grep -c '^frames' "$O/stderr"); sleep 15; measure $TAG-oculta
      echo "# hidden: $(( $(grep -c '^frames' "$O/stderr") - n )) segundos con frames en 15 s con el spinner oculto" ;;
    replay) # usage replay: while the agent is working (at 25 s) and 15 s after finishing
      launch "$BIN" replay || continue; sleep 2; touch "$O/go"; sleep 25; measure $TAG-replay-agente
      wait_file done 900; sleep 15; measure $TAG-replay-15s; echo "# replay: $(fps)" ;;
    *) echo "escenario desconocido: $s" >&2; continue ;;
  esac
  stop
done

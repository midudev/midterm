#!/bin/bash
# mem.sh BIN ETIQUETA [escenario…] → footprint y desglose por escenario, en $BENCH_DIR/out/ETIQUETA.tsv
# Escenarios (todos si no se dice): idle busy spinner flood churn resize tabs windows panels hidden replay.
# Con BENCH_VISIBLE=1 la ventana toma el foco (reposo con foco, parpadeo); sin él, no lo roba.
. "$(dirname "$0")/lib.sh"
BIN=$1; TAG=$2; shift 2
[ $# -eq 0 ] && set -- idle busy spinner flood churn resize tabs windows panels hidden replay
export BENCH_TSV="$BENCH_DIR/out/$TAG.tsv"; : > "$BENCH_TSV"
printf 'escenario\tfootprint\tpool\tbloques8M\tIOSurface\tmalloc_sucio\tmalloc_vivo\tresto\n'
for s in "$@"; do
  case $s in
    idle|busy|spinner) # en reposo / pestaña trabajando / spinner: a los 20 s
      launch "$BIN" $s || continue; sleep 20; measure $TAG-$s; echo "# $s: $(fps)" ;;
    flood) # 300 MB a tope: justo después y a los 15 s
      launch "$BIN" flood || continue; sleep 2; touch "$O/go"; wait_file done 900
      read a b < "$O/done"; measure $TAG-flood-0s; sleep 15; measure $TAG-flood-15s
      echo "# flood: $(echo "scale=1; 300/($b-$a)" | bc) MB/s $(fps)" ;;
    churn) # llenar y vaciar el scrollback ×3: a los 15 s
      launch "$BIN" churn || continue; sleep 2; touch "$O/go"; wait_file done 300; sleep 15; measure $TAG-churn-15s ;;
    resize) # scrollback lleno, y después 20 redimensionados: a los 15 s de cada cosa
      launch "$BIN" fill || continue; sleep 2; touch "$O/go"; wait_file done 300; sleep 15; measure $TAG-lleno-15s
      cmd "resize 20"; sleep 15; measure $TAG-resize-15s ;;
    tabs) # reposo, abrir 5 pestañas que llenan su scrollback, cerrarlas: a los 15 s
      launch "$BIN" tabs || continue; sleep 10; measure $TAG-tabs-antes
      for i in 1 2 3 4 5; do cmd "do newspace"; sleep 1.5; done; sleep 3; measure $TAG-tabs-abiertas
      [ "$(wc -l < "$O/filled")" -eq 5 ] || echo "# tabs: solo $(wc -l < "$O/filled") pestañas llenas"
      for i in 1 2 3 4 5; do cmd closetab; sleep 0.3; done; sleep 15; measure $TAG-tabs-cerradas ;;
    windows) # dos ventanas en reposo: a los 20 s
      launch "$BIN" idle || continue; sleep 2; cmd window; sleep 20; measure $TAG-2ventanas ;;
    panels) # los tres paneles inteligentes abiertos (se refrescan cada 1–3 s): a los 20 s
      launch "$BIN" idle || continue; sleep 2; cmd "do agents"; cmd "do ports"; cmd "do procs"; sleep 20; measure $TAG-paneles; echo "# panels: $(fps)" ;;
    hidden) # un spinner en una pestaña que no se ve: no debe pintar frames
      launch "$BIN" hidden || continue; sleep 3; cmd "do newspace"; sleep 3; n=$(grep -c '^frames' "$O/stderr"); sleep 15; measure $TAG-oculta
      echo "# hidden: $(( $(grep -c '^frames' "$O/stderr") - n )) segundos con frames en 15 s con el spinner oculto" ;;
    replay) # reproducción de uso: mientras trabaja el agente (a los 25 s) y 15 s después de acabar
      launch "$BIN" replay || continue; sleep 2; touch "$O/go"; sleep 25; measure $TAG-replay-agente
      wait_file done 900; sleep 15; measure $TAG-replay-15s; echo "# replay: $(fps)" ;;
    *) echo "escenario desconocido: $s" >&2; continue ;;
  esac
  stop
done

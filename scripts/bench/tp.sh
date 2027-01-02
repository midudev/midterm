#!/bin/bash
# tp.sh N BIN_A BIN_B → throughput (300 MB) and fps, N interleaved runs of each (ABAB…),
# with median and Mann-Whitney test. N ≥ 8. Results are saved in $BENCH_DIR/out/tp-*.txt.
. "$(dirname "$0")/lib.sh"
N=$1; A=$2; C=$3
one() { # one BIN FILE
  launch "$1" flood || return; sleep 1; touch "$O/go"; wait_file done 900; read a b < "$O/done"
  local f; f=$(fps); stop
  echo "$(echo "scale=2; 300/($b-$a)" | bc) $f" | tee -a "$2"
}
ra="$BENCH_DIR/out/tp-a.txt"; rb="$BENCH_DIR/out/tp-b.txt"; : > "$ra"; : > "$rb"
for i in $(seq "$N"); do one "$A" "$ra"; one "$C" "$rb"; done
python3 "$HERE/stats.py" "$ra" "$rb"

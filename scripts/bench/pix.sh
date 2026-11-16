#!/bin/bash
# pix.sh BIN_A BIN_B [modo] → vuelca el último frame de cada binario (MIDTERM_SCREENSHOT_NOW) con la
# misma pantalla y cuenta los píxeles distintos. BENCH_ENV_A / BENCH_ENV_B: entorno de cada uno
# (por ejemplo MIDTERM_RENDER=metal y MIDTERM_RENDER=cpu con el mismo binario).
. "$(dirname "$0")/lib.sh"
MODE=${3:-scene}
shot() { # shot BIN ENV FICHERO
  BENCH_ENV="$2 MIDTERM_SCREENSHOT_NOW=$3" launch "$1" "$MODE" || return; sleep 1.5; stop
}
shot "$1" "${BENCH_ENV_A:-}" "$BENCH_DIR/out/pix-a.ppm"; shot "$2" "${BENCH_ENV_B:-}" "$BENCH_DIR/out/pix-b.ppm"
python3 "$HERE/pixdiff.py" "$BENCH_DIR/out/pix-a.ppm" "$BENCH_DIR/out/pix-b.ppm"

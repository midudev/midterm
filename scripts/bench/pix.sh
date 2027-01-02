#!/bin/bash
# pix.sh BIN_A BIN_B [mode] → dumps the last frame of each binary (MIDTERM_SCREENSHOT_NOW) with the
# same screen and counts differing pixels. BENCH_ENV_A / BENCH_ENV_B: environment for each
# (for example MIDTERM_RENDER=metal and MIDTERM_RENDER=cpu with the same binary).
. "$(dirname "$0")/lib.sh"
MODE=${3:-scene}
shot() { # shot BIN ENV FILE
  BENCH_ENV="$2 MIDTERM_SCREENSHOT_NOW=$3" launch "$1" "$MODE" || return; sleep 1.5; stop
}
shot "$1" "${BENCH_ENV_A:-}" "$BENCH_DIR/out/pix-a.ppm"; shot "$2" "${BENCH_ENV_B:-}" "$BENCH_DIR/out/pix-b.ppm"
python3 "$HERE/pixdiff.py" "$BENCH_DIR/out/pix-a.ppm" "$BENCH_DIR/out/pix-b.ppm"

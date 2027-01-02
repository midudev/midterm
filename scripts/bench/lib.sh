# Common benchmark helpers (bash). See README.md.
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
: "${BENCH_DIR:=${TMPDIR:-/tmp}/midterm-bench}"
mkdir -p "$BENCH_DIR/out" "$BENCH_DIR/run" "$BENCH_DIR/home/.config/midterm"
export BENCH_FLOOD="$BENCH_DIR/flood.txt"
# 100 MB of text (the repo's source code repeated): dumped to measure throughput.
if [ ! -s "$BENCH_FLOOD" ]; then
  cat "$HERE"/../../src/*.rs > "$BENCH_DIR/chunk.txt"
  n=$((100000000 / $(stat -f %z "$BENCH_DIR/chunk.txt") + 1))
  for _ in $(seq $n); do cat "$BENCH_DIR/chunk.txt"; done > "$BENCH_FLOOD"
fi
# Isolated config: nothing from the user's config (dedicated HOME). BENCH_CONFIG appends lines (cursor_blink…).
printf 'shell = "%s/shell.sh"\nshell_integration = false\n%s\n' "$HERE" "${BENCH_CONFIG:-}" > "$BENCH_DIR/home/.config/midterm/config.toml"

# launch BIN MODE → sets PID and O (marker directory). Without BENCH_VISIBLE the window does not steal focus.
# BENCH_MSE=0 disables MallocSpaceEfficient (in the app it comes from LSEnvironment; here, from the environment).
launch() {
  O="$BENCH_DIR/run/$(date +%s)-$RANDOM"; mkdir -p "$O"
  local bg=1 mse=1; [ -n "${BENCH_VISIBLE:-}" ] && bg=; [ "${BENCH_MSE:-1}" = 0 ] && mse=
  env HOME="$BENCH_DIR/home" BENCH_MODE="$2" BENCH_OUT="$O" MIDTERM_BENCH_FRAMES=1 \
    MIDTERM_BENCH_SIZE="${BENCH_SIZE:-1512x950}" ${bg:+MIDTERM_BACKGROUND=1} ${mse:+MallocSpaceEfficient=1} \
    ${BENCH_ENV:-} "$1" > "$O/stderr" 2>&1 &
  PID=$!
  wait_file ready 100 || { echo "no arrancó: $1 $2" >&2; return 1; }
}
# wait_file NAME TENTHS → waits until $O/NAME exists
wait_file() { local i; for i in $(seq "$2"); do [ -e "$O/$1" ] && return 0; sleep 0.1; done; return 1; }
cmd() { rm -f "$O/cmd-done"; printf '%s\n' "$@" > "$O/cmd.tmp"; mv "$O/cmd.tmp" "$O/cmd"; wait_file cmd-done 300; }
stop() {
  kill "$PID" 2>/dev/null || return 1
  # SIGTERM is the expected shutdown for the test process.
  wait "$PID" 2>/dev/null || [ "$?" -eq 143 ]
}
# measure TAG → appends a row to $BENCH_TSV and writes dumps into $BENCH_DIR/out
measure() { python3 "$HERE/measure.py" "$PID" "$1" "$BENCH_DIR/out" | tee -a "${BENCH_TSV:-/dev/null}"; }
# fps over the span with frames (average of seconds with output) parsed from $O/stderr
fps() { awk '/^frames/{f+=$2; t+=$10; w+=$6; if($4>m)m=$4; z+=$8; n++} END{if(n) printf "fps=%.0f espera=%.0f%% espera_max=%.1fms sin_drawable=%d", f*1000/t, w*100/t, m, z; else printf "fps=- (sin frames)"}' "$O/stderr"; }

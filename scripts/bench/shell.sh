#!/bin/sh
# Test shell: midterm launches it in each tab (benchmark config) and runs whatever
# BENCH_MODE specifies, leaving markers in BENCH_OUT. See README.md.
now() { perl -MTime::HiRes=time -e 'printf "%.3f", time'; }
O="$BENCH_OUT"; F="$BENCH_FLOOD"
ready() { printf 'listo\n'; touch "$O/ready"; }
go() { while [ ! -e "$O/go" ]; do sleep 0.1; done; }
fill() { head -c 3000000 "$F"; }   # over 5000 lines: fills the scrollback
case "$BENCH_MODE" in
  idle) ready; stty size > "$O/size"; exec sleep 100000 ;;
  busy) # indeterminate progress bar (OSC 9;4;3): "busy" tab with no further output
    ready; printf '\033]9;4;3;\007'; exec sleep 100000 ;;
  dense) # Lots of static text, with changes on a single line at 50 Hz.
    perl -e 'print "abcdefghijklmnopqrstuvwxyz0123456789" x 3, "\n" for 1..90'
    ready
    exec perl -e '$|=1; while (1) {printf "\r%08d", ++$i; select(undef,undef,undef,0.02)}' ;;
  spinner) # like Claude Code: `\r` and one line every 80 ms
    ready
    exec perl -e '$|=1; @c=qw(✶ ✸ ✹ ✺ ✹ ✷); while(1){ printf "\r\033[2K\033[38;5;208m%s\033[0m Trabajando… (%ds · esc para interrumpir)", $c[$i++%6], $i*0.08; select(undef,undef,undef,0.08) }' ;;
  flood) # 300 MB at full speed; with BENCH_BUSY, also with the activity indicator
    ready; go
    [ -n "$BENCH_BUSY" ] && printf '\033]9;4;3;\007'
    t0=$(now); cat "$F" "$F" "$F"; t1=$(now)
    printf '\nhecho\n'; echo "$t0 $t1" > "$O/done"; exec sleep 100000 ;;
  churn) # fills the scrollback and clears it (CSI 3 J), three times
    ready; go
    for i in 1 2 3; do fill; printf '\033[3J\033[H\033[2J'; done
    seq 1 300; touch "$O/done"; exec sleep 100000 ;;
  fill) # full scrollback and idle (for resizes)
    ready; go; fill; touch "$O/done"; exec sleep 100000 ;;
  tabs) # first tab stays idle; subsequent ones fill their scrollback
    if [ -e "$O/ready" ]; then fill; echo x >> "$O/filled"; else ready; fi
    exec sleep 100000 ;;
  hidden) # first tab with a spinner; subsequent ones idle (covering it)
    if [ -e "$O/ready" ]; then exec sleep 100000; fi
    ready
    exec perl -e '$|=1; while(1){ printf "\r\033[2K%d trabajando", $i++; select(undef,undef,undef,0.08) }' ;;
  replay) # replay of a real usage session (synthetic, see replay.pl)
    ready; go; perl "$(dirname "$0")/replay.pl" "$F"; touch "$O/done"; exec sleep 100000 ;;
  scene) # fixed, varied screen for comparing pixels between two renderers (pix.sh)
    printf '\033[1mNegrita\033[0m \033[3mcursiva\033[0m \033[4msubrayado\033[0m \033[9mtachado\033[0m \033[7minverso\033[0m \033[2mtenue\033[0m\n'
    for i in 0 1 2 3 4 5 6 7; do printf '\033[3%dm color%d \033[4%dm fondo%d \033[0m' $i $i $i $i; done; printf '\n'
    for i in 17 52 88 124 160 196 202 208 214 220 226 46 51 21 93 201; do printf '\033[48;5;%dm  \033[0m' $i; done; printf '\n'
    printf '┌──────┬──────┐ ╭────╮ ▁▂▃▄▅▆▇█ ░▒▓ ⣿⣷⣯ áéíóú ñ ç → ⇒ ≠ ≤ λ 日本語 한국어\n│ caja │ caja │ │ ok │ 😀 🚀 ✅ 🔥 ❤️ 🇪🇸\n└──────┴──────┘ ╰────╯\n'
    printf '\033[38;2;255;100;0mcolor verdadero\033[0m \033[4:3mondulado\033[0m \033]8;;https://example.com\033\\enlace\033]8;;\033\\\n'
    head -c 700 "$F"; ready; exec sleep 100000 ;;
  tick) # one character every 1.5 s: cursor moves and blink restarts
    ready; while :; do sleep 1.5; printf 'x'; done ;;
  late) # one line every 9 s: after drawable trimming (5 s)
    ready; while :; do sleep 9; date; done ;;
esac

#!/bin/sh
# Shell de pruebas: midterm la lanza en cada pestaña (config del banco) y hace lo que diga
# BENCH_MODE, dejando marcas en BENCH_OUT. Ver README.md.
now() { perl -MTime::HiRes=time -e 'printf "%.3f", time'; }
O="$BENCH_OUT"; F="$BENCH_FLOOD"
ready() { printf 'listo\n'; touch "$O/ready"; }
go() { while [ ! -e "$O/go" ]; do sleep 0.1; done; }
fill() { head -c 3000000 "$F"; }   # más de 5000 líneas: llena el scrollback
case "$BENCH_MODE" in
  idle) ready; stty size > "$O/size"; exec sleep 100000 ;;
  busy) # barra de progreso indeterminada (OSC 9;4;3): pestaña «trabajando» sin más salida
    ready; printf '\033]9;4;3;\007'; exec sleep 100000 ;;
  dense) # Mucho texto estático, con cambios en una sola línea a 50 Hz.
    perl -e 'print "abcdefghijklmnopqrstuvwxyz0123456789" x 3, "\n" for 1..90'
    ready
    exec perl -e '$|=1; while (1) {printf "\r%08d", ++$i; select(undef,undef,undef,0.02)}' ;;
  spinner) # como Claude Code: `\r` y una línea cada 80 ms
    ready
    exec perl -e '$|=1; @c=qw(✶ ✸ ✹ ✺ ✹ ✷); while(1){ printf "\r\033[2K\033[38;5;208m%s\033[0m Trabajando… (%ds · esc para interrumpir)", $c[$i++%6], $i*0.08; select(undef,undef,undef,0.08) }' ;;
  flood) # 300 MB a tope; con BENCH_BUSY, además con el indicador de actividad
    ready; go
    [ -n "$BENCH_BUSY" ] && printf '\033]9;4;3;\007'
    t0=$(now); cat "$F" "$F" "$F"; t1=$(now)
    printf '\nhecho\n'; echo "$t0 $t1" > "$O/done"; exec sleep 100000 ;;
  churn) # llena el scrollback y lo vacía (CSI 3 J), tres veces
    ready; go
    for i in 1 2 3; do fill; printf '\033[3J\033[H\033[2J'; done
    seq 1 300; touch "$O/done"; exec sleep 100000 ;;
  fill) # scrollback lleno y en reposo (para los redimensionados)
    ready; go; fill; touch "$O/done"; exec sleep 100000 ;;
  tabs) # la primera pestaña queda en reposo; las siguientes llenan su scrollback
    if [ -e "$O/ready" ]; then fill; echo x >> "$O/filled"; else ready; fi
    exec sleep 100000 ;;
  hidden) # la primera pestaña, con spinner; las siguientes, en reposo (la tapan)
    if [ -e "$O/ready" ]; then exec sleep 100000; fi
    ready
    exec perl -e '$|=1; while(1){ printf "\r\033[2K%d trabajando", $i++; select(undef,undef,undef,0.08) }' ;;
  replay) # reproducción de una sesión de uso real (sintética, ver replay.pl)
    ready; go; perl "$(dirname "$0")/replay.pl" "$F"; touch "$O/done"; exec sleep 100000 ;;
  scene) # pantalla fija y variada, para comparar píxeles entre dos formas de pintar (pix.sh)
    printf '\033[1mNegrita\033[0m \033[3mcursiva\033[0m \033[4msubrayado\033[0m \033[9mtachado\033[0m \033[7minverso\033[0m \033[2mtenue\033[0m\n'
    for i in 0 1 2 3 4 5 6 7; do printf '\033[3%dm color%d \033[4%dm fondo%d \033[0m' $i $i $i $i; done; printf '\n'
    for i in 17 52 88 124 160 196 202 208 214 220 226 46 51 21 93 201; do printf '\033[48;5;%dm  \033[0m' $i; done; printf '\n'
    printf '┌──────┬──────┐ ╭────╮ ▁▂▃▄▅▆▇█ ░▒▓ ⣿⣷⣯ áéíóú ñ ç → ⇒ ≠ ≤ λ 日本語 한국어\n│ caja │ caja │ │ ok │ 😀 🚀 ✅ 🔥 ❤️ 🇪🇸\n└──────┴──────┘ ╰────╯\n'
    printf '\033[38;2;255;100;0mcolor verdadero\033[0m \033[4:3mondulado\033[0m \033]8;;https://example.com\033\\enlace\033]8;;\033\\\n'
    head -c 700 "$F"; ready; exec sleep 100000 ;;
  tick) # un carácter cada 1,5 s: el cursor se mueve y el parpadeo vuelve a empezar
    ready; while :; do sleep 1.5; printf 'x'; done ;;
  late) # una línea cada 9 s: después del recorte de drawables (5 s)
    ready; while :; do sleep 9; date; done ;;
esac

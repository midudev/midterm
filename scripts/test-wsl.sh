#!/usr/bin/env bash
# Prueba midterm en un WSL2 de imitación, dentro de la máquina Linux de OrbStack (no hay WSL de
# verdad sin Windows). Usa espacios de red y montajes propios para simular los siguientes elementos.
#
#   - El núcleo: /proc/sys/kernel/osrelease y /proc/version dicen «…-microsoft-standard-WSL2».
#   - WSLg: weston (el mismo compositor que usa WSLg) con XWayland, WAYLAND_DISPLAY=wayland-0,
#     DISPLAY=:0 y XDG_RUNTIME_DIR=/mnt/wslg/runtime-dir. Sin D-Bus, sin demonio de avisos. El
#     teclado llega de xdotool por un Xvfb (en WSLg, de Windows por RDP).
#   - Windows: /mnt/c/Windows con explorer.exe, notepad.exe y powershell.exe de mentira, que
#     apuntan en un registro cómo se les llama (argumentos y WSLENV), y wslpath.
#
# Dos casos:
#
#   1. Terminal de Windows: WSL_DISTRO_NAME, WSLENV=WT_SESSION:WT_PROFILE_ID: (como la deja
#      Windows Terminal) y las carpetas de Windows en el PATH. La ventana por Wayland.
#   2. appendWindowsPath=false en /etc/wsl.conf (Windows fuera del PATH) y sin WSL_DISTRO_NAME
#      (solo el núcleo dice que es WSL). La ventana por X11 (XWayland).
#
# En los dos se escribe en un terminal y Ctrl+Alt+, (⌥⌘,) abre la configuración en el Bloc de notas.
#
#   scripts/linux.sh build --profile dev-fast --features bench
#   scripts/linux.sh run scripts/test-wsl.sh            (o MIDTERM_LINUX_MACHINE=midterm-linux-x86)
#
# Necesita en la máquina: weston xwayland xvfb xdotool python3 (apt). Deja las capturas en
# $OUT (por defecto /tmp/midterm-wsl). Lo que no puede probar: que Windows abra lo que se le pasa
# y enseñe el aviso. Ver docs/linux.md.
set -euo pipefail

if [ "${1:-}" != --inside ]; then
  BIN=${BIN:-${CARGO_TARGET_DIR:-$HOME/target}/dev-fast/midterm}
  [ -x "$BIN" ] || { echo "Falta $BIN: scripts/linux.sh build --profile dev-fast --features bench" >&2; exit 1; }
  for p in weston Xwayland Xvfb xdotool python3; do
    command -v $p >/dev/null || { echo "Falta $p (sudo apt install weston xwayland xvfb xdotool python3)" >&2; exit 1; }
  done
  OUT=${OUT:-/tmp/midterm-wsl}
  rm -rf "$OUT"; mkdir -p "$OUT"
  # El socket abstracto X0 también debe ser privado para que XWayland y
  # las teclas de prueba no acaben en el escritorio de la máquina anfitriona.
  exec sudo unshare --net --mount --propagation private \
    env BIN="$BIN" OUT="$OUT" ME="$(id -u)" MYGROUP="$(id -g)" "$0" --inside
fi

# --- Como root, en el espacio de montajes propio ---------------------------------------------
if [ "$(id -u)" = 0 ] && [ -z "${DROPPED:-}" ]; then
  mount -t tmpfs tmpfs /mnt
  mkdir -p /tmp/.X11-unix
  mount -t tmpfs tmpfs /tmp/.X11-unix
  chmod 1777 /tmp/.X11-unix
  mkdir -p /mnt/wslg/runtime-dir /mnt/c/Windows/System32/WindowsPowerShell/v1.0 /mnt/c/Users/midu /mnt/winbin
  echo 5.15.167.4-microsoft-standard-WSL2 >/mnt/wslg/osrelease
  echo 'Linux version 5.15.167.4-microsoft-standard-WSL2 (root@1d8bbd5a2c2e) (gcc (GCC) 11.2.0) #1 SMP Tue Nov 5 00:21:55 UTC 2024' >/mnt/wslg/version
  mount --bind /mnt/wslg/osrelease /proc/sys/kernel/osrelease
  mount --bind /mnt/wslg/version /proc/version

  # Los programas de Windows: apuntan cómo se les llama.
  # Las variables se leen al ejecutar el programa de prueba.
  # shellcheck disable=SC2016
  shim='#!/bin/sh
{ line=$0
  for a in "$@"; do line="$line «$(printf "%s" "$a" | tr "\n" " ")»"; done
  printf "%s\n" "$line"
  case "$0" in *powershell.exe) echo "  WSLENV=$WSLENV MIDTERM_TITLE=$MIDTERM_TITLE MIDTERM_BODY=$MIDTERM_BODY";; esac
} >>"$WSL_CALLS"
case "$0" in *explorer.exe) exit 1;; esac   # explorer.exe siempre sale con 1'
  for f in /mnt/c/Windows/explorer.exe /mnt/c/Windows/System32/notepad.exe \
    /mnt/c/Windows/System32/WindowsPowerShell/v1.0/powershell.exe; do
    printf '%s\n' "$shim" >"$f"; chmod 755 "$f"
  done
  # wslpath -w: como el de WSL, \\wsl.localhost\<distro>\… (aquí, sin WSL_DISTRO_NAME, «Ubuntu»).
  cat >/mnt/winbin/wslpath <<'SH'
#!/bin/sh
echo "wslpath $*" >>"$WSL_CALLS"
[ "$1" = -w ] && shift
printf '\\\\wsl.localhost\\Ubuntu%s\n' "$(printf '%s' "$1" | tr / '\\')"
SH
  chmod 755 /mnt/winbin/wslpath
  touch /mnt/c/Users/midu/informe.pdf
  chown -R "$ME:$MYGROUP" /mnt/wslg /mnt/c/Users
  chmod 700 /mnt/wslg/runtime-dir
  exec setpriv --reuid="$ME" --regid="$MYGROUP" --init-groups env DROPPED=1 HOME="$(getent passwd "$ME" | cut -d: -f6)" \
    PATH=/usr/local/bin:/usr/bin:/bin BIN="$BIN" OUT="$OUT" "$0" --inside
fi

# --- Como tú ----------------------------------------------------------------------------------
export XDG_RUNTIME_DIR=/mnt/wslg/runtime-dir WSL_CALLS="$OUT/calls.log"
# Xvfb y XWayland no necesitan un dispositivo físico. El driver Asahi de
# Mesa puede fallar al consultar las capacidades del dispositivo de OrbStack.
export LIBGL_ALWAYS_SOFTWARE=1
if [ -f /usr/share/vulkan/icd.d/lvp_icd.json ]; then
  export VK_DRIVER_FILES=/usr/share/vulkan/icd.d/lvp_icd.json
fi
: >"$WSL_CALLS"
# WSLg recibe el teclado y el ratón de Windows por RDP. Aquí weston va dentro de un Xvfb (:99) y
# xdotool teclea en su ventana: llega a midterm como en WSLg, por Wayland o por XWayland (:0).
Xvfb :99 -screen 0 1280x800x24 -nolisten tcp >"$OUT/xvfb.log" 2>&1 &
XVFB=$!
for _ in $(seq 50); do [ -S /tmp/.X11-unix/X99 ] && break; sleep 0.1; done
DISPLAY=:99 weston --backend=x11 --renderer=pixman --width=1280 --height=800 --socket=wayland-0 \
  --xwayland --idle-time=0 >"$OUT/weston.log" 2>&1 &
WESTON=$!
APP=
trap '
  if [ -n "$APP" ]; then kill "$APP" 2>/dev/null || true; fi
  kill "$WESTON" "$XVFB" 2>/dev/null || true
' EXIT
for _ in $(seq 100); do [ -S "$XDG_RUNTIME_DIR/wayland-0" ] && [ -S /tmp/.X11-unix/X0 ] && break; sleep 0.1; done
keys() { DISPLAY=:99 xdotool "$@"; }

FAIL=0
ok() { echo "  ✓ $1"; }
ko() { echo "  ✗ $1"; FAIL=1; }
expect() {
  # Las llamadas de la app a Windows terminan en otros hilos.
  for _ in {1..100}; do
    if grep -qF -- "$2" "$WSL_CALLS"; then ok "$1"; return; fi
    sleep 0.05
  done
  ko "$1: falta «$2»"
}

wait_file() {
  for _ in {1..200}; do
    if [ -e "$1" ] && { [ "${2:-}" != --nonempty ] || [ -s "$1" ]; }; then return; fi
    kill -0 "$APP" 2>/dev/null || break
    sleep 0.05
  done
  echo "No llegó $1" >&2
  return 1
}

# Una captura entera y con algo pintado (la app la reescribe en cada frame).
shot() {
  for _ in {1..20}; do
    # La segunda captura debe incluir un frame posterior a la orden escrita.
    if [ -n "${2:-}" ] && [ ! "$RUN/now.ppm" -nt "$2" ]; then sleep 0.1; continue; fi
    cp "$RUN/now.ppm" "$RUN/$1.ppm" 2>/dev/null || true
    python3 - "$RUN/$1.ppm" <<'PY' && return 0
import sys
try:
    with open(sys.argv[1], 'rb') as frame:
        magic, size, maximum, px = frame.read().split(b'\n', 3)
    w, h = map(int, size.split())
except (OSError, ValueError):
    sys.exit(1)
sys.exit(magic != b'P6' or maximum != b'255' or len(px) != w * h * 3 or
         len(set(px[i:i+3] for i in range(0, len(px), 3 * 997))) < 4)
PY
    sleep 0.1
  done
  return 1
}

cmd() {
  rm -f "$RUN/cmd-done"
  printf '%s\n' "$@" >"$RUN/cmd.tmp"
  mv "$RUN/cmd.tmp" "$RUN/cmd"
  wait_file "$RUN/cmd-done"
}

start() {
  RUN="$OUT/$1"; mkdir -p "$RUN/home"
  # Bash señala cuándo está listo para recibir teclas dentro del PTY.
  echo 'PROMPT_COMMAND=": > ~/ready"' >"$RUN/home/.bash_profile"
  shift
  env "$@" HOME="$RUN/home" BENCH_OUT="$RUN" MIDTERM_SCREENSHOT_NOW="$RUN/now.ppm" SHELL=/bin/bash \
    "$BIN" >"$RUN/log" 2>&1 &
  APP=$!
  wait_file "$RUN/now.ppm" --nonempty
}

stop() {
  cmd quit
  for _ in {1..100}; do
    kill -0 "$APP" 2>/dev/null || break
    sleep 0.05
  done
  if kill -0 "$APP" 2>/dev/null; then ko "la aplicación no cerró"; kill "$APP" || true; fi
  wait "$APP" || ko "la aplicación terminó con error"
  APP=
}

# Abre un terminal, le da el foco con un clic, escribe una orden y pulsa Ctrl+Alt+, (⌥⌘,: la
# configuración, que se abre en el Bloc de notas).
type_and_open_config() {
  cmd "do newtab"
  wait_file "$RUN/home/ready"
  keys mousemove 700 450 click 1
  keys type --delay 5 'echo hola desde wsl > ~/tecleado'
  keys key Return
  wait_file "$RUN/home/tecleado" --nonempty
  if [ "$(<"$RUN/home/tecleado")" = "hola desde wsl" ]; then ok "llegan las teclas al terminal"; else ko "no llegan las teclas"; fi
  shot 1-terminal "$RUN/home/tecleado" || ko "no pinta el terminal"
  keys key ctrl+alt+comma
}

WINPATH=/mnt/c/Windows:/mnt/c/Windows/System32:/mnt/c/Windows/System32/WindowsPowerShell/v1.0
winrun() { printf '%s' "${RUN//\//\\}"; }

echo "1. Terminal de Windows (Wayland, Windows en el PATH)"
start 1-terminal WSL_DISTRO_NAME=Ubuntu WSL_INTEROP=/run/WSL/1_interop WSLENV=WT_SESSION:WT_PROFILE_ID: \
  WT_SESSION=0 WAYLAND_DISPLAY=wayland-0 DISPLAY=:0 PATH="$PATH:$WINPATH"
if shot 0-inicio; then ok "pinta la ventana"; else ko "no pinta"; fi
if DISPLAY=:0 xdotool search --class midterm >/dev/null 2>&1; then ko "la ventana es de X11 y debería ser de Wayland"; else ok "la ventana es de Wayland"; fi
type_and_open_config
cmd "open https://midu.dev/?a=1&b=2" "open /mnt/c/Users/midu/informe.pdf" \
  "opentext $RUN/home/notas.txt" "reveal /mnt/c/Users/midu/informe.pdf" \
  "notify Claude ha terminado|Revisa «midterm» & lo demás"
expect "Ctrl+Alt+, abre la configuración en el Bloc de notas" "notepad.exe «\\\\wsl.localhost\\Ubuntu$(winrun)\\home\\.config"
expect "URL al navegador de Windows" 'explorer.exe «https://midu.dev/?a=1&b=2»'
expect "fichero de C: con su ruta de Windows" 'explorer.exe «C:\Users\midu\informe.pdf»'
expect "texto en el Bloc de notas, por \\\\wsl.localhost" "notepad.exe «\\\\wsl.localhost\\Ubuntu$(winrun)\\home\\notas.txt»"
expect "enseñar el fichero en el Explorador" 'explorer.exe «/select,» «C:\Users\midu\informe.pdf»'
expect "aviso de Windows por PowerShell" 'powershell.exe «-NoProfile» «-NonInteractive» «-Command»'
expect "título y texto por WSLENV, sin «::»" 'WSLENV=WT_SESSION:WT_PROFILE_ID:MIDTERM_TITLE/u:MIDTERM_BODY/u MIDTERM_TITLE=Claude ha terminado MIDTERM_BODY=Revisa «midterm» & lo demás'
stop

echo "2. appendWindowsPath=false y sin WSL_DISTRO_NAME (X11, por XWayland)"
cp "$WSL_CALLS" "$RUN/calls.log"
: >"$WSL_CALLS"
start 2-sin-path DISPLAY=:0 PATH="$PATH:/mnt/winbin"
if shot 0-inicio; then ok "pinta la ventana"; else ko "no pinta"; fi
if DISPLAY=:0 timeout 10 xdotool search --sync --class midterm >/dev/null; then ok "la ventana es de X11"; else ko "no hay ventana de X11"; fi
type_and_open_config
cmd "open /mnt/c/Users/midu/informe.pdf" "notify Hola|desde WSL"
expect "Bloc de notas desde C: (no está en el PATH)" "/mnt/c/Windows/System32/notepad.exe «\\\\wsl.localhost\\Ubuntu$(winrun)\\home\\.config\\midterm\\config.toml»"
expect "la ruta, por wslpath" 'wslpath -w'
expect "Explorador desde C:" '/mnt/c/Windows/explorer.exe «C:\Users\midu\informe.pdf»'
expect "PowerShell desde C:" '/mnt/c/Windows/System32/WindowsPowerShell/v1.0/powershell.exe «-NoProfile»'
expect "WSLENV sin nada antes" 'WSLENV=MIDTERM_TITLE/u:MIDTERM_BODY/u MIDTERM_TITLE=Hola MIDTERM_BODY=desde WSL'
stop

echo
echo "Llamadas a Windows: $WSL_CALLS · capturas: $OUT/*/*.ppm"
exit $FAIL

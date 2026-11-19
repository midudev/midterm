#!/bin/bash
# Prueba el prompt real en un tmux aislado. Git espera hasta que la prueba le deja seguir.
set -eu
repo=$(cd "$(dirname "$0")/../.." && pwd)
fixture=$(mktemp -d /tmp/midterm-prompt.XXXXXX)
fixture_home="$fixture/home"
mux() { env HOME="$fixture_home" tmux -S "$fixture/socket" -f /dev/null "$@"; }
cleanup() { mux kill-server 2>/dev/null || true; rm -rf "$fixture"; }
trap cleanup EXIT

export MIDTERM_PROMPT=1 MIDTERM_AUTOSUGGEST=1
export ZDOTDIR="$repo/assets/shell/zsh" MIDTERM_SHELL_INTEGRATION="$repo/assets/shell/midterm.zsh"
unset TMUX MIDTERM_ORIG_ZDOTDIR MIDTERM_RUN
mkdir -p "$fixture_home/bin"
echo 'bindkey -e' > "$fixture_home/.zshrc"
git init -q -b feature-async "$fixture_home/repo"
touch "$fixture_home/repo/file"
REAL_GIT=$(command -v git)
export REAL_GIT
cat > "$fixture_home/bin/git" <<'GIT'
#!/bin/sh
if [ "$2" = status ] && [ "$PWD" = "$HOME/repo" ]; then
  touch "$HOME/started"
  while [ -e "$HOME/hold" ]; do sleep 0.02; done
elif [ "$2" = status ] && [ "$PWD" = "$HOME" ]; then
  touch "$HOME/scanned-home"
fi
exec "$REAL_GIT" "$@"
GIT
chmod +x "$fixture_home/bin/git"
export PATH="$fixture_home/bin:$PATH"

screen() { mux capture-pane -p; }
cursor() { mux display-message -p '#{cursor_x} #{cursor_y}'; }
contains() { screen | grep -Fq -- "$1"; }
wait_for() {
  local i
  for ((i=0; i<150; i++)); do
    if "$@"; then return; fi
    sleep 0.02
  done
  echo "Tiempo agotado: $*" >&2
  screen >&2
  exit 1
}
run() { mux send-keys -l -- "$1" \; send-keys Enter; }

# En una ventana estrecha solo caben la carpeta y la rama en la primera fila.
for width in 100 28; do
  touch "$fixture_home/hold"
  rm -f "$fixture_home/started"
  mux new-session -d -x "$width" -y 32 -c "$fixture_home" /bin/zsh -i
  run 'cd repo'
  wait_for test -e "$fixture_home/started"
  mux send-keys -l -- 'print -r -- abcd' \; send-keys Left Left
  wait_for contains 'print -r -- abcd'
  before=$(cursor)
  [[ $before == '14 '* ]]
  # El fichero hold sigue bloqueando Git hasta comprobar la edición.
  ! contains feature-async || exit 1
  rm "$fixture_home/hold"
  wait_for contains feature-async
  [[ $(cursor) == "$before" ]]
  contains 'print -r -- abcd'
  if (( width == 100 )); then contains '± 1'; fi

  touch "$fixture_home/hold"
  rm -f "$fixture_home/started"
  run X
  wait_for test -e "$fixture_home/started"
  screen | grep -qx 'abXcd'
  # En el prompt siguiente se usa la caché y ya se pueden ocupar más filas.
  mux send-keys C-l
  wait_for contains '± 1'
  contains feature-async
  # El descarte de una consulta de la carpeta anterior es independiente del ancho.
  if (( width == 100 )); then
    rm -f "$fixture_home/scanned-home"
    run 'cd ..'
    mux send-keys C-l
    wait_for contains '~'
    rm "$fixture_home/hold"
    wait_for test -e "$fixture_home/scanned-home"
    run 'print -r -- "cwd=${PWD##*/}"'
    wait_for contains 'cwd=home'
    ! contains feature-async || exit 1
  fi
  mux kill-server
  echo "OK: prompt asíncrono a $width columnas"
done

#!/usr/bin/env bash
# Verifies the full flow between two PTYs, the prompt, and the clipboard in a private Xvfb.
set -euo pipefail
cd "$(dirname "$0")/.."
bin=$(realpath "${1:-target/production/midterm}")
test -x "$bin"
exec env -i PATH=/usr/bin:/bin LANG=C.UTF-8 timeout 60 xvfb-run -a \
  -s '-screen 0 1280x800x24 -extension GLX' bash -seu -- "$bin" <<'ISOLATED'
umask 077
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
export HOME="$tmp"
cd "$HOME" || exit 1
export XDG_RUNTIME_DIR="$HOME/run" XDG_CONFIG_HOME="$HOME/config" XDG_DATA_HOME="$HOME/data"
export SHELL=/bin/bash MIDTERM_HOME=0 MIDTERM_RENDER=cpu
mkdir -p "$XDG_RUNTIME_DIR" "$XDG_CONFIG_HOME/midterm"
cfg="$XDG_CONFIG_HOME/midterm/config.toml"
cat >"$cfg" <<'CONFIG'
check_updates = false
agent_tools = false
update_agents = false
agent_quotas = false
restore_session = false
shell_integration = false
animations = false
CONFIG
cp "$cfg" before
cat >.bash_profile <<'SHELL'
stty -icanon -echo
if mkdir "$HOME/first" 2>/dev/null; then
  pane=1
  printf '\033]52;c;%s\a' "$(printf midterm-fixture | base64)"
else
  pane=2
fi
# The app processes both queries in order. The color response confirms that
# this pane's clipboard request is already in the prompt queue.
printf '\033]52;c;?\a\033]11;?\a'
if ! IFS= read -r -t 8 -d $'\a' color || [[ $color != $'\033]11;rgb:'* ]]; then
  touch "$HOME/unexpected"
  exit 1
fi
touch "$HOME/ready$pane"
if [[ $pane == 2 ]]; then
  # The next character must arrive after the rejection, with no OSC 52 response.
  if ! IFS= read -r -t 8 -n 1 key || [[ $key != x ]]; then
    touch "$HOME/unexpected"
    exit 1
  fi
  touch "$HOME/rejected"
fi
while [[ -d "$HOME" && ! -e "$HOME/done" ]]; do
  value=''
  IFS= read -r -t 0.1 -d $'\a' value || true
  if [[ -n $value ]]; then
    if [[ $pane == 1 && -e "$HOME/approve" && $value == $'\033]52;c;'"$(printf midterm-fixture | base64)" ]]; then
      touch "$HOME/granted"
    else
      touch "$HOME/unexpected"
    fi
  fi
done
exit 0
SHELL
cp .bash_profile .bashrc
wait_file() {
  for _ in {1..200}; do
    if [[ -f $1 ]]; then return; fi
    if [[ -f unexpected ]] || ! kill -0 "$app" 2>/dev/null; then break; fi
    sleep 0.05
  done
  echo "OSC 52: faltó $1" >&2
  exit 1
}
"$1" --cwd "$HOME" </dev/null &
app=$!
wait_file ready1
window=$(xdotool search --onlyvisible --pid "$app" | head -1)
xdotool windowfocus "$window"
xdotool key --clearmodifiers ctrl+alt+d
wait_file ready2
# Reject the top prompt (pane 2), approve pane 1's once.
xdotool key --clearmodifiers ctrl+alt+n x
wait_file rejected
touch approve
xdotool key --clearmodifiers ctrl+alt+y
wait_file granted
touch "$HOME/done"
wait "$app"
test ! -e unexpected
cmp before "$cfg"
echo "OSC 52: solo recibió la respuesta el panel autorizado"
ISOLATED

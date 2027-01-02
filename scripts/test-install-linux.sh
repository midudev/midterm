#!/usr/bin/env bash
# Verifies local installation and that uninstalling does not delete the profile or external fonts.
set -euo pipefail
cd "$(dirname "$0")/.."
[[ "$(uname -s)" == Linux ]] || exit 1
if [[ -n "${WSL_DISTRO_NAME:-}" ]] || grep -qi microsoft /proc/sys/kernel/osrelease; then
  echo 'Ejecuta esta prueba fuera de WSL para no modificar su menú Inicio.' >&2
  exit 1
fi

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
unset SUDO_USER
export HOME="$work/home" CARGO_TARGET_DIR="$work/target"
export PREFIX="$HOME/a path & 100% | test"
mkdir -p "$HOME/.cargo/bin" "$CARGO_TARGET_DIR/release"
cat >"$HOME/.cargo/bin/cargo" <<'MOCK'
#!/bin/sh
[ "$*" = "build --release --locked" ]
MOCK
chmod +x "$HOME/.cargo/bin/cargo"
printf '#!/bin/sh\necho midterm\n' >"$CARGO_TARGET_DIR/release/midterm"

scripts/install-linux.sh
[[ "$("$PREFIX/bin/midterm")" = midterm ]]
desktop=$PREFIX/share/applications/midterm.desktop
grep -Fxq "Exec=\"$HOME/a path & 100%% | test/bin/midterm\"" "$desktop"
data=$PREFIX/share/midterm
test -s "$data/fonts/LICENSE-Hack.md"
cmp "$PREFIX/share/licenses/midterm/LICENSE-File-Icons.txt" assets/file-icons/LICENSE
cmp "$PREFIX/share/licenses/midterm/LICENSE" LICENSE
mkdir "$data/session"
echo 'version = 1' >"$data/session/session.toml"
echo 'custom' >"$data/fonts/user.ttf"
echo 'user data' >"$data/keep"
scripts/install-linux.sh --uninstall
scripts/install-linux.sh --uninstall
[[ ! -e "$PREFIX/bin/midterm" && ! -e "$desktop" && ! -e "$data/fonts/LICENSE-Hack.md" ]]
[[ ! -e "$PREFIX/share/licenses/midterm/LICENSE-File-Icons.txt" && ! -e "$PREFIX/share/licenses/midterm/LICENSE" ]]
grep -Fxq 'custom' "$data/fonts/user.ttf"
grep -Fxq 'version = 1' "$data/session/session.toml"
grep -Fxq 'user data' "$data/keep"
if PREFIX=relative scripts/install-linux.sh --uninstall 2>/dev/null; then exit 1; fi
echo '✓ Se conservan las sesiones y los datos del usuario'

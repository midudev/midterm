#!/usr/bin/env bash
# Ensayo desde un --dry-run notarizado. Usa Git local y el ZIP real. Ni push a GitHub
# ni envíos a Apple. El doble de gh rechaza cualquier llamada que no esté prevista.
set -euo pipefail
cd "$(dirname "$0")/.."
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
export VERSION
export ZIP="Midterm-$VERSION-macos-arm64.zip"
[ -f "target/dist/$ZIP.sha256" ] || { echo "Ejecuta antes scripts/release.sh --dry-run" >&2; exit 1; }

sandbox=$(mktemp -d)
trap 'rm -rf "$sandbox"' EXIT
export sandbox
export PATH="$sandbox/bin:$PATH"
export MIDTERM_TAP_REPO=midudev/homebrew-tap MIDTERM_POLL=0
export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1
export GIT_TEMPLATE_DIR=
export GIT_AUTHOR_NAME=Test GIT_AUTHOR_EMAIL=test@example.org
export GIT_COMMITTER_NAME=Test GIT_COMMITTER_EMAIL=test@example.org
mkdir -p "$sandbox"/{bin,assets/homebrew,scripts,target/dist}
cp scripts/{release,macos,macos-sign,verify-packages}.sh "$sandbox/scripts/"
cp assets/homebrew/midterm.rb "$sandbox/assets/homebrew/"
cp assets/Info.plist "$sandbox/assets/"
cp "target/dist/$ZIP" "target/dist/$ZIP.sha256" "$sandbox/target/dist/"
cd "$sandbox"
cat >bin/gh <<'MOCK'
#!/usr/bin/env bash
set -eu
case "$1 $2" in
  'auth status') ;;
  'repo view') echo "${PRIVATE:-false}" ;;
  'repo clone') git clone -q "$sandbox/tap.git" "$4" ;;
  'api repos/midudev/homebrew-tap') [ "${NO_TAP:-0}" != 1 ] && echo true ;;
  'run list')
    [ "$5 $6 $7" = '--event push --commit' ]
    # Solo release.yml corre en la etiqueta. Los demás, antes de que exista, en la rama.
    ref=release/v$VERSION
    [ "$4" != release.yml ] || ref=v$VERSION
    case "${14}" in *"== \"$ref\""*) ;; *) exit 1 ;; esac
    remote=$(git remote get-url origin)
    [ "$8" = "$(git --git-dir="$remote" rev-parse -q --verify "refs/tags/v$VERSION^{commit}" ||
      git --git-dir="$remote" rev-parse "refs/heads/$ref")" ]
    case "$4" in
      checks.yml) echo 41 ;;
      linux-checks.yml) echo 42 ;;
      windows-checks.yml) echo 43 ;;
      packages.yml) echo 44 ;;
      release.yml) echo 45 ;;
      *) exit 1 ;;
    esac ;;
  'run view')
    touch "watched-$3"
    echo "Viendo $3" >&2
    [ "${4:-}" = --json ] || exit 0
    job='"status":"completed"' state=completed end=success
    if [ "$3" = "${FAIL_RUN:-}" ]; then
      end=failure
    elif [ "$3" = "${STUCK_RUN:-}" ] && { [ "${STUCK_AGAIN:-0}" = 1 ] || [ ! -e "relaunched-$3" ]; }; then
      job='"status":"in_progress","startedAt":"2027-01-01T00:00:00Z"' state=in_progress end=
    fi
    echo "{\"status\":\"$state\",\"conclusion\":\"$end\",\"jobs\":[{$job}]}" | jq -r "$7" ;;
  'api --silent')
    [ "$3 $4 $5" = "-X POST repos/{owner}/{repo}/actions/runs/${STUCK_RUN:-}/force-cancel" ]
    touch "cancelled-$STUCK_RUN" ;;
  'run rerun') [ "$4" = --failed ] && [ -e "cancelled-$3" ] && touch "relaunched-$3" ;;
  'release create') touch draft ;;
  'release upload') test -f draft && test -s "$4" && test -s "$5" ;;
  'release view')
    if [ "${5:-}" = isPrerelease ]; then
      echo "${PREVIEW:-false}"
    elif [ "${5:-}" = assets ]; then
      cat packages
    elif [ -f draft ]; then echo true
    elif [ -f published ]; then echo false
    else exit 1
    fi ;;
  'release download')
    if [ "$7" = "$ZIP" ]; then
      cp "target/dist/$ZIP" "target/dist/$ZIP.sha256" "$5/"
    else
      dest=$5; shift 5
      files=()
      while [ "$#" -gt 0 ]; do
        [ "$1" = --pattern ]
        files+=("fixtures/$2")
        shift 2
      done
      cp "${files[@]}" "$dest/"
    fi ;;
  'release edit')
    [ -f draft ]
    case "$4" in
      --draft=false)
        if [ "${PREVIEW:-false}" = true ]; then
          [ "$5" = --prerelease ] && [ "$6" = --latest=false ] || exit 1
        else
          [ "$#" -eq 4 ] || exit 1
        fi
        mv draft published ;;
      --notes-file) test -f "$5" ;;
      *) exit 1 ;;
    esac ;;
  *) echo "gh inesperado: $*" >&2; exit 1 ;;
esac
MOCK
cat >bin/security <<'MOCK'
#!/bin/sh
echo '  1) AAA "Apple Development: Test"'
echo '  2) BBB "Developer ID Application: Test (P4DNBM9D8V)"'
MOCK
cat >bin/xcrun <<'MOCK'
#!/bin/sh
# El ZIP ya incluye un ticket real. Simular solo el envío, la espera y el grapado.
case "$1 $2" in
  'notarytool history'|'stapler staple') exit 0 ;;
  'notarytool submit') test -s "$3" || exit 1; echo '{"id":"test"}' ;;
  'notarytool wait') test "$3" = test || exit 1; echo '{"status":"Accepted"}' ;;
  'stapler validate') exec /usr/bin/xcrun "$@" ;;
  *) exit 1 ;;
esac
MOCK
cat >scripts/package-macos.sh <<'MOCK'
#!/bin/sh
set -eu
[ "$NO_BUILD:$NO_NOTARIZE" = 0:0 ]
if [ "${FAIL_BUILD:-0}" = 1 ]; then
  plutil -extract CFBundleShortVersionString raw assets/Info.plist >attempted
  exit 1
fi
ditto -x -k "target/dist/$ZIP" target/dist
printf 'Midterm %s\n' "$VERSION" >target/dist/release-notes.md
MOCK
chmod +x scripts/*.sh bin/*
if real_git=$(/usr/bin/xcrun --find git 2>/dev/null) && [ -x "$real_git" ]; then
  ln -sf "$real_git" bin/git
fi
source scripts/macos.sh
[ "$(signing_identity local)" = BBB ]
[ "$(signing_identity)" = BBB ]

# La CLI conserva el nombre con espacios y empaqueta una copia que pasa Gatekeeper.
# No toca Git ni el resto del ensayo: corre en paralelo mientras se prueban los flujos de release.
mkdir -p "prueba de firma"
(
  cd "prueba de firma"
  ditto -x -k "../target/dist/$ZIP" .
  mv Midterm.app "Midterm Prueba.app"
  ../scripts/macos-sign.sh notarize "Midterm Prueba.app"
  cd macos-signed.*
  shasum -a 256 -c ./*.sha256
  ditto -x -k ./*.zip extraida
  ../../scripts/macos-sign.sh verify "extraida/Midterm Prueba.app" dev.midu.midterm
) &
sign_pid=$!

# Ambos remotos son repositorios bare dentro del directorio temporal.
git init -q --bare -b main tap.git
git init -q --bare -b main origin.git
mkdir src
touch src/main.rs
printf '[package]\nname = "midterm"\n\n[package.metadata]\nversion = "%s"\n' "$VERSION" >Cargo.toml
cargo generate-lockfile --offline
git init -q -b main
git remote add origin "$sandbox/origin.git"
printf '%s\n' '/*' '!/assets/' '!/scripts/' '!/src/' '!/Cargo.*' >.gitignore
git add -f scripts assets src Cargo.toml Cargo.lock
git commit -qm base
git push -qu origin main
base=$(git rev-parse HEAD)
expect_failure() {
  if ./scripts/release.sh "$@" >log 2>&1; then echo "Éxito inesperado: $*" >&2; exit 1; fi
}
# Un fallo antes de la etiqueta no deja nada: ni commit, ni rama en GitHub, ni versión gastada.
untouched() {
  [ "$(git rev-parse HEAD)" = "$base" ]
  git diff --exit-code HEAD
  [ -z "$(git tag)" ]
  [ "$(git ls-remote origin | cut -f2 | sort | xargs)" = 'HEAD refs/heads/main' ]
  [ ! -e draft ]
}
FAIL_BUILD=1 expect_failure 9.9.9
[ -f attempted ] && [ "$(cat attempted)" = 9.9.9 ] || { cat log; exit 1; }
untouched
for run in 41 42 43 44; do
  FAIL_RUN=$run expect_failure "$VERSION"
  grep -q "Viendo $run" log || { cat log; exit 1; }
  untouched
done
# Si al repetirla se vuelve a colgar, no se espera más.
STUCK_RUN=42 STUCK_AGAIN=1 expect_failure "$VERSION"
grep -q '42 ha vuelto a quedarse colgada' log && [ -e relaunched-42 ] || { cat log; exit 1; }
untouched
rm watched-* cancelled-* relaunched-*

echo SHA256SUMS >packages
echo SHA256SUMS.asc >>packages
# Una subida incompleta no debe publicar aunque ya existan las sumas.
NO_BUILD=1 NO_NOTARIZE=1 expect_failure "$VERSION"
[ "$(echo watched-*)" = 'watched-41 watched-42 watched-43 watched-44 watched-45' ] && [ -e draft ] && [ ! -e published ] ||
  { cat log; exit 1; }
# Al crear la etiqueta se borra la rama donde se ha compilado.
[ "$(git ls-remote --heads origin | cut -f2)" = refs/heads/main ]
expect_failure --tap "$VERSION"
for arch in aarch64 x86_64; do
  deb=amd64
  [ "$arch" != aarch64 ] || deb=arm64
  printf '%s\n' "midterm_${VERSION}-1_$deb.deb" "midterm-$VERSION-1.$arch.rpm" \
    "midterm-$VERSION-1-$arch.pkg.tar.zst"{,.sig} "Midterm-$VERSION-$arch.AppImage" \
    "midterm-$VERSION-linux-$arch.tar.gz" >>packages
done
# Un instalador ausente también impide publicar.
printf '%s\n' SHA256SUMS-windows{,.asc} "Midterm-$VERSION-windows-"{x64,arm64}.exe \
  "Midterm-$VERSION-windows-x64.msi" >>packages
expect_failure --publish "$VERSION"
grep -q 'windows-arm64.msi' log
echo "Midterm-$VERSION-windows-arm64.msi" >>packages
# Clave efímera y paquetes de prueba. Nunca usar el llavero del mantenedor.
export GNUPGHOME="$sandbox/gnupg"
mkdir -m 700 "$GNUPGHOME"
mkdir -p assets/linux fixtures
gpg --batch --passphrase '' --quick-generate-key 'Test <test@example.org>' ed25519 sign 1d
gpg --batch --armor --export >assets/linux/midterm.asc
git add assets/linux/midterm.asc
git commit -qm "Test public key"
(
  cd fixtures
  while read -r name; do
    case "$name" in SHA256SUMS*|*.sig) continue ;; esac
    echo "$name" >"$name"
  done <../packages
  for pkg in *.pkg.tar.zst; do gpg --batch --detach-sign "$pkg"; done
  shasum -a 256 ./*.deb ./*.rpm ./*.zst* ./*.AppImage ./*.tar.gz | sed 's|  \./|  |' >SHA256SUMS
  shasum -a 256 -- *.exe *.msi >SHA256SUMS-windows
  for sums in SHA256SUMS SHA256SUMS-windows; do gpg --batch --armor --detach-sign "$sums"; done
)
# Cada rechazo usa su propio borrador, paquetes y log. Solo se consulta el Git
# del directorio padre, donde main ya no apunta al commit de la etiqueta.
check_rejection() (
  local dir="$sandbox/reject-$1" sums=fixtures/SHA256SUMS-windows
  mkdir -p "$dir/target/dist"
  cp -R scripts assets packages fixtures draft "$dir/"
  cp "target/dist/$ZIP" "target/dist/$ZIP.sha256" "$dir/target/dist/"
  cd "$dir"
  case "$1" in
    msi) echo bad >>"fixtures/Midterm-$VERSION-windows-arm64.msi" ;;
    signature) echo bad >>fixtures/SHA256SUMS ;;
    zip) echo bad >"target/dist/$ZIP.sha256" ;;
    missing|duplicate)
      # Manifiestos bien firmados pero incompletos o ambiguos.
      if [ "$1" = missing ]; then
        tail -n +2 "$sums" >changed
      else
        cat "$sums" "$sums" >changed
      fi
      mv changed "$sums"
      gpg --batch --yes --armor --detach-sign "$sums" ;;
    team) export MIDTERM_TEAM_ID=WRONG ;;
    45) export FAIL_RUN=$1 ;;
    mac) export FAIL_RUN=41 ;;
    *) exit 1 ;;
  esac
  if [ "$1" = mac ]; then
    expect_failure --publish "$VERSION" --macos-only
  else
    expect_failure --publish "$VERSION"
  fi
  case "$1" in
    msi|zip|missing|duplicate) grep -q 'SHA-256 incorrecto' log ;;
    45|mac) grep -q "Viendo $FAIL_RUN" log ;;
  esac
  [ -e draft ] && [ ! -e published ]
)
scenarios=(msi signature zip missing duplicate team 45 mac)
checks=()
for scenario in "${scenarios[@]}"; do
  check_rejection "$scenario" &
  checks+=("$!")
done
failed=0
for i in "${!checks[@]}"; do
  if ! wait "${checks[i]}"; then
    failed=1
    echo "Falló el caso ${scenarios[i]}" >&2
    cat "reject-${scenarios[i]}/log" >&2 || true
  fi
done
[ "$failed" = 0 ] || exit 1
# El modo de emergencia debe poder terminar con Linux pendiente y sin los demás paquetes.
mv packages pending
PREVIEW=true FAIL_RUN=45 ./scripts/release.sh --publish "$VERSION" --macos-only
[ -e published ] && [ ! -e draft ]
mv pending packages
mv published draft
# Un borrador preliminar, incluso con etiqueta numérica, nunca debe actualizar el cask estable.
PREVIEW=true NO_TAP=1 ./scripts/release.sh --publish "$VERSION"
[ -e published ] && [ -z "$(git -C tap.git branch --list)" ]
PREVIEW=true expect_failure --tap "$VERSION"
grep -q 'versiones estables' log
expect_failure --tap "$VERSION-rc.1"
grep -q 'versiones estables' log
mv published draft
PRIVATE=true ./scripts/release.sh --publish "$VERSION" 2>private-log || { cat private-log; exit 1; }
grep -q 'distribución pública de Linux en pkg.midudev.com' private-log
[ -e published ]
[ -z "$(git -C tap.git branch --list)" ]
./scripts/release.sh --tap "$VERSION"
git -C tap.git show main:Casks/midterm.rb >midterm.rb
grep -Fq "$(cut -d' ' -f1 "target/dist/$ZIP.sha256")" midterm.rb
grep -Fq "version \"$VERSION\"" midterm.rb
# Con Linux y Windows rotos, --macos-only deja el borrador con la app de macOS.
git init -q --bare -b main mac.git
git remote set-url origin "$sandbox/mac.git"
git tag -d "v$VERSION" >/dev/null
git push -qu origin main
mv published before-mac
FAIL_RUN=44 ./scripts/release.sh --draft "$VERSION" --macos-only
[ -e draft ] && [ ! -e published ]
mv draft published
# Ensayo completo de la orden única, incluida la actualización idempotente del tap. La máquina de
# Windows se queda colgada, así que se repite.
git init -q --bare -b main auto.git
git remote set-url origin "$sandbox/auto.git"
git tag -d "v$VERSION" >/dev/null
git push -qu origin main
mv published previous
STUCK_RUN=43 ./scripts/release.sh "$VERSION"
[ -e published ] && [ -e relaunched-43 ]
[ "$(git -C tap.git rev-list --count main)" = 1 ]
# Nunca editar notas ni sobrescribir el ZIP si se publicó durante la compilación.
git init -q --bare -b main raced.git
git remote set-url origin "$sandbox/raced.git"
git tag -d "v$VERSION" >/dev/null
git push -qu origin main
expect_failure --draft "$VERSION"
grep -Fq "v$VERSION ya está publicada" log || { cat log; exit 1; }
[ -e published ] && [ ! -e draft ]
wait "$sign_pid"
echo "✓ Release, validación del ZIP, rollback y cask comprobados en repositorios temporales"

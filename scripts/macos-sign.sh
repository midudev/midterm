#!/bin/bash
# Se puede ejecutar desde cualquier proyecto o cargar con source desde su empaquetador.
# Las claves se leen del llavero. La CLI siempre trabaja en una copia.
TEAM_ID=${MACOS_TEAM_ID:-P4DNBM9D8V}
PROFILE=${MACOS_NOTARY_PROFILE:-midulive}

signing_error() { echo "Error: $*" >&2; exit 1; }

signing_identity() {
  security find-identity -v -p codesigning | awk -v team="($TEAM_ID)" -v local_build="${1:-}" '
    $1 == "1)" { first = $2 }
    /"Developer ID Application:/ {
      if (!developer) developer = $2
      if (index($0, team)) { match_team = $2; exit }
    }
    END {
      if (match_team) print match_team
      else if (local_build == "local") print developer ? developer : first
    }
  '
}

check_signing() {
  [ -n "$(signing_identity)" ] || signing_error "falta Developer ID Application del equipo $TEAM_ID"
  xcrun notarytool history --keychain-profile "$PROFILE" >/dev/null ||
    signing_error "no se puede usar el perfil de notarytool «${PROFILE}»"
}

verify_signature() {
  local app=$1 id=$2 requirement details
  [[ "$id" =~ ^[A-Za-z0-9.-]+$ && "$TEAM_ID" =~ ^[A-Z0-9]+$ ]] || signing_error "identificador o equipo inválido"
  requirement="anchor apple generic and identifier \"$id\" and certificate leaf[subject.OU] = \"$TEAM_ID\" and certificate leaf[field.1.2.840.113635.100.6.1.13] exists"
  codesign --verify --strict --deep --all-architectures -R="$requirement" "$app"
  details=$(codesign -dv --verbose=4 "$app" 2>&1)
  grep -Eq '^CodeDirectory .*flags=.*runtime' <<<"$details" && grep -q '^Timestamp=' <<<"$details" ||
    signing_error "falta hardened runtime o sello de tiempo en $app"
}

verify_notarized() {
  verify_signature "$1" "$2"
  xcrun stapler validate "$1"
  spctl --assess --type execute --verbose "$1"
}

# Firmar los componentes internos previamente con sus propios permisos.
sign_bundle() {
  local app=$1 identity=$2 entitlements=${3:-}
  [ -n "$identity" ] || signing_error "falta Developer ID Application del equipo $TEAM_ID"
  set -- --force --options runtime --timestamp --sign "$identity"
  if [ -n "$entitlements" ]; then
    plutil -lint "$entitlements" >/dev/null
    if [ "$(/usr/libexec/PlistBuddy -c "Print :com.apple.security.get-task-allow" "$entitlements" 2>/dev/null || true)" = true ]; then
      signing_error "retira get-task-allow de los permisos de distribución"
    fi
    set -- "$@" --entitlements "$entitlements"
  elif [ -n "$(codesign -d --entitlements - --xml "$app" 2>/dev/null || true)" ]; then
    signing_error "la app tiene permisos. Indica el plist de distribución para conservarlos"
  fi
  codesign "$@" "$app"
  verify_signature "$app" "$(plutil -extract CFBundleIdentifier raw "$app/Contents/Info.plist")"
}

notarize_bundle() (
  set -euo pipefail
  local app=$1 submission status result attempt tmp
  tmp=$(mktemp -d)
  trap 'rm -rf "$tmp"' EXIT
  ditto -c -k --keepParent "$app" "$tmp/${app##*/}.zip"
  submission=$(xcrun notarytool submit "$tmp/${app##*/}.zip" --keychain-profile "$PROFILE" --output-format json |
    plutil -extract id raw -o - -)
  [ -n "$submission" ] || signing_error "Apple no devolvió un identificador"
  echo "Notarizando ($submission)…"
  # Reintentar la consulta del mismo envío si se corta la red.
  for attempt in 1 2 3 4 5; do
    result=$(xcrun notarytool wait "$submission" --keychain-profile "$PROFILE" --output-format json || true)
    status=$(printf '%s' "$result" | plutil -extract status raw -o - - 2>/dev/null || true)
    [ -z "$status" ] || break
    [ "$attempt" -lt 5 ] || signing_error "no se ha podido seguir la notarización $submission"
    sleep 30
  done
  if [ "$status" != Accepted ]; then
    xcrun notarytool log "$submission" --keychain-profile "$PROFILE" >&2 || true
    signing_error "Apple ha devuelto $status para $submission"
  fi
  xcrun stapler staple "$app"
)

zip_bundle() {
  local app=$1 zip=$2
  ditto -c -k --keepParent "$app" "$zip"
  (cd "$(dirname "$zip")" && shasum -a 256 "${zip##*/}" > "${zip##*/}.sha256")
}

signing_cli() {
  local action=${1:-} input=${2:-} plist id exe arch dir app zip identity
  input=${input%/}
  case "$#:$action" in
    1:doctor) check_signing; echo "Developer ID $TEAM_ID y perfil «${PROFILE}» disponibles"; return ;;
    2:verify|3:verify|2:sign|3:sign|2:package|3:package|2:notarize) ;;
    *) cat <<'HELP'
macos-sign doctor                       Comprueba Developer ID y el perfil del llavero
macos-sign sign App.app [permisos.plist]     Firma una copia sin enviarla a notarizar
macos-sign package App.app [permisos.plist]  Firma, envía a Apple, grapa y genera ZIP y SHA-256
macos-sign notarize App.app              Igual que package para una app ya firmada
macos-sign verify App.app [bundle.id]    Comprueba firma, ticket y Gatekeeper sin modificar la app
HELP
       [ "$action" = --help ] || [ "$action" = -h ] || exit 2
       return ;;
  esac
  [[ "$input" = *.app && -d "$input/Contents" ]] || signing_error "se esperaba un bundle .app"
  input=$(cd -- "$input" && pwd -P)
  plist="$input/Contents/Info.plist"
  id=$(plutil -extract CFBundleIdentifier raw "$plist")
  if [ "$action" = verify ]; then
    verify_notarized "$input" "${3:-$id}"
    return
  fi
  exe=$(plutil -extract CFBundleExecutable raw "$plist")
  [[ "$exe" != */* && -n "$exe" ]] || signing_error "CFBundleExecutable inválido"
  arch=$(lipo -archs "$input/Contents/MacOS/$exe")
  case "$action" in
    package) check_signing ;;
    notarize) verify_signature "$input" "$id" ;;
  esac
  [[ "$(pwd -P)/" != "$input/"* ]] || signing_error "ejecuta el comando fuera del bundle"
  dir=$(mktemp -d "$PWD/macos-signed.XXXXXX")
  echo "Salida: $dir"
  app="$dir/${input##*/}"
  ditto "$input" "$app"
  if [ "$action" != notarize ]; then
    identity=$(signing_identity)
    sign_bundle "$app" "$identity" "${3:-}"
  fi
  [ "$action" != sign ] || return 0
  notarize_bundle "$app"
  verify_notarized "$app" "$id"
  zip="${app%.app}-macos-${arch// /-}.zip"
  zip_bundle "$app" "$zip"
  cat "$zip.sha256"
}

if [ "${BASH_SOURCE[0]}" = "$0" ]; then
  set -euo pipefail
  signing_cli "$@"
fi

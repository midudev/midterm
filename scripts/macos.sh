#!/usr/bin/env bash
# Configuración de Midterm. El script de firma también funciona por separado.
source scripts/macos-sign.sh
TEAM_ID=${MIDTERM_TEAM_ID:-$TEAM_ID}
PROFILE=${MIDTERM_NOTARY_PROFILE:-$PROFILE}

# Verifica también los paquetes descargados de GitHub antes de publicarlos en Homebrew.
verify_macos_app() {
  local app=$1 version=$2
  verify_notarized "$app" dev.midu.midterm
  [ "$(lipo -archs "$app/Contents/MacOS/midterm")" = arm64 ] || die "arquitectura incorrecta en $app"
  [ "$(plutil -extract CFBundleShortVersionString raw "$app/Contents/Info.plist")" = "$version" ] ||
    die "se esperaba Midterm $version en $app"
}

render_cask() {
  sed -e "s/@VERSION@/$1/g" -e "s/@SHA256@/$2/g" assets/homebrew/midterm.rb
}

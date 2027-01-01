#!/usr/bin/env bash
# Verificación local de una descarga de GitHub Releases. Solo usa la clave de este repositorio.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
version=${1:?Uso: scripts/verify-packages.sh X.Y.Z DIRECTORIO}
dist=${2:?Falta el directorio de paquetes}
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.]+)?$ ]] || exit 2
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
export GNUPGHOME="$tmp"
gpg --no-options --batch --dearmor --output "$tmp/midterm.gpg" "$root/assets/linux/midterm.asc"
cd "$dist"

verify_signature() {
  gpgv --quiet --keyring "$tmp/midterm.gpg" "$1" "$2"
}

check_file() {
  local sum
  [ -s "$2" ] && [ ! -L "$2" ] || { echo "Falta $2" >&2; exit 1; }
  sum=$(shasum -a 256 "$2")
  # No ejecutar --check sobre rutas elegidas por el manifiesto.
  [ "$(awk -v name="$2" '$2 == name {print}' "$1")" = "$sum" ] ||
    { echo "SHA-256 incorrecto, ausente o duplicado para $2" >&2; exit 1; }
}

verify_signature SHA256SUMS.asc SHA256SUMS
verify_signature SHA256SUMS-windows.asc SHA256SUMS-windows
for arch in x86_64 aarch64; do
  if [ "$arch" = x86_64 ]; then deb=amd64; win=x64; else deb=arm64; win=arm64; fi
  pkg="midterm-$version-1-$arch.pkg.tar.zst"
  for name in "midterm_${version}-1_$deb.deb" "midterm-$version-1.$arch.rpm" "$pkg" "$pkg.sig" \
      "Midterm-$version-$arch.AppImage" "midterm-$version-linux-$arch.tar.gz"; do
    check_file SHA256SUMS "$name"
  done
  verify_signature "$pkg.sig" "$pkg"
  for ext in exe msi; do
    check_file SHA256SUMS-windows "Midterm-$version-windows-$win.$ext"
  done
done
echo "✓ Firmas y sumas de Linux y Windows verificadas para $version"

#!/usr/bin/env bash
# Local verification of a GitHub Releases download. Uses only this repository's key.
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

check_files() {
  local manifest=$1 name sums sum
  shift
  for name in "$@"; do
    [ -f "$name" ] && [ -s "$name" ] && [ ! -L "$name" ] || { echo "Falta $name" >&2; exit 1; }
  done
  # Single invocation per batch, always using the expected local paths.
  # Comparing the full line also rejects duplicate entries in the manifest.
  sums=$(shasum -a 256 -- "$@")
  for name in "$@"; do
    IFS= read -r sum
    [ -n "$sum" ] && [ "$(awk -v name="$name" '$2 == name {print}' "$manifest")" = "$sum" ] ||
      { echo "SHA-256 incorrecto, ausente o duplicado para $name" >&2; exit 1; }
  done <<<"$sums"
}

verify_signature SHA256SUMS.asc SHA256SUMS
verify_signature SHA256SUMS-windows.asc SHA256SUMS-windows
for arch in x86_64 aarch64; do
  if [ "$arch" = x86_64 ]; then deb=amd64; win=x64; else deb=arm64; win=arm64; fi
  pkg="midterm-$version-1-$arch.pkg.tar.zst"
  check_files SHA256SUMS "midterm_${version}-1_$deb.deb" "midterm-$version-1.$arch.rpm" "$pkg" "$pkg.sig" \
    "Midterm-$version-$arch.AppImage" "midterm-$version-linux-$arch.tar.gz"
  verify_signature "$pkg.sig" "$pkg"
  check_files SHA256SUMS-windows "Midterm-$version-windows-$win.exe" "Midterm-$version-windows-$win.msi"
done
echo "✓ Firmas y sumas de Linux y Windows verificadas para $version"

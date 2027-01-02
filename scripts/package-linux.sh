#!/usr/bin/env bash
# Linux packages for midterm, for the host architecture (x86_64 or aarch64), written to
# target/dist:
#
#   midterm_<v>-1_amd64.deb            Debian, Ubuntu (including WSL)
#   midterm-<v>-1.x86_64.rpm           Fedora, openSUSE, RHEL 10
#   midterm-<v>-1-x86_64.pkg.tar.zst   Arch
#   Midterm-<v>-x86_64.AppImage        any distro with glibc 2.35 or newer
#   midterm-<v>-linux-x86_64.tar.gz    the binary and its files, extract and run
#
#   scripts/package-linux.sh              builds with the production profile and packages
#   NO_BUILD=1 scripts/package-linux.sh   reuses target/production/midterm
#
# Used by .github/workflows/packages.yml on Ubuntu 22.04: building against the oldest
# supported glibc ensures compatibility with newer ones. Requires Rust, dev headers (see
# docs/linux.md), curl, file, and ImageMagick; nFPM, linuxdeploy, and appimagetool are
# downloaded with verified SHA-256 checksums.
set -euo pipefail
cd "$(dirname "$0")/.."
[ "$(uname -s)" = Linux ] || { echo "Esto es para Linux" >&2; exit 1; }

ARCH=$(uname -m)
case "$ARCH" in
  x86_64)
    NFPM_ARCH=amd64 NFPM_TAR=Linux_x86_64
    NFPM_SHA=381db5efc5b65219f14b91aae0493577191ac399d1108abd5d1387a6ff900dd6
    LINUXDEPLOY_SHA=c20cd71e3a4e3b80c3483cef793cda3f4e990aca14014d23c544ca3ce1270b4d
    APPIMAGETOOL_SHA=ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0
    RUNTIME_SHA=2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d
    ;;
  aarch64)
    NFPM_ARCH=arm64 NFPM_TAR=Linux_arm64
    NFPM_SHA=c28f963b7fca909f4cd26d2b3b0103bd091dcf528850e82bda9beb6ffd610a6d
    LINUXDEPLOY_SHA=620095110d693282b8ebeb244a95b5e911cf8f65f76c88b4b47d16ae6346fcff
    APPIMAGETOOL_SHA=f0837e7448a0c1e4e650a93bb3e85802546e60654ef287576f46c71c126a9158
    RUNTIME_SHA=00cbdfcf917cc6c0ff6d3347d59e0ca1f7f45a6df1a428a0d6d8a78664d87444
    ;;
  *) echo "Arquitectura no admitida: $ARCH" >&2; exit 1 ;;
esac
NFPM_VERSION=2.49.1
LINUXDEPLOY_VERSION=1-alpha-20251107-1
APPIMAGETOOL_VERSION=1.9.1
RUNTIME_VERSION=20251108

VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
TARGET=$(realpath -m "${CARGO_TARGET_DIR:-target}")
TOOLS="$TARGET/package-tools"

# Download a tool if not already present, and verify its checksum.
fetch() {
  local url=$1 sha=$2 out=$3
  if [ -f "$out" ] && echo "$sha  $out" | sha256sum -c --status; then return; fi
  curl -fsSL -o "$out.part" "$url"
  echo "$sha  $out.part" | sha256sum -c --quiet
  mv "$out.part" "$out"
  chmod +x "$out"
}
mkdir -p "$TOOLS"
fetch_pids=()
(
  fetch "https://github.com/goreleaser/nfpm/releases/download/v$NFPM_VERSION/nfpm_${NFPM_VERSION}_$NFPM_TAR.tar.gz" \
    "$NFPM_SHA" "$TOOLS/nfpm.tar.gz"
  tar -xzf "$TOOLS/nfpm.tar.gz" -C "$TOOLS" nfpm
) &
fetch_pids+=($!)
fetch "https://github.com/linuxdeploy/linuxdeploy/releases/download/$LINUXDEPLOY_VERSION/linuxdeploy-$ARCH.AppImage" \
  "$LINUXDEPLOY_SHA" "$TOOLS/linuxdeploy" &
fetch_pids+=($!)
fetch "https://github.com/AppImage/appimagetool/releases/download/$APPIMAGETOOL_VERSION/appimagetool-$ARCH.AppImage" \
  "$APPIMAGETOOL_SHA" "$TOOLS/appimagetool" &
fetch_pids+=($!)
# Runtime prepended to the AppImage (appimagetool would otherwise download an unpinned version).
fetch "https://github.com/AppImage/type2-runtime/releases/download/$RUNTIME_VERSION/runtime-$ARCH" \
  "$RUNTIME_SHA" "$TOOLS/runtime" &
fetch_pids+=($!)

[ "${NO_BUILD:-0}" = 1 ] || cargo build --profile production --locked
for pid in "${fetch_pids[@]}"; do wait "$pid"; done
[[ "$("$TARGET/production/midterm" --version)" == "midterm $VERSION" ]] || {
  echo "El binario no coincide con la versión $VERSION de Cargo.toml" >&2
  exit 1
}

# Installed tree, laid out as under /usr. Fonts go into share/midterm/fonts, where the binary
# looks for them (next to bin/).
# Do not clear target/dist or target/package. They may be shared with another
# architecture or with an already-notarized macOS package.
WORK=$(mktemp -d "$TARGET/midterm-package.XXXXXXXX")
trap 'rm -rf "$WORK"' EXIT
STAGE="$WORK/root"
DIST="$WORK/dist"
mkdir -p "$STAGE/usr/bin" "$STAGE/usr/share/midterm/fonts" "$STAGE/usr/share/applications" "$DIST"
install -m755 "$TARGET/production/midterm" "$STAGE/usr/bin/midterm"
install -m644 assets/fonts/*.ttf assets/fonts/LICENSE-Hack.md "$STAGE/usr/share/midterm/fonts/"
install -m644 assets/linux/midterm.desktop "$STAGE/usr/share/applications/"
install -Dm644 LICENSE "$STAGE/usr/share/licenses/midterm/LICENSE"
install -Dm644 assets/file-icons/LICENSE "$STAGE/usr/share/licenses/midterm/LICENSE-File-Icons.txt"
install -Dm644 assets/linux/copyright "$STAGE/usr/share/doc/midterm/copyright"
icon_pids=()
for s in 512 256 128 64 48; do
  mkdir -p "$STAGE/usr/share/icons/hicolor/${s}x$s/apps"
  convert assets/icon-1024.png -resize "${s}x$s" "$STAGE/usr/share/icons/hicolor/${s}x$s/apps/midterm.png" &
  icon_pids+=($!)
done
for pid in "${icon_pids[@]}"; do wait "$pid"; done

# .deb, .rpm, Arch, AppImage, and .tar.gz read $STAGE and write independent outputs: build in parallel.
export VERSION NFPM_ARCH
pkg_pids=()
# nFPM adapts prerelease suffixes per package manager (e.g. 0.2.1~rc.1 on Debian).
# Keep that version inside the package and use the tag name for download filenames and checksums.
for packager in deb rpm archlinux; do
  case "$packager" in
    deb) file="midterm_${VERSION}-1_$NFPM_ARCH.deb" ;;
    rpm) file="midterm-$VERSION-1.$ARCH.rpm" ;;
    archlinux) file="midterm-$VERSION-1-$ARCH.pkg.tar.zst" ;;
  esac
  (
    cd "$WORK"
    "$TOOLS/nfpm" package --config "$OLDPWD/assets/linux/nfpm.yaml" --packager "$packager" --target "$DIST/$file" >/dev/null
    test -s "$DIST/$file" || { echo "Falta $file" >&2; exit 1; }
  ) &
  pkg_pids+=($!)
done

# AppImage: linuxdeploy bundles OpenSSL (since distros ship different versions) and points the
# binary to it via RPATH, avoiding LD_LIBRARY_PATH which pane shells would inherit.
# fontconfig, FreeType, Wayland, and X11 come from the host system.
(
  export APPIMAGE_EXTRACT_AND_RUN=1 NO_STRIP=1   # no FUSE (containers); binary is already stripped
  APPDIR="$WORK/AppDir"
  cp -a "$STAGE" "$APPDIR"
  (cd "$WORK" && "$TOOLS/linuxdeploy" --appdir "$APPDIR" --executable "$APPDIR/usr/bin/midterm" \
    --desktop-file "$APPDIR/usr/share/applications/midterm.desktop" \
    --icon-file "$APPDIR/usr/share/icons/hicolor/256x256/apps/midterm.png" >"$WORK/linuxdeploy.log" 2>&1) ||
    { tail -20 "$WORK/linuxdeploy.log" >&2; exit 1; }
  (cd "$WORK" && env ARCH="$ARCH" "$TOOLS/appimagetool" --no-appstream --runtime-file "$TOOLS/runtime" "$APPDIR" \
    "$DIST/Midterm-$VERSION-$ARCH.AppImage" >"$WORK/appimagetool.log" 2>&1) ||
    { tail -20 "$WORK/appimagetool.log" >&2; exit 1; }
) &
pkg_pids+=($!)

# .tar.gz: bin/ and share/, ready to extract anywhere.
TARBALL="midterm-$VERSION-linux-$ARCH"
(
  mkdir -p "$WORK/$TARBALL"
  cp -a "$STAGE/usr/." "$WORK/$TARBALL/"
  tar -C "$WORK" -czf "$DIST/$TARBALL.tar.gz" "$TARBALL"
) &
pkg_pids+=($!)

for pid in "${pkg_pids[@]}"; do wait "$pid"; done

# Smoke-test both portable formats once packaged on the target machine.
mkdir -p "$WORK/check"
tar -C "$WORK/check" -xzf "$DIST/$TARBALL.tar.gz"
export APPIMAGE_EXTRACT_AND_RUN=1 # FUSE is also unavailable when testing the AppImage in CI.
for bin in "$WORK/check/$TARBALL/bin/midterm" "$DIST/Midterm-$VERSION-$ARCH.AppImage"; do
  [[ "$(timeout 60 "$bin" --version)" == "midterm $VERSION" ]] || { echo "No arranca $bin" >&2; exit 1; }
  timeout 60 "$bin" --help >"$WORK/check/help"
  grep -q -- '--cwd' "$WORK/check/help"
  timeout 60 "$bin" --licenses >"$WORK/check/licenses"
  grep -q 'Material Extensions' "$WORK/check/licenses"
  grep -q 'LobeHub' "$WORK/check/licenses"
  grep -q 'Lucide Icons and Contributors' "$WORK/check/licenses"
  grep -q 'alacritty_terminal v' "$WORK/check/licenses"
  grep -q 'SIL OPEN FONT LICENSE' "$WORK/check/licenses"
done

(cd "$DIST" && sha256sum -- * >"SHA256SUMS-$ARCH")
ls -la "$DIST"
mkdir -p "$TARGET/dist"
mv -f "$DIST"/* "$TARGET/dist/"

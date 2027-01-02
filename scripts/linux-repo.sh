#!/usr/bin/env bash
# Signed midterm repositories for apt, dnf/zypper, and pacman, ready to be served as-is
# (at https://pkg.midudev.com/midterm, an R2 bucket). Used by the workflows in .github:
#
#   scripts/linux-repo.sh sign DIST          signs .rpm files in DIST and creates .sig files for Arch
#   scripts/linux-repo.sh checksums DIST     generates DIST checksums (SHA256SUMS) and signature (.asc)
#   scripts/linux-repo.sh update DIST REPO   verifies DIST against its signed checksums, adds its
#                                            packages to REPO (bucket copy), prunes old versions,
#                                            and rebuilds the indexes
#   scripts/linux-repo.sh verify REPO        checks that every package in REPO is in signed checksums
#
# Except for `verify`, the private key must be in gpg (workflows import it from the
# PACKAGES_SIGNING_KEY secret); it is selected by the fingerprint of assets/linux/midterm.asc.
# Requires gpg, apt-ftparchive, createrepo_c, rpmsign, and repo-add; on Ubuntu 24.04:
# apt install apt-utils createrepo-c rpm pacman-package-manager makepkg libarchive-tools zstd
# (repo-add relies on makepkg).
#
# Layout of REPO:
#   midterm.asc, midterm.gpg               public key (ASCII-armored and dearmored for apt keyring)
#   deb/dists/stable/…, deb/pool/main/     apt: deb …/deb stable main
#   rpm/midterm.repo, rpm/<arch>/          dnf and zypper: baseurl …/rpm/$basearch
#   arch/<arch>/midterm.db                 pacman: Server = …/arch/$arch
#   sums/<id>.SHA256SUMS(.asc)             signed checksums for each release (see `verify`)
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/.." && pwd)
KEY_FILE=${KEY_FILE:-$ROOT/assets/linux/midterm.asc}   # override only when testing the script
BASE_URL=${BASE_URL:-https://pkg.midudev.com/midterm}
KEEP=${KEEP:-3}   # versions to retain so users can roll back
if [[ ${1:-} != verify ]]; then
  FPR=$(gpg --batch --with-colons --show-keys "$KEY_FILE" | awk -F: '/^fpr/ && !seen++ {print $10}')
  [[ -n "$FPR" ]] && gpg --batch --list-secret-keys "$FPR" >/dev/null 2>&1 ||
    { echo "Falta en gpg la clave privada $FPR" >&2; exit 1; }
fi

gpg_sign() { gpg --batch --yes --quiet --local-user "$FPR" "$@"; }

# Public key in gpgv format, to verify signatures without the gpg keyring.
KEYRING=$(mktemp)
trap 'rm -f "$KEYRING"' EXIT
gpg --batch --yes --dearmor --output "$KEYRING" "$KEY_FILE"

# Checksums for all of DIST (SHA256SUMS) and their signature (SHA256SUMS.asc): used to verify
# release downloads, and `update` refuses to index anything not listed in signed checksums.
checksums() {
  local dist=$1
  (
    cd "$dist"
    rm -f SHA256SUMS SHA256SUMS.asc SHA256SUMS-*
    sha256sum -- * >SHA256SUMS
    gpg_sign --armor --detach-sign --output SHA256SUMS.asc SHA256SUMS
  )
}

# Packages in a directory (recursively, NUL-delimited).
packages() { find "$1" -type f \( -name '*.deb' -o -name '*.rpm' -o -name '*.pkg.tar.zst' \) -print0; }

# Everything under the package directories (NUL-delimited), excluding indexes rebuilt by `update`.
pool_files() {
  find "$1" -type f ! -path '*/repodata/*' \
    ! -name midterm.db ! -name midterm.db.sig ! -name midterm.files ! -name midterm.files.sig -print0
}

# Ensure everything in REPO's package directories (and no unexpected subdirectory/symlink) is
# listed in signed checksums under REPO/sums: a file sneaked into the bucket (with a bucket token,
# without the signing key) never reaches the signed indexes, even hidden inside a subdirectory of
# pool/ or rpm/. Everything is checked, not only .deb, .rpm, and .pkg.tar.zst: apt-ftparchive also
# indexes .udeb and .ddeb.
verify() {
  local repo=$1 f sum known dir a
  known=$(mktemp)
  for f in "$repo"/sums/*.SHA256SUMS; do
    [ -e "$f" ] || continue
    [ ! -L "$f" ] && [ ! -L "$f.asc" ] || { echo "Enlace simbólico inesperado en sums/: $f" >&2; rm -f "$known"; exit 1; }
    gpgv --quiet --keyring "$KEYRING" "$f.asc" "$f" 2>/dev/null ||
      { echo "Las sumas $f no tienen una firma válida" >&2; rm -f "$known"; exit 1; }
    cat -- "$f" >>"$known"
  done
  # Recursively check every file or symlink under deb/pool, rpm/, and arch/.
  for dir in "$repo/deb/pool" "$repo/rpm/x86_64" "$repo/rpm/aarch64" "$repo/arch/x86_64" "$repo/arch/aarch64"; do
    [ -d "$dir" ] || continue
    if [ -n "$(find "$dir" -type l -print -quit 2>/dev/null)" ]; then
      echo "Enlace simbólico no permitido en $dir" >&2
      rm -f "$known"
      exit 1
    fi
    while IFS= read -r -d '' f; do
      # `grep -F` matches each line separately: a newline in the filename would let a match on
      # just one line pass the checksum check.
      [[ ${f##*/} != *[!A-Za-z0-9._+~-]* ]] ||
        { printf 'Nombre no permitido: %q\n' "$f" >&2; rm -f "$known"; exit 1; }
      sum=$(sha256sum -- "$f" | cut -d' ' -f1)
      grep -qxF "$sum  ${f##*/}" "$known" ||
        { echo "$f no está en ninguna suma firmada" >&2; rm -f "$known"; exit 1; }
    done < <(pool_files "$dir")
  done
  # Disallow unexpected subdirectories in deb/pool/main, rpm/<arch> (except repodata), and arch/<arch>.
  if [ -d "$repo/deb/pool" ] && [ -n "$(find "$repo/deb/pool" -mindepth 1 -type d ! -path "$repo/deb/pool/main" -print -quit 2>/dev/null)" ]; then
    echo "Subdirectorio inesperado en $repo/deb/pool" >&2
    rm -f "$known"
    exit 1
  fi
  for a in x86_64 aarch64; do
    if [ -d "$repo/rpm/$a" ] && [ -n "$(find "$repo/rpm/$a" -mindepth 1 -type d ! -path "$repo/rpm/$a/repodata" -print -quit 2>/dev/null)" ]; then
      echo "Subdirectorio inesperado en $repo/rpm/$a" >&2
      rm -f "$known"
      exit 1
    fi
    if [ -d "$repo/arch/$a" ] && [ -n "$(find "$repo/arch/$a" -mindepth 1 -type d -print -quit 2>/dev/null)" ]; then
      echo "Subdirectorio inesperado en $repo/arch/$a" >&2
      rm -f "$known"
      exit 1
    fi
  done
  rm -f "$known"
}

# Sign everything in DIST that requires a signature using assets/linux/midterm.asc, and verify it.
sign() (
  local dist=$1 f
  local check
  check=$(mktemp -d)
  trap 'rm -rf "$check"' EXIT
  rpmkeys --root "$check" --import "$KEY_FILE"
  for f in "$dist"/*.rpm; do
    # Debian and Ubuntu's rpm looks for gpg2, which no longer exists.
    GPG_TTY='' rpmsign --addsign --define "__gpg $(command -v gpg)" --define "_gpg_name $FPR" \
      --define "_gpg_sign_cmd_extra_args --batch" "$f" >/dev/null
    grep -q 'digests signatures OK' <<<"$(rpmkeys --root "$check" --checksig "$f")" ||
      { echo "La firma de $f no se comprueba" >&2; exit 1; }
  done
  for f in "$dist"/*.pkg.tar.zst; do
    gpg_sign --detach-sign --output "$f.sig" "$f"
  done
)

# Keep the KEEP newest versions matching GLOB in DIR (along with their .sig, if any).
prune() {
  local dir=$1 glob=$2 f
  find "$dir" -maxdepth 1 -name "$glob" -printf '%f\n' | sort -V | head -n -"$KEEP" |
    while read -r f; do rm -f -- "$dir/$f" "$dir/$f.sig"; done
}

update() {
  local dist=$1 repo=$2 a f id
  # Inputs from the release: its signed checksums, and every package listed and matching its hash.
  gpgv --quiet --keyring "$KEYRING" "$dist/SHA256SUMS.asc" "$dist/SHA256SUMS" 2>/dev/null ||
    { echo "$dist/SHA256SUMS no tiene una firma válida" >&2; exit 1; }
  while IFS= read -r -d '' f; do
    grep -qxF -- "${f##*/}" < <(cut -c67- "$dist/SHA256SUMS") ||
      { echo "$f no está en SHA256SUMS" >&2; exit 1; }
  done < <(packages "$dist")
  (cd "$dist" && sha256sum --quiet --strict --check --ignore-missing SHA256SUMS)
  id=$(sha256sum -- "$dist/SHA256SUMS" | cut -c1-16)
  mkdir -p "$repo/sums"
  cp -- "$dist/SHA256SUMS" "$repo/sums/$id.SHA256SUMS"
  cp -- "$dist/SHA256SUMS.asc" "$repo/sums/$id.SHA256SUMS.asc"

  mkdir -p "$repo/deb/pool/main"
  for a in x86_64 aarch64; do mkdir -p "$repo/rpm/$a" "$repo/arch/$a"; done

  # Add new packages and prune old ones.
  cp -- "$dist"/*.deb "$repo/deb/pool/main/"
  prune "$repo/deb/pool/main" '*_amd64.deb'
  prune "$repo/deb/pool/main" '*_arm64.deb'
  for a in x86_64 aarch64; do
    cp -- "$dist"/*."$a".rpm "$repo/rpm/$a/"
    cp -- "$dist"/*-"$a".pkg.tar.zst "$dist"/*-"$a".pkg.tar.zst.sig "$repo/arch/$a/"
    prune "$repo/rpm/$a" '*.rpm'
    prune "$repo/arch/$a" '*.pkg.tar.zst'
  done
  verify "$repo"

  # apt: one uncompressed Packages file per arch (Cloudflare would cache .gz files), with
  # hash-addressed copies under by-hash (apt fetches them that way and never sees a Packages file
  # mismatched with InRelease mid-upload), plus Release signed both inline and detached.
  (
    cd "$repo/deb"
    # From previous indexes keep only the by-hash copies: a stray Packages.xz planted in the bucket
    # would otherwise end up in the signed Release.
    if [ -d dists ]; then
      find dists ! -type d ! -regex '.*/by-hash/[A-Za-z0-9]*/[0-9a-f]*' -delete
    fi
    for a in amd64 arm64; do
      mkdir -p "dists/stable/main/binary-$a"
      apt-ftparchive --arch "$a" packages pool >"dists/stable/main/binary-$a/Packages"
    done
    apt-ftparchive -o APT::FTPArchive::DoByHash=true \
      -o APT::FTPArchive::Release::Origin=midterm \
      -o APT::FTPArchive::Release::Label=Midterm \
      -o APT::FTPArchive::Release::Suite=stable \
      -o APT::FTPArchive::Release::Codename=stable \
      -o APT::FTPArchive::Release::Architectures="amd64 arm64" \
      -o APT::FTPArchive::Release::Components=main \
      -o APT::FTPArchive::Release::Description="midterm, a terminal for working with coding agents" \
      release dists/stable >Release.new
    mv Release.new dists/stable/Release
    gpg_sign --clearsign --output dists/stable/InRelease dists/stable/Release
    gpg_sign --armor --detach-sign --output dists/stable/Release.gpg dists/stable/Release
  )

  # dnf and zypper: one repository per architecture ($basearch), with signed repomd.xml.
  for a in x86_64 aarch64; do
    createrepo_c --quiet --no-database --general-compress-type=gz "$repo/rpm/$a"
    # createrepo_c leaves older indexes behind: remove any no longer referenced by repomd.xml.
    for f in "$repo/rpm/$a/repodata/"*; do
      case "${f##*/}" in repomd.xml | repomd.xml.asc) continue ;; esac
      grep -q "href=\"repodata/${f##*/}\"" "$repo/rpm/$a/repodata/repomd.xml" || rm -f -- "$f"
    done
    gpg_sign --armor --detach-sign --output "$repo/rpm/$a/repodata/repomd.xml.asc" "$repo/rpm/$a/repodata/repomd.xml"
  done
  cat >"$repo/rpm/midterm.repo" <<EOF
[midterm]
name=Midterm
baseurl=$BASE_URL/rpm/\$basearch
enabled=1
gpgcheck=1
repo_gpgcheck=1
gpgkey=$BASE_URL/midterm.asc
EOF

  # pacman: database containing the newest package, stored as plain files (not symlinks) and signed.
  for a in x86_64 aarch64; do
    (
      cd "$repo/arch/$a"
      rm -f midterm.db* midterm.files*
      repo-add --quiet midterm.db.tar.gz \
        "$(find . -maxdepth 1 -name '*.pkg.tar.zst' -printf '%f\n' | sort -V | tail -1)"
      for f in db files; do
        cp --remove-destination "midterm.$f.tar.gz" "midterm.$f"
        rm -f "midterm.$f.tar.gz" "midterm.$f.tar.gz.old"
        gpg_sign --detach-sign --output "midterm.$f.sig" "midterm.$f"
      done
    )
  done

  cp -- "$KEY_FILE" "$repo/midterm.asc"
  gpg --batch --yes --dearmor --output "$repo/midterm.gpg" "$KEY_FILE"

  # Verify that all signatures match the served public key.
  gpgv --quiet --keyring "$repo/midterm.gpg" "$repo/deb/dists/stable/InRelease" 2>/dev/null
  for a in x86_64 aarch64; do
    gpgv --quiet --keyring "$repo/midterm.gpg" "$repo/rpm/$a/repodata/repomd.xml.asc" "$repo/rpm/$a/repodata/repomd.xml" 2>/dev/null
    gpgv --quiet --keyring "$repo/midterm.gpg" "$repo/arch/$a/midterm.db.sig" "$repo/arch/$a/midterm.db" 2>/dev/null
  done
  find "$repo" -type f | sed "s|^$repo/||" | sort
}

case "${1:-}" in
  sign) sign "$2" ;;
  checksums) checksums "$2" ;;
  update) update "$2" "$3" ;;
  verify) verify "$2" ;;
  *) echo "Uso: $0 sign DIST | checksums DIST | update DIST REPO | verify REPO" >&2; exit 1 ;;
esac

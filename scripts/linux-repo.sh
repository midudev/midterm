#!/usr/bin/env bash
# Los repositorios de midterm para apt, dnf/zypper y pacman, firmados y listos para servirlos tal
# cual (en https://pkg.midudev.com/midterm, un bucket R2). Lo usan los workflows de .github:
#
#   scripts/linux-repo.sh sign DIST          firma los .rpm de DIST y les pone su .sig a los de Arch
#   scripts/linux-repo.sh checksums DIST     las sumas de DIST (SHA256SUMS) y su firma (.asc)
#   scripts/linux-repo.sh update DIST REPO   comprueba DIST con sus sumas firmadas, mete sus
#                                            paquetes en REPO (la copia del bucket), quita los de
#                                            versiones viejas y rehace los índices
#   scripts/linux-repo.sh verify REPO        que cada paquete de REPO esté en unas sumas firmadas
#
# Salvo para `verify`, la clave privada tiene que estar en gpg (los workflows la importan del secreto
# PACKAGES_SIGNING_KEY); se elige por la huella de assets/linux/midterm.asc. Necesita gpg,
# apt-ftparchive, createrepo_c, rpmsign y repo-add; en Ubuntu 24.04: apt install apt-utils
# createrepo-c rpm pacman-package-manager makepkg libarchive-tools zstd (repo-add usa lo de makepkg).
#
# Lo que queda en REPO:
#   midterm.asc, midterm.gpg               la clave pública (en texto y para el keyring de apt)
#   deb/dists/stable/…, deb/pool/main/     apt: deb …/deb stable main
#   rpm/midterm.repo, rpm/<arq>/           dnf y zypper: baseurl …/rpm/$basearch
#   arch/<arq>/midterm.db                  pacman: Server = …/arch/$arch
#   sums/<id>.SHA256SUMS(.asc)             las sumas firmadas de cada release (ver `verify`)
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/.." && pwd)
KEY_FILE=${KEY_FILE:-$ROOT/assets/linux/midterm.asc}   # otra solo para probar el script
BASE_URL=${BASE_URL:-https://pkg.midudev.com/midterm}
KEEP=${KEEP:-3}   # versiones que se quedan, para poder volver a una anterior
if [[ ${1:-} != verify ]]; then
  FPR=$(gpg --batch --with-colons --show-keys "$KEY_FILE" | awk -F: '/^fpr/ && !seen++ {print $10}')
  [[ -n "$FPR" ]] && gpg --batch --list-secret-keys "$FPR" >/dev/null 2>&1 ||
    { echo "Falta en gpg la clave privada $FPR" >&2; exit 1; }
fi

gpg_sign() { gpg --batch --yes --quiet --local-user "$FPR" "$@"; }

# La clave pública en el formato de gpgv, para comprobar firmas sin el anillo de gpg.
KEYRING=$(mktemp)
trap 'rm -f "$KEYRING"' EXIT
gpg --batch --yes --dearmor --output "$KEYRING" "$KEY_FILE"

# Las sumas de todo DIST (SHA256SUMS) y su firma (SHA256SUMS.asc): con ellas se comprueba lo que
# se baja de la release, y `update` no indexa nada que no esté en unas sumas firmadas.
checksums() {
  local dist=$1
  (
    cd "$dist"
    rm -f SHA256SUMS SHA256SUMS.asc SHA256SUMS-*
    sha256sum -- * >SHA256SUMS
    gpg_sign --armor --detach-sign --output SHA256SUMS.asc SHA256SUMS
  )
}

# Los paquetes de un directorio (de forma recursiva, delimitados por NUL).
packages() { find "$1" -type f \( -name '*.deb' -o -name '*.rpm' -o -name '*.pkg.tar.zst' \) -print0; }

# Lo que hay donde van los paquetes (por NUL), quitando los índices, que `update` rehace.
pool_files() {
  find "$1" -type f ! -path '*/repodata/*' \
    ! -name midterm.db ! -name midterm.db.sig ! -name midterm.files ! -name midterm.files.sig -print0
}

# Que todo lo que hay donde van los paquetes de REPO (y ningún subdirectorio/symlink inesperado)
# esté en unas sumas firmadas de REPO/sums: uno colado en el bucket (con su token, sin la clave de
# firma) no llega a los índices firmados, aunque se esconda en un subdirectorio de pool/ o rpm/.
# Se mira todo y no solo .deb, .rpm y .pkg.tar.zst: apt-ftparchive indexa también .udeb y .ddeb.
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
  # Comprobar recursivamente cualquier fichero o enlace simbólico bajo deb/pool, rpm/ y arch/.
  for dir in "$repo/deb/pool" "$repo/rpm/x86_64" "$repo/rpm/aarch64" "$repo/arch/x86_64" "$repo/arch/aarch64"; do
    [ -d "$dir" ] || continue
    if [ -n "$(find "$dir" -type l -print -quit 2>/dev/null)" ]; then
      echo "Enlace simbólico no permitido en $dir" >&2
      rm -f "$known"
      exit 1
    fi
    while IFS= read -r -d '' f; do
      # `grep -F` busca cada línea por separado: con un salto en el nombre bastaría con que una de
      # ellas estuviera en las sumas.
      [[ ${f##*/} != *[!A-Za-z0-9._+~-]* ]] ||
        { printf 'Nombre no permitido: %q\n' "$f" >&2; rm -f "$known"; exit 1; }
      sum=$(sha256sum -- "$f" | cut -d' ' -f1)
      grep -qxF "$sum  ${f##*/}" "$known" ||
        { echo "$f no está en ninguna suma firmada" >&2; rm -f "$known"; exit 1; }
    done < <(pool_files "$dir")
  done
  # No permitir subdirectorios inesperados en deb/pool/main, rpm/<arch> (salvo repodata) ni arch/<arch>.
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

# Firma con la clave de assets/linux/midterm.asc lo que lo necesita en DIST, y lo comprueba.
sign() (
  local dist=$1 f
  local check
  check=$(mktemp -d)
  trap 'rm -rf "$check"' EXIT
  rpmkeys --root "$check" --import "$KEY_FILE"
  for f in "$dist"/*.rpm; do
    # El rpm de Debian y Ubuntu busca gpg2, que ya no existe.
    GPG_TTY='' rpmsign --addsign --define "__gpg $(command -v gpg)" --define "_gpg_name $FPR" \
      --define "_gpg_sign_cmd_extra_args --batch" "$f" >/dev/null
    grep -q 'digests signatures OK' <<<"$(rpmkeys --root "$check" --checksig "$f")" ||
      { echo "La firma de $f no se comprueba" >&2; exit 1; }
  done
  for f in "$dist"/*.pkg.tar.zst; do
    gpg_sign --detach-sign --output "$f.sig" "$f"
  done
)

# Deja en DIR las KEEP versiones más nuevas de lo que case con GLOB (con su .sig, si hay).
prune() {
  local dir=$1 glob=$2 f
  find "$dir" -maxdepth 1 -name "$glob" -printf '%f\n' | sort -V | head -n -"$KEEP" |
    while read -r f; do rm -f -- "$dir/$f" "$dir/$f.sig"; done
}

update() {
  local dist=$1 repo=$2 a f id
  # Lo que llega de la release: sus sumas firmadas, y cada paquete en ellas y con su suma.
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

  # Paquetes nuevos, y fuera los viejos.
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

  # apt: un Packages por arquitectura, sin comprimir (los .gz se los quedaría la caché de
  # Cloudflare), con copia por su suma en by-hash (apt la pide así y no ve nunca un Packages que no
  # cuadre con su InRelease mientras se sube), y el Release firmado de las dos formas.
  (
    cd "$repo/deb"
    # De los índices de antes solo quedan las copias por su suma: un Packages.xz colado en el bucket
    # acabaría en el Release firmado.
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

  # dnf y zypper: un repositorio por arquitectura ($basearch), con repomd.xml firmado.
  for a in x86_64 aarch64; do
    createrepo_c --quiet --no-database --general-compress-type=gz "$repo/rpm/$a"
    # createrepo_c deja los índices de antes: fuera los que ya no nombra repomd.xml.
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

  # pacman: la base de datos con el paquete más nuevo, como ficheros (no enlaces) y firmada.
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

  # Que las firmas cuadren con la clave pública que se sirve.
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

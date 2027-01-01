#!/usr/bin/env bash
# Actualiza los dos manuales locales de la web. El sitio resultante es estático.
set -euo pipefail
cd "$(dirname "$0")/.."
command -v pandoc >/dev/null || { echo "Hace falta pandoc para actualizar el manual." >&2; exit 1; }
tmp=$(mktemp)
trap 'rm -f "$tmp"' EXIT

manual() {
  local lang=$1 source=$2 output=$3 home=$4
  shift 4
  {
    # La portada sustituye a la introducción. El catálogo de agentes se comparte con la web.
    awk '
      FNR == NR {
        if (/<section id="agents"/) { catalog = 1; next }
        if (/<\/section>/) catalog = 0
        if (catalog && !/<h2 /) agents = agents $0 "\n"
        next
      }
      /^## / { body = 1 }
      /^<!-- agents -->/ {
        if (!agents) exit 1
        print "<div id=\"agents\">\n" agents "</div>"
        next
      }
      body { print }
    ' "web/$home" "$source"
    if [[ $lang == es ]]; then
      printf '\n## Linux\n\n'
      sed -n '/^### Con el gestor de paquetes/,/^## Dónde va cada cosa/{
        /^## Dónde va cada cosa/d
        s|(\.\./assets/linux/midterm.asc)|(https://pkg.midudev.com/midterm/midterm.asc)|g
        s/^## Lo que cambia/### Lo que cambia/
        s/^### Atajos$/### Atajos de Linux/
        p
      }' docs/linux.md
    fi
  } | pandoc -f gfm -t html5 --wrap=none --syntax-highlighting=none \
    --template=scripts/manual.html --section-divs --toc --toc-depth=3 -V lang="$lang" -V home="$home" "$@" >"$tmp"
  cat "$tmp" >"$output"
}
manual en docs/manual.en.md web/manual.html index.html -V alternate=manual.es.html -V other=es
manual es docs/manual.md web/manual.es.html es.html -V es -V alternate=manual.html -V other=en
cp LICENSE web/licencia.txt
cp assets/hero.png web/midterm.png

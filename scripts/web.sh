#!/usr/bin/env bash
# Actualiza los dos manuales locales de la web. El sitio resultante es estático.
set -euo pipefail
cd "$(dirname "$0")/.."
command -v pandoc >/dev/null || { echo "Hace falta pandoc para actualizar el manual." >&2; exit 1; }
tmp=$(mktemp)
trap 'rm -f "$tmp"' EXIT

manual() {
  local lang=$1
  local home=index.html title='Midterm manual' back='Back to midterm' top='Back to top'
  local shortcuts=Shortcuts keys_id=shortcuts settings=Settings config_id=configuration
  local alternate=manual.es.html other=es language=Español label=ES
  if [[ $lang == es ]]; then
    home=es.html title='Manual de midterm' back='Volver a midterm' top='Volver arriba'
    shortcuts=Atajos keys_id=atajos settings=Ajustes config_id=configuración
    alternate=manual.html other=en language=English label=EN
  fi
  cat <<HTML
<!doctype html>
<html lang="$lang">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <link rel="alternate" hreflang="en" href="manual.html">
  <link rel="alternate" hreflang="es" href="manual.es.html">
  <link rel="icon" href="mark.svg">
  <link rel="stylesheet" href="style.css">
  <title>$title</title>
</head>
<body class="guide">
  <nav aria-label="Manual">
    <a class="brand" href="./$home"><img src="mark.svg" width="30" height="26" alt="">midterm</a>
    <a href="#$keys_id">$shortcuts</a>
    <a href="#$config_id">$settings</a>
    <a href="#linux">Linux</a>
    <a class="language" href="$alternate" hreflang="$other" lang="$other" aria-label="$language">$label</a>
  </nav>
  <main>
HTML
  if [[ $lang == es ]]; then
    sed 's|(../README.md)|(./es.html)|' docs/manual.md | pandoc -f gfm -t html5 --wrap=none --syntax-highlighting=none
    echo '<h2 id="linux">Linux y WSL2</h2>'
    sed -n '/^### Desde el código/,/^## Dónde va cada cosa/{ /^## Dónde va cada cosa/d; s/^### Atajos$/### Atajos de Linux/; p; }' docs/linux.md | pandoc -f gfm -t html5 --wrap=none --syntax-highlighting=none
  else
    sed 's|(../README.md)|(./index.html)|' docs/manual.en.md | pandoc -f gfm -t html5 --wrap=none --syntax-highlighting=none
  fi
  echo "</main><footer><a href=\"./$home\">$back</a><a href=\"#\">$top ↑</a></footer></body></html>"
}
manual en >"$tmp"
cat "$tmp" >web/manual.html
manual es >"$tmp"
cat "$tmp" >web/manual.es.html
cp LICENSE web/licencia.txt
cp assets/hero.png web/midterm.png

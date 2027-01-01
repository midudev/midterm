# midterm — integración con zsh.
# Marca el inicio de cada prompt y el principio/fin de cada comando (OSC 133), lo que permite
# los bloques: navegar entre comandos, copiar su salida y ver cuáles han fallado.
# Se carga sola. Si usas otra terminal no hace nada (solo emite secuencias que se ignoran).

[[ -o interactive ]] || return 0
(( ${+_MIDTERM_LOADED} )) && return 0
typeset -g _MIDTERM_LOADED=1
typeset -gi _midterm_running=0
typeset -gi _midterm_nohist=0
# La clave con la que midterm reconoce las órdenes de esta shell (`133;C;k=…`): sin exportar,
# para que lo que se ejecute no la vea.
typeset -g _midterm_k=${MIDTERM_KEY-}
builtin unset MIDTERM_KEY

# Primero de precmd: recoge el código de salida antes de que otros hooks lo pisen.
_midterm_precmd_first() {
  local ret=$?
  if (( _midterm_running )); then
    builtin printf '\e]133;D;%s\a' "$ret"
    _midterm_running=0
  fi
  _midterm_nohist=0
}

# La orden que escribe midterm al abrir un agente desde la pantalla de inicio no es tuya: llega
# precedida de una tecla privada (CSI 7717 ~) que la aparta del historial, aunque no uses
# HIST_IGNORE_SPACE. Como con él, sigue en la lista hasta el siguiente comando, sin guardarse.
_midterm_nohist_line() {
  _midterm_nohist=1
}

_midterm_addhistory() {
  (( ! _midterm_nohist ))
}

# Último de precmd: justo antes de pintar el prompt.
_midterm_precmd_last() {
  _midterm_hl_cache=()
  if (( _midterm_prompt )); then
    _midterm_build_prompt
    (( _midterm_git )) && _midterm_git_refresh
    RPROMPT=
    PROMPT2='%F{8}%_›%f '
  fi
  builtin printf '\e]133;A\a'
}

# Prompt propio (prompt = "midterm" en config.toml), sin depender de tu configuración:
# una fila de chips (carpeta y, dentro de un repo git, rama y cambios) y debajo solo el cursor.
# midterm dibuja el fondo, el borde y el icono de cada chip a partir del OSC 7717 que lo rodea;
# las dos celdas en blanco tras el primer espacio de un chip son el hueco del icono. Los chips
# van seguidos, sin espacio entre ellos: el hueco lo deja midterm al dibujarlos.
# Un chip nunca se parte: si no cabe en la fila pasa entero a otra (cada fila de chips con su
# fila vacía debajo) y, si no cabe ni solo, no sale. El prompt lleva ya montada la versión
# para cada ancho y elige al expandirse, así que al redimensionar (zsh lo vuelve a expandir)
# se recoloca sin ejecutar nada.
typeset -gi _midterm_prompt=${MIDTERM_PROMPT:-0}
builtin unset MIDTERM_PROMPT
typeset -ga _midterm_ps1
typeset -g _midterm_ps1_pick=1
typeset -gi _midterm_git=1
# Sin las Command Line Tools, /usr/bin/git abriría el instalador en cada prompt.
if (( _midterm_prompt )) && [[ ${commands[git]} == /usr/bin/git ]] && ! /usr/bin/xcode-select -p &>/dev/null; then
  _midterm_git=0
fi

# Una sola consulta en curso por shell. Git escribe una línea al terminar; ZLE sigue leyendo el teclado.
typeset -gA _midterm_git_cache
typeset -gi _midterm_git_fd=-1 _midterm_git_again=0
typeset -g _midterm_git_dir=

_midterm_git_query() {
  emulate -L zsh
  local out line head oid s key var
  local -i files=0 add=0 del=0 extended=0 n=0
  # La configuración del repo la escribe quien lo hizo y puede llevar órdenes que `git status` y
  # `git diff` ejecutan solos. Lo mismo que hace `src/gitsafe.rs` en la app: ni repos «bare» sin
  # pedirlos, ni red, ni los filtros que defina el propio repo.
  local -a git_safe=(--no-optional-locks -c core.fsmonitor=false -c core.untrackedCache=false -c safe.bareRepository=explicit)
  local -a whole=(--no-ext-diff --no-textconv --ignore-submodules=dirty --submodule=short)
  local -aU own all
  local -x GIT_TERMINAL_PROMPT=0 GIT_NO_LAZY_FETCH=1 GIT_ALLOW_PROTOCOL=none
  out=$(command git $git_safe config --show-scope --name-only --get-regexp '^(filter|lfs\.extension)\.' 2>/dev/null)
  (( $? <= 1 )) || { print -r -- ''; return }
  for line in ${(f)out}; do
    key=${line#*$'\t'}
    # Lo que no es tuyo es del repo (local, worktree y lo que incluyan).
    [[ $line == (global|system|command)$'\t'* ]] && var= || var=repo
    if [[ $key == filter.* ]]; then
      all+=("${key%.*}")
      [[ -n $var ]] && own+=("${key%.*}")
    elif [[ -n $var ]]; then
      extended=1  # Git LFS, aunque sea el tuyo, ejecutaría la extensión del repo
    fi
  done
  (( extended )) && own=($all)
  if (( $#own )); then
    # Por el entorno: `-c` corta por el primer `=` y un filtro puede llamarse `a=b`.
    n=${GIT_CONFIG_COUNT:-0}
    for key in $own; do
      for var in clean= smudge= process= required=false; do
        local -x "GIT_CONFIG_KEY_$n=$key.${var%%=*}" "GIT_CONFIG_VALUE_$n=${var#*=}"
        (( ++n ))
      done
    done
    local -x GIT_CONFIG_COUNT=$n
  fi
  if out=$(command git $git_safe status --porcelain=v2 --branch --ignore-submodules=dirty 2>/dev/null); then
    for line in ${(f)out}; do
      case $line in
        ('# branch.oid '*) oid=${line#\# branch.oid } ;;
        ('# branch.head '*) head=${line#\# branch.head } ;;
        ('#'*) ;;
        (*) (( ++files )) ;;
      esac
    done
    [[ $head == '(detached)' ]] && head=${oid[1,7]}
    if (( files )); then
      local -a stats
      if [[ $oid == '(initial)' ]]; then
        stats=("$(LC_ALL=C command git $git_safe diff --shortstat $whole --cached -- 2>/dev/null)"
               "$(LC_ALL=C command git $git_safe diff --shortstat $whole -- 2>/dev/null)")
      else
        stats=("$(LC_ALL=C command git $git_safe diff --shortstat $whole HEAD -- 2>/dev/null)")
      fi
      for s in $stats; do
        [[ $s =~ '([0-9]+) insertion' ]] && (( add += match[1] ))
        [[ $s =~ '([0-9]+) deletion' ]] && (( del += match[1] ))
      done
    fi
    print -r -- "$files $add $del $head"
  else
    print -r -- ''
  fi
}

_midterm_git_refresh() {
  if (( _midterm_git_fd >= 0 )); then
    # Se ha ejecutado otro comando. Al acabar la consulta pendiente se hará una nueva.
    _midterm_git_again=1
    return
  fi
  _midterm_git_dir=$PWD
  exec {_midterm_git_fd}< <(_midterm_git_query </dev/null) || return
  zle -F -w $_midterm_git_fd _midterm_git_ready
}

_midterm_git_ready() {
  emulate -L zsh
  local result
  local received=0
  IFS= read -r -u $1 result && received=1
  zle -F $1
  exec {_midterm_git_fd}<&-
  _midterm_git_fd=-1
  if (( _midterm_git_again )); then
    _midterm_git_again=0
    _midterm_git_refresh
    return
  fi
  (( received )) && [[ $PWD == "$_midterm_git_dir" ]] || return 0
  [[ $result != "${_midterm_git_cache[$PWD]}" ]] || return 0
  _midterm_git_cache[$PWD]=$result
  [[ $CONTEXT == start ]] && (( ! _midterm_running )) || return 0

  # Mantener las filas que ya hay sobre la entrada, incluso si los chips nuevos
  # no caben. En el próximo prompt se podrán repartir de nuevo a todo el ancho.
  local old=${_midterm_ps1[$((_midterm_ps1_pick))]}
  local breaks=${old//[^$'\n']/}
  # Un salto inicial y otros dos por fila de chips.
  _midterm_build_prompt $(( ($#breaks - 1) / 2 ))
  zle .reset-prompt
  zle -R
}

_midterm_build_prompt() {
  emulate -L zsh
  local o=$'%{\e]7717;chip=' c=$'\a%}' x=$'%{\e]7717;chip=\a%}'
  # Cada chip y lo que ocupa en pantalla: su texto más el espacio de cada lado y, si lleva
  # icono, sus dos celdas.
  local -a chips widths
  local t=${(%):-%(5~|…/%3~|%~)}
  chips=("${o}dir${c} %F{8}  %f%(5~|…/%3~|%~) ${x}")
  widths=($(( ${(m)#t} + 4 )))
  local -a git_fields
  git_fields=(${(s: :)_midterm_git_cache[$PWD]})
  if (( $#git_fields == 4 )); then
    local files=$git_fields[1] add=$git_fields[2] del=$git_fields[3] head=$git_fields[4]
    head=${head//\%/%%}
    t=${(%):-%30>…>${head}%>>}
    chips+=("${o}git${c} %F{green}  %30>…>${head}%>>%f ${x}")
    widths+=($(( ${(m)#t} + 4 )))
    # Sin cambios no hay chip: «±0» no dice nada. midterm dibuja las cifras en letra pequeña.
    if (( files )); then
      local d="%F{yellow}±${files}%f"
      t="±${files}"
      (( add )) && d+=" %F{green}+${add}%f" t+=" +${add}"
      (( del )) && d+=" %F{red}-${del}%f" t+=" -${del}"
      chips+=("${o}diff${c} ${d} ${x}")
      widths+=($(( ${(m)#t} + 2 )))
    fi
  fi
  # El logo del proyecto: un hueco de dos celdas y una de margen a cada lado.
  local tech
  _midterm_tech
  if [[ -n $tech ]]; then
    chips+=("${o}tech-${tech}${c}    ${x}")
    widths+=(4)
  fi
  # La colocación solo cambia en los anchos que suman lo de algunos chips: se monta una
  # versión para cada uno y `_midterm_ps1_pick` (que evalúa PROMPT) elige la que toca.
  local -a cuts
  local -i m i sum
  for (( m = 1; m < 1 << $#widths; m++ )); do
    sum=0
    for (( i = 1; i <= $#widths; i++ )); do
      (( m & (1 << (i - 1)) )) && (( sum += widths[i] ))
    done
    cuts+=($sum)
  done
  cuts=(${(nou)cuts})
  _midterm_ps1=()
  _midterm_ps1_pick=1
  local s REPLY
  _midterm_layout_prompt 0
  _midterm_ps1+=("$REPLY")
  for s in $cuts; do
    _midterm_layout_prompt $s
    _midterm_ps1+=("$REPLY")
    _midterm_ps1_pick+="+(COLUMNS>=$s)"
  done
  if (( ${1:-0} )); then
    _midterm_layout_prompt $COLUMNS $1
    _midterm_ps1[$((_midterm_ps1_pick))]=$REPLY
  fi
  PROMPT="\${_midterm_ps1[${_midterm_ps1_pick}]}"
}

# ¿Hay en `$d` (del que llama) alguno de estos ficheros?
_midterm_has() {
  local f
  for f; do [[ -e $d/$f ]] && return 0; done
  return 1
}

# El logo del proyecto, uno solo (midterm lo dibuja, ver `src/techs.rs`): rust, python, bun, ts,
# node o js, el primero que encaje en ese orden. Manda la carpeta; si en ella no hay proyecto,
# la raíz del repo. Solo mira ficheros, sin lanzar nada, así que cabe en cada prompt. Lo deja
# en `tech` (del que llama), vacío si no hay proyecto.
_midterm_tech() {
  emulate -L zsh
  setopt extended_glob
  tech=
  local root=$PWD
  while [[ $root != / && ! -e $root/.git ]]; do root=${root:h}; done
  # En la home o en la raíz, fuera de un repo, no hay proyecto.
  [[ ! -e $root/.git && ( $PWD == $HOME || $PWD == / ) ]] && return
  local -a dirs
  dirs=($PWD)
  [[ -e $root/.git && $root != $PWD ]] && dirs+=($root)
  local d
  for d in $dirs; do
    if _midterm_has Cargo.toml; then
      tech=rust
    elif _midterm_has pyproject.toml requirements.txt setup.py Pipfile uv.lock; then
      tech=python
    elif _midterm_has package.json tsconfig.json; then
      tech=js
    else
      continue
    fi
    break
  done
  [[ $tech == js ]] || return 0
  # Del proyecto JS se miran las dos carpetas: en un monorepo el lockfile solo está en la raíz.
  local f p pkg=
  for d in $dirs; do
    _midterm_has bun.lock bun.lockb bunfig.toml && { tech=bun; return; }
  done
  for d in $dirs; do
    _midterm_has tsconfig.json && { tech=ts; return; }
    # Solo un fichero normal (o un enlace a uno) y de menos de 128 KB: con una tubería o un enlace a
    # /dev/tty, entrar en la carpeta dejaría el prompt esperando para siempre.
    for p in $d/package.json(N-.L-131072); do
      [[ -r $p ]] && { IFS= read -rd '' f < $p; pkg+=$f; }
    done
  done
  # `"typescript":` en dependencies o devDependencies.
  [[ $pkg == *\"typescript\"[[:space:]]#:* ]] && { tech=ts; return; }
  for d in $dirs; do
    _midterm_has package-lock.json pnpm-lock.yaml yarn.lock .nvmrc .node-version && { tech=node; return; }
  done
}

# Coloca `chips` (de anchos `widths`) en filas de `$1` columnas y devuelve el prompt en REPLY.
# Con `$2` reserva exactamente ese número de filas de chips en el prompt activo. Una fila vacía
# arriba separa los bloques y otra debajo de cada fila sostiene los chips. Llevan un espacio para que tengan
# la marca del bloque. En la primera fila de la pantalla midterm quita la de encima (ver
# `trim_top_blank_rows`).
_midterm_layout_prompt() {
  local -i cols=$1 limit=${2:-0} rows=1 used=0 i
  local ps=
  for (( i = 1; i <= $#chips; i++ )); do
    (( widths[i] > cols )) && continue
    if (( used && used + widths[i] > cols )); then
      # El logo no abre fila: si no cabe al lado de los demás, no sale.
      [[ ${chips[i]} == *chip=tech-* ]] && continue
      (( limit && rows == limit )) && continue
      (( ++rows ))
      ps+=$'\n \n'
      used=0
    fi
    ps+=${chips[i]}
    (( used += widths[i] ))
  done
  while (( rows < limit )); do
    ps+=$'\n \n '
    (( ++rows ))
  done
  REPLY=$' \n'"${ps:- }"$'\n \n'
}

# La orden tal cual, para la marca: los caracteres de control (un salto de línea, un tabulador) y
# el propio % van como %XX. Cambiarlos por espacios haría otra orden, y midterm la ofrece para
# repetirla. Lo deja en REPLY.
_midterm_encode() {
  emulate -L zsh
  setopt extended_glob
  REPLY=${1//\%/%25}
  REPLY=${REPLY//(#m)[$'\0'-$'\x1f'$'\x7f']/%${(l:2::0:)$(( [##16] #MATCH ))}}
}

_midterm_preexec() {
  _midterm_running=1
  # Con un espacio delante, midterm tampoco la ofrece en el menú de ↑.
  local sp= REPLY
  (( _midterm_nohist )) && sp=' '
  _midterm_encode "$1"
  builtin printf '\e]133;C;k=%s;cmdline_url=%s\a' "$_midterm_k" "$sp$REPLY"
}

# Al recuperar la sesión, midterm pide reanudar lo que corría en el panel (una conversación de
# Claude Code): se escribe en el primer prompt y se ejecuta, como si lo hubieras tecleado.
typeset -g _midterm_run=$MIDTERM_RUN
builtin unset MIDTERM_RUN

# Al empezar a editar (prompt ya pintado): aquí empieza lo que escribes. Lo usa el menú de ↑
# para filtrar el historial con lo que lleves escrito.
_midterm_line_init() {
  builtin printf '\e]133;B\a'
  _midterm_sug_valid=0
  if [[ -n $_midterm_run ]]; then
    BUFFER=$_midterm_run
    _midterm_run=
    zle accept-line
  fi
}

# Al terminar la línea (↩) la sugerencia no se queda pintada en la pantalla. ⌃C no pasa por aquí:
# lo que quede de ella en una línea cortada midterm ya no lo dibuja (solo la pinta en el prompt activo).
_midterm_line_finish() {
  POSTDISPLAY=
  _midterm_sug_buf=
}

# Resaltado mientras escribes: la palabra en posición de comando se pone en verde si existe
# (programa, alias, función, builtin o palabra reservada). Si usas zsh-syntax-highlighting
# o fast-syntax-highlighting, se aparta y les deja hacer. Usa `memo=` de zsh 5.9 (macOS 13+).
typeset -gA _midterm_hl_cache
# Verde vivo sobre fondo oscuro; en tema claro, el verde del tema (ya tiene buen contraste).
if [[ $MIDTERM_THEME == light ]]; then
  typeset -g _midterm_cmd_style='fg=green'
else
  typeset -g _midterm_cmd_style='fg=#3fe36a'
fi
builtin unset MIDTERM_THEME

# ¿Es `$1` algo que se puede ejecutar? Se cachea hasta el siguiente prompt.
_midterm_is_cmd() {
  local r=${_midterm_hl_cache[$1]}
  if [[ -z $r ]]; then
    if [[ $1 == */* ]]; then
      local p=$1
      [[ $p == '~/'* ]] && p=$HOME/${p#'~/'}
      [[ -f $p && -x $p ]] && r=1 || r=0
    else
      builtin whence -- "$1" >/dev/null 2>&1 && r=1 || r=0
    fi
    _midterm_hl_cache[$1]=$r
  fi
  (( r ))
}

_midterm_highlight() {
  emulate -L zsh
  setopt extendedglob
  local -a hl
  (( _midterm_sug )) && _midterm_autosuggest
  if (( ! ${+ZSH_HIGHLIGHT_VERSION} && ! ${+FAST_HIGHLIGHT} )) && [[ -n $BUFFER ]]; then
    local tok i=0 n=${#BUFFER} start cmdpos=1 pre=0
    for tok in "${(@z)BUFFER}"; do
      while [[ ${BUFFER:$i:1} == [[:blank:]] ]]; do (( i++ )); done
      if [[ $tok == ';' && ${BUFFER:$i:1} == $'\n' ]]; then
        (( i++ ))
      else
        while (( i < n )) && [[ ${BUFFER:$i:1} == [[:space:]] || ${BUFFER:$i:2} == $'\\\n' ]]; do
          [[ ${BUFFER:$i:1} == '\' ]] && (( i += 2 )) || (( i++ ))
        done
        # Si el token no encaja con el texto (comentarios, etc.) paramos: mejor sin color que mal puesto.
        [[ ${BUFFER:$i:${#tok}} == "$tok" ]] || break
        start=$i
        (( i += ${#tok} ))
      fi
      case $tok in
        ('|'|'||'|'&&'|';'|'&'|'|&'|'&!'|'&|'|';;'|';&'|';|'|'('|'{'|'!'|'$('|'`')
          cmdpos=1 pre=0; continue ;;
      esac
      (( cmdpos )) || continue
      [[ $tok == [[:alpha:]_][[:alnum:]_]#(\[*\])#(|+)=* ]] && continue   # FOO=bar cmd
      (( pre )) && [[ $tok == -* ]] && continue                            # sudo -E cmd
      _midterm_is_cmd "$tok" && hl+=("$start $i $_midterm_cmd_style,memo=midterm")
      cmdpos=0 pre=0
      case $tok in
        (sudo|env|nohup|time|noglob|nocorrect|builtin|command|exec|nice|caffeinate)
          cmdpos=1 pre=1 ;;
        (if|then|else|elif|while|until|do) cmdpos=1 ;;
      esac
    done
  fi
  (( $#POSTDISPLAY && _midterm_sug )) && hl+=("$#BUFFER $(( $#BUFFER + $#POSTDISPLAY )) $_midterm_sug_style,memo=midterm")
  # zle desplaza y reescribe las entradas al editar: las nuestras se reconocen por el memo.
  region_highlight=("${(@)region_highlight:#*memo=midterm*}" $hl)
}

# Sugerencias mientras escribes (como fish): detrás del cursor sale, semitransparente, el comando
# más reciente del historial que empieza por lo escrito. ⇥, → o ⌘→ la aceptan entera y ⌥→, palabra
# a palabra. Si el historial no tiene nada y la última palabra es el principio de una sola ruta,
# sugiere el resto (con `/` si es una carpeta). Tras `cd` solo salen carpetas que existen desde
# aquí, y del historial se saltan los `cd` a las que no. Sin procesos ni subshells: una búsqueda en
# `$history` (en C) y, como mucho, leer una carpeta, y solo cuando cambia lo escrito. ⇥ solo es
# de la sugerencia mientras se ve; si no, hace lo de siempre (el completado de zsh, fzf-tab…), y
# justo después de completar no sale, para que el segundo ⇥ abra el menú.
# Con zsh-autosuggestions se aparta (y, si no les has cambiado el estilo, midterm pinta las suyas
# igual).
typeset -gi _midterm_sug=${MIDTERM_AUTOSUGGEST:-0}
builtin unset MIDTERM_AUTOSUGGEST
# midterm dibuja este color como el del texto, semitransparente (`draw::GHOST`).
typeset -g _midterm_sug_style='fg=#7e7e7f'
typeset -g _midterm_sug_for= _midterm_sug_text= _midterm_sug_buf= _midterm_sug_tab=
typeset -gi _midterm_sug_valid=0 _midterm_sug_bound=0

# Lo que falta para completar `$1`, en `REPLY` (y el `BUFFER` entero en `_midterm_sug_buf` si
# sustituye la palabra en vez de añadir al final).
_midterm_suggest() {
  emulate -L zsh
  setopt extendedglob
  REPLY=
  _midterm_sug_buf=
  (( $#1 <= 500 )) && [[ $1 == *[^[:space:]]* ]] || return 0
  local w=${1##*[[:space:]]}
  local prefix=${1:0:$#1-$#w}
  local before=${prefix%%[[:space:]]#}
  # Tras `cd` o `pushd`, solo carpetas que existen desde aquí: lo del historial no cuenta.
  local cmd=${${before##*[\|\&\;\(\{]}##[[:space:]]#}
  if [[ $cmd == (cd|pushd)([[:space:]]##-[qsLP]##)# ]]; then
    _midterm_suggest_dir "$w" "$prefix"
    return 0
  fi
  # `$history` va de lo más nuevo a lo más viejo: el primero que empieza por lo escrito, es más
  # largo y cabe en una línea. Si es un `cd` a una carpeta que aquí no existe, el siguiente.
  local nl=$'\n'
  local h=${history[(r)${(b)1}[^$nl]##]}
  if [[ -n $h ]] && ! _midterm_cd_ok "$h"; then
    h=
    local c
    for c in ${${history[(R)${(b)1}[^$nl]##]}[2,30]}; do
      _midterm_cd_ok "$c" && { h=$c; break }
    done
  fi
  if [[ -n $h ]]; then
    REPLY=${h:$#1}
    return 0
  fi
  # Ruta: la última palabra, sin comillas, variables, comodines ni opciones. En posición de
  # comando solo si lleva `/`: los comandos salen del historial.
  [[ -n $w && $w != -* && $w != *[\'\"\\\$\`\*\?\[\]\(\)\{\}\<\>\|\;\&\#\!\=\^]* ]] || return 0
  [[ $w == '~'* && $w != '~/'* ]] && return 0
  [[ $w == */* || ( -n $before && $before != *[\|\&\;\(] ) ]] || return 0
  local p=$w
  [[ $p == '~/'* ]] && p=$HOME/${p#'~/'}
  local -a m
  m=($p*(NoN[1,2]))
  (( $#m == 1 )) || return 0
  local rest=${m[1]:$#p}
  REPLY=${rest:+${(q)rest}}
  [[ -d $m[1] ]] && REPLY+=/
  return 0
}

# Tras `cd`: la primera carpeta (por orden alfabético) que encaja con `$1`, con su `/`. Primero
# busca por prefijo (exacto y sin mayúsculas) y, si no hay, que contenga lo escrito; si el ajuste
# no es un sufijo puro, muestra ` → carpeta/` y al aceptar sustituye la palabra. Si no hay por
# dónde elegir (`cd `, `cd src/`), solo cuando hay una. Como `cd`, también mira en `$cdpath`.
_midterm_suggest_dir() {
  emulate -L zsh
  setopt extendedglob
  local p=$1 base= d
  [[ $p != -* && $p != *[\'\"\\\$\`\*\?\[\]\(\)\{\}\<\>\|\;\&\#\!\=\^]* ]] || return 0
  [[ $p == '~'* && $p != '~/'* ]] && return 0
  [[ $p == '~/'* ]] && p=$HOME/${p#'~/'}
  local frag=${p##*/}
  local dir=${p%$frag}
  local udir=${1%$frag}
  local -a m
  case $frag in
    (.|..) return 0 ;;
    ('')
      m=($p*(N-/[1,2]))
      (( $#m == 1 )) || return 0
      local rest=${m[1]:$#p}
      REPLY=${rest:+${(q)rest}}/
      return 0 ;;
  esac
  # Prefijo exacto: sugerencia de sufijo puro.
  m=($p*(N-/on[1]))
  if (( ! $#m )) && [[ $1 != (~|/|./|../)* ]]; then
    for d in $cdpath; do
      [[ -n $d && $d != . ]] || continue
      m=(${d%/}/$p*(N-/on[1]))
      (( $#m )) && { base=${d%/}/; break }
    done
  fi
  if (( $#m )); then
    local rest=${m[1]:$#base+$#p}
    REPLY=${rest:+${(q)rest}}/
    return 0
  fi
  # Prefijo sin mayúsculas o coincidencia en medio del nombre: sustituye la palabra al aceptar.
  local -a bases=('')
  if [[ $1 != (~|/|./|../)* ]]; then
    for d in $cdpath; do
      [[ -n $d && $d != . ]] && bases+=("${d%/}/")
    done
  fi
  local ef=${(b)frag} pat
  for pat in "(#i)${ef}*" "*${ef}*" "*(#i)${ef}*"; do
    for base in "${bases[@]}"; do
      m=(${base}${dir}${~pat}(N-/on[1]))
      (( $#m )) && break 2
    done
  done
  (( $#m )) || return 0
  local name=${m[1]:$#base+$#dir}
  REPLY=" → ${name}/"
  _midterm_sug_buf="${2}${udir}${(q)name}/"
}

# ¿Lleva la línea `$1` del historial a una carpeta que existe desde aquí? Solo mira un `cd` o
# `pushd` al principio; lo que no se sabe sin ejecutar nada (variables, `~user`, `cd -`…) vale.
_midterm_cd_ok() {
  emulate -L zsh
  setopt extendedglob
  [[ $1 == [[:space:]]#(cd|pushd)([[:space:]]*|) ]] || return 0
  local -a t=(${(z)1})
  local i=2 d
  while [[ $t[i] == -[qsLP]## ]]; do (( i++ )); done
  local a=$t[i] ops='(;|&&|\|\||\||&)'
  [[ -z $a || $a == ${~ops} || $a == (-|[-+]<->) ]] && return 0
  [[ -n $t[i+1] && $t[i+1] != ${~ops} ]] && return 0   # `cd viejo nuevo`
  [[ $a == *[\$\`\*\?\[\]\{\}\<\>]* ]] && return 0
  a=${(Q)a}
  [[ $a == '~' ]] && a=$HOME
  [[ $a == '~/'* ]] && a=$HOME/${a#'~/'}
  [[ $a == '~'* || -d $a ]] && return 0
  [[ $a == (/|./|../)* ]] && return 1
  for d in $cdpath; do
    [[ -d $d/$a ]] && return 0
  done
  return 1
}

# Antes de pintar la línea: pone o quita la sugerencia, y ⇥ la acepta solo mientras se ve.
_midterm_autosuggest() {
  local REPLY
  if (( CURSOR != $#BUFFER || REGION_ACTIVE )) || [[ -n $PREBUFFER || $KEYMAP == vicmd ]] \
    || [[ $LASTWIDGET == (*complete*|*menu*|*expand*|${_midterm_sug_tab:-_}) ]]; then
    POSTDISPLAY=
  else
    if (( ! _midterm_sug_valid )) || [[ $BUFFER != "$_midterm_sug_for" ]]; then
      _midterm_suggest "$BUFFER"
      _midterm_sug_for=$BUFFER _midterm_sug_text=$REPLY _midterm_sug_valid=1
    fi
    POSTDISPLAY=$_midterm_sug_text
  fi
  local want=$(( $#POSTDISPLAY > 0 ))
  if (( want != _midterm_sug_bound )) && [[ -n $_midterm_sug_tab ]]; then
    _midterm_sug_bound=$want
    if (( want )); then
      builtin bindkey -M main '^I' _midterm_sug_accept
    else
      builtin bindkey -M main '^I' $_midterm_sug_tab
    fi
  fi
}

_midterm_sug_accept() {
  if [[ -n $_midterm_sug_buf ]]; then
    BUFFER=$_midterm_sug_buf
  else
    BUFFER+=$POSTDISPLAY
  fi
  POSTDISPLAY=
  _midterm_sug_buf=
  CURSOR=$#BUFFER
}

# → y ⌘→ al final de la línea la aceptan entera; en otro sitio se mueven como siempre.
_midterm_sug_full() {
  if (( $#POSTDISPLAY && CURSOR == $#BUFFER )); then
    _midterm_sug_accept
  else
    zle _midterm_orig_$WIDGET -- "$@"
  fi
}

# ⌥→ la acepta palabra a palabra (lo que avance forward-word).
_midterm_sug_word() {
  if (( $#POSTDISPLAY && CURSOR == $#BUFFER )); then
    if [[ -n $_midterm_sug_buf ]]; then
      _midterm_sug_accept
      return
    fi
    local full=$BUFFER$POSTDISPLAY
    BUFFER=$full
    zle _midterm_orig_$WIDGET -- "$@"
    POSTDISPLAY=${full:$CURSOR}
    BUFFER=${full:0:$CURSOR}
  else
    zle _midterm_orig_$WIDGET -- "$@"
  fi
}

_midterm_sug_init() {
  if (( ${+functions[_zsh_autosuggest_start]} || ${+ZSH_AUTOSUGGEST_STRATEGY} )); then
    _midterm_sug=0
    [[ ${ZSH_AUTOSUGGEST_HIGHLIGHT_STYLE:-fg=8} == fg=8 ]] && typeset -g ZSH_AUTOSUGGEST_HIGHLIGHT_STYLE=$_midterm_sug_style
    return
  fi
  local w
  zle -N _midterm_sug_accept
  for w in forward-char end-of-line; do
    zle -A $w _midterm_orig_$w && zle -N $w _midterm_sug_full
  done
  for w in forward-word emacs-forward-word; do
    zle -A $w _midterm_orig_$w && zle -N $w _midterm_sug_word
  done
  w=${${(z)"$(builtin bindkey -M main '^I')"}[2]}
  [[ -z $w || $w == undefined-key ]] && w=expand-or-complete
  _midterm_sug_tab=$w
}

# Tras cargar el .zshrc (temas, oh-my-zsh, p10k...) reordenamos los hooks una sola vez.
_midterm_init() {
  precmd_functions=(_midterm_precmd_first ${precmd_functions:#_midterm_*} _midterm_precmd_last)
  preexec_functions=(_midterm_preexec ${preexec_functions:#_midterm_preexec})
  # El primero: si otro hook devolviera 2 (guardar solo en memoria), ganaría el suyo.
  zshaddhistory_functions=(_midterm_addhistory ${zshaddhistory_functions:#_midterm_addhistory})
  zle -N _midterm_nohist_line
  local km
  for km in emacs viins vicmd; do
    builtin bindkey -M $km '\e[7717~' _midterm_nohist_line
  done
  if (( _midterm_prompt )); then
    zle -N _midterm_git_ready
    setopt prompt_subst prompt_percent
    # starship ya no pinta nada: sus hooks solo gastarían tiempo.
    precmd_functions=(${precmd_functions:#prompt_starship_precmd})
    preexec_functions=(${preexec_functions:#prompt_starship_preexec})
  fi
  builtin autoload -Uz add-zle-hook-widget
  add-zle-hook-widget line-pre-redraw _midterm_highlight
  add-zle-hook-widget line-init _midterm_line_init
  if (( _midterm_sug )); then
    _midterm_sug_init
    (( _midterm_sug )) && add-zle-hook-widget line-finish _midterm_line_finish
  fi
  _midterm_precmd_last
}

typeset -ga precmd_functions preexec_functions zshaddhistory_functions
precmd_functions+=(_midterm_init)

# midterm — integración con zsh.
# Marca el inicio de cada prompt y el principio/fin de cada comando (OSC 133), lo que permite
# los bloques: navegar entre comandos, copiar su salida y ver cuáles han fallado.
# Se carga sola. Si usas otra terminal no hace nada (solo emite secuencias que se ignoran).

[[ -o interactive ]] || return 0
(( ${+_MIDTERM_LOADED} )) && return 0
typeset -g _MIDTERM_LOADED=1
typeset -gi _midterm_running=0

# Primero de precmd: recoge el código de salida antes de que otros hooks lo pisen.
_midterm_precmd_first() {
  local ret=$?
  if (( _midterm_running )); then
    builtin printf '\e]133;D;%s\a' "$ret"
    _midterm_running=0
  fi
}

# Último de precmd: justo antes de pintar el prompt.
_midterm_precmd_last() {
  _midterm_hl_cache=()
  if (( _midterm_prompt )); then
    _midterm_build_prompt
    PROMPT="\${_midterm_ps1[${_midterm_ps1_pick}]}"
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

_midterm_build_prompt() {
  emulate -L zsh
  local o=$'%{\e]7717;chip=' c=$'\a%}' x=$'%{\e]7717;chip=\a%}'
  # Cada chip y lo que ocupa en pantalla: su texto más el espacio de cada lado y, si lleva
  # icono, sus dos celdas.
  local -a chips widths
  local t=${(%):-%(5~|…/%3~|%~)}
  chips=("${o}dir${c} %F{8}  %f%B%(5~|…/%3~|%~)%b ${x}")
  widths=($(( ${(m)#t} + 4 )))
  local out line head oid s
  local -i files=0 add=0 del=0
  if (( _midterm_git )) && out=$(command git --no-optional-locks status --porcelain=v2 --branch 2>/dev/null); then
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
        stats=("$(command git --no-optional-locks diff --shortstat --cached 2>/dev/null)"
               "$(command git --no-optional-locks diff --shortstat 2>/dev/null)")
      else
        stats=("$(command git --no-optional-locks diff --shortstat HEAD 2>/dev/null)")
      fi
      for s in $stats; do
        [[ $s =~ '([0-9]+) insertion' ]] && (( add += match[1] ))
        [[ $s =~ '([0-9]+) deletion' ]] && (( del += match[1] ))
      done
    fi
    head=${head//\%/%%}
    t=${(%):-%30>…>${head}%>>}
    chips+=("${o}git${c} %F{green}  %B%30>…>${head}%>>%b%f ${x}")
    widths+=($(( ${(m)#t} + 4 )))
    if (( files )); then
      local d="%F{yellow}± %B${files}%b%f"
      t="± ${files}"
      (( add )) && d+=" %F{green}+${add}%f" t+=" +${add}"
      (( del )) && d+=" %F{red}-${del}%f" t+=" -${del}"
      chips+=("${o}diff${c} ${d} ${x}")
    else
      chips+=("${o}diff${c} %F{8}± %B0%b%f ${x}")
      t="± 0"
    fi
    widths+=($(( ${(m)#t} + 2 )))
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
  _midterm_layout_prompt 0
  for s in $cuts; do
    _midterm_layout_prompt $s
    _midterm_ps1_pick+="+(COLUMNS>=$s)"
  done
}

# Coloca `chips` (de anchos `widths`) en filas de `$1` columnas y añade el prompt resultante
# a `_midterm_ps1`. Una fila vacía encima (por ella pasa la línea que separa los bloques) y
# otra debajo de cada fila de chips, donde se apoya el chip. Llevan un espacio para que tengan
# la marca del bloque. En la primera fila de la pantalla midterm quita la de encima (ver
# `trim_top_blank_rows`).
_midterm_layout_prompt() {
  local -i cols=$1 used=0 i
  local ps=
  for (( i = 1; i <= $#chips; i++ )); do
    (( widths[i] > cols )) && continue
    if (( used && used + widths[i] > cols )); then
      ps+=$'\n \n'
      used=0
    fi
    ps+=${chips[i]}
    (( used += widths[i] ))
  done
  _midterm_ps1+=($' \n'"${ps:- }"$'\n \n')
}

_midterm_preexec() {
  _midterm_running=1
  builtin printf '\e]133;C;cmd=%s\a' "${1//[[:cntrl:]]/ }"
}

# Al empezar a editar (prompt ya pintado): aquí empieza lo que escribes. Lo usa el menú de ↑
# para filtrar el historial con lo que lleves escrito.
_midterm_line_init() {
  builtin printf '\e]133;B\a'
  _midterm_sug_valid=0
}

# Al terminar la línea (↩) la sugerencia no se queda pintada en la pantalla. ⌃C no pasa por aquí:
# lo que quede de ella en una línea cortada midterm ya no lo dibuja (solo la pinta en el prompt activo).
_midterm_line_finish() {
  POSTDISPLAY=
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
# sugiere el resto (con `/` si es una carpeta). Sin procesos ni subshells: una búsqueda en
# `$history` (en C) y, como mucho, leer una carpeta, y solo cuando cambia lo escrito. ⇥ solo es
# de la sugerencia mientras se ve; si no, hace lo de siempre (el completado de zsh, fzf-tab…), y
# justo después de completar no sale, para que el segundo ⇥ abra el menú.
# Con zsh-autosuggestions se aparta (y, si no les has cambiado el estilo, midterm pinta las suyas
# igual).
typeset -gi _midterm_sug=${MIDTERM_AUTOSUGGEST:-0}
builtin unset MIDTERM_AUTOSUGGEST
# midterm dibuja este color como el del texto, semitransparente (`draw::GHOST`).
typeset -g _midterm_sug_style='fg=#7e7e7f'
typeset -g _midterm_sug_for= _midterm_sug_text= _midterm_sug_tab=
typeset -gi _midterm_sug_valid=0 _midterm_sug_bound=0

# Lo que falta para completar `$1`, en `REPLY`.
_midterm_suggest() {
  emulate -L zsh
  setopt extendedglob
  REPLY=
  (( $#1 <= 500 )) && [[ $1 == *[^[:space:]]* ]] || return 0
  # `$history` va de lo más nuevo a lo más viejo: el primero que empieza por lo escrito, es más
  # largo y cabe en una línea.
  local nl=$'\n'
  local h=${history[(r)${(b)1}[^$nl]##]}
  if [[ -n $h ]]; then
    REPLY=${h:$#1}
    return 0
  fi
  # Ruta: la última palabra, sin comillas, variables, comodines ni opciones. En posición de
  # comando solo si lleva `/`: los comandos salen del historial.
  local w=${1##*[[:space:]]}
  [[ -n $w && $w != -* && $w != *[\'\"\\\$\`\*\?\[\]\(\)\{\}\<\>\|\;\&\#\!\=\^]* ]] || return 0
  [[ $w == '~'* && $w != '~/'* ]] && return 0
  local before=${${1:0:$#1-$#w}%%[[:space:]]#}
  [[ $w == */* || ( -n $before && $before != *[\|\&\;\(] ) ]] || return 0
  local p=$w
  [[ $p == '~/'* ]] && p=$HOME/${p#'~/'}
  local -a m
  m=($p*(NoN[1,2]))
  (( $#m == 1 )) || return 0
  local rest=${m[1]:$#p}
  REPLY=${(q)rest}
  [[ -d $m[1] ]] && REPLY+=/
  return 0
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
  BUFFER+=$POSTDISPLAY
  POSTDISPLAY=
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
  if (( _midterm_prompt )); then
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

typeset -ga precmd_functions preexec_functions
precmd_functions+=(_midterm_init)

# midterm — integración con bash (4.4 o posterior).
# Marca el inicio de cada prompt y el principio/fin de cada comando (OSC 133), lo que permite
# los bloques: navegar entre comandos, copiar su salida y ver cuáles han fallado. Es lo mismo que
# hace midterm.zsh, sin el prompt propio ni las sugerencias (que necesitan el editor de zsh).
#
# midterm la carga sola: lanza `bash --posix -l` con `ENV` apuntando aquí. En modo POSIX bash
# solo lee `ENV`, así que este fichero sale del modo POSIX y carga tus ficheros de siempre, como
# lo haría bash (con `--init-file`, el bash de Debian y Ubuntu leería además /etc/bash.bashrc por
# su cuenta y /etc/profile lo cargaría otra vez). También se puede cargar a mano desde ~/.bashrc.
# Si usas otra terminal no hace nada (solo emite secuencias que se ignoran).

if [[ -n "${MIDTERM_BASH_INJECT-}" ]]; then
  builtin unset ENV MIDTERM_BASH_INJECT
  if [[ -n "${MIDTERM_ORIG_ENV-}" ]]; then
    builtin export ENV="$MIDTERM_ORIG_ENV"
    builtin unset MIDTERM_ORIG_ENV
  fi
  builtin set +o posix
  builtin shopt -u inherit_errexit 2>/dev/null
  # En modo POSIX el historial por defecto es ~/.sh_history: midterm pasa el de bash y aquí deja
  # de exportarlo, como si nadie lo hubiera tocado.
  if [[ -n "${MIDTERM_BASH_UNEXPORT_HISTFILE-}" ]]; then
    builtin export -n HISTFILE
    builtin unset MIDTERM_BASH_UNEXPORT_HISTFILE
  fi
  # Lo que leería bash (`run_startup_files` en su código).
  if builtin shopt -q login_shell; then
    [[ -r /etc/profile ]] && builtin source /etc/profile
    for _midterm_f in ~/.bash_profile ~/.bash_login ~/.profile; do
      if [[ -r $_midterm_f ]]; then
        builtin source "$_midterm_f"
        break
      fi
    done
  else
    # El bashrc del sistema cambia de sitio según la distribución.
    for _midterm_f in /etc/bash.bashrc /etc/bash/bashrc /etc/bashrc; do
      if [[ -r $_midterm_f ]]; then
        builtin source "$_midterm_f"
        break
      fi
    done
    [[ -r ~/.bashrc ]] && builtin source ~/.bashrc
  fi
  builtin unset _midterm_f
fi

[[ $- == *i* ]] || return 0
[[ -n "${_MIDTERM_LOADED-}" ]] && return 0
# PS0 y la expansión `@P` llegaron en bash 4.4 (el de macOS es el 3.2).
(( BASH_VERSINFO[0] > 4 || (BASH_VERSINFO[0] == 4 && BASH_VERSINFO[1] >= 4) )) || return 0
_MIDTERM_LOADED=1
# La clave con la que midterm reconoce las órdenes de esta shell (`133;C;k=…`): sin exportar,
# para que lo que se ejecute no la vea.
_midterm_k=${MIDTERM_KEY-}
builtin unset MIDTERM_KEY

# ¿Se ha ejecutado algo desde el último prompt? Lo marca PS0, que solo se pinta antes de
# ejecutar una orden (no con una línea vacía): una expansión de parámetros en el índice de un
# array asigna en la propia shell, sin abrir otra.
_midterm_ran=0
# El número de historial que tendrá la próxima orden: si después no ha cambiado, no se guardó
# (`HISTCONTROL=ignorespace`, `HISTIGNORE`, historial apagado).
_midterm_hc=$HISTCMD
_midterm_nohist=0
_midterm_b=$'\[\e]133;B\a\]'

# La orden que escribe midterm al abrir un agente desde la pantalla de inicio no es tuya: llega
# precedida de una tecla privada (CSI 7717 ~) que la saca del historial.
_midterm_nohist_line() {
  _midterm_nohist=1
}

# Primero de PROMPT_COMMAND: recoge el código de salida antes de que otros lo pisen, y lo deja
# igual para ellos.
_midterm_precmd_first() {
  local ret=$?
  if (( _midterm_ran )); then
    builtin printf '\e]133;D;%s\a' "$ret"
    if (( _midterm_nohist && HISTCMD > _midterm_hc )); then
      builtin history -d "$_midterm_hc" 2>/dev/null
    fi
  fi
  _midterm_ran=0
  _midterm_nohist=0
  return "$ret"
}

# La orden tal cual, para la marca: los caracteres de control (un salto de línea, un tabulador) y
# el propio % van como %XX. Cambiarlos por espacios haría otra orden, y midterm la ofrece para
# repetirla. Lo deja en REPLY.
_midterm_encode() {
  local LC_ALL=C i c hex
  REPLY=${1//\%/%25}
  [[ $REPLY == *[$'\x01'-$'\x1f'$'\x7f']* ]] || return 0
  for i in {1..31} 127; do
    builtin printf -v hex '%02X' "$i"
    builtin printf -v c "\\x$hex"
    REPLY=${REPLY//"$c"/%$hex}
  done
}

# Al empezar una orden (lo pinta PS0, en una subshell): la orden, si está en el historial.
_midterm_preexec() {
  local line cmd= sp= REPLY
  line=$(HISTTIMEFORMAT= builtin history 1)
  if [[ $line =~ ^[[:space:]]*([0-9]+)[*[:space:]][[:space:]](.*)$ ]] && (( BASH_REMATCH[1] == _midterm_hc )); then
    cmd=${BASH_REMATCH[2]}
  fi
  # Con un espacio delante, midterm tampoco la ofrece en el menú de ↑.
  (( _midterm_nohist )) && sp=' '
  _midterm_encode "$cmd"
  builtin printf '\e]133;C;k=%s;cmdline_url=%s\a' "$_midterm_k" "$sp$REPLY"
}

# Al recuperar la sesión, midterm pide reanudar lo que corría en el panel (una conversación de
# Claude Code): se ejecuta en el primer prompt, como si lo hubieras tecleado.
_midterm_run=${MIDTERM_RUN-}
builtin unset MIDTERM_RUN

_midterm_run_now() {
  local cmd=$_midterm_run REPLY
  _midterm_run=
  _midterm_encode "$cmd"
  # Solo reanudamos las órdenes generadas por midterm, sin evaluar texto arbitrario.
  if [[ $cmd =~ ^[[:space:]]*claude[[:space:]]+--resume[[:space:]]+([A-Za-z0-9_-]{1,64})[[:space:]]*$ ]]; then
    local id=${BASH_REMATCH[1]}
    builtin history -s -- "$cmd"
    builtin printf '\e]133;A\a\e]133;B\a\e]133;C;k=%s;cmdline_url=%s\a' "$_midterm_k" "$REPLY"
    claude --resume "$id"
    builtin printf '\e]133;D;%s\a' "$?"
  elif [[ $cmd =~ ^[[:space:]]*codex[[:space:]]+resume[[:space:]]+([A-Za-z0-9_-]{1,64})[[:space:]]*$ ]]; then
    local id=${BASH_REMATCH[1]}
    builtin history -s -- "$cmd"
    builtin printf '\e]133;A\a\e]133;B\a\e]133;C;k=%s;cmdline_url=%s\a' "$_midterm_k" "$REPLY"
    codex resume "$id"
    builtin printf '\e]133;D;%s\a' "$?"
  fi
}

# Último de PROMPT_COMMAND: justo antes de pintar el prompt. PS1 puede cambiar en cada prompt
# (starship, temas): la marca de dónde empieza lo que escribes se vuelve a poner al final.
_midterm_precmd_last() {
  [[ -n $_midterm_run ]] && _midterm_run_now
  PS1=${PS1%"$_midterm_b"}$_midterm_b
  _midterm_hc=$HISTCMD
  if [[ -n ${MSYSTEM-} && -n $_midterm_k ]]; then
    local dir
    dir=$(builtin pwd -W 2>/dev/null) || dir=
    builtin printf '\e]133;A;k=%s;cwd=%s\a' "$_midterm_k" "$dir"
  else
    builtin printf '\e]133;A\a'
  fi
}

# Tras cargar tu configuración (temas, bash-it, starship...), una sola vez.
_midterm_init() {
  local pc
  if (( BASH_VERSINFO[0] > 5 || (BASH_VERSINFO[0] == 5 && BASH_VERSINFO[1] >= 1) )); then
    # Desde 5.1, PROMPT_COMMAND puede ser una lista.
    PROMPT_COMMAND=(_midterm_precmd_first "${PROMPT_COMMAND[@]}" _midterm_precmd_last)
  else
    pc=${PROMPT_COMMAND-}
    PROMPT_COMMAND="_midterm_precmd_first${pc:+; $pc}; _midterm_precmd_last"
  fi
  PS0='${_midterm_v[_midterm_ran=1]-}$(_midterm_preexec)'"${PS0-}"
  builtin bind -x '"\e[7717~": _midterm_nohist_line' 2>/dev/null
}

_midterm_init

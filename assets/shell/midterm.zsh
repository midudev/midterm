# midterm — zsh integration.
# Marks the start of each prompt and the start/end of each command (OSC 133), enabling blocks:
# navigating between commands, copying their output, and seeing which ones failed.
# Loaded automatically. In another terminal it does nothing (only emits sequences that are ignored).

[[ -o interactive ]] || return 0
(( ${+_MIDTERM_LOADED} )) && return 0
typeset -g _MIDTERM_LOADED=1
typeset -gi _midterm_running=0
typeset -gi _midterm_nohist=0
# Key midterm uses to recognize commands from this shell (`133;C;k=…`): kept unexported so
# executed programs cannot see it.
typeset -g _midterm_k=${MIDTERM_KEY-}
builtin unset MIDTERM_KEY

# First in precmd: capture the exit code before other hooks overwrite it.
_midterm_precmd_first() {
  local ret=$?
  if (( _midterm_running )); then
    builtin printf '\e]133;D;%s\a' "$ret"
    _midterm_running=0
  fi
  _midterm_nohist=0
}

# The command midterm types when opening an agent from the home screen isn't yours: it arrives
# preceded by a private key sequence (CSI 7717 ~) that keeps it out of history, even without
# HIST_IGNORE_SPACE. As with that option, it stays available until the next command without saving.
_midterm_nohist_line() {
  _midterm_nohist=1
}

_midterm_addhistory() {
  (( ! _midterm_nohist ))
}

# Last in precmd: right before drawing the prompt.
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

# Built-in prompt (prompt = "midterm" in config.toml), independent of your config:
# a row of chips (directory and, inside a git repo, branch and changes) with just the cursor below.
# midterm draws each chip's background, border, and icon based on the OSC 7717 wrapping it;
# the two blank cells after a chip's first space are the icon slot. Chips sit directly adjacent
# with no space between them: midterm adds the gap when drawing them.
# A chip never splits: if it doesn't fit on the row it moves whole to the next (each chip row with
# a blank row beneath it), and if it doesn't fit even alone, it is omitted. The prompt prebuilds a
# version for every breakpoint width and picks on expansion, so resizing (which makes zsh re-expand
# it) reflows without running anything.
typeset -gi _midterm_prompt=${MIDTERM_PROMPT:-0}
builtin unset MIDTERM_PROMPT
typeset -ga _midterm_ps1
typeset -g _midterm_ps1_pick=1
typeset -gi _midterm_git=1
# Without Command Line Tools, /usr/bin/git would trigger the installer on every prompt.
if (( _midterm_prompt )) && [[ ${commands[git]} == /usr/bin/git ]] && ! /usr/bin/xcode-select -p &>/dev/null; then
  _midterm_git=0
fi

# At most one in-flight query per shell. Git writes a single line when done; ZLE keeps reading keys.
typeset -gA _midterm_git_cache
typeset -gi _midterm_git_fd=-1 _midterm_git_again=0
typeset -g _midterm_git_dir=

_midterm_git_query() {
  emulate -L zsh
  local out line head oid s key var
  local -i files=0 add=0 del=0 extended=0 n=0
  # Repo config is authored by whoever created the repo and can include commands that `git status`
  # and `git diff` run automatically. Same safeguards as `src/gitsafe.rs` in the app: no bare repos
  # unless requested, no network, and no repo-defined filters.
  local -a git_safe=(--no-optional-locks -c core.fsmonitor=false -c core.untrackedCache=false -c safe.bareRepository=explicit)
  local -a whole=(--no-ext-diff --no-textconv --ignore-submodules=dirty --submodule=short)
  local -aU own all
  local -x GIT_TERMINAL_PROMPT=0 GIT_NO_LAZY_FETCH=1 GIT_ALLOW_PROTOCOL=none
  out=$(command git $git_safe config --show-scope --name-only --get-regexp '^(filter|lfs\.extension)\.' 2>/dev/null)
  (( $? <= 1 )) || { print -r -- ''; return }
  for line in ${(f)out}; do
    key=${line#*$'\t'}
    # Anything not yours comes from the repo (local, worktree, and whatever they include).
    [[ $line == (global|system|command)$'\t'* ]] && var= || var=repo
    if [[ $key == filter.* ]]; then
      all+=("${key%.*}")
      [[ -n $var ]] && own+=("${key%.*}")
    elif [[ -n $var ]]; then
      extended=1  # Even your own Git LFS would run the repo's extension
    fi
  done
  (( extended )) && own=($all)
  if (( $#own )); then
    # Pass via environment: `-c` splits on the first `=`, and a filter name can be `a=b`.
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
    # Another command has run. Once the pending query finishes, a new one will start.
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

  # Keep the existing number of rows above the input, even if the new chips
  # don't fit. On the next prompt they can lay out across the full width again.
  local old=${_midterm_ps1[$((_midterm_ps1_pick))]}
  local breaks=${old//[^$'\n']/}
  # One leading newline plus two per chip row.
  _midterm_build_prompt $(( ($#breaks - 1) / 2 ))
  zle .reset-prompt
  zle -R
}

_midterm_build_prompt() {
  emulate -L zsh
  local o=$'%{\e]7717;chip=' c=$'\a%}' x=$'%{\e]7717;chip=\a%}'
  # Each chip and its screen width: its text plus one space of padding on each side, and two cells
  # for the icon if it has one.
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
    # No changes, no chip: "±0" says nothing. midterm draws the numbers in small text.
    if (( files )); then
      local d="%F{yellow}±${files}%f"
      t="±${files}"
      (( add )) && d+=" %F{green}+${add}%f" t+=" +${add}"
      (( del )) && d+=" %F{red}-${del}%f" t+=" -${del}"
      chips+=("${o}diff${c} ${d} ${x}")
      widths+=($(( ${(m)#t} + 2 )))
    fi
  fi
  # Project logo: a two-cell slot plus one cell of padding on each side.
  local tech
  _midterm_tech
  if [[ -n $tech ]]; then
    chips+=("${o}tech-${tech}${c}    ${x}")
    widths+=(4)
  fi
  # Layout only changes at widths that equal sums of chip widths: build one version per breakpoint
  # and let `_midterm_ps1_pick` (evaluated by PROMPT) choose the right one.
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

# Does `$d` (from the caller) contain any of these files?
_midterm_has() {
  local f
  for f; do [[ -e $d/$f ]] && return 0; done
  return 1
}

# Project logo, at most one (drawn by midterm, see `src/techs.rs`): rust, python, bun, ts, node,
# or js — whichever matches first in that order. Current directory takes priority; if it has no
# project, fall back to the repo root. Only checks files without spawning anything, so it fits in
# every prompt. Sets `tech` (in the caller), empty if no project is detected.
_midterm_tech() {
  emulate -L zsh
  setopt extended_glob
  tech=
  local root=$PWD
  while [[ $root != / && ! -e $root/.git ]]; do root=${root:h}; done
  # In HOME or root, outside a repo, there is no project.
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
  # For JS projects check both directories: in a monorepo the lockfile only lives at the root.
  local f p pkg=
  for d in $dirs; do
    _midterm_has bun.lock bun.lockb bunfig.toml && { tech=bun; return; }
  done
  for d in $dirs; do
    _midterm_has tsconfig.json && { tech=ts; return; }
    # Regular files (or symlinks to them) under 128 KB only: a pipe or symlink to /dev/tty would
    # hang the prompt forever on entering the directory.
    for p in $d/package.json(N-.L-131072); do
      [[ -r $p ]] && { IFS= read -rd '' f < $p; pkg+=$f; }
    done
  done
  # `"typescript":` in dependencies or devDependencies.
  [[ $pkg == *\"typescript\"[[:space:]]#:* ]] && { tech=ts; return; }
  for d in $dirs; do
    _midterm_has package-lock.json pnpm-lock.yaml yarn.lock .nvmrc .node-version && { tech=node; return; }
  done
}

# Lays out `chips` (with widths `widths`) into rows of `$1` columns and stores the prompt in REPLY.
# With `$2`, reserves exactly that many chip rows in the active prompt. A blank row on top
# separates blocks and another under each row supports the chips; they contain a space so they carry
# the block mark. On the top row of the screen midterm trims the leading blank row (see
# `trim_top_blank_rows`).
_midterm_layout_prompt() {
  local -i cols=$1 limit=${2:-0} rows=1 used=0 i
  local ps=
  for (( i = 1; i <= $#chips; i++ )); do
    (( widths[i] > cols )) && continue
    if (( used && used + widths[i] > cols )); then
      # The logo never starts a new row: if it doesn't fit next to the others, omit it.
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

# Command as-is for the mark: control characters (newlines, tabs) and `%` itself are percent-encoded
# as `%XX`. Replacing them with spaces would alter the command, and midterm offers it to re-run.
# Stores the result in REPLY.
_midterm_encode() {
  emulate -L zsh
  setopt extended_glob
  REPLY=${1//\%/%25}
  REPLY=${REPLY//(#m)[$'\0'-$'\x1f'$'\x7f']/%${(l:2::0:)$(( [##16] #MATCH ))}}
}

_midterm_preexec() {
  _midterm_running=1
  # With a leading space, midterm also omits it from the ↑ menu.
  local sp= REPLY
  (( _midterm_nohist )) && sp=' '
  _midterm_encode "$1"
  builtin printf '\e]133;C;k=%s;cmdline_url=%s\a' "$_midterm_k" "$sp$REPLY"
}

# On session restore, midterm asks to resume what was running in the pane (a Claude Code
# conversation): it is inserted at the first prompt and executed as if you had typed it.
typeset -g _midterm_run=$MIDTERM_RUN
builtin unset MIDTERM_RUN

# When line editing starts (prompt already drawn): user input begins here. Used by the ↑ menu
# to filter history by what you've typed so far.
_midterm_line_init() {
  builtin printf '\e]133;B\a'
  _midterm_sug_valid=0
  if [[ -n $_midterm_run ]]; then
    BUFFER=$_midterm_run
    _midterm_run=
    zle accept-line
  fi
}

# When the line finishes (↩), clear the suggestion so it doesn't stay painted on screen. ⌃C does
# not pass through here: midterm stops drawing anything left on a cancelled line (only active prompt).
_midterm_line_finish() {
  POSTDISPLAY=
  _midterm_sug_buf=
}

# Live highlighting while typing: the word in command position turns green if it exists (executable,
# alias, function, builtin, or reserved word). Steps aside if you use zsh-syntax-highlighting or
# fast-syntax-highlighting. Uses `memo=` from zsh 5.9 (macOS 13+).
typeset -gA _midterm_hl_cache
# Vivid green on dark backgrounds; on light themes, use the theme's green (already high contrast).
if [[ $MIDTERM_THEME == light ]]; then
  typeset -g _midterm_cmd_style='fg=green'
else
  typeset -g _midterm_cmd_style='fg=#3fe36a'
fi
builtin unset MIDTERM_THEME

# Is `$1` executable/callable? Cached until the next prompt.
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
        # If the token doesn't match the text (comments, etc.), stop: better uncolored than misaligned.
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
  # zle shifts and rewrites entries while editing: ours are identified by the memo tag.
  region_highlight=("${(@)region_highlight:#*memo=midterm*}" $hl)
}

# Autosuggestions while typing (like fish): behind the cursor, shows the most recent history entry
# starting with what you typed, semi-transparent. ⇥, →, or ⌘→ accepts the whole suggestion and ⌥→
# accepts word by word. If history has no match and the last word is the prefix of a single path,
# suggests the remainder (with `/` if it's a directory). After `cd`, only suggests directories that
# exist from here, and skips `cd` history entries to nonexistent ones. No subprocesses or subshells:
# a lookup in `$history` (in C) and at most one directory read, only when input changes. ⇥ only
# accepts while a suggestion is visible; otherwise it keeps its usual binding (zsh completion,
# fzf-tab…), and right after completing no suggestion is shown so a second ⇥ opens the menu.
# Steps aside when zsh-autosuggestions is loaded (and if you haven't changed its style, midterm
# renders its suggestions the same way).
typeset -gi _midterm_sug=${MIDTERM_AUTOSUGGEST:-0}
builtin unset MIDTERM_AUTOSUGGEST
# midterm renders this color as semi-transparent foreground text (`draw::GHOST`).
typeset -g _midterm_sug_style='fg=#7e7e7f'
typeset -g _midterm_sug_for= _midterm_sug_text= _midterm_sug_buf= _midterm_sug_tab=
typeset -gi _midterm_sug_valid=0 _midterm_sug_bound=0

# Remaining text to complete `$1`, stored in `REPLY` (and the full `BUFFER` in `_midterm_sug_buf`
# when it replaces the word instead of appending at the end).
_midterm_suggest() {
  emulate -L zsh
  setopt extendedglob
  REPLY=
  _midterm_sug_buf=
  (( $#1 <= 500 )) && [[ $1 == *[^[:space:]]* ]] || return 0
  local w=${1##*[[:space:]]}
  local prefix=${1:0:$#1-$#w}
  local before=${prefix%%[[:space:]]#}
  # After `cd` or `pushd`, only directories that exist from here: history doesn't apply.
  local cmd=${${before##*[\|\&\;\(\{]}##[[:space:]]#}
  if [[ $cmd == (cd|pushd)([[:space:]]##-[qsLP]##)# ]]; then
    _midterm_suggest_dir "$w" "$prefix"
    return 0
  fi
  # `$history` goes newest to oldest: pick the first entry that starts with the input, is longer,
  # and fits on one line. If it's a `cd` to a directory that doesn't exist here, try the next one.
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
  # Path: the last word, with no quotes, variables, globs, or flags. In command position only if it
  # contains `/`: bare commands come from history.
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

# After `cd`: the first directory (alphabetically) matching `$1`, with a trailing `/`. First tries
# prefix matches (exact, then case-insensitive) and falls back to substring matches; when the match
# isn't a pure suffix, shows ` → dir/` and replaces the word on accept. When there's nothing to
# narrow by (`cd `, `cd src/`), only suggests if there's a single entry. Like `cd`, also checks `$cdpath`.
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
  # Exact prefix: pure suffix suggestion.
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
  # Case-insensitive prefix or mid-name match: replaces the word on accept.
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

# Does history line `$1` lead to a directory that exists from here? Only checks a leading `cd` or
# `pushd`; anything unknowable without running it (variables, `~user`, `cd -`…) is allowed.
_midterm_cd_ok() {
  emulate -L zsh
  setopt extendedglob
  [[ $1 == [[:space:]]#(cd|pushd)([[:space:]]*|) ]] || return 0
  local -a t=(${(z)1})
  local i=2 d
  while [[ $t[i] == -[qsLP]## ]]; do (( i++ )); done
  local a=$t[i] ops='(;|&&|\|\||\||&)'
  [[ -z $a || $a == ${~ops} || $a == (-|[-+]<->) ]] && return 0
  [[ -n $t[i+1] && $t[i+1] != ${~ops} ]] && return 0   # `cd old new`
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

# Before redrawing the line: set or clear the suggestion, and bind ⇥ to accept only while visible.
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

# → and ⌘→ at end of line accept the full suggestion; elsewhere they move as usual.
_midterm_sug_full() {
  if (( $#POSTDISPLAY && CURSOR == $#BUFFER )); then
    _midterm_sug_accept
  else
    zle _midterm_orig_$WIDGET -- "$@"
  fi
}

# ⌥→ accepts word by word (whatever forward-word advances).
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

# After .zshrc finishes loading (themes, oh-my-zsh, p10k...), reorder hooks once.
_midterm_init() {
  precmd_functions=(_midterm_precmd_first ${precmd_functions:#_midterm_*} _midterm_precmd_last)
  preexec_functions=(_midterm_preexec ${preexec_functions:#_midterm_preexec})
  # Must be first: if another hook returned 2 (save in memory only), it would win.
  zshaddhistory_functions=(_midterm_addhistory ${zshaddhistory_functions:#_midterm_addhistory})
  zle -N _midterm_nohist_line
  local km
  for km in emacs viins vicmd; do
    builtin bindkey -M $km '\e[7717~' _midterm_nohist_line
  done
  if (( _midterm_prompt )); then
    zle -N _midterm_git_ready
    setopt prompt_subst prompt_percent
    # starship is no longer drawing anything: its hooks would only waste time.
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

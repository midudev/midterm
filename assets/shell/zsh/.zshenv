# midterm: this .zshenv only exists to load shell integration and hand control back
# to your normal configuration. Restores ZDOTDIR and sources your own .zshenv.
if [[ -n "${MIDTERM_ORIG_ZDOTDIR+X}" ]]; then
  builtin export ZDOTDIR="$MIDTERM_ORIG_ZDOTDIR"
  builtin unset MIDTERM_ORIG_ZDOTDIR
else
  builtin unset ZDOTDIR
fi

{
  [[ -r "${ZDOTDIR:-$HOME}/.zshenv" ]] && builtin source "${ZDOTDIR:-$HOME}/.zshenv"
} always {
  if [[ -o interactive && -n "$MIDTERM_SHELL_INTEGRATION" && -r "$MIDTERM_SHELL_INTEGRATION" ]]; then
    builtin source "$MIDTERM_SHELL_INTEGRATION"
  fi
  builtin unset MIDTERM_SHELL_INTEGRATION
}

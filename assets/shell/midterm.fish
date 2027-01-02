# midterm — fish integration.
# Marks each prompt and the start/end of each command (OSC 133), like `midterm.zsh`. midterm loads it
# without touching your config.fish; in another terminal the marks are ignored.
if status is-interactive; and not set -q __midterm_loaded
    set -g __midterm_loaded 1
    # Kept unexported so executed programs cannot see it (see `midterm.zsh`).
    set -g __midterm_k "$MIDTERM_KEY"
    set -e MIDTERM_KEY
    # The manual used to suggest a snippet for config.fish: it has already taken the key, and would
    # send every mark twice.
    if functions -q __mt_pre
        set __midterm_k "$__mt_k"
        functions -e __mt_prompt __mt_pre __mt_post
        set -e __mt_k
    end
    set -g __midterm_run "$MIDTERM_RUN"
    set -e MIDTERM_RUN

    # Since fish 4 the shell sends the marks itself, all but the key that proves a command is its own.
    if not status test-feature mark-prompt 2>/dev/null
        function __midterm_prompt --on-event fish_prompt
            printf '\e]133;A\a'
        end

        function __midterm_postexec --on-event fish_postexec
            printf '\e]133;D;%s\a' $status
        end
    end

    function __midterm_preexec --on-event fish_preexec
        printf '\e]133;C;k=%s;cmdline_url=%s\a' "$__midterm_k" (string escape --style=url -- "$argv")
    end

    # On session restore, midterm asks to resume what was running in the pane: it runs at the first
    # prompt as if you had typed it.
    if test -n "$__midterm_run"
        function __midterm_resume --on-event fish_prompt
            functions -e __midterm_resume
            set -l cmd "$__midterm_run"
            set -e __midterm_run
            if functions -q __midterm_prompt
                # Before fish 4 the command line cannot be used this early.
                __midterm_preexec "$cmd"
                eval "$cmd"
                __midterm_postexec
                __midterm_prompt
            else
                commandline -r -- "$cmd"
                commandline -f execute
            end
        end
    end
end

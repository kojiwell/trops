# Works in zsh and bash. TROPS_SID is set while the older trops is active.
if [ -n "${TROPS_SID-}" ]; then
    printf '%s\n' "trops: the older trops is active in this shell, so the new one was not loaded. Run offtrops, then open a new shell." >&2
else

__trops_program=@TROPS@

function trops {
    # Some tools, such as AI agents, copy the functions of a shell into their
    # own shells, but not the variables. The program alone is enough there.
    if [ -z "${__trops_program-}" ]; then
        command trops "$@"
        return
    fi
    case "${1-}" in
        on) shift; __trops_on "$@" ;;
        off) shift; __trops_off "$@" ;;
        # TROPS_SESSION alone does not tell, because a shell inside this one
        # has it too and does not record.
        status) shift; "$__trops_program" status ${__trops_session:+--on} "$@" ;;
        capture)
            case "${2-}" in
                --last) TROPS_PROMPT_LINES=$(__trops_prompt_lines) "$__trops_program" "$@" ;;
                *) "$__trops_program" "$@" ;;
            esac
            ;;
        *) "$__trops_program" "$@" ;;
    esac
}

function ontrops { trops on "$@"; }
function offtrops { trops off "$@"; }

function __trops_on {
    case "${1-}" in
        -h|--help) "$__trops_program" on --help; return ;;
    esac
    if [ -n "${TROPS_SID-}" ]; then
        printf '%s\n' "trops: the older trops is active in this shell. Stop it first with offtrops." >&2
        return 1
    fi
    if [ -n "${__trops_session-}" ]; then
        printf '%s\n' "trops: already on, session $__trops_session. Run trops off first to start another one." >&2
        return 1
    fi
    __trops_hooks_on || return
    local id
    if ! id=$("$__trops_program" on --print-session "$@"); then
        __trops_hooks_off
        return 1
    fi
    # Not exported, because a shell started from here does not record by itself.
    __trops_session=$id
    export TROPS_SESSION=$id
    # A person works here, even if this shell comes from an AI tool, for example
    # through tmux. An AI that is started from here has another ID. It also stays
    # after trops off, because the shell does not become that of the AI then.
    if [ -n "${CLAUDE_CODE_SESSION_ID-}" ]; then
        export TROPS_NOT_FROM=$CLAUDE_CODE_SESSION_ID
    fi
    printf '%s\n' "trops is on. Session: $id"
}

function __trops_off {
    if [ "$#" -gt 0 ]; then
        "$__trops_program" off "$@"
        return
    fi
    if [ -z "${__trops_session-}" ]; then
        printf '%s\n' "trops: not on in this shell." >&2
        return 1
    fi
    __trops_hooks_off
    printf '%s\n' "trops is off. Session: $__trops_session"
    unset __trops_session __trops_warned __trops_is_known TROPS_SESSION
}

# Keeps the files that a line names, as they are before it runs. A failure is
# reported after the command, by __trops_record.
function __trops_before {
    # The same rule is in src/command_line.rs.
    case "$1" in
        *[[:space:]\>]*|fg|%*) ;;
        # The first call also tells trops that this shell records its lines.
        # `trops capture` asks for that, and it may be in a script.
        *) [ -z "${__trops_is_known-}" ] || return ;;
    esac
    printf '%s' "$1" | "$__trops_program" before-shell \
        --session "$__trops_session" --cwd "$2" --shell "$$" >/dev/null 2>&1
}

# Records one command: line, directory, exit code and milliseconds.
function __trops_record {
    local message
    # The line goes through a pipe, so that it does not show up in the list of
    # running programs.
    message=$(printf '%s' "$1" | "$__trops_program" record-shell \
        --session "$__trops_session" --cwd "$2" --exit "$3" --ms "$4" --ended "$5" 2>&1) && return
    # Once is enough. The shell must stay usable without trops.
    if [ -z "${__trops_warned-}" ]; then
        __trops_warned=1
        printf '%s\n' "trops: this command was not fully recorded, and later ones may be missing too: $message" >&2
    fi
}
@HOOKS@
fi

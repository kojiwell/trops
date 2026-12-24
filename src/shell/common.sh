# Works in zsh and bash. TROPS_SID is set while the older trops is active.
if [ -n "${TROPS_SID-}" ]; then
    printf '%s\n' "trops: the older trops is active in this shell, so the new one was not loaded. Run offtrops, then open a new shell." >&2
else

__trops_program=@TROPS@

function trops {
    case "${1-}" in
        on) shift; __trops_on "$@" ;;
        off) shift; __trops_off "$@" ;;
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
    local id
    id=$("$__trops_program" on --print-session "$@") || return
    # Not exported, because a shell started from here does not record by itself.
    __trops_session=$id
    export TROPS_SESSION=$id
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
    printf '%s\n' "trops is off. Session: $__trops_session"
    unset __trops_session TROPS_SESSION
}

fi

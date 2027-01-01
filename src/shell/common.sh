# Works in zsh and bash. TROPS_SID is set while the older trops is active.
if [ -n "${TROPS_SID-}" ]; then
    printf '%s\n' "trops: the older trops is active in this shell, so the new one was not loaded. Run offtrops, then open a new shell." >&2
else

__trops_program=@TROPS@
# Tells trops if this shell is from before an update.
__trops_setup=@SETUP@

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
        status) shift; TROPS_SHELL_SETUP=$__trops_setup "$__trops_program" status ${__trops_session:+--on} "$@" ;;
        capture)
            case "${2-}" in
                --last) TROPS_PROMPT_LINES=$(__trops_prompt_lines) "$__trops_program" "$@" ;;
                *) "$__trops_program" "$@" ;;
            esac
            ;;
        tag)
            # For a login with SSH that comes later in the same line.
            "$__trops_program" "$@" && __trops_pass_on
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
        # `trops on` in the startup file of the shell, after a login with SSH
        # has turned it on.
        if [ -n "${__trops_after_ssh-}" ] && [ "$#" = 0 ] &&
            [ -z "${__trops_is_known-}" ] && [ "${__trops_count:-0}" = 0 ]; then
            return 0
        fi
        printf '%s\n' "trops: already on, session $__trops_session. Run trops off first to start another one." >&2
        return 1
    fi
    local tags
    __trops_start "$@" || return
    printf '%s\n' "trops is on. Session: $__trops_session"
}

# Starts a session with these options, and records from now on. The caller has
# the variable `tags`, which gets the tags of the session.
function __trops_start {
    __trops_hooks_on || return
    local answer
    if ! answer=$(TROPS_SHELL_SETUP=$__trops_setup "$__trops_program" on --print-session --for-shell "$@"); then
        __trops_hooks_off
        return 1
    fi
    local id=${answer%%$'\n'*}
    answer=${answer#*$'\n'}
    tags=${answer%%$'\n'*}
    __trops_tags_file=${answer#*$'\n'}
    # Nothing is passed on if the SSH configuration of the user does not say so.
    # A value from the login before must not stay either.
    if [ "$__trops_tags_file" = - ]; then
        __trops_tags_file=
        unset LC_TROPS
    fi
    # Not exported, because a shell started from here does not record by itself.
    __trops_session=$id
    export TROPS_SESSION=$id
    # A person works here, even if this shell comes from an AI tool, for example
    # through tmux. An AI that is started from here has another ID. It also stays
    # after trops off, because the shell does not become that of the AI then.
    local not_from=
    [ -z "${CLAUDE_CODE_SESSION_ID-}" ] || not_from=$CLAUDE_CODE_SESSION_ID
    [ -z "${ANTIGRAVITY_CONVERSATION_ID-}" ] || not_from="${not_from:+$not_from,}$ANTIGRAVITY_CONVERSATION_ID"
    [ -z "$not_from" ] || export TROPS_NOT_FROM=$not_from
    __trops_pass_on
}

# Sets LC_TROPS to the session and its tags as they are now, if the user has set
# up SSH to pass it on. trops on the other host reads it. The format is in
# src/passed_on.rs.
#
# This runs before each command, because the tags can also be changed from
# elsewhere. So it must not start a program.
function __trops_pass_on {
    [ -n "${__trops_tags_file-}" ] || return 0
    local tags=
    # The file has no line break at its end, so `read` reports a failure.
    [ ! -r "$__trops_tags_file" ] || IFS= read -r tags <"$__trops_tags_file" || :
    # Bash needs the space as a separator.
    case "$tags" in
        ''|*[[:space:]]*) tags='[]' ;;
    esac
    export LC_TROPS="$__trops_session:$tags"
}

# Whether this is the shell of a login with SSH, and not one below it.
function __trops_is_login {
    # A shell below one that records has the value from there, and it also has
    # TROPS_SESSION. SSH does not pass that on, but sudo removes it.
    [ -z "${TROPS_SESSION-}${SUDO_USER-}${CLAUDE_CODE_SESSION_ID-}${ANTIGRAVITY_CONVERSATION_ID-}" ] || return
    # `-c` is for programs that only want to know the environment.
    [ -z "${BASH_EXECUTION_STRING-}${ZSH_EXECUTION_STRING-}" ] || return
    # In tmux and the like, the terminal is not the one of the login.
    [ -n "${SSH_TTY-}" ] && [ "$(command tty 2>/dev/null)" = "$SSH_TTY" ]
}

# Turns trops on after a login with SSH that has passed something on. The value
# is used only once, and a shell that does not record passes nothing on.
function __trops_after_login {
    # The startup file was read again. The value is from this shell.
    [ -z "${__trops_session-}" ] || return 0
    local tags
    if ! __trops_is_login || ! __trops_start --after-ssh; then
        unset LC_TROPS
        return 0
    fi
    __trops_after_ssh=1
    printf '%s\n' "trops is on after this login with SSH. Session: $__trops_session, ${tags:+tags: }${tags:-no tags}"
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
    unset __trops_session __trops_warned __trops_is_known \
        __trops_tags_file __trops_after_ssh TROPS_SESSION LC_TROPS
}

# Keeps what trops compares after the line has run: the files that it names, and
# those that were recorded before. A failure is reported after the command, by
# __trops_record.
function __trops_before {
    # These change nothing. The names are from src/command_line.rs.
    case "$1" in
        ''|@HARMLESS@)
            # The first call also tells trops that this shell records its lines.
            # `trops capture` asks for that, and it may be in a script.
            [ -z "${__trops_is_known-}" ] || return ;;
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
        --session "$__trops_session" --cwd "$2" --exit "$3" --ms "$4" --ended "$5" 2>&1) && {
        # Something to know about, although all was recorded.
        [ -z "$message" ] || printf '%s\n' "$message" >&2
        return 0
    }
    # Once is enough. The shell must stay usable without trops.
    if [ -z "${__trops_warned-}" ]; then
        __trops_warned=1
        printf '%s\n' "trops: this command was not fully recorded, and later ones may be missing too: $message" >&2
    fi
}
@HOOKS@

if [ -n "${LC_TROPS-}" ]; then
    case $- in
        *i*) __trops_after_login ;;
    esac
fi
fi


# Bash expands PS0 when a line starts to run, but not for an empty line. This
# text looks at the files of the line, sets a variable, and shows nothing.
if [ -n "${EPOCHREALTIME-}" ]; then
    __trops_ps0='${__trops_empty:$((__trops_started=${EPOCHREALTIME//[!0-9]/},0)):0}'
else
    __trops_ps0='${__trops_empty:$((__trops_started=SECONDS*1000000+1,0)):0}'
fi
__trops_ps0='$(__trops_ps0_before)'$__trops_ps0

function __trops_hooks_on {
    if ((BASH_VERSINFO[0] * 100 + BASH_VERSINFO[1] < 404)); then
        printf '%s\n' "trops: bash 4.4 or later is needed, and this is $BASH_VERSION." >&2
        return 1
    fi
    if ! shopt -qo history; then
        printf '%s\n' "trops: the history of this shell is off, and trops reads the commands from it. Run: set -o history" >&2
        return 1
    fi
    __trops_empty=
    __trops_started=
    __trops_cwd=$PWD
    __trops_read_history
    # Bash does not say whether a line was left out of the history because it
    # was repeated or because it started with a space. So trops removes
    # repeated lines itself while it is on.
    __trops_histcontrol=${HISTCONTROL-}
    __trops_drop_repeated=
    case ":$__trops_histcontrol:" in
        *:ignoredups:*|*:ignoreboth:*)
            __trops_drop_repeated=1
            HISTCONTROL=":$HISTCONTROL:"
            HISTCONTROL=${HISTCONTROL//:ignoreboth:/:ignorespace:}
            HISTCONTROL=${HISTCONTROL//:ignoredups:/:}
            __trops_histcontrol_on=$HISTCONTROL
            ;;
    esac
    PS0=$__trops_ps0${PS0-}
    PROMPT_COMMAND=__trops_prompt${PROMPT_COMMAND:+$'\n'$PROMPT_COMMAND}
}

function __trops_hooks_off {
    PS0=${PS0//"$__trops_ps0"/}
    PROMPT_COMMAND=${PROMPT_COMMAND//__trops_prompt$'\n'/}
    PROMPT_COMMAND=${PROMPT_COMMAND//__trops_prompt/}
    if [ -n "$__trops_drop_repeated" ] && [ "${HISTCONTROL-}" = "$__trops_histcontrol_on" ]; then
        HISTCONTROL=$__trops_histcontrol
    fi
    unset __trops_started __trops_cwd __trops_number __trops_line \
        __trops_histcontrol __trops_histcontrol_on __trops_drop_repeated
}

# Sets the number and the text of the newest line in the history.
function __trops_read_history {
    local entry
    entry=$(HISTTIMEFORMAT= builtin history 1)
    entry=${entry#"${entry%%[! ]*}"}
    __trops_number=${entry%%[!0-9]*}
    entry=${entry#"$__trops_number"}
    # A space, or a star for a changed line, and then one more space.
    __trops_line=${entry#??}
}

# The height of the prompt, to find where the output before it ends.
function __trops_prompt_lines {
    printf '%s\n' "${PS1@P}" | wc -l
}

# Runs in a shell of its own, so it cannot change any variable here.
function __trops_ps0_before {
    local old_number=$__trops_number old_line=$__trops_line
    __trops_read_history
    if [ "$__trops_number" = "$old_number" ] && [ "$__trops_line" = "$old_line" ]; then
        case ":${HISTCONTROL-}:" in
            *:erasedups:*) ;;
            # Kept out of the history, so it will not be recorded.
            *) return ;;
        esac
    fi
    __trops_before "$__trops_line" "$PWD"
}

function __trops_prompt {
    local code=$? started=${__trops_started-} cwd=$__trops_cwd
    __trops_started=
    __trops_cwd=$PWD
    [ -n "$started" ] || return "$code"

    local now=${EPOCHREALTIME-}
    now=${now//[!0-9]/}
    now=${now:-$((SECONDS * 1000000 + 1))}
    local old_number=$__trops_number old_line=$__trops_line
    __trops_read_history
    if [ "$__trops_number" = "$old_number" ] && [ "$__trops_line" = "$old_line" ]; then
        # With `erasedups`, a repeated line takes the place of the old one.
        # Otherwise the line was kept out of the history, so it is not
        # recorded either.
        case ":${HISTCONTROL-}:" in
            *:erasedups:*) ;;
            *) return "$code" ;;
        esac
    elif [ -n "$__trops_drop_repeated" ] && [ "$__trops_line" = "$old_line" ]; then
        builtin history -d "$__trops_number"
        __trops_number=$old_number
    fi
    __trops_record "$__trops_line" "$cwd" "$code" "$(((now - started) / 1000))"
    return "$code"
}

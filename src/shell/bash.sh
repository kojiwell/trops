# Bash asks PROMPT_COMMAND only before it shows a prompt. If several lines are
# pasted at once, it runs all of them before that. But it expands PS0 before
# each command. So a command is recorded either when the next one starts, or at
# the prompt.
#
# This text shows nothing. It keeps the exit code of the command before, calls
# __trops_ps0_step in a shell of its own, keeps what that prints, and starts the
# clock. Only an expansion can set a variable here: numbers in $((...)), and
# text with := in an element that is not set yet. To hide that text, it stands
# in a pattern that removes the one character of __trops_mark.
#
# LC_TROPS is also set there, if SSH passes it on. __trops_prompt has exported it
# without a value.
if [ -n "${EPOCHREALTIME-}" ]; then
    __trops_ps0='${EPOCHREALTIME//[^0-9]/}'
else
    # In whole seconds, but since 1970 like the other one.
    printf -v __trops_clock '%(%s)T' -1
    __trops_clock=$((__trops_clock - SECONDS))
    __trops_ps0='(SECONDS+__trops_clock)*1000000'
fi
__trops_ps0='${__trops_empty:$((__trops_code=$?,__trops_ended='$__trops_ps0',0)):0}${__trops_mark#[^"${__trops_steps[__trops_count+1]:=$(__trops_ps0_step)}${__trops_tags_file:+${LC_TROPS:=${__trops_steps[__trops_count+1]%% *}}}"]}${__trops_empty:$((__trops_count+=1,__trops_started='$__trops_ps0',0)):0}'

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
    __trops_mark=$'\001'
    __trops_steps=()
    __trops_count=0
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
    unset __trops_steps __trops_count __trops_code __trops_started __trops_ended \
        __trops_number __trops_line __trops_mark __trops_histcontrol \
        __trops_histcontrol_on __trops_drop_repeated
}

# Sets the number and the text of the newest line in the history, or of the one
# that is $1 lines before it.
function __trops_read_history {
    local entry later
    entry=$(HISTTIMEFORMAT= builtin history "$((${1:-0} + 1))")
    if ((${1:-0} > 0)); then
        later=$(HISTTIMEFORMAT= builtin history "$1")
        entry=${entry%$'\n'"$later"}
    fi
    entry=${entry#"${entry%%[^ ]*}"}
    __trops_number=${entry%%[^0-9]*}
    entry=${entry#"$__trops_number"}
    # A space, or a star for a changed line, and then one more space.
    __trops_line=${entry#??}
}

# The height of the prompt, to find where the output before it ends.
function __trops_prompt_lines {
    printf '%s\n' "${PS1@P}" | wc -l
}

# Called before each command, in a shell of its own, so it cannot change any
# variable here. Prints what __trops_read_step needs.
function __trops_ps0_step {
    local cwd=$PWD is_hidden=
    if ((__trops_count > 0)); then
        __trops_read_step "$__trops_count"
        __trops_record_step "$__trops_code" 1
    fi
    local old_number=$__trops_number old_line=$__trops_line
    __trops_read_history
    if [ "$__trops_number" = "$old_number" ] && [ "$__trops_line" = "$old_line" ]; then
        # With `erasedups`, a repeated line takes the place of the old one.
        # Otherwise the line was kept out of the history, so it is not
        # recorded either.
        case ":${HISTCONTROL-}:" in
            *:erasedups:*) ;;
            *) is_hidden=1 ;;
        esac
    fi
    local visible_line=$__trops_line
    [ -z "$is_hidden" ] || visible_line=
    __trops_before "$visible_line" "$cwd"
    __trops_pass_on
    printf '%s' "${LC_TROPS-} $is_hidden:${__trops_warned-}:$__trops_number:${#cwd}:$cwd$__trops_line"
}

# Sets what was known before command $1 of this prompt.
function __trops_read_step {
    local step=${__trops_steps[$1]#* }
    __trops_hidden=${step%%:*} step=${step#*:}
    __trops_warned=${step%%:*} step=${step#*:}
    __trops_number=${step%%:*} step=${step#*:}
    local -i length=${step%%:*}
    step=${step#*:}
    __trops_cwd=${step:0:length}
    __trops_line=${step:length}
}

# Records the command that __trops_read_step has read. $1 is its exit code, and
# $2 is 1 if the next command is in the history already.
function __trops_record_step {
    [ -z "$__trops_hidden" ] || return 0
    __trops_record "$__trops_line" "$__trops_cwd" "$1" "$(((__trops_ended - __trops_started) / 1000))" "$__trops_ended"
    if [ "$1" = 2 ] && __trops_is_error_next "$2"; then
        printf '%s\n' "trops: the exit code of this command is not known, because a syntax error came after it. 2 was recorded: $__trops_line" >&2
    fi
}

# Whether Bash refused a line after this command. Such a line is in the history
# but did not run, and the exit code is that of the error.
function __trops_is_error_next {
    local __trops_line=$__trops_line number=$__trops_number __trops_number
    local -i back=$1
    while __trops_read_history "$back"; ((__trops_number > number)); do
        case "$__trops_line" in
            '#'*) back+=1 ;;
            *) return 0 ;;
        esac
    done
    return 1
}

# Removes lines from the history that repeat the one before, as `ignoredups`
# would have done. Belongs to __trops_prompt, and uses its variables.
function __trops_forget_repeated {
    local -i step
    local __trops_warned=
    for ((step = count; step > 0; step--)); do
        local hidden=$__trops_hidden
        number=$__trops_number line=$__trops_line
        if ((step > 1)); then
            __trops_read_step "$((step - 1))"
        else
            __trops_number=$first_number __trops_line=$first_line
        fi
        [ -z "$hidden" ] && [ "$line" = "$__trops_line" ] && [ "$number" != "$__trops_number" ] && ((number <= last_number)) || continue
        local old_number=$__trops_number
        # The command may have changed the history.
        __trops_read_history "$((last_number - number))"
        if [ "$__trops_number" = "$number" ] && [ "$__trops_line" = "$line" ]; then
            builtin history -d "$number"
            last_number=$((last_number - 1))
        fi
        __trops_number=$old_number
    done
}

function __trops_prompt {
    local code=$? count=${__trops_count:-0}
    # The next command gets the value that is right then.
    [ -z "${__trops_tags_file-}" ] || export LC_TROPS=
    if ((count == 0)); then
        __trops_steps=()
        return "$code"
    fi
    local now=${EPOCHREALTIME-}
    now=${now//[^0-9]/}
    __trops_ended=${now:-$(((SECONDS + __trops_clock) * 1000000))}
    local first_number=$__trops_number first_line=$__trops_line
    local __trops_hidden __trops_cwd
    __trops_read_step "$count"
    local number=$__trops_number line=$__trops_line
    __trops_read_history
    local last_number=$__trops_number last_line=$__trops_line
    # `fc` puts what it ran in its own place.
    if [ "$last_number" != "$number" ]; then
        case "$line" in
            fc|fc[[:space:]]*) ;;
            *) __trops_number=$number __trops_line=$line ;;
        esac
    fi
    __trops_record_step "$code" 0
    # __trops_ps0_step cannot keep this, because it has a shell of its own.
    __trops_is_known=1

    [ -z "$__trops_drop_repeated" ] || __trops_forget_repeated
    __trops_number=$last_number __trops_line=$last_line
    __trops_steps=()
    __trops_count=0
    return "$code"
}


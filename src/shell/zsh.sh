
zmodload zsh/datetime

function __trops_hooks_on {
    __trops_line=
    preexec_functions=(__trops_preexec ${preexec_functions:#__trops_preexec})
    precmd_functions=(__trops_precmd ${precmd_functions:#__trops_precmd})
}

function __trops_hooks_off {
    preexec_functions=(${preexec_functions:#__trops_preexec})
    precmd_functions=(${precmd_functions:#__trops_precmd})
    unset __trops_line __trops_cwd __trops_started
}

# The height of the prompt, to find where the output before it ends.
function __trops_prompt_lines {
    print -rP -- "$PS1" | wc -l
}

function __trops_preexec {
    __trops_pass_on
    # What the shell keeps out of its history is not recorded either.
    if [[ -o hist_ignore_space && $1 == ' '* ]]; then
        __trops_line=
        __trops_before "" "$PWD"
        __trops_is_known=1
        return
    fi
    # The line as typed. It is empty if the history is turned off.
    __trops_line=${1:-$3}
    __trops_cwd=$PWD
    __trops_before "$__trops_line" "$PWD"
    __trops_is_known=1
    __trops_started=$EPOCHREALTIME
}

function __trops_precmd {
    local code=$?
    emulate -L zsh
    [[ -n $__trops_line ]] || return $code
    local line=$__trops_line
    local -F now=$EPOCHREALTIME
    local -i ms=$(( (now - __trops_started) * 1000 )) ended=$(( now * 1000000 ))
    __trops_line=
    __trops_record "$line" "$__trops_cwd" "$code" "$ms" "$ended"
    return $code
}

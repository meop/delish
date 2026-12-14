# OSC 133: A and B around the prompt, C as a command starts, D with its exit code before the next prompt. The prompt
# hook moves itself last at the first prompt, so it wraps PS1 as the user's .zshrc and theme left it
builtin typeset -gi _delish_ran=0

_delish_precmd() {
    builtin local -i code=$?
    if (( _delish_ran )); then
        builtin printf '\e]133;D;%d\a' $code
        _delish_ran=0
    fi
    [[ $PS1 == *'133;A'* ]] || PS1=$'%{\e]133;A\a%}'"$PS1"$'%{\e]133;B\a%}'
}

_delish_preexec() {
    builtin printf '\e]133;C\a'
    _delish_ran=1
}

_delish_first() {
    precmd_functions=(${precmd_functions:#_delish_first} _delish_precmd)
    preexec_functions=(${preexec_functions:#_delish_preexec} _delish_preexec)
    _delish_precmd
}

builtin typeset -ga precmd_functions preexec_functions
precmd_functions+=(_delish_first)

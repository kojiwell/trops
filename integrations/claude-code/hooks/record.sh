#!/bin/sh
# Passes what Claude Code reports on to trops.
#
# It always ends with 0. Claude Code would not run a command if the hook before
# it ended with 2, which also happens when trops is too old for `trops hook`.

# The version of this plugin, as in plugin.json, and the oldest trops that fits.
# An earlier trops ignores these variables, but would refuse an option.
export TROPS_PLUGIN_VERSION=0.4.2
export TROPS_PLUGIN_NEEDS=1.0.0-alpha.7

say() {
    echo "{\"systemMessage\":\"$1\"}"
}

if ! command -v trops >/dev/null 2>&1; then
    [ "$1" != start ] || say "trops is not installed or not in PATH, so this session is not recorded."
elif [ "$1" != start ]; then
    trops hook claude-code 2>/dev/null
elif ! message=$(trops hook claude-code 2>/dev/null); then
    say "This trops cannot work with its plugin for Claude Code, so this session is not recorded. To update trops, see https://github.com/kojiwell/trops#updating"
elif [ -n "$message" ]; then
    printf '%s\n' "$message"
else
    # A later trops compares the versions itself.
    case $(trops --version 2>/dev/null) in
        "trops 1.0.0-alpha."[1-6])
            say "This trops is older than its plugin for Claude Code needs ($TROPS_PLUGIN_NEEDS or later). To update trops, see https://github.com/kojiwell/trops#updating" ;;
    esac
fi
exit 0

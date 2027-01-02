#!/bin/sh
# Passes what Antigravity reports on to trops.
#
# It always ends with 0 and prints valid JSON for the hook event so that a
# missing or older trops never blocks Antigravity.

# The version of this plugin, as in plugin.json, and the oldest trops that fits.
# An earlier trops ignores these variables, but would refuse an option.
export TROPS_PLUGIN_VERSION=0.1.1
export TROPS_PLUGIN_NEEDS=1.0.0-alpha.21

say() {
    printf '{"injectSteps":[{"systemMessage":{"systemMessage":"%s"}}]}\n' "$1"
}

pass() {
    if [ "$1" = pre ]; then
        printf '{"decision":"allow"}\n'
    else
        printf '{}\n'
    fi
}

if ! command -v trops >/dev/null 2>&1; then
    if [ "$1" = start ]; then
        say "trops is not installed or not in PATH, so this session is not recorded."
    else
        pass "$1"
    fi
elif ! message=$(trops hook antigravity 2>/dev/null); then
    if [ "$1" = start ]; then
        say "This trops cannot work with its plugin for Antigravity, so this session is not recorded. To update trops, see https://github.com/kojiwell/trops#updating"
    else
        pass "$1"
    fi
elif [ -n "$message" ]; then
    printf '%s\n' "$message"
else
    pass "$1"
fi
exit 0

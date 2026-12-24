#!/bin/sh
# Passes what Claude Code reports on to trops.
#
# It always ends with 0. Claude Code would not run a command if the hook before
# it ended with 2, which also happens when trops is too old for `trops hook`.

if command -v trops >/dev/null 2>&1; then
    trops hook claude-code 2>/dev/null
elif [ "$1" = start ]; then
    echo '{"systemMessage":"trops is not installed or not in PATH, so this session is not recorded."}'
fi
exit 0

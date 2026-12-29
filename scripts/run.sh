#!/bin/bash
# Run just this workspace's three release processes. No installation or login item.
set -eu
cd "$(dirname "$0")/.."
children=()
finish() {
    trap - EXIT HUP INT TERM
    for pid in "${children[@]}"; do
        kill -TERM "$pid" 2>/dev/null || true
    done
    for pid in "${children[@]}"; do
        wait "$pid" 2>/dev/null || true
    done
}
trap finish EXIT
trap 'exit 0' HUP INT TERM
target/release/command-server "$@" &
server=$!
children+=("$server")
sleep 0.25
kill -0 "$server" 2>/dev/null || exit 1
target/release/space-label &
label=$!
children+=("$label")
target/release/desktop-command &
palette=$!
children+=("$palette")
echo "Desktop Command is running. Summon with ${DESKTOP_COMMAND_HOTKEY:-Control+Option+Space}. Press Ctrl-C here to stop."
# The switcher owns the session. Waiting on it keeps the launcher asleep
# until the user quits, without creating a repeating timer or helper process.
wait "$palette"

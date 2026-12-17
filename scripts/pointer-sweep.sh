#!/bin/bash
# Launches the built app in several states and sweeps the pointer over it.
# Fails when the app dies or leaves a crash report.
set -uo pipefail
cd "$(dirname "$0")/.."

binary=dist/Airglide.app/Contents/MacOS/Airglide
out=${1:-dist/pointer-sweep}
reports=~/Library/Logs/DiagnosticReports
mkdir -p "$out" "$reports"
marker=$(mktemp)
status=0

swiftc -O -o "$out/sweep" scripts/pointer-sweep.swift || exit 1
# "exec" starts the binary from this shell; "open" starts the app through Launch Services,
# as a double click in the Finder does, with its own privacy permissions.
via=exec

run() {
    local name=$1 finished=$2 mode=$3
    shift 3
    echo "::group::Pointer sweep: $name"
    defaults write io.github.castor639.airglide finishedAccessSetup -bool "$finished"
    # Every scenario starts with desktop actions reviewed, whatever a click in the one before changed.
    defaults delete io.github.castor639.airglide automaticDesktopActions 2>/dev/null
    if [ "${auto:-false}" = true ]; then
        defaults write io.github.castor639.airglide automaticDesktopActions -bool true
    fi
    mkdir -p "$out/$name"
    local pid=
    if [ "$via" = open ]; then
        open -n -F --stdout "$out/$name/app.log" --stderr "$out/$name/app-errors.log" dist/Airglide.app --args "$@" \
            || open -n -F dist/Airglide.app --args "$@"
        for _ in 1 2 3 4 5 6 7 8 9 10; do
            pid=$(pgrep -nx Airglide) && break
            sleep 0.5
        done
        if [ -z "$pid" ]; then
            echo "The app did not start through Launch Services."
            status=1
            echo "::endgroup::"
            return
        fi
    else
        "$binary" "$@" > "$out/$name/app.log" 2>&1 &
        pid=$!
    fi
    sleep 4
    if ! kill -0 "$pid" 2>/dev/null; then
        echo "The app did not stay up after launch."
        status=1
    else
        "$out/sweep" "$pid" "$out/$name" "$mode" || status=1
    fi
    if kill -0 "$pid" 2>/dev/null; then
        kill "$pid"
        wait "$pid" 2>/dev/null
    else
        wait "$pid"
        echo "The app exited with status $?."
        status=1
    fi
    echo "--- app output"
    tail -n 60 "$out/$name/app.log"
    [ -f "$out/$name/app-errors.log" ] && tail -n 60 "$out/$name/app-errors.log"
    echo "::endgroup::"
}

run overlay true idle
run preview true idle --demo
# The first-run window: where it opens, whether it has the keyboard, and whether one click acts.
run first-launch false setup --window-report
via=open
run first-launch-opened false setup-only --window-report
via=exec
# The first-run checks put Calculator in front with its window minimised.
pkill -x Calculator 2>/dev/null
# Typed requests that open apps again in one session, desktop actions run without review.
auto=true
run open-again true open-again
auto=false
pkill -x Calculator 2>/dev/null
pkill -x Safari 2>/dev/null
pkill -x Mail 2>/dev/null
sleep 1
# Keys sent to Safari opened again, three rounds in one session, then Calculator's keys around a sum: every key
# must land. The key report goes to the app's output, and the sweep prints each step's lines.
auto=true
run keys-land true keys-land --key-report --request-report
auto=false
pkill -x Calculator 2>/dev/null
pkill -x Safari 2>/dev/null
sleep 1
# Work in progress while the pointer moves: previews, replies, two assistants,
# an app opening, coaching, a pending review and listening without a microphone.
run tasks true tasks
# A borderless side desk panel on the main screen, under the pointer.
run side-desk true idle --side-desk-preview
# The same at 2x when the display offers a Retina mode, as on most Macs.
if swift scripts/display-mode.swift; then
    sleep 3
    run tasks-2x true tasks
    run side-desk-2x true idle --side-desk-preview
    osascript -e 'tell application "Calculator" to quit' 2>/dev/null
fi
osascript -e 'tell application "Calculator" to quit' 2>/dev/null

sleep 12
found=$(find "$reports" -newer "$marker" \( -name 'Airglide*' -o -name 'sweep*' \) 2>/dev/null)
if [ -n "$found" ]; then
    echo "New crash reports:"
    for report in $found; do
        echo "=== $report"
        head -c 60000 "$report"
        cp "$report" "$out/"
    done
    status=1
else
    echo "No new crash report."
fi
rm -f "$marker" "$out/sweep"
exit $status

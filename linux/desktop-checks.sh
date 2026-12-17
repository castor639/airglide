#!/bin/sh
# Runs the desktop checks twice against the compositor of this environment and fails unless
# both runs pass, then times one plain launch with --timings. They run on a private D-Bus session with an accessibility bus and an
# unlocked keyring of their own, so no person's keys or windows are ever in reach. Used by
# .github/workflows/linux.yml; locally, run it inside a nested or headless compositor, never
# on the desktop you are using.
#
#   ./desktop-checks.sh [airglide binary] [report folder]   (checks-1.txt, checks-2.txt,
#                                                            timings-cold-start.txt)
set -eu
binary=$(realpath "${1:-target/debug/airglide}")
out=$(realpath "${2:-.}")

if [ -z "${AIRGLIDE_CHECKS_BUS:-}" ]; then
  AIRGLIDE_CHECKS_BUS=1 exec dbus-run-session -- "$0" "$binary" "$out"
fi

private=$(mktemp -d)
trap 'kill $(jobs -p) 2>/dev/null || true; rm -rf "$private"' EXIT
# The keyring and the accessibility bus keep their files and sockets in a folder of their own.
printf 'checks' | XDG_DATA_HOME="$private" XDG_RUNTIME_DIR="$private" \
  gnome-keyring-daemon --unlock --components=secrets >/dev/null
XDG_DATA_HOME="$private" XDG_RUNTIME_DIR="$private" \
  gnome-keyring-daemon --start --components=secrets >/dev/null
# The registry is started here too: without systemd its bus cannot activate it.
for folder in /usr/libexec /usr/lib /usr/lib/at-spi2-core; do
  if [ -x "$folder/at-spi-bus-launcher" ]; then
    XDG_RUNTIME_DIR="$private" "$folder/at-spi-bus-launcher" --launch-immediately &
    sleep 1
    XDG_RUNTIME_DIR="$private" "$folder/at-spi2-registryd" &
    break
  fi
done
# ydotool would reach the real seat, so the checks never get one.
export YDOTOOL_SOCKET="$private/no-ydotool"
# mpv plays into a null output: silent, and it keeps time where there is no sound card.
mkdir "$private/mpv"
echo "ao=null" >"$private/mpv/mpv.conf"
export MPV_HOME="$private/mpv"

status=0
for run in 1 2; do
  # Twice, so a check that only passes on a lucky run shows up here.
  report="$out/checks-$run.txt"
  code=0
  "$binary" --test "$report" || code=$?
  echo "CHECK RUN $run"
  cat "$report" 2>/dev/null || echo "No report was written."
  if [ "$code" -ne 0 ] || ! grep -qxF "All selected checks passed." "$report" 2>/dev/null; then
    echo "Linux checks failed on run $run (exit $code)"
    status=1
  fi
done

# One plain launch with --timings until its first frame, with settings of its own: the numbers
# are this machine's.
timings="$out/timings-cold-start.txt"
rm -f "$timings"
XDG_CONFIG_HOME="$private/config" XDG_DATA_HOME="$private/data" "$binary" --timings "$timings" &
app=$!
tries=0
while [ "$tries" -lt 240 ] && ! grep -q ' mark=visible' "$timings" 2>/dev/null; do
  sleep 0.25
  tries=$((tries + 1))
done
kill "$app" 2>/dev/null || true
wait "$app" 2>/dev/null || true
echo "COLD START"
cat "$timings" 2>/dev/null || true
if ! grep -qE ' mark=visible ms_since_process_start=[0-9]+' "$timings" 2>/dev/null; then
  echo "The build wrote no mark for its first frame"
  status=1
fi
exit "$status"

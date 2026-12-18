#!/bin/sh
# Intended for a disposable test container with the repository mounted at /src.
set -eu
cd /src
export HOME="$(mktemp -d)/Airglide Test" DISPLAY=:81 PYTHONDONTWRITEBYTECODE=1
export XDG_RUNTIME_DIR="$(mktemp -d)"
mkdir -p "$HOME"
Xvfb "$DISPLAY" -screen 0 1280x800x24 -nolisten tcp >/tmp/xvfb.log 2>&1 &
server=$!
trap 'kill "$server" || true' EXIT
sleep 1
kill -0 "$server"
case "$(uname -m)" in
    aarch64) arch=arm64 ;;
    x86_64) arch=x64 ;;
    *) exit 1 ;;
esac
rid=linux-$arch
if [ -f /etc/alpine-release ]; then rid=linux-musl-$arch; fi
tar -C /tmp -xzf "dist/airglide-$rid.tar.gz"
"/tmp/airglide-$rid/install.sh"
export PYTHONPATH="$HOME/.local/share/airglide"
NO_AT_BRIDGE=1 "$HOME/.local/bin/airglide" --check
NO_AT_BRIDGE=1 python3 Linux/tests/test_linux.py -v
if command -v openbox >/dev/null; then
    export AIRGLIDE_ISOLATED_DISPLAY=1
    dbus-run-session -- sh -ec 'openbox >/tmp/openbox.log 2>&1 & sleep 1; python3 Linux/tests/desktop_check.py'
fi
if command -v weston >/dev/null; then
    weston --backend=x11-backend.so --renderer=pixman --socket=airglide-test \
        --idle-time=0 --no-config > /tmp/weston.log 2>&1 &
    compositor=$!
    sleep 2
    kill -0 "$compositor" || { cat /tmp/weston.log; exit 1; }
    WAYLAND_DISPLAY=airglide-test XDG_SESSION_TYPE=wayland GDK_BACKEND=wayland \
        NO_AT_BRIDGE=1 dbus-run-session -- "$HOME/.local/bin/airglide" --check
    kill "$compositor"
fi

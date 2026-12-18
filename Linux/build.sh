#!/bin/sh
set -eu
cd "$(dirname "$0")"
target=${1:-$(uname -m)}
if [ "$#" = 0 ] && [ -f /etc/alpine-release ]; then
    case "$target" in
        x86_64) target=linux-musl-x64 ;;
        aarch64) target=linux-musl-arm64 ;;
    esac
fi
case "$target" in
    x86_64|linux-x64) rid=linux-x64 ;;
    aarch64|arm64|linux-arm64) rid=linux-arm64 ;;
    linux-musl-x64|linux-musl-arm64) rid=$target ;;
    *) echo 'Choose linux-x64, linux-arm64, linux-musl-x64 or linux-musl-arm64.' >&2; exit 2 ;;
esac
out="../dist/airglide-$rid"
rm -rf "$out"
mkdir -p "$out"
dotnet publish Airglide.csproj -c Release -r "$rid" --self-contained true -o "$out/lib"
cp airglide *.py *.desktop *.svg README.md ../LICENSE install.sh setup-voice.sh "$out/"
chmod +x "$out/airglide" "$out/lib/airglide-core" "$out/install.sh"
# Normalize permissions even when building on a Windows-mounted filesystem.
if tar --version 2>/dev/null | grep -q 'GNU tar'; then
    tar -C ../dist --mode='u+rwX,go+rX,go-w' --owner=0 --group=0 -czf "$out.tar.gz" "airglide-$rid"
else
    tar -C ../dist -czf "$out.tar.gz" "airglide-$rid"
fi
echo "Created $out.tar.gz"

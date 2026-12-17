#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")"
# A Mac with only the Command Line Tools has no SwiftUI macro plugin, which the macOS 27 SDK needs.
# Build there against the newest older SDK those tools ship. An SDKROOT set by hand always wins.
dev=$(xcode-select -p 2>/dev/null || true)
if [ -z "${SDKROOT:-}" ] && [ "$dev" = /Library/Developer/CommandLineTools ] \
   && [ -z "$(find "$dev" -name 'libSwiftUIMacros*' -print -quit 2>/dev/null)" ]; then
  default=$(xcrun --show-sdk-version 2>/dev/null || echo 0)
  if [ "${default%%.*}" -ge 27 ] 2>/dev/null; then
    older=$(ls -d "$dev"/SDKs/MacOSX[0-9]*.sdk 2>/dev/null \
      | awk -F'MacOSX|[.]sdk' '{ split($2, v, "."); if (v[1] < 27) print v[1] * 1000 + v[2], $0 }' \
      | sort -n | tail -1 | cut -d' ' -f2- || true)
    if [ -z "$older" ]; then
      echo "The Command Line Tools on this Mac cannot build SwiftUI with their macOS $default SDK. Install Xcode, or set SDKROOT to a macOS 26 SDK." >&2
      exit 1
    fi
    export SDKROOT="$older"
    echo "Building with $older: the Command Line Tools have no SwiftUI macro plugin for the macOS $default SDK."
  fi
fi
swift build -c release
bin=$(swift build -c release --show-bin-path)
app=dist/Airglide.app
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$bin/Airglide" "$app/Contents/MacOS/"
cp Airglide.plist "$app/Contents/Info.plist"
cp Airglide.icns "$app/Contents/Resources/"
codesign --force --sign "${SIGN_IDENTITY:--}" "$app"
codesign --verify --strict "$app"
ditto -c -k --keepParent "$app" dist/Airglide-Mac.zip

#!/bin/sh
# Optional local voice input. No root privileges or global installation.
set -eu
umask 077
dest="${XDG_DATA_HOME:-$HOME/.local/share}/airglide/voice"
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
cd "$work"
curl --fail --location --proto '=https' --proto-redir '=https' --retry 2 \
    https://codeload.github.com/ggml-org/whisper.cpp/tar.gz/refs/tags/v1.8.2 -o whisper.tar.gz
echo 'bcee25589bb8052d9e155369f6759a05729a2022d2a8085c1aa4345108523077  whisper.tar.gz' | sha256sum -c -
curl --fail --location --proto '=https' --proto-redir '=https' --retry 2 \
    https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-tiny-q5_1.bin -o ggml-tiny-q5_1.bin
echo '818710568da3ca15689e31a743197b520007872ff9576237bda97bd1b469c3d7  ggml-tiny-q5_1.bin' | sha256sum -c -
tar -xzf whisper.tar.gz --strip-components=1
cmake -B build -DCMAKE_BUILD_TYPE=Release -DBUILD_SHARED_LIBS=OFF -DGGML_NATIVE=OFF
cmake --build build --target whisper-cli --parallel "${JOBS:-2}"
mkdir -p "$dest"
install -m 700 build/bin/whisper-cli "$dest/whisper-cli"
install -m 600 ggml-tiny-q5_1.bin "$dest/ggml-tiny-q5_1.bin"
cp LICENSE "$dest/whisper.LICENSE"
echo "Restart Airglide to use the microphone. Model installed at $dest/ggml-tiny-q5_1.bin."

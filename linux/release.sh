#!/usr/bin/env bash
# Builds the release tarball: the airglide binary, its desktop file, icons, systemd user unit,
# Hyprland drop-in, README, LICENSE and THIRD-PARTY-NOTICES.txt.
# The same commit gives the same tarball, byte for byte, with the toolchain in rust-toolchain.toml
# on the same distribution, wherever the repository and Cargo live, so anyone can check a
# published tarball by building it and comparing the SHA-256.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")"
here=$PWD

want=$(sed -n 's/^channel = "\(.*\)"/\1/p' rust-toolchain.toml)
found=$(rustc --version | cut -d ' ' -f 2)
if [ "$found" != "$want" ]; then
    echo "A release is built with Rust $want and this machine picks $found. Install it with rustup toolchain install $want." >&2
    exit 1
fi

# File dates in the tarball are the date of the last commit, not of the build.
export SOURCE_DATE_EPOCH=${SOURCE_DATE_EPOCH:-$(git log -1 --format=%ct)}

# Paths of this machine stay out of the binary. The last matching prefix wins, so the target
# folder, which may sit inside this one, comes after it.
target=${CARGO_TARGET_DIR:-$here/target}
cargo_home=${CARGO_HOME:-$HOME/.cargo}
rustup_home=${RUSTUP_HOME:-$HOME/.rustup}
maps=("$here=/airglide" "$cargo_home=/cargo" "$rustup_home=/rustup" "$target=/target")
RUSTFLAGS=""
CFLAGS="${CFLAGS:-}"
for map in "${maps[@]}"; do
    RUSTFLAGS+=" --remap-path-prefix=$map"
    CFLAGS+=" -ffile-prefix-map=$map"  # for the C code that ring and aws-lc-sys compile
done
export RUSTFLAGS CFLAGS

rm -rf release
cargo build --locked --release --bin airglide

name=Airglide-Linux-$(uname -m)
stage=release/stage/airglide
install -Dm755 "$target/release/airglide" "$stage/bin/airglide"
install -Dm644 packaging/io.github.castor639.airglide.desktop "$stage/share/applications/io.github.castor639.airglide.desktop"
install -Dm644 packaging/airglide.service "$stage/share/systemd/user/airglide.service"
install -Dm644 packaging/hyprland-airglide.conf "$stage/share/airglide/hyprland-airglide.conf"
(cd assets && find icons -type f) | while read -r icon; do
    install -Dm644 "assets/$icon" "$stage/share/$icon"
done
install -m644 README.md LICENSE THIRD-PARTY-NOTICES.txt "$stage/"

# Sorted names, fixed dates, owners and modes, and no name or date in the gzip header.
tar --sort=name --format=gnu --mtime="@$SOURCE_DATE_EPOCH" --owner=0 --group=0 --numeric-owner \
    --mode='u=rwX,go=rX' -C release/stage -cf - airglide | gzip -9n > "release/$name.tar.gz"

# One line per file in the tarball, so two builds that differ show where.
(cd release/stage && find airglide -type f | LC_ALL=C sort | xargs sha256sum) > "release/$name-files.txt"
(cd release && sha256sum "$name.tar.gz") > release/SHA256SUMS-linux.txt
rm -rf release/stage

echo
cat "release/$name-files.txt"
echo
echo "$name.tar.gz  $(stat -c %s "release/$name.tar.gz") bytes"
echo "SHA-256  $(cut -d ' ' -f 1 release/SHA256SUMS-linux.txt)"

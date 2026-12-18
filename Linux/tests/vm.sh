#!/bin/sh
# Use Docker for image preparation and disk disposal. All tests run after the kernel boots.
set -eu
cd "$(dirname "$0")/../.."
test -c /dev/kvm || { echo 'VM tests require KVM.' >&2; exit 1; }
image=${1:?Pass a local distribution image built with tests/container.sh}
docker build -t airglide-check:qemu -f Linux/tests/Qemu.Dockerfile Linux/tests
container=$(docker create "$image" /bin/sh)
trap 'docker rm "$container" >/dev/null' EXIT
docker export "$container" | docker run --rm -i --network=none --device=/dev/kvm \
    -v "$PWD:/src:ro" airglide-check:qemu

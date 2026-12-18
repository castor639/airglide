#!/bin/bash
# Runs in the disposable QEMU runner. stdin is a trusted distro rootfs from docker export.
set -euo pipefail
mkdir /guest
tar -xf - -C /guest
mkdir -p /guest/src/{Linux/tests,dist} /guest/{run,dev,sys,proc,tmp}
cp /opt/guest-init /guest/guest-init
cp /usr/bin/busybox /guest/busybox
chmod 755 /guest/guest-init
chmod 1777 /guest/tmp
cp /src/Linux/tests/{run.sh,*.py} /guest/src/Linux/tests/
rid=linux-x64
if [[ -f /guest/etc/alpine-release ]]; then rid=linux-musl-x64; fi
cp "/src/dist/airglide-$rid.tar.gz" /guest/src/dist/
# Give each boot a fresh, writable disk. No host directories or network in the VM.
truncate -s 3G /disk.raw
mkfs.ext4 -q -F -d /guest /disk.raw
timeout 180 qemu-system-x86_64 -accel kvm -cpu host -m 1536 -smp 2 \
    -nodefaults -no-reboot -display none -serial stdio -nic none \
    -kernel /boot/vmlinuz-* -initrd /boot/initrd.img-* \
    -drive file=/disk.raw,if=virtio,format=raw,cache=unsafe \
    -append 'console=ttyS0 root=/dev/vda rw noresume quiet panic=1 init=/guest-init' | tee /console
grep -q '^AIRGLIDE_VM_PASS' /console

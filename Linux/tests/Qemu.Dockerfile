FROM debian:stable-slim
RUN apt-get update -qq && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
    qemu-system-x86 linux-image-cloud-amd64 initramfs-tools busybox-static e2fsprogs zstd \
    && test -f /boot/initrd.img-$(ls /lib/modules | head -1)
COPY boot.sh guest-init /opt/
ENTRYPOINT ["bash", "/opt/boot.sh"]

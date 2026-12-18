#!/bin/sh
# Run only in a disposable distribution container as root.
set -eu
. /etc/os-release
case "$ID" in
    ubuntu|debian)
        export DEBIAN_FRONTEND=noninteractive
        apt-get update -qq
        apt-get install -y --no-install-recommends python3-gi gir1.2-gtk-3.0 gir1.2-gtk-4.0 gir1.2-atspi-2.0 \
            at-spi2-core gir1.2-gstreamer-1.0 gstreamer1.0-plugins-base gstreamer1.0-plugins-good \
            librsvg2-common xdotool xvfb xauth dbus-x11 fonts-dejavu-core openbox weston \
            espeak-ng pulseaudio-utils libsecret-tools ca-certificates 'libicu[0-9]+' ;;
    fedora)
        dnf -y install python3-gobject gtk3 at-spi2-core librsvg2 xdotool xorg-x11-server-Xvfb \
            xorg-x11-xauth dbus-daemon libicu openssl-libs dejavu-sans-fonts ;;
    arch)
        pacman -Syu --noconfirm --needed python-gobject gtk3 at-spi2-core librsvg xdotool \
            xorg-server-xvfb xorg-xauth dbus icu openssl ttf-dejavu ;;
    opensuse*)
        zypper --non-interactive install --no-recommends python3-gobject typelib-1_0-Gtk-3_0 \
            typelib-1_0-Atspi-2_0 librsvg-2-2 xdotool xorg-x11-server-Xvfb xauth dbus-1 \
            libicu-devel libopenssl3 dejavu-fonts ;;
    alpine)
        apk add --no-cache python3 py3-gobject3 gtk+3.0 at-spi2-core librsvg xdotool xvfb \
            dbus icu-libs icu-data-full libstdc++ libgcc libssl3 font-dejavu ;;
    rocky|almalinux)
        dnf -y install epel-release
        dnf -y install python3-gobject gtk3 at-spi2-core librsvg2 xdotool xorg-x11-server-Xvfb \
            dbus-daemon libicu openssl-libs dejavu-sans-fonts ;;
    *) exit 2 ;;
esac

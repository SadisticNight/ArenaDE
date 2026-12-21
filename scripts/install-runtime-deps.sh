#!/bin/sh
# Host development packages only. Never mixes Debian/Kali/Ubuntu repositories.
set -eu
SUDO=""
if [ "$(id -u)" -ne 0 ]; then SUDO=sudo; fi
$SUDO apt-get update
$SUDO apt-get install -y meson ninja-build build-essential pkg-config python3 \
    wayland-protocols libwayland-dev libinput-dev libdrm-dev libxkbcommon-dev libpixman-1-dev \
    libseat-dev libdisplay-info-dev libudev-dev libgbm-dev libegl-dev libgles-dev hwdata \
    libxcb-composite0-dev libxcb-ewmh-dev libxcb-icccm4-dev libxcb-render0-dev libxcb-res0-dev \
    libxcb-xfixes0-dev libxcb-xinput-dev libxml2-dev libglib2.0-dev libcairo2-dev \
    libxcb-dri3-dev libxcb-present-dev libxcb-randr0-dev libxcb-render-util0-dev libxcb-shm0-dev \
    libpango1.0-dev libpng-dev librsvg2-dev gettext xwayland

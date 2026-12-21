#!/bin/sh
# APT dependencies only: does not build ArenaDE or change the selected desktop.
set -eu

WM_CHOICE=auto
case "${1:-}" in
    "") ;;
    auto|labwc|kwin_wayland) WM_CHOICE="$1" ;;
    *) echo "Uso: $0 [auto|labwc|kwin_wayland]" >&2; exit 2 ;;
esac
if [ "$#" -gt 1 ]; then
    echo "Uso: $0 [auto|labwc|kwin_wayland]" >&2
    exit 2
fi
if ! command -v apt-get >/dev/null 2>&1; then
    echo "Error: --install-deps requiere APT (Ubuntu, Debian o Kali). Consulta README.md para otras distribuciones." >&2
    exit 1
fi
SUDO=""
if [ "$(id -u)" -ne 0 ]; then
    if ! command -v sudo >/dev/null 2>&1; then
        echo "Error: se necesita sudo para instalar las dependencias del sistema." >&2
        exit 1
    fi
    SUDO=sudo
fi

# Keep both Qt platform-theme plugins: the session config uses qt6ct:qt5ct.
set -- build-essential pkg-config libxkbcommon-dev python3 python3-gi gir1.2-gtk-3.0 git \
    dbus-user-session dbus-bin dbus-daemon xwayland qt5ct qt6ct fonts-hack fontconfig \
    xdg-utils desktop-file-utils libgtk-3-bin librsvg2-common \
    network-manager bluez udisks2 upower polkitd pkexec \
    pulseaudio-utils brightnessctl wl-clipboard grim \
    libpipewire-0.3-dev libclang-dev \
    xdg-desktop-portal xdg-desktop-portal-gtk
# Do not replace an existing rustup toolchain with distribution packages.
if ! command -v cargo >/dev/null 2>&1 || ! command -v rustc >/dev/null 2>&1; then
    set -- "$@" cargo rustc
fi
case "$WM_CHOICE" in
    labwc) set -- "$@" labwc xdg-desktop-portal-wlr slurp ;;
    kwin_wayland) set -- "$@" kwin-wayland breeze xdg-desktop-portal-kde ;;
    auto)
        # Keep the existing labwc option; KWin is available as the startup fallback.
        set -- "$@" labwc xdg-desktop-portal-wlr slurp kwin-wayland breeze xdg-desktop-portal-kde
        ;;
esac

echo "=== Instalando dependencias de compilación, apariencia y sesión con APT ==="
$SUDO apt-get update
$SUDO apt-get install -y "$@"
echo "Dependencias instaladas. No se modificó el gestor de inicio de sesión."

#!/bin/sh
set -eu

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
SOURCE_DIR="$ROOT_DIR/dist/kwin-shot"
CXX="${CXX:-c++}"
MULTIARCH="$("$CXX" -print-multiarch)"
PLUGIN_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/arenade/qt-plugins"

if ! command -v kwin_wayland >/dev/null 2>&1; then
    echo "kwin_wayland no está instalado; omitiendo arenade_shot." >&2
    exit 1
fi
KWIN_VERSION="$(kwin_wayland --version 2>/dev/null || true)"

BUILD_DIR="$(mktemp -d)"
trap 'rm -rf "$BUILD_DIR"' EXIT

SDK="${ARENADE_KWIN_SDK:-/usr}"
INCLUDE="$SDK/include"
QT_INCLUDE="$INCLUDE/$MULTIARCH/qt6"
MOC="$SDK/lib/qt6/libexec/moc"

if [ ! -r "$INCLUDE/kwin/config-kwin.h" ] || [ ! -r "$INCLUDE/epoxy/gl.h" ] || [ ! -x "$MOC" ]; then
    SDK_CACHE="$BUILD_DIR/sdk"
    mkdir -p "$SDK_CACHE/debs" "$SDK_CACHE/root"
    if ! (
        cd "$SDK_CACHE/debs"
        apt-get download -q \
            kwin-dev \
            qt6-base-dev \
            qt6-base-dev-tools \
            libkf6coreaddons-dev \
            libkf6config-dev \
            libkf6windowsystem-dev \
            libepoxy-dev >/dev/null
        for deb in ./*.deb; do
            dpkg-deb -x "$deb" "$SDK_CACHE/root"
        done
    ); then
        echo "ArenaDE Shot: no se pudieron descargar las cabeceras de KWin y Qt 6." >&2
        exit 1
    fi
    SDK="$SDK_CACHE/root/usr"
    INCLUDE="$SDK/include"
    QT_INCLUDE="$INCLUDE/$MULTIARCH/qt6"
    MOC="$SDK/lib/qt6/libexec/moc"
fi

if [ ! -r "$INCLUDE/kwin/config-kwin.h" ] || [ ! -x "$MOC" ]; then
    echo "ArenaDE Shot requiere las cabeceras de KWin y Qt 6 ($INCLUDE)." >&2
    exit 1
fi

SDK_VERSION="$(sed -n 's/^#define KWIN_PLUGIN_VERSION_STRING "\(.*\)"$/\1/p' "$INCLUDE/kwin/config-kwin.h")"
if [ -z "$SDK_VERSION" ] || [ "$KWIN_VERSION" != "kwin $SDK_VERSION" ]; then
    echo "ArenaDE Shot requiere un SDK que coincida con $KWIN_VERSION (encontrado: $SDK_VERSION)." >&2
    exit 1
fi

set -- -I"$INCLUDE/kwin" -I"$INCLUDE/KF6" -I"$QT_INCLUDE" -I"$INCLUDE/$MULTIARCH"
for directory in "$INCLUDE"/KF6/* "$QT_INCLUDE"/QtCore "$QT_INCLUDE"/QtGui "$QT_INCLUDE"/QtDBus; do
    if [ -d "$directory" ]; then
        set -- "$@" -I"$directory"
    fi
done
set -- "$@" -I"$INCLUDE"

"$MOC" "$@" "$SOURCE_DIR/shot.cpp" -o "$BUILD_DIR/shot.moc"
"$CXX" -std=c++23 -O2 -Wall -Wextra -Werror -fPIC -shared -Wl,-z,defs \
    "$@" -I"$BUILD_DIR" "$SOURCE_DIR/shot.cpp" -o "$BUILD_DIR/arenade_shot.so" \
    -l:libkwin.so.6 -l:libQt6DBus.so.6 -l:libQt6Gui.so.6 \
    -l:libQt6Core.so.6 -l:libKF6CoreAddons.so.6

install -Dm755 "$BUILD_DIR/arenade_shot.so" "$PLUGIN_DIR/kwin/effects/plugins/arenade_shot.so"
printf '%s\n' "$KWIN_VERSION" > "$PLUGIN_DIR/kwin.version"

if command -v busctl >/dev/null 2>&1 && busctl --user list 2>/dev/null | grep -q 'org\.kde\.KWin'; then
    busctl --user call org.kde.KWin /Effects org.kde.kwin.Effects loadEffect s arenade_shot >/dev/null 2>&1 || true
fi

echo "ArenaDE Shot instalado para $KWIN_VERSION."

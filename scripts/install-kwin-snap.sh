#!/bin/sh
set -eu

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
SOURCE_DIR="$ROOT_DIR/dist/kwin-snap"
SDK="${ARENADE_KWIN_SDK:-/usr}"
CXX="${CXX:-c++}"
MULTIARCH="$("$CXX" -print-multiarch)"
INCLUDE="$SDK/include"
QT_INCLUDE="$INCLUDE/$MULTIARCH/qt6"
MOC="$SDK/lib/qt6/libexec/moc"
PLUGIN_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/arenade/qt-plugins"

if [ ! -r "$INCLUDE/kwin/config-kwin.h" ] || [ ! -r "$INCLUDE/KDecoration3/KDecoration3/DecorationButton" ] || [ ! -x "$MOC" ]; then
    echo "ArenaDE Snap requiere las cabeceras de KWin y KDecoration3, y las herramientas de desarrollo de Qt 6." >&2
    exit 1
fi
SDK_VERSION="$(sed -n 's/^#define KWIN_PLUGIN_VERSION_STRING "\(.*\)"$/\1/p' "$INCLUDE/kwin/config-kwin.h")"
KWIN_VERSION="$(kwin_wayland --version 2>/dev/null)"
if [ -z "$SDK_VERSION" ] || [ "$KWIN_VERSION" != "kwin $SDK_VERSION" ]; then
    echo "ArenaDE Snap requiere un SDK que coincida con $KWIN_VERSION." >&2
    exit 1
fi

BUILD_DIR="$(mktemp -d)"
trap 'rm -rf "$BUILD_DIR"' EXIT
set -- -I"$INCLUDE/kwin" -I"$INCLUDE/KDecoration3" -I"$INCLUDE/KF6" -I"$QT_INCLUDE"
for directory in "$INCLUDE"/KF6/* "$QT_INCLUDE"/QtCore "$QT_INCLUDE"/QtGui "$QT_INCLUDE"/QtWidgets \
    "$QT_INCLUDE"/QtQml "$QT_INCLUDE"/QtQuick "$QT_INCLUDE"/QtDBus; do
    if [ -d "$directory" ]; then
        set -- "$@" -I"$directory"
    fi
done
# Include headers from a matching SDK extracted outside /usr, when provided.
set -- "$@" -I"$INCLUDE"
"$MOC" "$@" "$SOURCE_DIR/snap.cpp" -o "$BUILD_DIR/snap.moc"
"$CXX" -std=c++23 -O2 -Wall -Wextra -Werror -fPIC -shared -Wl,-z,defs \
    "$@" -I"$BUILD_DIR" "$SOURCE_DIR/snap.cpp" -o "$BUILD_DIR/arenade_snap.so" \
    -l:libkwin.so.6 -l:libkdecorations3.so.6 -l:libQt6Widgets.so.6 -l:libQt6Gui.so.6 \
    -l:libQt6DBus.so.6 -l:libQt6Core.so.6 -l:libKF6CoreAddons.so.6

install -Dm755 "$BUILD_DIR/arenade_snap.so" "$PLUGIN_DIR/kwin/effects/plugins/arenade_snap.so"
printf '%s\n' "$KWIN_VERSION" > "$PLUGIN_DIR/kwin.version"
install -Dm755 "$ROOT_DIR/dist/arenade-start" "$HOME/.local/bin/arenade-start"
echo "ArenaDE Snap instalado para $KWIN_VERSION."

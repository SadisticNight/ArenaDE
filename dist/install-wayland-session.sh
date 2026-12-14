#!/bin/sh
set -eu

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"

echo "[1/3] Instalando compositor Wayland (labwc) y utilidades..."
sudo apt update
sudo apt install -y labwc grim wl-clipboard xwayland

echo "[2/3] Registrando sesión en SDDM/LightDM (/usr/share/wayland-sessions/arenade-wayland.desktop)..."
sudo install -Dm644 "$SCRIPT_DIR/arenade-wayland.desktop" /usr/share/wayland-sessions/arenade-wayland.desktop
sudo install -Dm644 "$SCRIPT_DIR/arenade-wayland.desktop" /usr/share/wayland-sessions/arenade.desktop
grep -q -- '--no-lockscreen' /usr/share/wayland-sessions/arenade-wayland.desktop

echo "[3/3] Listo. Ya podés cerrar sesión o reiniciar y elegir 'ArenaDE (Wayland)' en LightDM."

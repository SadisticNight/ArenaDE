# Portapapeles compartido en VirtualBox (VM ↔ Anfitrión) con ArenaDE

## Problema

En sesiones Wayland con Xwayland (`kwin_wayland --xwayland`), VirtualBox Guest Additions (`VBoxClient-all` / `VBoxClient --clipboard`) detecta `DISPLAY` junto a `WAYLAND_DISPLAY` y arranca en modo `VBGHDISPLAYSERVERTYPE_XWAYLAND` (X11). En ese modo, el portapapeles de aplicaciones Wayland no se sincroniza hacia el anfitrión.

## Solución (Guest Additions 7.1+ / 7.2+)

Forzar `--session-type wayland` para que `VBoxClient --clipboard` use `ext-data-control-v1` / `zwlr-data-control-v1` directamente sobre Wayland.

### 1. Hacerlo persistente por usuario

Crea un override XDG en `~/.config/autostart/vboxclient.desktop` (tiene prioridad sobre `/etc/xdg/autostart/vboxclient.desktop`):

```bash
mkdir -p ~/.config/autostart && cat > ~/.config/autostart/vboxclient.desktop << 'EOF'
[Desktop Entry]
Type=Application
Name=vboxclient
Exec=/bin/sh -c '/usr/bin/VBoxClient-all; /usr/bin/VBoxClient --clipboard --session-type wayland'
X-GNOME-Autostart-enabled=true
EOF
```

### 2. Aplicarlo en la sesión actual (sin reiniciar)

```bash
pkill -f '^/usr/bin/VBoxClient --clipboard' 2>/dev/null; /usr/bin/VBoxClient --clipboard --session-type wayland
```

### Notas
- Requiere VirtualBox Guest Additions con soporte `--session-type wayland` (verificable con `VBoxClient --help | grep session-type`).
- Evitar lanzar múltiples instancias de `VBoxClient --clipboard` en paralelo (por ejemplo desde `kali-vboxclient.desktop` y `vboxclient.desktop` a la vez), ya que pueden competir por el dispositivo y consumir CPU.

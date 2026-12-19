# Portapapeles compartido en VirtualBox (VM ↔ Anfitrión) con ArenaDE

## ArenaDE en el anfitrión Ubuntu

Si el intercambio funciona desde LXQt pero falla al ejecutar VirtualBox desde
ArenaDE, se ha confirmado en el equipo del usuario este inicio como solución:

```sh
dbus-run-session -- env QT_QPA_PLATFORM=xcb virtualbox
```

`scripts/install.sh` aplica esa combinación a los lanzadores de VirtualBox
(`virtualbox.desktop` y `org.virtualbox.VirtualBox.desktop`), incluidas sus
acciones. Conserva argumentos y códigos como `%U`, respalda las copias de usuario
modificadas y no duplica el prefijo al reinstalar. Hay que cerrar VirtualBox
completamente y volver a abrirlo desde el menú. Los comandos de terminal no
cambian. Para actualizar una instalación ya compilada:

```sh
./scripts/install.sh --no-build --user-only
```

El caso del anfitrión es distinto de la selección del backend de VBoxClient
dentro del invitado descrita a continuación. No se ha aislado si basta uno de
los dos ajustes del comando; el instalador reproduce la combinación confirmada.

No se extiende el ajuste a VMware sin reproducir el fallo allí. Proxmox VE se
administra mediante un navegador ([documentación oficial](https://github.com/proxmox/pve-docs/blob/master/pve-gui.adoc));
un ajuste de Qt en VirtualBox no verifica su portapapeles ni el de un visor SPICE.

### Verificación de este ajuste del instalador

La revisión de gráficos y fluidez no aplica: solo cambia el comando de lanzamiento
de una aplicación externa, sin modificar renderizado, entrada ni protocolos de
ArenaDE. No añade polling ni procesos residentes de ArenaDE; D-Bus acompaña la
ejecución de VirtualBox.

Pruebas automatizadas: instalación en HOME temporal, actualización desde el
prefijo XCB anterior, conservación de argumentos y acciones, respaldo,
idempotencia y copia desde un directorio XDG sin modificar el original ni otros
virtualizadores. La solución manual fue confirmada por el usuario en Ubuntu;
queda pendiente probar el lanzador instalado y copiar/pegar en Ubuntu/labwc
0.9.3 y Kali/labwc 0.20.3. La sesión disponible es Kali/labwc 0.20.3; no permite
verificar el anfitrión Ubuntu. No se modificaron crates ni binarios y esta
verificación del instalador no sustituye la batería de Rust.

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

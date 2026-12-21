# ArenaDE

Entorno de escritorio Wayland escrito en Rust, con componentes nativos y un binario multi-call (`arenade`). Incluye panel, lanzador, notificaciones, explorador de archivos, terminal, ajustes y herramientas de sesión. Utiliza arenas para controlar la memoria temporal y persistente.

## Instalar en Ubuntu, Debian o Kali

Desde una terminal del usuario que utilizará ArenaDE, dentro del repositorio:

```sh
./scripts/install.sh --install-deps
```

Este comando instala las dependencias con APT, compila el código fijado en `Cargo.lock`, instala los binarios, iconos, fondos y temas, aplica la apariencia y registra la sesión en `/usr/share/wayland-sessions/arenade.desktop`. Solicita `sudo` para los paquetes y archivos del sistema; ejecuta el script como usuario normal, **sin anteponer sudo**. Conserva el gestor de inicio de sesión existente. Al terminar, cierra sesión y elige **ArenaDE** en LightDM o SDDM.

Para seleccionar labwc explícitamente, tanto en una instalación nueva como al actualizar una existente:

```sh
./scripts/install.sh --install-deps --wm=labwc
```

También se admite `--wm=kwin_wayland`. La elección se guarda en `~/.config/arenade/config.toml`; no hace falta editar `arenade-start` ni crear un wrapper con `export ARENADE_WM`. El registro de la sesión sustituye el wrapper anterior y guarda un respaldo si ya existía.

Sin `--wm`, se conserva la elección existente; una instalación nueva utiliza el runtime privado de labwc. En Ubuntu 26.04 y Kali se preparan **labwc 0.20.3 + wlroots 0.20.2**, aislados bajo `~/.local/share/arenade/runtime/`, sin reemplazar el compositor ni las bibliotecas del sistema. wlroots y libsfdo se enlazan estáticamente, y los controladores gráficos siguen siendo los del anfitrión. La sesión abierta no se reinicia: el runtime se usa al volver a entrar.

Para distribuir el runtime compilado se puede exportar un archivo con `scripts/build-labwc-runtime.sh --prepare-only --export-archive /ruta/runtime.tar.gz` e instalarlo con `./scripts/install.sh --runtime-archive=/ruta/runtime.tar.gz --wm=labwc`. Se exige la misma distribución/versión, arquitectura y revisión de la receta. `--runtime=system` conserva una salida explícita al compositor anfitrión; sin el puente de identidad de ArenaDE no se garantiza captura exacta por ventana. Véase [arquitectura, compatibilidad y verificación de miniaturas](docs/revision-miniaturas-labwc.md).

### Dependencias instaladas

| Uso | Paquetes APT |
| --- | --- |
| Compilación | `build-essential`, `pkg-config`, **`libxkbcommon-dev`**, `git`, `python3`; `cargo` y `rustc` si no existe un toolchain |
| Sesión Wayland | `dbus-user-session`, `xwayland`; `labwc` y/o `kwin-wayland` con `breeze`, según `--wm` |
| Apariencia GTK y Qt | **`qt5ct`, `qt6ct`**, `fonts-hack`, `fontconfig`, `libgtk-3-bin`, `librsvg2-common` |
| Herramienta GTK auxiliar | `python3-gi`, `gir1.2-gtk-3.0` |
| Integración del escritorio | `xdg-utils`, `desktop-file-utils`, `network-manager`, `bluez`, `udisks2`, `upower`, `polkitd`, `pkexec` |
| Audio, brillo y capturas | `pulseaudio-utils`, `brightnessctl`, `wl-clipboard`, `grim` |

Las listas ejecutables están en [scripts/install-deps.sh](scripts/install-deps.sh) y [scripts/install-runtime-deps.sh](scripts/install-runtime-deps.sh); la segunda incluye Meson, Ninja y las cabeceras necesarias para el compositor privado. Sin `--wm`, se instalan ambos compositores para disponer de una alternativa. Algunos paquetes están en el componente `universe` de Ubuntu; si APT no los encuentra, revisa los repositorios habilitados.

`libxkbcommon0` por sí solo no basta para compilar: el error `unable to find library -lxkbcommon` requiere `libxkbcommon-dev`. Los dos paquetes Qt son necesarios para la configuración de sesión `QT_QPA_PLATFORMTHEME=qt6ct:qt5ct`.

Rust debe ser compatible con las dependencias de `Cargo.lock`. Si el toolchain de la distribución resulta antiguo, instala o actualiza Rust siguiendo [rustup](https://rustup.rs/) y vuelve a ejecutar el instalador. Si ya tienes Rust mediante rustup, el instalador conserva ese toolchain.

`fonts-hack` instala Hack, **no Hack Nerd Font**. Para reproducir exactamente la fuente configurada en el equipo de referencia, instala Hack Nerd Font por separado; puedes comprobar la fuente resuelta con `fc-match 'Hack Nerd Font'`. La selección de cursor también debe existir en el equipo de destino.

Funciones opcionales: `ffmpeg` para grabación/conversión, `tesseract-ocr` para OCR, `zbar-tools` para códigos y `xclip` para portapapeles X11. Los plugins propios de KWin requieren un SDK compatible con la versión instalada de KWin; el instalador informa si no pudo generarlos. No son necesarios para una sesión labwc.

### Reparar la apariencia de una instalación existente

```sh
./scripts/install.sh --install-deps --wm=labwc --repair-appearance
```

Esta opción respalda la configuración, selecciona el logo incluido de la distribución, aplica el tema de iconos del panel y activa las decoraciones del cliente en GTK y labwc. Conserva la paleta, los atajos y el fondo. Después de instalar, vuelve a iniciar sesión en ArenaDE.

### Actualizar o instalar sin registrar la sesión

Si las dependencias ya están instaladas:

```sh
./scripts/install.sh
```

Si ya compilaste y quieres instalar y registrar la sesión sin recompilar:

```sh
./scripts/install.sh --no-build
```

Para instalar exclusivamente en los directorios del usuario:

```sh
./scripts/install.sh --no-build --user-only
```

**`--user-only` no registra ni actualiza la sesión del sistema.** El script lo indica al terminar. Ejecuta después `./scripts/install.sh --no-build` para registrarla automáticamente. `--no-build` falla si falta `target/release/arenade` y no recompila ArenaDE. El runtime privado se prepara si todavía falta; usa un archivo local con `--runtime-archive` para evitar compilarlo en destino.

Antes de aplicar cambios se respaldan los directorios de configuración existentes de ArenaDE, labwc, GTK y Qt, y los archivos de KWin, en `${XDG_STATE_HOME:-~/.local/state}/arenade/install-backups/`. Se conservan los ajustes existentes, salvo la elección explícita de `--wm` y los ajustes de apariencia sincronizados por ArenaDE. Un error al sincronizar el tema detiene la instalación y se muestra en la terminal. La salida de las sesiones iniciadas desde el gestor de login se guarda en `~/.local/state/arenade/session.log`.

## Compilar y verificar

Requiere D-Bus y systemd de usuario. El instalador compila con un solo job, prioridad baja y una cuota del 50% de un núcleo. Para ejecutar la batería completa de auditorías, Clippy, tests y prueba anidada en KWin:

```sh
./scripts/verify-limited.sh
```

Las pruebas aisladas del instalador no compilan ni instalan paquetes reales:

```sh
python3 scripts/tests/test_install.py
```

La verificación completa también instala componentes en `~/.local/bin` y recursos en los directorios XDG. La configuración de Cargo usa `target-cpu=native`: los binarios se optimizan para la CPU que compila. Revisa esa opción antes de distribuir binarios a otros equipos.

Consulta [ARCHITECTURE.md](ARCHITECTURE.md), [la documentación de la terminal](bins/rx-terminal/README.md) y [las notas de VirtualBox](VIRTUALBOX.md).

## Contenido del repositorio

- `crates/`: arenas, UI y materiales compartidos.
- `bins/`: componentes del escritorio y binario multi-call.
- `dist/`, `assets/`, `SONIDO-STARTUP/`: integración y recursos.
- `scripts/`: instalación y verificación.
- `vendor/vt100/`: dependencia adaptada, con su propia licencia.

Las capturas locales de referencia, las compilaciones, las cachés y el compositor precompilado local se excluyen de Git. Instala los compositores mediante tu distribución.

## Licencia

El código propio se distribuye bajo MIT, según `Cargo.toml`; consulta [LICENSE](LICENSE). Las dependencias y los recursos de terceros conservan sus licencias y atribuciones. Las licencias incluidas de Fluent y `vendor/vt100` se mantienen en sus directorios. La declaración MIT del código no sustituye los derechos de marcas, iconos ni otros recursos de terceros.

## VirtualBox en un anfitrión ArenaDE

El instalador crea una copia de usuario de los lanzadores conocidos de VirtualBox y configura `dbus-run-session -- env QT_QPA_PLATFORM=xcb` para sus comandos de inicio y acciones. Guarda un respaldo de los lanzadores locales modificados y evita duplicar el ajuste al reinstalar. El ajuste se aplica al próximo inicio completo de VirtualBox desde el menú de aplicaciones; no modifica el comando de la terminal. En la ventana de la VM, selecciona portapapeles compartido bidireccional para intercambiar texto.

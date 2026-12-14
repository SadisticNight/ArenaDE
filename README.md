# ArenaDE

Entorno de escritorio Wayland escrito en Rust, con componentes nativos y un binario multi-call (`arenade`). Incluye panel, lanzador, notificaciones, explorador de archivos, terminal, ajustes y herramientas de sesión. Utiliza arenas para controlar la memoria temporal y persistente.

## Requisitos

- Linux con Wayland (`labwc >= 0.20.3` o `kwin_wayland`) y Xwayland. Versiones anteriores como `labwc 0.9.x` (por ejemplo, en repositorios por defecto de Ubuntu) rompen los clics del panel/menú y las claves del tema Fluent; si se detectan, `arenade-start` avisa y hace fallback a `kwin_wayland` cuando está instalado.
- Rust y Cargo compatibles con las dependencias fijadas en `Cargo.lock`.
- Herramientas de compilación, `pkg-config` y bibliotecas de desarrollo de xkbcommon.
- D-Bus y systemd de usuario para la verificación con límites de recursos.
- Servicios del sistema según las funciones utilizadas: NetworkManager, BlueZ, UDisks2, polkit y audio compatible con PulseAudio.

En Ubuntu / Debian puedes instalar las dependencias base con:

```sh
sudo apt install -y build-essential pkg-config libxkbcommon-dev labwc grim wl-clipboard xwayland
```

La configuración de Cargo utiliza `target-cpu=native`: los binarios se optimizan para la CPU que los compila. Para distribuir binarios a otros equipos, revisa esta opción.

## Compilar y verificar

```sh
./scripts/verify-limited.sh
```

Ejecuta las auditorías, Clippy, las pruebas, la compilación release y una prueba de sesión anidada en KWin, con un solo job y una cuota del 50% de un núcleo. También instala los componentes en `~/.local/bin` y recursos en los directorios XDG del usuario.

## Instalar

Después de verificar:

```sh
./scripts/install.sh --no-build --user-only
```

Para registrar además la sesión Wayland en el sistema:

```sh
./scripts/install.sh --no-build
```

Puedes fijar el compositor inicial si no existe `~/.config/arenade/config.toml` pasando `--wm=labwc` o `--wm=kwin_wayland`. Al iniciar sesión desde LightDM/SDDM/greetd, la salida de arranque se guarda en `~/.local/state/arenade/session.log`.

Este último comando utiliza `sudo` para registrar archivos del sistema. Guarda tu trabajo antes de probar una nueva sesión de escritorio.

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

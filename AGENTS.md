# ArenaDE — Reglas Obligatorias de Desarrollo y Verificación

Tras **cada cambio** en cualquier crate o binario de `ArenaDE`, ejecuta la batería completa de verificación antes de dar por cerrado el cambio (o ejecuta directamente `./scripts/verify-all.sh`):

## 1. Lint estricto obligatorio
```bash
cargo clippy --workspace --all-targets -- -D warnings
```

## 2. Verificación de restricciones de arquitectura
* **`#![forbid(unsafe_code)]` en todos los crates (`crates/` y `bins/`):**
  ```bash
  grep -rn "unsafe" crates/ bins/
  ```
  Únicamente deben aparecer las líneas `#![forbid(unsafe_code)]` (`0` bloques `unsafe`).
* **`#[allow(dead_code)]` / `#![allow(dead_code)]` solo con justificación explícita en `crates/` y `bins/`:**
  ```bash
  grep -rn "dead_code" crates/ bins/
  ```
  Por defecto, si una función, campo, método o módulo no se usa, debe eliminarse o conectarse a su uso real. Solo se permite suprimir el lint `dead_code` cuando cada atributo tenga una razón explícita y justificable, mediante `reason = "..."` en el atributo o un comentario inmediatamente anterior. La explicación debe identificar qué código se conserva y por qué; por ejemplo, una funcionalidad futura concreta y el uso previsto de ese código. Una explicación genérica como «para uso futuro» no basta. Aplicar la excepción al ámbito mínimo necesario; si abarca un módulo o crate, justificar también ese alcance.
* **Cero asignaciones dinámicas dentro del bucle de renderizado:**
  * Ninguna llamada a `String::new`, `Vec::new` o `malloc`/`realloc` del heap global por frame dentro de `frame(...)`.
  * Todo dato efímero por frame debe vivir en `CycleArena` (`&Bump`) y el estado persistente en `FixedSlotArena` / `InlineStr`.
  * Validar con los tests `zero_arena_growth_over_100_frames_after_warmup` en `rx-panel` y `rx-notify` (0 bytes adicionales en 100 frames tras calentamiento).
* **Tamaños de binario controlados:**
  ```bash
  cargo build --workspace --release
  ls -lh target/release/rx-*
  ```
  Verificar que se compila con `opt-level = "z"`, `lto = "fat"`, `codegen-units = 1`, `panic = "abort"`, `strip = "symbols"` y sin embeber fuentes ni escanear con `fontconfig`.

## 3. Nunca confiar solo en `cargo test` (prueba real en labwc)

Un test unitario pasa aunque el protocolo Wayland real falle en pantalla. La verificación debe cubrir los compositores y versiones usados realmente por ArenaDE:

* **Ubuntu: labwc 0.9.3.** Es la versión de referencia de Ubuntu para este proyecto. No asumir que Ubuntu usa KWin ni exigir cambiar de compositor para obtener la interfaz de ArenaDE.
* **Kali: labwc 0.20.3.** Es la versión de referencia de Kali para este proyecto.
* Mantener las mismas opciones, estética y comportamiento de ArenaDE en ambas versiones. La instalación mediante `scripts/install.sh` debe configurar los componentes nativos automáticamente, sin reparaciones manuales posteriores.
* Comprobar la versión efectiva con `labwc --version`. Una prueba en Kali no demuestra compatibilidad con Ubuntu, ni una prueba en labwc 0.20.3 demuestra compatibilidad con labwc 0.9.3. Registrar qué entorno y versión se verificaron y cuáles quedan pendientes.

* **Batería automatizada completa, con límite de recursos:**
  ```bash
  ./scripts/verify-limited.sh
  ```
  Actualmente esta batería incluye una prueba complementaria en `kwin_wayland`. Esa prueba no sustituye la verificación real en labwc 0.9.3 y labwc 0.20.3 ni demuestra qué compositor usa Ubuntu.
* **Prueba visual e interactiva obligatoria tras cambios en UI o protocolos Wayland:**
  Iniciar una sesión real de ArenaDE con labwc en cada entorno de referencia. Para iniciar desde una consola sin una sesión gráfica activa:
  ```bash
  ARENADE_WM=labwc ~/.local/bin/arenade-start
  ```
  Confirmar manualmente en cada versión de labwc que:
  1. El binario se dibuja en pantalla con su rol y posición correctos (`rx-bg`, `rx-panel`, `rx-notify`, ventanas `rx-runner` / `rx-leave` / `rx-fm`).
  2. Responde al clic y al teclado (incluyendo activación de ventanas en la barra de tareas y cierre limpio).
  3. No deja errores de protocolo Wayland ni bucles de reinicio en `stderr`.
  4. Los controles de red usan `rx-net` y muestran las opciones y estética de ArenaDE, sin applets de red de la distribución duplicados.

## 4. Revisión obligatoria de gráficos y fluidez

* Consultar [Hoja de trucos — Gráficos y fluidez](docs/hoja-trucos-graficos-fluidez.md) antes de implementar o revisar cambios y comprobar siempre su aplicabilidad al alcance del trabajo.
* En cambios de UI, renderizado, entrada, datos mostrados o protocolos Wayland, revisar cada técnica de la hoja: actualización por cambios, redibujado por eventos, cachés e invalidación, arenas y asignaciones indirectas, trabajo fuera de la interacción, agrupación de eventos, procesamiento visible y efectos preparados.
* Registrar para cada técnica **cumple**, **no aplica** con motivo, o **pendiente** con limitación concreta. Para cambios ajenos a esas áreas basta indicar por qué la revisión gráfica no aplica. La presencia de una técnica en otro componente no demuestra cumplimiento en el componente modificado.
* Justificar temporizadores, polling y trabajo periódico. Comprobar respuesta durante operaciones pendientes y estabilidad de CPU/memoria en reposo; comparar comportamiento en frío y tras calentamiento. Distinguir mediciones de observaciones visuales y no afirmar cero asignaciones globales basándose solo en tests de crecimiento de arena.
* Reutilizar los mecanismos existentes de `core-ui` cuando correspondan, conservar la estética y registrar regresiones o verificaciones pendientes. Esta revisión complementa la batería completa y las pruebas reales en ambas versiones de labwc; no las sustituye.

## Preferencias de la interfaz de ArenaDE

* Implementar las funciones con Rust y los componentes nativos de ArenaDE, reutilizando sus arenas y evitando dependencias, procesos o trabajo periódico innecesarios. Priorizar respuesta inmediata y consumo mínimo de CPU y memoria.
* Mantener cero `unsafe` y warnings. Eliminar o usar el código sin uso, salvo las excepciones con justificación explícita para `#[allow(dead_code)]` / `#![allow(dead_code)]` descritas arriba.
* Conservar la estética existente (tema, colores, transparencias, fuentes e iconos). Los cambios de distribución de la barra no autorizan rediseñar su apariencia.
* Conservar el menú actual de clic derecho. Menú y aplicaciones centrados y compactos, CPU a la izquierda, bandeja y controles habituales a la derecha.

## Consumo durante el desarrollo

* No saturar el equipo del usuario al compilar o verificar. Usar un solo job de Cargo y una cuota agregada de CPU del 50% de un núcleo, con prioridad baja.
* Ejecutar `./scripts/verify-limited.sh`: conserva la batería completa de `verify-all.sh` dentro del límite de recursos. No iniciar compilaciones paralelas fuera de esa cuota.

## Regla permanente de iconos y lanzadores `.desktop`

* Todo campo o variable que transporte un nombre o ruta de icono debe usar `core_ui::IconRef` (`InlineStr<256>`). Prohibido usar `InlineStr<48>` o `InlineStr<64>` para iconos.
* Todo cambio que toque iconos, archivos `.desktop`, `rx-panel`, `rx-menu` o `scripts/install.sh` debe conservar y pasar tests de regresión que cubran:
  * Rutas absolutas largas (`>80` bytes) en `IconCache` (y su snapshot), `rx-panel` (taskbar, quicklaunch y autorreparación) y `rx-menu` (incluyendo caché en disco).
  * Resolución de `app_id` con sufijo `-app` y reverse-DNS (`antigravity-app`, `com.google.antigravity`, `com.openai.chatgpt`, `openai-codex-electron`) en barra de tareas, pines y temas de iconos.
  * `python3 scripts/tests/test_install.py` con variantes de `.desktop` en usuario y sistema.
* Antes de dar por terminada una corrección de iconos, ejecutar `cargo test` sobre `core-ui`, `rx-panel` y `rx-menu`, junto con `python3 scripts/tests/test_install.py`.

## Verificación formal obligatoria con Verus

* Toda lógica crítica verificable (cálculos, límites/caps, prevención de desbordamientos/anti-overflow, invariantes de estado, asignadores/índices y reglas puras) debe aislarse en **funciones o módulos de Rust puro** y especificarse con **Verus** (`requires`, `ensures`, `decreases`), verificado estáticamente mediante el solver SMT **Z3** (prueba matemática real, **0 costo en runtime**).
* **Separación de fronteras**: Verus no entiende FFI ni toda la librería estándar; por ello, mantener la lógica verificable desacoplada de capas de plataforma, Wayland, FFI o dependencias externas, dejando estas últimas fuera del núcleo verificado.
* Multiplataforma: la verificación con Verus debe mantenerse compatible con Linux, Windows y macOS.

## Compilación y verificación remota en GitHub Actions (sin saturar disco local)

* **Por defecto, NO compilar en local ni ejecutar `./scripts/verify-all.sh` o `./scripts/verify-limited.sh`** salvo que el usuario lo pida explícitamente (evita llenar `target/` con varios GB y saturar CPU/disco).
* **En local, ejecutar solo auditorías estáticas ligeras** tras editar:
  * `grep -rn "unsafe" crates/ bins/ | grep -v '#!\[forbid(unsafe_code)\]'` (0 coincidencias).
  * `grep -rnE '#!?\[allow\([^]]*dead_code' crates/ bins/` (0 coincidencias).
  * Validación de sintaxis shell (`sh -n`) o YAML si se modificaron scripts/workflows.
* **Todo crate que incluya `src/verified.rs`** debe tener:
  1. `#![recursion_limit = "512"]` en `src/lib.rs` (para el macro de borrado `verus!` en compilación estándar).
  2. `[lints.rust]` con `unexpected_cfgs = { level = "warn", check-cfg = ['cfg(verus_keep_ghost)'] }` en su `Cargo.toml`.
  3. Su ruta registrada en `scripts/verify-verus.sh`.
* **CI en GitHub Actions (`.github/workflows/build-and-verify.yml`)**: al hacer `git push` a `main` ejecuta automáticamente:
  1. **Verus + Z3** (`./scripts/verify-verus.sh`).
  2. Auditorías estáticas, `cargo clippy --workspace --all-targets --release -- -D warnings`, `cargo test --workspace --release`, `test_install.py`, `test_labwc_runtime.py` y `cargo build --workspace --release` con `--self-test`.
  3. Publicación del binario `arenade-linux-x86_64` y su `.sha256` en el pre-release `ci-latest`.
* **Cómo revisar errores de CI**: consultar el último run, jobs y logs vía GitHub API (`/repos/SadisticNight/ArenaDE/actions/runs?per_page=1`, `/actions/runs/<RUN_ID>/jobs` y `/actions/jobs/<JOB_ID>/logs`) usando la credencial guardada en `~/.git-credentials` (nunca imprimir ni registrar el token).
* **Cómo relanzar o disparar CI de forma autónoma (sin `sudo` ni `gh`)**:
  * Re-ejecutar jobs fallidos: `POST /repos/SadisticNight/ArenaDE/actions/runs/<RUN_ID>/rerun-failed-jobs`.
  * Disparar run manual: `POST /repos/SadisticNight/ArenaDE/actions/workflows/build-and-verify.yml/dispatches` con `{"ref":"main"}`.
* **Cómo descargar e instalar el binario compilado**: ejecutar `./scripts/fetch-ci-binary.sh` (descarga `ci-latest`, verifica `sha256sum`, instala `~/.local/bin/arenade` con sus enlaces `rx-*` y ejecuta `--self-test`).

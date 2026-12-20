# Integración de Hack Nerd Font

El instalador distribuye Hack Nerd Font 3.4.0 (Regular, Bold, Italic y
BoldItalic) como archivos externos con su licencia. `fonts-hack` no incluye
los glifos Nerd. La instalación copia las fuentes a la ruta de usuario que
`TextEngine` ya conoce, sin red y sin modificar perfiles personalizados.
Reejecutar el instalador repara archivos ausentes o dañados.

## Gráficos y fluidez

Revisión gráfica: **no aplica** al código cambiado, que solo copia recursos
durante la instalación. No se modifican UI, renderizado, entrada, protocolos,
cachés ni bucles de eventos. La carga directa existente ocurre al crear el
motor de texto; no se añaden procesos, polling ni trabajo por frame.
No se deducen cifras de CPU, memoria o asignaciones globales de esta revisión.

## Comprobaciones

- Los 17 tests del instalador pasan, incluida instalación sin APT y reparación.
- Los cuatro TTF declaran la familia `Hack Nerd Font` y su estilo correcto.
- `sh -n scripts/install.sh` y `git diff --check` pasan.
- Entorno disponible: Kali 2026.4, `labwc --version`: 0.20.3.
- Pendiente: prueba visual interactiva en Kali labwc 0.20.3 y Ubuntu labwc
  0.9.3. Ubuntu no está disponible en este equipo; la versión efectiva de Kali
  no demuestra compatibilidad con Ubuntu.

- `./scripts/verify-limited.sh` ejecutado con un job, prioridad baja y cuota
  agregada del 50% de un núcleo. Pasan las auditorías de arquitectura e i18n;
  se detiene en Clippy por dos errores preexistentes `collapsible_match` en
  `bins/rx-dm/src/backend_wayland.rs:553` y `backend_x11.rs:161`.
  Por ello los tests Rust completos, el build y el smoke posterior quedan
  pendientes. No se modificaron crates ni binarios Rust en esta corrección.

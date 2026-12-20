# Decoraciones de Firefox y Brave en Wayland

> Actualización: la aplicación permanente de preferencias descrita en esta
> revisión se sustituye por valores iniciales que respetan cambios posteriores.
> Véase [Apariencia automática y temas personalizados](revision-apariencia-automatica-navegadores.md).


## Corrección

La barra de título la dibuja labwc con el tema de ArenaDE y su distribución
`icon:iconify,max,close`. La preferencia global de labwc no sustituye la negociación
del cliente ni anula las reglas particulares que eliminan decoraciones.

- `arenade-start`, `rx-session --print-env`, `apply_environment()` y
  `labwc/environment` usan `MOZ_ENABLE_WAYLAND=1` y
  `MOZ_GTK_TITLEBAR_DECORATION=system`. Se propagan también a D-Bus y systemd.
  La elección no depende de `gtk_csd`, que conserva su efecto en otras aplicaciones.
- La sincronización establece `browser.tabs.inTitlebar=0` en `user.js`, conserva
  las otras preferencias y elimina asignaciones antiguas duplicadas de las claves
  que administra. Reconoce perfiles registrados en `profiles.ini`, rutas externas,
  perfiles nativos y ubicaciones habituales de Firefox Snap/Flatpak.
- El CSS generado se guarda en `chrome/arenade-fluent.css`; `userChrome.css`
  conserva su contenido y recibe una importación al principio, antes de las reglas.
- Se migra la regla antigua exacta `title="*Mozilla Firefox*"` con
  `serverDecoration="no"` y `SetDecorations none`, además de las reglas antiguas
  por identificador ya reconocidas. Se conservan reglas personalizadas diferentes.
- Brave nativo (estable, beta y nightly bajo `XDG_CONFIG_HOME/BraveSoftware`)
  recibe `browser.custom_chrome_frame=false` en sus perfiles existentes.
  La edición Rust conserva literalmente el resto del JSON y sus permisos, crea
  `Preferences.arenade-frame.bak` una sola vez y reemplaza el archivo atómicamente.
  JSON malformado o claves administradas duplicadas producen error sin escribirlo.
  Un `SingletonLock`, incluso colgante, aplaza esa instancia y emite un aviso:
  se reintentará al iniciar sesión con Brave cerrado. No se editan perfiles activos.

El instalador ya ejecuta `rx-config --sync-theme`; la sesión reutiliza esa misma
migración antes de lanzar las aplicaciones de inicio automático. Los errores y
aplazamientos ya no quedan ocultos por la redirección de stderr de la sesión.
No se introducen dependencias, procesos permanentes, polling ni cambios de tema.
Los perfiles nuevos creados después de la sincronización se recogen en la próxima
sincronización de apariencia o inicio de sesión. No se cubren rutas personalizadas
`--user-data-dir` de Brave ni su distribución Flatpak.

## Verificación de Firefox

Entorno disponible: Kali GNU/Linux Rolling 2026.4, sesión ArenaDE real,
`labwc 0.20.3`, wlroots 0.20.2. Firefox `153.5.1esr`.

Se abrió un perfil temporal con `browser.tabs.inTitlebar=0` y el entorno corregido.
Se comprobó `/proc/<pid>/environ`: `MOZ_ENABLE_WAYLAND=1`,
`MOZ_GTK_TITLEBAR_DECORATION=system`, `WAYLAND_DISPLAY=wayland-0` y
`XDG_SESSION_TYPE=wayland`.

El registro Wayland confirma `org_kde_kwin_server_decoration.request_mode(2)` y
la respuesta `mode(2)`: decoración de servidor. La primera prueba aun así carecía
de barra, debido a la regla antigua por título en el rc.xml instalado. Se guardó
una copia en `/tmp/arenade-browser-review/labwc-rc-before.xml`, se retiró solamente
esa regla y se recargó labwc. Fue necesario volver a abrir Firefox para comprobar
la nueva regla sobre una ventana nueva.

Se observaron una única barra y los controles del tema ArenaDE, tanto restaurado
como maximizado. Se accionaron maximizar, restaurar, minimizar, reactivar y cerrar.
El log contiene `xdg_toplevel.close()` y el proceso terminó con código 0.
Capturas: `/tmp/arenade-browser-review/firefox-restored.png`,
`firefox-maximized.png`, `firefox-restored-again.png` y `firefox-minimized.png`.

## Verificación de Brave

Mismo entorno, Brave Browser Nightly `159.1.103.7`.
El perfil existente tenía ausente `browser.custom_chrome_frame`; no se modificó
ese perfil personal para la prueba. Se usó uno temporal con la preferencia en
`false` y se lanzó explícitamente con `--ozone-platform=wayland`.

El registro confirma `zxdg_toplevel_decoration_v1.set_mode(2)` y `configure(2)`.
Se observaron una sola barra de ArenaDE y sus tres controles, restaurado y
maximizado. Se accionaron maximizar, restaurar, minimizar, reactivar y cerrar;
se probó entrada de teclado en la dirección. El log contiene
`xdg_toplevel.close()` y el proceso terminó con código 0.
Capturas: `/tmp/arenade-browser-review/brave-restored.png`,
`brave-maximized.png`, `brave-restored-again.png`, `brave-minimized.png`,
`brave-reactivated.png` y `brave-close-hover.png`.

Se repitieron minimizar/reactivar y cerrar desde maximizado en ambos navegadores.
Brave mostró la confirmación de cerrar varias pestañas; se confirmó en el perfil
temporal. Capturas adicionales `*-maximized-minimized.png` y
`*-maximized-reactivated.png`; logs `*-max-controls.log` en el mismo directorio.

Los logs de ambos navegadores no contienen errores de protocolo Wayland.
La prueba usa los navegadores instalados y valores equivalentes a la corrección;
no demuestra que la migración Rust nueva se haya ejecutado.

## Verificación del instalador y del código

- Pasan los 10 tests Python del instalador con operaciones de sistema y compilación
  simuladas (`python3 scripts/tests/test_install.py`).
- Pasan `sh -n`, el análisis sintáctico/formato de los archivos Rust modificados
  mediante `rustfmt` y `git diff --check` sobre los archivos de este cambio.
- Se añadieron tests Rust de conservación de preferencias/CSS, idempotencia,
  perfiles externos, bloqueo de Brave, permisos, respaldo, JSON inválido y
  exportaciones independientes de GTK CSD. **No ejecutados**.
- Por instrucción expresa del usuario («yo compilo al final»), no se ejecutaron
  Cargo, Clippy, builds, tests Rust ni `./scripts/verify-limited.sh`.
- Pendiente: compilación y batería completa, instalación del resultado y prueba de
  la migración real sobre perfiles existentes. Pendiente también Ubuntu/labwc
  **0.9.3**; las comprobaciones de Kali no demuestran esa compatibilidad.

## Revisión de gráficos y fluidez

Aplicación de `hoja-trucos-graficos-fluidez.md` al cambio de configuración:

| Técnica | Estado y motivo |
| --- | --- |
| Actualización por cambios | Cumple: CSS/configuración usa `write_if_changed`; Brave compara contenido antes de respaldar y escribir. |
| Redibujo por eventos | No aplica al código modificado: no se añaden frames ni solicitudes periódicas de dibujo; labwc controla la decoración. |
| Cachés acotadas | No aplica: no se incorporan cachés de recursos ni estado visual nuevo. |
| Memoria preparada | No aplica a la migración de inicio: las lecturas y el análisis tienen asignaciones locales fuera de `frame`; no se alteran arenas de renderizado. |
| Trabajo fuera de interacción | Cumple para la migración: se ejecuta al instalar/iniciar o al sincronizar apariencia, fuera de entrada/dibujo. No se introduce un worker permanente. |
| Agrupar actualizaciones | No aplica: no se añade una cola de eventos de interfaz. |
| Procesar solo lo visible | No aplica: se migran archivos de perfiles, no una lista visual. |
| Efectos preparados | Cumple en el alcance: se conserva la generación existente de SVG/CSS al sincronizar; no se añade cálculo por frame. |

Observación visual: botones, estados restaurado/maximizado y respuesta al clic.
No se midieron p95/p99, latencia, CPU en reposo ni crecimiento de memoria de los
navegadores; tampoco se certifican asignaciones globales cero mediante esta prueba.
Quedan pendientes comparaciones cuantitativas en frío/caliente y reposo, además de
la comprobación del resultado compilado en ambas versiones de labwc.

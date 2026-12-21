# Runtime privado y miniaturas reales de ArenaDE

Revisión: 2026-12-20. Ubuntu objetivo confirmado por el usuario: **26.04**. Esta revisión sustituye la propuesta inicial de backport de labwc 0.9.3. Los resultados de ejecución se registran al final; no confundir implementación con compatibilidad visual comprobada.

## Decisión de arquitectura

| Alternativa | Evaluación |
| --- | --- |
| Paquetes de la distribución | Ubuntu 26.04 publica labwc 0.9.3; la búsqueda oficial sitúa 0.20.3 en una suite posterior, no en resolute. No se ha identificado un repositorio oficial de resolute con la pareja exacta requerida. No importar paquetes de Kali, cambiar de suite ni actualizar la pila gráfica del anfitrión para resolver miniaturas. Un eventual paquete reconstruido para Ubuntu es viable, pero necesita mantenimiento y el puente de identidad descrito abajo. |
| Runtime privado | Elegido: labwc 0.20.3, wlroots 0.20.2 y libsfdo 0.1.4 fijados por SHA-256, compilados para la distribución/arquitectura de destino. wlroots y libsfdo estáticos dentro del compositor; el resto de la pila sigue siendo del anfitrión. No reemplaza `/usr/bin/labwc`, no instala bibliotecas privadas en `/usr/lib` y no modifica `ld.so.conf` ni exporta `LD_LIBRARY_PATH`. |
| Backport a 0.9.3 | No se implementa: Ubuntu 26.04 dispone de las dependencias base necesarias para compilar la versión moderna. Mantener dos implementaciones de captura supondría más mantenimiento sin una necesidad técnica demostrada. |

Los mínimos comprobados en el código fuente son Wayland >=1.24.0, wayland-protocols >=1.47, libdrm >=2.4.129, xkbcommon >=1.8, Pixman >=0.43 y libinput >=1.26 para labwc. Ubuntu publica Wayland 1.24.0, wayland-protocols 1.47, libdrm 2.4.131 y libinput 1.31.1. Esto respalda la viabilidad de la compilación; no sustituye compilar y ejecutar en Ubuntu.

No hay un único ejecutable de Kali garantizado para Ubuntu: glibc, dependencias ELF, Mesa y extensiones del kernel dependen del anfitrión. El instalador compila en destino. Los artefactos para distribución deben construirse separadamente sobre Ubuntu 26.04 y Kali, para cada arquitectura. Las actualizaciones de seguridad de labwc/wlroots privados quedan a cargo de ArenaDE; actualizar las versiones y hashes de la receta y volver a verificar ambas distribuciones.

## Instalación, aislamiento y distribución

- `scripts/build-labwc-runtime.sh` impone un job, prioridad baja, cuota del 50% de un núcleo y el mismo bloqueo de `verify-all.sh`. `--check` comprueba herramientas y versiones; no descarga fuentes ni modifica el runtime seleccionado.
- La receta de Python descarga las tres fuentes con timeout, comprueba los hashes, desactiva descargas implícitas de Meson y fuerza los subproyectos exactos aunque exista otro wlroots instalado.
- Se instalan directorios inmutables bajo `${XDG_DATA_HOME:-$HOME/.local/share}/arenade/runtime/`. La revisión incluye la receta, el parche y el XML. Se comprueban versión efectiva, ausencia de dependencia ELF de wlroots/libsfdo y ausencia de RPATH/RUNPATH antes de seleccionar `current` atómicamente. `previous` conserva la selección anterior.
- El manifiesto registra fuentes, sistema de compilación, arquitectura, glibc y hash del ejecutable. Se conservan licencias, fuentes originales y recetas correspondientes dentro del runtime.
- `scripts/install.sh` usa el runtime privado por defecto para labwc. Lo prepara antes de sustituir el shell y lo selecciona después de la autocomprobación del binario preparado. `--no-build` evita compilar ArenaDE, pero no equivale a omitir la preparación del compositor.
- `--runtime=system` conserva una vía explícita al compositor del anfitrión; la elección queda en `runtime/mode`. `ARENADE_LABWC_RUNTIME=private|system|auto` permite cambiarla al arrancar. No se adivina una correspondencia de ventanas si el compositor del sistema no ofrece el puente de identidad.
- `dist/arenade-start` ejecuta la ruta privada directamente. No crea un `labwc` que oculte el binario del sistema y no reinicia ni sustituye el compositor de la sesión abierta. Conserva el arranque de `rx-session` y la configuración de labwc/ArenaDE existente.
- `scripts/install-runtime-deps.sh` instala paquetes de desarrollo de los repositorios ya configurados mediante APT. Solo se invoca automáticamente con `--install-deps`; no añade repositorios. Sin dependencias suficientes se detiene la preparación antes de cambiar el shell.

Preparación independiente y archivo de distribución:

```sh
./scripts/build-labwc-runtime.sh --check
./scripts/build-labwc-runtime.sh --prepare-only --export-archive /ruta/runtime.tar.gz
./scripts/install.sh --install-deps --wm=labwc
```

El archivo contiene el directorio versionado y las fuentes correspondientes. No se publica ni descarga automáticamente un binario remoto. El arranque privado indica al compositor su directorio de traducciones para permitir reubicar los recursos de gettext. `scripts/install.sh --runtime-archive=/ruta/runtime.tar.gz` importa el archivo automáticamente, comprobando distribución/versión, arquitectura, revisión de la receta, fuentes y ejecutable antes de activarlo. No requiere Meson ni paquetes de desarrollo del compositor en destino. El archivo no se acepta para otra distribución o revisión.

Para volver temporalmente al compositor anfitrión:

```sh
ARENADE_WM=labwc ARENADE_LABWC_RUNTIME=system ~/.local/bin/arenade-start
```

Solo usarlo desde una consola sin sesión Wayland activa: dentro de una sesión existente `arenade-start` ejecuta `rx-session`, sin cambiar el compositor.

## Compatibilidad del escritorio y gráficos

| Área | Decisión y comprobaciones necesarias |
| --- | --- |
| Componentes de ArenaDE | Continúan usando protocolos Wayland, no la ABI C de wlroots. No cambian roles layer-shell/xdg-shell, menús, panel, bandeja, `rx-net` ni configuración de módulos. Probar posición, foco, entrada, cierre y escalado de todos los componentes después de cambiar el compositor. |
| Gestión de ventanas | Mantiene WLR foreign-toplevel para activar, minimizar, maximizar y cerrar. Un pequeño protocolo privado devuelve la identidad ext de la misma vista: no modifica las reglas de foco ni selecciona ventanas por título. Probar títulos duplicados, varias instancias, cierre/reapertura, escritorios y show-desktop. |
| Aceleración | Se compilan GLES2 y el renderer Pixman integrado. EGL/GBM/DRM/Mesa son los del sistema; no se incluye un driver de Kali. Vulkan no forma parte de este perfil privado y un `WLR_RENDERER=vulkan` heredado no es compatible con él. Probar GPU y controladores usados realmente; no afirmar aceleración por haber compilado GLES2. |
| VMware | Se conserva `WLR_RENDERER=${WLR_RENDERER:-pixman}` al detectar vmwgfx. La captura nativa usa SHM y no depende del backend de screenshots de KWin, que ya estaba deshabilitado para vmwgfx. Probar escena de captura en Pixman, foco, redimensionado, suspensión y resolución de la VM. No retirar la adaptación de VMware sin mediciones. |
| XWayland | Se exige soporte al compilar; se usa el Xwayland del anfitrión, sin reemplazarlo. Probar ventanas gestionadas, diálogos, menús, minimización y cierres. El changelog inicial de 0.20 documenta limitaciones de captura para ventanas hijas/no gestionadas y composición xdg: no prometer cobertura completa de popups/subsuperficies sin comprobarla. |
| Captura por monitor | No se usa como sustituto de captura por ventana: no recupera píxeles tapados o minimizados. Se conserva para los componentes que ya hacen screenshots del monitor. |
| Seguridad y mantenimiento | El compositor privado corre como usuario, usa libseat/logind del anfitrión y añade una superficie de mantenimiento propia. Registrar resultados por base; comprobar actualizaciones del compositor privado separadamente de APT. |

## Captura e identidad implementadas

labwc 0.9.3 anuncia copia de imágenes y fuentes de monitor, pero no crea la fábrica de fuentes foreign-toplevel. labwc 0.20.3 crea la fábrica y obtiene una fuente a partir de `view->capture.scene`, independiente de la escena del monitor. Esta es la diferencia que explica la capacidad disponible en Kali.

La enumeración WLR usada para gestionar ventanas no incluye la identidad ext usada para capturarlas. No existe una garantía general que permita correlacionar dos conexiones por aplicación, título u ordinal. El runtime privado añade `arenade_toplevel_identity_manager_v1`: recibe el ID de un recurso WLR del cliente solicitante, compara recursos reales de las vistas y devuelve el identificador ext de esa misma vista. Un recurso cerrado, ajeno o desconocido devuelve cadena vacía. El puente no concede acceso adicional a píxeles ni cambia el protocolo WLR existente.

`core-ui` pide esa identidad al abrir cada ventana y la entrega al panel. El worker enumera identificadores ext y captura exclusivamente el handle que coincide exactamente. Cambiar un título o abrir dos ventanas idénticamente tituladas no cambia esa asociación. Se elimina la selección por ordinal.

La captura nativa negocia el registro de forma asíncrona, sin roundtrips bloqueantes de inicialización. Conserva hasta cuatro sesiones visibles, reutiliza sus buffers SHM y espera daño del compositor. Las animaciones se limitan a una solicitud cada 125 ms por sesión. Una solicitud pendiente sin daño espera en el descriptor Wayland; no crea un refresco periódico en reposo. El socket de comandos permite cancelar/cambiar objetivos o cerrar el worker sin esperar a que la ventana produzca contenido nuevo.

Los buffers SHM de captura del cliente tienen un límite agregado de 64 MiB (no incluye buffers del compositor/driver, que deben medirse por separado); si las ventanas solicitadas superan ese presupuesto se conserva la caché disponible y no se asignan buffers ilimitados. Las miniaturas se reducen a un máximo de 216 × 122 en el worker. Esta cota puede impedir capturar simultáneamente varias ventanas de gran resolución; no se oculta ese límite.

El worker mantiene actualizada por daño la ventana activa cuando el hover no está abierto. Si no queda ninguna activa, pausa la captura de fondo sin vaciar la caché. Al volver del hover retoma ese objetivo. Las miniaturas válidas se guardan en una caché de 16 entradas hasta cierre o descarte por capacidad; un fallo de captura no las reemplaza por una imagen vacía. Una ventana minimizada puede dejar de producir buffers: en ese caso se muestra su última captura válida. Sin buffer disponible ni captura previa no es posible reconstruir contenido pasado. La captura fría de minimizadas requiere la prueba real del compositor; no se garantiza solo por la existencia de la caché.

Los resultados usan `Arc<Pixmap>` creado en el worker. Las actualizaciones parciales de varias ventanas se fusionan por generación para que una no borre el resultado pendiente de otra; el resultado se desbloquea antes de despertar la UI. Se descartan generaciones antiguas; el panel usa `try_lock` al recoger resultados. Un protocolo ausente no provoca reconexiones por objetivo ni reintentos periódicos.

## Revisión de gráficos y fluidez

| Técnica | Estado de la implementación y límite de verificación |
| --- | --- |
| Actualizar solo cambios | Cumple estáticamente: identidad estable, objetivos deduplicados y publicación solo de píxeles diferentes; pendiente medición en sesión. |
| Redibujar por eventos | Cumple estáticamente: resultados despiertan la UI, los frames esperan daño; temporizador de 125 ms solo para limitar una captura siguiente. Pendiente medir CPU y despertares. |
| Cachés acotadas | Cumple estáticamente: 16 miniaturas, cierre invalida, fallos conservan última válida; buffers cambian con tamaño/formato. Pendiente minimización fría, escala y presión de capacidad en vivo. |
| Arenas/asignaciones indirectas | Cumple en la separación implementada: captura, reducción y creación de Arc fuera de frame. Pendiente instrumentar asignaciones globales; los tests de crecimiento de arena no prueban por sí solos cero heap global. |
| Trabajo fuera de interacción | Cumple estáticamente: worker y registro asíncrono; comandos cancelan esperas sin daño. Pendiente latencia durante operaciones reales. |
| Agrupación de eventos | Cumple estáticamente: canal de uno, drenaje de solicitudes y fusión de resultados por generación; pruebas unitarias de fusión y descarte. |
| Solo visible | Cumple con excepción explícita de calentamiento: cuatro miniaturas visibles o la ventana activa en segundo plano para conservar su última imagen. No se capturan continuamente todas las ventanas. |
| Efectos preparados | No aplica a efectos visuales: no se cambia diseño ni se añaden efectos. La reducción sigue fuera de frame. |

## Verificaciones y pendientes

- Entorno accesible: Kali Rolling 2026.4; labwc del anfitrión 0.20.3 con wlroots 0.20.2. No se reemplaza su sesión abierta para verificar el runtime.
- Selección e importación: seis pruebas superadas (selección privada, elección persistente del sistema, fallo sin runtime requerido, preferencia automática y rechazo de distribución ajena/binario alterado); no hereda un LD_LIBRARY_PATH añadido por ArenaDE.
- Instalador: 21 pruebas superadas en la pasada inicial; la batería final incluye además la selección del compositor privado frente a un labwc anfitrión antiguo.
- Runtime privado compilado en una pasada anterior: labwc 0.20.3 + wlroots 0.20.2, ejecutable de aproximadamente 1.4 MiB, sin dependencia dinámica de wlroots/libsfdo ni RPATH/RUNPATH. Exportación e importación a otro prefijo comprobadas. Los artefactos temporales de aquella sesión ya no están disponibles.
- Captura en una pasada anterior de Kali aislado con Pixman: tres imágenes reales (dos ventanas Wayland de título idéntico y una XWayland), identidades distintas y captura desde una conexión nueva después de minimizarlas. No equivale a probar la primera captura antes de cualquier calentamiento del compositor.
- Última pasada: auditorías de arquitectura e i18n y Clippy estricto sobre todo el workspace/all-targets superados. La batería completa se detuvo durante la compilación de tests a petición del usuario, que realizará la compilación y verificación final. No se presenta como completada.
- Pendiente ejecutar el smoke final ampliado: minimización antes de cualquier captura, actualización por daño con hover inmóvil, popup real, muestra de CPU/RSS y cambios finales del worker. El script es `scripts/smoke-labwc-previews.sh`; las capturas anteriores no certifican estas ampliaciones.
- Ubuntu 26.04: pendiente compilar/ejecutar en ese sistema. La disponibilidad publicada de dependencias no es una prueba de ejecución.
- Pendientes visuales en ambos entornos: hover inmóvil, minimizadas antes/después del primer hover, Wayland/XWayland, títulos duplicados, cierres y reutilización de slots, foco/teclado/clic, otro escritorio, escala/rotación, varias ventanas, cero errores de protocolo y ausencia de reinicios. Medir CPU/RSS, frío/caliente, latencia y tiempos de frame. No hay cifras de rendimiento inventadas.

## Fuentes consultadas

- [labwc 0.20.3 y requisitos Meson](https://github.com/labwc/labwc/blob/0.20.3/meson.build).
- [wlroots 0.20.2 y requisitos Meson](https://gitlab.freedesktop.org/wlroots/wlroots/-/blob/0.20.2/meson.build).
- [Historial de labwc y limitaciones iniciales de captura](https://github.com/labwc/labwc/blob/0.20.3/NEWS.md).
- [Captura por ventana: implementación y discusión upstream](https://github.com/labwc/labwc/pull/2968).
- [Versiones de labwc por suite Ubuntu](https://packages.ubuntu.com/search?keywords=labwc).
- [Wayland en Ubuntu 26.04](https://packages.ubuntu.com/en/resolute/libwayland-dev).
- [libdrm en Ubuntu 26.04](https://packages.ubuntu.com/resolute/libdrm-dev).
- [libinput en Ubuntu 26.04](https://packages.ubuntu.com/eu/resolute/libinput-dev).
- [wayland-protocols en Ubuntu](https://packages.ubuntu.com/search?keywords=wayland-protocols).

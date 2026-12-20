# Revisión de idiomas y teclado

## Alcance

El selector de la barra incorpora los teclados declarados por el equipo en
`/etc/default/keyboard`, además de los configurados en ArenaDE. Conserva las
variantes en su posición y evita truncar un código si no cabe. En labwc y COSMIC,
la barra prioriza el compositor nativo frente a servicios de teclado de KDE
que puedan permanecer en el bus de sesión. Preferencias
identifica explícitamente Español (Latinoamérica) y Español (España).
Los catálogos de teclados y locales instalados ya no se recortan a 64 entradas.
La lista regional representa `locale -a`, sin inventar idiomas no instalados.

Desde Teclado se puede abrir Idiomas y formatos regionales. El botón de descarga
instala `locales-all` mediante `pkexec /usr/bin/apt-get install --yes locales-all`.
Se solicita autenticación al pulsarlo y se informa del resultado. No instala
traducciones adicionales de ArenaDE: su interfaz conserva sus cuatro idiomas.
La descarga real, su autenticación y su cancelación requieren prueba interactiva;
los tests no instalan paquetes del sistema.

## Gráficos y fluidez

| Técnica | Estado y alcance |
| --- | --- |
| Actualización por cambios | Cumple: el catálogo se sustituye al descubrir datos o completar la descarga. |
| Redibujado por eventos | Cumple en la descarga: reutiliza Worker y WakeHandle; no añade temporizadores ni polling periódico. |
| Cachés acotadas | Cumple: un snapshot por catálogo, sustituido al recargar; una solicitud/resultado de instalación. |
| Arenas y asignaciones indirectas | Los textos de opciones usan CycleArena; lectura, ordenación e instalación están fuera del dibujo. Pendiente medir asignaciones globales; crecimiento de arena no equivale a esa medición. |
| Trabajo fuera de la interacción | Cumple: descubrimiento e instalación en workers; cerrar no hace join del proceso bloqueante. La instalación autenticada puede continuar al cerrar. |
| Agrupación de eventos | Cumple: un resultado sustituye el catálogo y despierta la UI; el estado ocupado evita descargas simultáneas desde esa ventana. |
| Procesamiento visible | Cumple en el dibujo: DropdownWidget usa show_popup_scrolled y la lista visible. Preparar las referencias de opciones sigue recorriendo el catálogo en la arena. |
| Efectos preparados | No aplica: no se añaden fondos, desenfoques ni efectos. |

No hay mediciones todavía de latencia p95/p99, CPU en reposo, memoria estable ni
comparaciones visuales en frío/caliente para este cambio.

## Entornos

Entorno disponible: Kali GNU/Linux Rolling 2026.4, `labwc 0.20.3`, wlroots 0.20.2.
Ubuntu con labwc 0.9.3 no está disponible en este entorno y queda pendiente.
La batería automatizada y las comprobaciones de UI se registrarán por separado;
la prueba complementaria de KWin no certifica compatibilidad con labwc.

## Ajustes necesarios para ejecutar la batería

Clippy detectó tres `collapsible_match` previos en los backends X11/Wayland de
`rx-dm`. Se trasladaron las condiciones al guard del match, conservando la
llamada al manejador y la actualización de `needs_redraw`. También se corrigió
un préstamo previo inválido en un test de snapshot de iconos: se clona la ruta
antes de entregarla a `Source::capture`; no cambia el código de producción.

Revisión específica de los guard de entrada de `rx-dm`:

| Técnica | Estado y alcance |
| --- | --- |
| Actualización por cambios | Cumple por inspección: se marca needs_redraw con la misma condición que antes. |
| Redibujado por eventos | Cumple por inspección: se conserva el mismo evento y no se añaden temporizadores. |
| Cachés e invalidación | No aplica: los guard no gestionan recursos ni claves de caché. |
| Arenas y asignaciones | No aplica: la transformación no introduce datos temporales ni asignaciones. |
| Trabajo pesado fuera de interacción | No aplica: no se añaden operaciones ni se mueven manejadores a otro hilo. |
| Agrupación de eventos | No aplica: se conserva el orden de drenado y el manejo de cada evento. |
| Procesamiento visible | No aplica: no hay listas ni cambios de dibujo en los guard. |
| Efectos preparados | No aplica: no se modifican efectos. |

La interacción real del bloqueo de pantalla no se ha verificado con este ajuste.

## Espacio para compilar

Una ejecución se detuvo con `No space left on device`. Se conservaron los
artefactos trasladando `target/release/build` a la carpeta nueva
`/media/sf_COMPARTIDA/arenade-build-20261220-fmpy8rpp/release-build`, mediante un
enlace desde su ubicación original. No se borraron datos del usuario. La
verificación se reanudó con `scripts/verify-limited.sh`, un job y CPUQuota=50%.

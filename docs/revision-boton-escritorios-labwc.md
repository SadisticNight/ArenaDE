# Botón «+» de escritorios en labwc

El panel ofrece la tarjeta de creación también en sesiones labwc (LABWC_PID),
incluso con un único escritorio. Conserva el dibujo existente de las tarjetas.
El worker del paginador actualiza el número de escritorios en
`${XDG_CONFIG_HOME:-$HOME/.config}/labwc/rc.xml`, conserva las demás opciones y
solicita `labwc --reconfigure`. La escritura es atómica. La lista y el tamaño de
la vista se actualizan mediante los eventos ext-workspace del compositor, sin
inventar escritorios locales. El límite compartido es ocho escritorios.
El destino es la configuración estándar creada por la instalación de ArenaDE;
no se resuelven rutas personalizadas pasadas a labwc mediante `--config`.

## Revisión de gráficos y fluidez

Revisión estática del cambio conforme a la hoja de trucos:

| Técnica | Estado y alcance |
| --- | --- |
| Actualización por cambios | Cumple en la integración: el número real llega por ext-workspace; se conserva la invalidación existente del tamaño del popup. |
| Redibujado por eventos | Cumple en el cambio: usa los eventos existentes; no añade temporizadores ni polling. |
| Cachés e invalidación | No aplica a recursos nuevos: reutiliza la tarjeta «+», fuentes e iconos existentes sin añadir cachés. |
| Arenas y asignaciones indirectas | Pendiente de medición global y de los tests de arena. La edición de XML y los procesos se ejecutan en el worker; la entrada envía un entero por el canal existente. No se afirma cero asignaciones globales. |
| Trabajo fuera de la interacción | Cumple por inspección: lectura, edición, escritura y recarga están en el worker del paginador. |
| Agrupación de eventos | Cumple en la integración: conserva el tratamiento de Done de ext-workspace y la actualización existente del popup. No introduce esperas de agrupación. |
| Procesamiento visible | Cumple en la vista emergente: conserva su paginación; el conjunto está acotado a ocho escritorios más la tarjeta de creación. |
| Efectos preparados | No aplica: no se añaden efectos, imágenes ni decodificaciones. |

## Verificación pendiente

Por petición expresa del usuario, la compilación y la batería de verificación
quedan a su cargo. Se añadieron pruebas de regresión para un único escritorio,
el límite superior, la preservación del XML y elementos ausentes o autocerrados;
no se ejecutaron.

El entorno disponible informa `labwc 0.20.3`, pero no se ha realizado prueba
visual ni interactiva. Quedan pendientes Ubuntu/labwc 0.9.3 y Kali/labwc 0.20.3,
`./scripts/verify-limited.sh`, lint, release, auditorías de arquitectura y pruebas
de arena. También quedan pendientes las mediciones en frío/caliente de CPU,
memoria, latencia y tiempos de frame, cambios de escala/tema y la respuesta
mientras se recarga la configuración. No se certifica compatibilidad real sin
esas comprobaciones.

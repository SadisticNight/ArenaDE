# Preferencias: controles de ventana y navegación desplazable

## Cambios

`rx-settings` sigue usando `run_xdg_app`, que incorpora la barra de título
compartida de `core-ui`: minimizar, maximizar/restaurar y cerrar. Se habilita
`resizable` para que maximizar deje de estar desactivado y para permitir el
cambio de tamaño con los bordes de la ventana.

Las dos navegaciones laterales utilizan ahora `ListScrollState`: rueda,
arrastre del indicador y avance por páginas al pulsar la pista. La barra se
muestra cuando el contenido supera el espacio disponible. Personalización
conserva el espaciado habitual, con una altura mínima de fila de 36 píxeles
para evitar comprimir las opciones al reducir la ventana. Las listas internas
conservan sus estados de desplazamiento existentes. Este cambio no añade un
viewport general a todos los formularios de la derecha; su adaptación a tamaños
pequeños requiere comprobación visual.

El arrastre captura la liberación del botón para impedir que active opciones o
el botón Cerrar al terminar fuera de la barra. Al alternar entre las dos
navegaciones se reinicia el desplazamiento. Se corrige además el icono de
respaldo que faltaba para la última opción de Personalización y se elimina la
asignación global del título de categoría en cada frame.

## Revisión de gráficos y fluidez

| Técnica | Estado y alcance |
| --- | --- |
| Actualizar solo lo que cambia | Cumple en el cambio: el tamaño procede del canvas y el desplazamiento conserva su estado; cambiar de navegación lo reinicia y solicita repintado. |
| Redibujar por eventos | Cumple en las barras añadidas: `next_frame_in` solo solicita temporizador mientras hay interpolación pendiente; no se añade polling. |
| Cachés acotadas | Cumple en el cambio: se reutilizan texto e iconos existentes; no se añaden cachés ni recursos por fila. Comparación visual en frío/caliente pendiente. |
| Memoria preparada | Cumple en los datos añadidos: `ListScrollState` e `InlineStr` son estado en línea; el título no usa `format!`/`to_string`. Pendiente medir asignaciones indirectas del frame completo; no se afirma cero asignaciones globales. |
| Trabajo fuera de la interacción | No aplica al trabajo añadido: solo geometría y manejo de entrada; no se añaden consultas, procesos ni E/S. La carga previa de Preferencias no se audita aquí. |
| Agrupar actualizaciones | Cumple en el cambio: los temporizadores de las barras comparten el mínimo existente y avanzan dentro del mismo callback. |
| Procesar solo lo visible | Cumple en las navegaciones: se omiten filas fuera del viewport y se reserva espacio para la pista. Queda pendiente revisar visualmente la transición de las filas en los bordes. |
| Efectos preparados | No aplica al cambio: se conserva el mecanismo existente de materiales y no se añaden efectos. |

## Verificación

Por indicación del usuario, la compilación final queda a su cargo. Se interrumpió
la batería iniciada con `./scripts/verify-limited.sh` durante la fase de tests.
Las auditorías de arquitectura, dependencias e idiomas y una pasada de Clippy
habían terminado, pero **no constituyen validación del estado final**, que recibió
ajustes y un test adicional después. No se completó la batería ni la instalación.

Se añadió `compact_sidebar_scrolls_and_captures_release_outside_navigation` para
probar un canvas de 760 × 480, arrastre y liberación sobre Cerrar; queda pendiente
su ejecución junto con el resto de tests.

Entorno disponible identificado: Kali Rolling 2026.4, `labwc 0.20.3`,
wlroots 0.20.2. Identificar la versión no equivale a probar la interfaz.
Pendientes: interacción real en Kali/labwc 0.20.3 y Ubuntu/labwc 0.9.3,
maximizar/restaurar/minimizar/cerrar, rueda y arrastre, navegación por teclado,
ausencia de errores de protocolo, conservación de estética, formularios en
tamaños pequeños y respuesta con operaciones pendientes. También quedan
pendientes CPU/memoria en reposo, latencia y tiempos de frame en frío/caliente,
cambios de tema/escala y la batería completa con cuota del 50 % y un job.

## Integración del material de la cabecera

Preferencias solicita ahora blur mediante `wants_background_blur`, utilizando la
negociación existente de `core-ui` (ext-background-effect o el protocolo de KWin).
No se da por hecho que labwc exponga esos protocolos. La cabecera y el pie usan
el fondo de material ya preparado por `configure_material_source` y copiado por
`clear_window`, el mismo recurso que `rx-fm` emplea en sus barras mediante
`draw_material_surface`. La barra de título compartida ya utiliza
`configure_material` / `clear_window`. Se mantienen el tipo de material, la
opacidad y el radio elegidos por el usuario; no se fuerza Glass sobre Solid o
Mica ni se modifica la configuración global.

El área entre la cabecera y el pie se pinta opaca para conservar la legibilidad
de las opciones. Se elimina la asignación de alfa 225 que luego se sobrescribía
antes de dibujar. Cuando falta el protocolo de blur, Mica mantiene su fondo
preparado; no debe confundirse ese fondo desenfocado con blur dinámico de otras
ventanas. Glass conserva el comportamiento del material compartido y depende
del soporte del compositor para desenfocar lo que hay detrás.

Revisión del cambio de material:

| Técnica | Estado y alcance |
| --- | --- |
| Actualización por cambios | Cumple: se conservan la invalidación de material y la recarga de configuración existentes; no se recalcula el fondo en `frame`. |
| Dibujo por eventos | Cumple: no se añaden temporizadores ni polling; la negociación de blur solicita redibujado mediante `core-ui`. |
| Cachés acotadas | Cumple en la integración: se reutilizan la fuente y el buffer existentes, sin cachés adicionales. |
| Memoria preparada | Cumple en las operaciones añadidas: colores y rectángulo en pila, sin contenedores nuevos por frame; medición de asignaciones indirectas pendiente. |
| Trabajo fuera de interacción | Cumple en la integración: se conserva la preparación de material fuera de `frame`; no se añaden cargas ni desenfoques en dibujo o entrada. |
| Agrupación de eventos | No aplica: no se añaden colas ni acciones que agrupar; se conserva el ciclo compartido. |
| Procesamiento visible | No aplica al fondo rectangular: solo se pinta el área del canvas; no se añaden listas ni recorridos de datos. |
| Efectos preparados | Cumple: copia del fondo preparado y relleno del contenido; la cabecera usa el material existente. |

`rustfmt` y `git diff --check` realizados. Se añadió una comprobación de la
solicitud de blur al test existente de Apariencia. Por la instrucción del
usuario no se compiló ni ejecutó la batería para este cambio. Prueba real,
comparación con `rx-fm`, cambios Solid/Mica/Glass y de opacidad, mediciones en
frío/caliente, CPU/memoria, tema/escala y ambas versiones de labwc: pendientes.

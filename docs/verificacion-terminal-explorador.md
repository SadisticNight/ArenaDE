# Terminal nativa desde el explorador

## Causa y corrección

El proceso de `rx-fm` en Kali tenía un PATH sin `~/.local/bin`, aunque
`~/.local/bin/rx-terminal` existía y la configuración elegía `rx-terminal`.
El lanzador anterior probaba Kitty tras fallar la búsqueda por PATH.
Los tres accesos del explorador ahora usan `core_ui::applet_command` para
resolver la terminal nativa junto al ejecutable ArenaDE y le pasan el directorio
como argumento independiente. Se elimina el reemplazo por terminales externas.
Los errores de lanzamiento se conservan en stderr.

## Revisión de gráficos y fluidez

| Técnica | Resultado y alcance |
| --- | --- |
| Actualización por cambios | No aplica: no se modifican datos visuales ni invalidación. |
| Redibujado por eventos | No aplica: no se modifican redibujados ni temporizadores. |
| Cachés e invalidación | No aplica: lanzamiento puntual sin caché nueva. |
| Arenas y asignaciones indirectas | Cumple en el alcance: la resolución del ejecutable y construcción del comando permanecen en el worker, fuera de `frame`; se elimina un campo persistente innecesario. No se afirma cero asignaciones globales. |
| Trabajo fuera de la interacción | Cumple: resolución, lanzamiento y espera del proceso en el worker existente. |
| Agrupación de eventos | No aplica: cada activación explícita abre una terminal. |
| Procesamiento visible | No aplica: no se modifica recorrido ni dibujo de listas. |
| Efectos preparados | No aplica: no se modifican efectos. |

Sin nuevos temporizadores, polling, dependencias ni cambios de estética.
Las mediciones comparativas de latencia, CPU/memoria y frío/caliente quedan
pendientes: no se dispone aquí de instrumentación visual de la sesión nativa.

## Verificación

Se añade una regresión que comprueba la selección del applet nativo mediante
ruta absoluta y el directorio con espacios sin interpretación por shell.
Se inició la batería completa con `scripts/verify-limited.sh`; Clippy pasó,
pero no se obtuvo un resultado final de la batería. El usuario asumió la
compilación y verificación. No se certifica instalación ni validación completa.

Entorno identificado: Kali GNU/Linux 2026.4, `labwc 0.20.3`, sesión Wayland.
Pendiente la prueba visual e interactiva en esta sesión y en Ubuntu con
labwc 0.9.3: no hay control de escritorio nativo disponible en esta tarea.
La detección de versión no equivale a una prueba visual.

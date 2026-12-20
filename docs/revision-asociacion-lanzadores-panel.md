# Asociación de lanzadores y ventanas en rx-panel

Se conservan la ruta del lanzador, su identificador y StartupWMClass al cargar
el .desktop. La configuración conserva la ruta como cuarto campo opcional de
label|cmd|icon|desktop; los formatos anteriores siguen siendo admitidos.
La comparación usa los metadatos preparados, sin E/S ni asignaciones nuevas
en pinned_matches. separate_vm_task sigue excluyendo las consolas de VM.

## Revisión de gráficos y fluidez del cambio

| Técnica | Estado y alcance |
| --- | --- |
| Actualización por cambios | Cumple por inspección: los metadatos forman parte del estado comparado al recargar la configuración. |
| Redibujado por eventos | Cumple por inspección: se reutilizan los eventos existentes; sin temporizadores nuevos. |
| Cachés e invalidación | Cumple por inspección: identidad acotada en QuickLaunchEntry; se reconstruye al recargar configuración. Cambios externos del .desktop requieren esa recarga. |
| Arenas y asignaciones indirectas | Cumple en la comparación modificada: InlineStr persistente y operaciones sobre slices; no se añade asignación en frame. No se ha medido el heap global. |
| Trabajo fuera de interacción | Cumple en la comparación: lectura únicamente al cargar el lanzador, nunca por ventana ni por frame. La carga existente sigue siendo síncrona. |
| Agrupación de eventos | No aplica: no se modifica el procesamiento de eventos. |
| Procesamiento visible | No aplica: se conserva el recorrido existente y el límite de ocho anclados. |
| Efectos preparados | No aplica: no cambian dibujo ni efectos. |

## Verificación

Formato Rust y git diff --check: correctos. Se añadió una prueba de regresión
para metadatos genéricos, persistencia, apertura/minimización/cierre/reapertura
del administrador y dos consolas independientes. No ejecutada.

Por indicación del usuario, no se compila ni se ejecutan tests o la batería
completa. Quedan pendientes mediciones en frío/caliente, CPU/memoria en reposo,
interacción real y protocolo en Ubuntu labwc 0.9.3 y Kali labwc 0.20.3.
El entorno disponible es Kali con labwc 0.20.3 (consultado con labwc --version),
sin VirtualBox disponible en PATH; no se realizó prueba visual.

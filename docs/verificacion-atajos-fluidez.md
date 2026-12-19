# Revisión de gráficos y fluidez — ventana de atajos

Referencia: [Hoja de trucos — Gráficos y fluidez](hoja-trucos-graficos-fluidez.md).

Alcance: el editor de atajos de `rx-settings`, el guardado mediante «Aplicar» y el servicio `rx-globalkeys`. Se conserva la apariencia existente. Esta revisión de código no certifica el resto de las categorías de Preferencias ni el escritorio completo.

## Revisión por técnica

| Técnica | Estado de implementación | Evidencia y límite |
| --- | --- | --- |
| Actualizar solo lo que cambia | Cumple en el código revisado; medición pendiente | Las etiquetas se reutilizan mientras no cambie `ShortcutItem`. Una actualización idéntica no incrementa la generación de cambios. Las recargas de configuración sin cambios visuales no reconstruyen los materiales del editor. La generación del teclado de labwc conserva el contenido al repetirse y solo pide recarga si el archivo cambia. |
| Redibujar por eventos | Cumple en el código revisado; reposo pendiente de medir | El worker despierta la UI al terminar. No hay un temporizador para esperar resultados. `poll_background()` devuelve `false` si no cambió nada. `rx-globalkeys` recibe recargas por un canal; solo usa el plazo de 250 ms cuando tiene procesos hijos de acciones KWin que recoger. El desplazamiento conserva su animación finita. |
| Cachés acotadas | Cumple en el código revisado; pruebas frías/calientes pendientes | Hay 16 entradas inline para etiquetas. La clave es el contenido completo del atajo; la posición elige la ranura de reemplazo. Una edición, eliminación, restauración o sustitución de fila se reconoce al consultar el dato actual. Las etiquetas no incluyen medidas, fuente, escala ni colores: esas entradas siguen a cargo de `TextEngine`. |
| Memoria preparada | Pendiente de instrumentación del heap | Las etiquetas persistentes y los mensajes usan `InlineStr`; las copias temporales visibles usan `CycleArena`. Añadir/restaurar y clonar el snapshot de guardado se procesan fuera de `frame()`. La lista persistente existente sigue siendo un `Vec`, sin crecimiento dentro del dibujo. Hay un test de estabilidad de arena con 20.000 filas, que no demuestra por sí solo cero asignaciones indirectas del heap. |
| Trabajo pesado fuera de la interacción | Cumple para guardado/sincronización; comprobación interactiva pendiente | Un worker reutilizable guarda archivos, sincroniza componentes y espera/recoge el proceso `rx-globalkeys --apply`. Los canales tienen capacidad uno y la UI admite una operación activa. Se conserva la entrada mientras guarda. Cerrar durante un guardado difiere la salida sin hacer `join` en el hilo gráfico; un error deja la ventana abierta. La extracción de colores de fondos en otras categorías de Preferencias no forma parte de esta corrección. |
| Agrupar actualizaciones | Cumple en el código revisado; ráfagas pendientes de probar | «Aplicar» queda desactivado mientras hay una solicitud o guardado activo, sin acumular snapshots. Los cambios de atajos posteriores no se sobrescriben con la respuesta; el estado indica que siguen sin guardar. El canal del servicio de atajos tiene capacidad 64 y aplica contrapresión a las señales de teclado. |
| Procesar solo lo visible | Cumple en el código revisado; desplazamiento interactivo pendiente | `ListWidget::show_scrolled_with` prepara y dibuja solo las filas del viewport. Reutiliza la navegación, selección, rueda y scrollbar existentes. El test de lista grande comprueba la cantidad de filas preparadas al principio, en el medio y al final. |
| Preparar efectos gráficos | No aplica al cambio de atajos | No se añaden fondos, desenfoques ni efectos. Se reutilizan los recursos existentes y se evitan reconstrucciones al recibir una configuración visual idéntica. Las rutas de apariencia ajenas a esta revisión conservan sus pendientes propios. |

## Comprobaciones realizadas y pendientes

Se revisaron las rutas de llamadas y el diff, y se aplicó `rustfmt` a los archivos modificados. No se compiló ni se ejecutaron tests en esta iteración: el usuario indicó que realizará la compilación y verificación.

Los tests añadidos cubren preparación visible de listas grandes, invalidación y reemplazo de etiquetas, cola de guardado acotada/reutilizable, ausencia de temporizador y redibujo de fondo en reposo, edición diferida, cierre durante guardado, comparación de combinaciones con alias y estabilidad del XML de labwc. Están pendientes de ejecución.

Pendiente de verificar con `./scripts/verify-limited.sh`, un solo job y cuota agregada del 50 % de un núcleo, y de realizar las pruebas visuales e interactivas:

- Kali con labwc **0.20.3**: versión disponible identificada anteriormente; esta implementación nueva no se ha probado en una sesión gráfica.
- Ubuntu con labwc **0.9.3**: entorno no disponible en esta revisión; prueba pendiente.
- Comparación antes/después con el mismo contenido: apertura fría y caliente, reposo, escritura y captura rápida, ráfagas, desplazamiento de listas grandes, cambios de tema/escala y cierre con un guardado pendiente, incluidos errores de escritura y sincronización.
- Medir latencia de entrada, tiempos de frame y sus p95/p99 o máximos, CPU en reposo, memoria y asignaciones del heap tras calentamiento. No se han obtenido cifras y no se establecen umbrales inventados.
- En el equipo inspeccionado no había dispositivos `backlight`; la respuesta física de brillo requiere un equipo que los exponga.

La mejora está implementada y revisada estáticamente; no se considera verificada hasta completar las comprobaciones aplicables anteriores.

# Ajustes rápidos: revisión de gráficos y fluidez

Alcance: el panel existente de Ethernet/Wi-Fi, Bluetooth, accesibilidad, sonido,
proyección, brillo y volumen (`bins/rx-panel/src/quick_settings.rs`), su integración
con la barra y los mecanismos compartidos de despertar y carga de iconos de
`core-ui`. Se conserva su distribución, estética y menú contextual.

Esta revisión describe el código; **no certifica funcionamiento ni rendimiento**.
El usuario se encarga de compilar y verificar. No se ejecutaron compilaciones,
pruebas, mediciones ni sesiones gráficas para este cambio.

| Técnica de la hoja | Estado y evidencia | Limitación pendiente |
| --- | --- | --- |
| Actualizar solo lo que cambia | Cumple en el manejo de respuestas: `tick` consolida los mensajes y compara el estado final con el anterior; una respuesta idéntica no solicita dibujo. Brillo y volumen conservan el objetivo más reciente ante respuestas antiguas. | Medir redibujados reales; sigue habiendo invalidación de superficie completa cuando corresponde dibujar. |
| Redibujar por eventos | Cumple para resultados de ajustes e iconos: los workers notifican mediante `WakeHandle`; `LayerAppHandler::poll_background` importa resultados e invalida barra y popup. Se elimina el temporizador de audio de 16 ms. | Se conserva el tick general de la barra. El refresco de hardware de cinco segundos solo se solicita con ajustes abiertos, como respaldo para servicios sin suscripción integrada. Medir despertares y CPU. |
| Cachés acotadas | Cumple en código para iconos: caché compartida con capacidad fija y descarte LRU; solicitudes y resultados acotados. Las claves incluyen tamaño y color; el cambio de tema reemplaza la caché y conserva el despertar. La carga/decodificación ocurre en un worker en la barra real. | Verificar aperturas frías/calientes e invalidación de tema, escala, tamaño y fuente; inspeccionar también el comportamiento real de las cachés de texto. |
| Memoria preparada | Pendiente de medición completa. Estado de ajustes en arrays fijos e `InlineStr`; textos temporales mediante `CycleArena`; canales preparados antes de interactuar. Los resultados gráficos se importan fuera del dibujo. | Instrumentar asignaciones globales directas e indirectas, además de ejecutar las pruebas de estabilidad de arena. La estabilidad de arena por sí sola no prueba cero asignaciones globales. |
| Trabajo pesado fuera de la interacción | Cumple en el código de ajustes: comandos y lecturas de hardware en workers reutilizados; carga de iconos en segundo plano; canales acotados. Se evita una lectura completa duplicada por acción y se omite el redescubrimiento tras acciones que solo abren otra aplicación. | Probar servicios lentos o ausentes, navegación y cierre con trabajo pendiente. Los comandos conservan sus límites de tiempo; cerrar el popup no cancela una acción del sistema ya enviada. |
| Agrupar actualizaciones | Cumple en código: se consumen respuestas antes de decidir el redibujado; el volumen envía el primer cambio inmediatamente y conserva un único valor posterior pendiente. El refresco solicitado durante otra operación se difiere y usa la página más reciente. Las acciones explícitas mantienen el orden de la cola. | Verificar ráfagas de entrada, saturación, errores y el último valor aplicado. |
| Procesar solo lo visible | Cumple en las listas acotadas y sus tramos visibles. El worker solo prepara listas de Bluetooth en su página, salidas de sonido en Sonido y pantallas en Proyectar; las redes se necesitan en Inicio y Wi-Fi. Se conserva el estado preparado de las páginas ocultas hasta refrescarlas. | Comprobar desplazamiento, dispositivos que desaparecen y navegación rápida durante consultas. |
| Preparar efectos gráficos | Cumple en el uso del mecanismo existente: materiales preparados en `SurfaceCanvas`, reutilizados por el popup; el dibujo no vuelve a decodificar el fondo ni a calcular desenfoque. | Verificar cambios de material, tema y tamaño y medir coste de composición. No se cambió el efecto visual. |

## Pruebas preparadas, sin ejecutar

Además de las pruebas existentes de páginas, iconos y arena, se agregan casos para:

- Respuestas idénticas y ráfagas que terminan en el mismo estado sin redibujado.
- Arrastre de audio con un valor pendiente y descarte de respuestas anteriores.
- Una respuesta antigua de brillo mientras hay otro objetivo en curso.
- Refrescos diferidos que usan la última página solicitada.
- Ausencia de descubrimiento periódico al estar cerrados los ajustes.

La verificación pendiente es la batería completa `./scripts/verify-limited.sh`,
conforme a `AGENTS.md`, más las mediciones de primera apertura, calentamiento,
reposo, interacción rápida, tiempos de frame (p95/p99 o máximos), CPU y memoria.
No hay cifras medidas ni comparación antes/después en esta revisión.

También quedan pendientes las pruebas visuales e interactivas en **Ubuntu con
labwc 0.9.3** y **Kali con labwc 0.20.3**, registrando la versión efectiva.
Una sesión distinta, un test unitario o la prueba complementaria de KWin no
sustituyen esas comprobaciones.

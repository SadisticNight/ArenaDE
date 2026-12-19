# Revisión de desplegables de RX-Terminal

Los selectores de configuración mostraban una flecha pero recorrían los valores
con cada clic. Ahora abren una lista, confirman por clic o Enter y permiten cancelar
con Escape o clic exterior. El clic exterior se consume sin activar el fondo.
Se conserva la paleta de RX-Terminal y la persistencia mediante Guardar/Descartar.

Revisión estática de las técnicas de `hoja-trucos-graficos-fluidez.md`:

| Técnica | Estado y alcance |
| --- | --- |
| Actualización por cambios | Cumple: abrir y navegar no modifica el borrador; confirmar el mismo valor no marca cambios. Se cancela la lista al cambiar el área disponible. |
| Redibujado por eventos | Cumple: interacción y navegación despiertan la UI. Se reutiliza el temporizador de `ListScrollState` solamente mientras continúa su desplazamiento animado; no se añade polling. |
| Cachés e invalidación | Cumple: reutiliza `TextEngine` y las fuentes ya descubiertas al abrir configuración. No añade cachés de etiquetas; consulta los datos actuales del borrador. |
| Arenas y asignaciones indirectas | Cumple por inspección del código añadido: estado acotado en `SettingsUiState`, etiquetas prestadas y preparación de filas visibles con `ListWidget`. No construye vectores ni cadenas de opciones por frame. Pendiente medir asignaciones globales y estabilidad tras calentamiento; no se afirma cero asignaciones a partir de esta revisión. |
| Trabajo fuera de la interacción | Cumple: abrir listas no consulta disco, fuentes ni procesos; usa datos ya preparados. |
| Agrupación de eventos | Cumple: reutiliza la entrada acumulada y el dibujo de `core-ui`; las teclas del desplegable se enrutan a esa entrada antes de los atajos del terminal. |
| Procesamiento visible | Cumple: `ListWidget::show_scrolled_with` prepara únicamente las filas visibles, con scroll para acceder a todas las fuentes y opciones. |
| Efectos preparados | No aplica: no se añaden imágenes, desenfoques ni efectos gráficos. |

Se actualizó el test de fuentes para comprobar apertura sin modificación y selección
explícita, conservando herencia y serialización. Se añadió cobertura de navegación,
confirmación, cancelación y clic exterior sin activar controles de fondo.

Por petición del usuario, no se ejecutaron compilaciones ni pruebas. Quedan a su
cargo `./scripts/verify-limited.sh` y la comprobación visual e interactiva en Ubuntu
con labwc 0.9.3 y Kali con labwc 0.20.3, registrando `labwc --version` en cada uno.
No se verificó ninguna versión de labwc en esta tarea. Pendientes: listas largas,
primera apertura y aperturas calientes, cambios de escala/tamaño/tema, reposo y
cierre durante desplazamiento; medir CPU, memoria y latencia/frame times antes y
después. Solo se revisaron formato Rust y coherencia del diff.

# Revisión de gráficos y fluidez de rx-settings

Alcance: centro de configuración `bins/rx-settings`, sobre el árbol de trabajo actual.
Referencia: [hoja de gráficos y fluidez](hoja-trucos-graficos-fluidez.md).

Los estados siguientes describen la implementación revisada. No certifican el
binario instalado ni sustituyen las mediciones y pruebas visuales pendientes.

| Técnica | Estado | Implementación y límites |
| --- | --- | --- |
| Actualizar solo lo que cambia | Cumple en las rutas modificadas | El filtro MIME se prepara al cambiar el texto o la colección. La vista previa compara material, ruta y gradiente; la opacidad no invalida la textura. El motor de texto compartido conserva la responsabilidad sobre fuente, escala y tamaño. |
| Redibujar por eventos | Cumple en las rutas modificadas | Catálogos, brillo, autoarranque, materiales y selectores despiertan la UI al completar. No se añaden temporizadores periódicos. Los plazos cero despachan acciones pendientes; los temporizadores de desplazamiento duran mientras haya animación. Pendiente medir CPU y despertares del proceso completo en reposo. |
| Cachés acotadas | Cumple en las rutas modificadas | Un snapshot de colores, un material preparado y una petición/resultado pendiente por worker. El índice MIME conserva como máximo un índice por fila del modelo y se reconstruye únicamente al invalidarse. Se reutilizan `TextEngine`, `IconCache` y la caché de atajos existente. Pendiente comprobar visualmente cambios de tema, escala y fuente. |
| Memoria preparada | Pendiente de medición global | La inicial del avatar usa `InlineStr`; se elimina el `format!` del mensaje de selección de modo. Las filas visibles usan `CycleArena`. Añadir MIME y crear selectores se difiere fuera de `frame`. El índice y los modelos usan vectores persistentes preparados fuera del dibujo. No se afirma cero asignaciones globales indirectas sin instrumentación. |
| Trabajo pesado fuera de la interacción | Cumple en las rutas modificadas | Catálogos iniciales, consultas/escrituras de brillo, edición de autoarranque, extracción de colores y preparación de materiales se ejecutan en workers. La navegación y el cierre siguen disponibles durante la carga inicial; los controles de datos y Aplicar esperan a los catálogos reales. `--apply`, sin bucle gráfico, carga los modelos reales antes de guardar. El guardado calcula el acento a partir de su snapshot aunque la vista previa aún no haya terminado. |
| Agrupar actualizaciones | Cumple en las rutas modificadas | Brillo y vista previa reemplazan la única petición pendiente; se rechazan resultados obsoletos. Autoarranque admite una operación a la vez y publica el modelo tras confirmar la escritura. La UI consume resultados antes de dibujar. |
| Procesar solo lo visible | Cumple en las listas modificadas | Temas/iconos/cursor, autoarranque, aplicaciones instaladas y MIME usan `ListWidget::show_scrolled_with`. MIME no trunca a 128 resultados. Las listas pequeñas de plugins, entorno y quicklaunch siguen acotadas por sus datos inline; atajos conserva su procesamiento visible. |
| Preparar efectos gráficos | Cumple en las rutas modificadas | Decodificación, colores y desenfoque salen del frame y del temporizador. Se conserva el material anterior hasta recibir una vista previa válida. La caché de colores se invalida por ruta/gradiente; cambiar opacidad reutiliza textura. Pendiente comparar resultados fríos/calientes en pantalla. |

## Comprobaciones y pendientes

Por petición explícita del usuario no se ejecuta `verify-all.sh` ni
`verify-limited.sh`. Se realiza comprobación de compilación de `rx-settings`,
incluidos los tests, y Clippy de sus targets con `-D warnings`, bajo un job,
prioridad baja y una cuota de CPU del 50% de un núcleo.

Se añaden regresiones para la sustitución de ráfagas pendientes y cierre sin
esperar a E/S, invalidación de materiales y filtros/ediciones MIME con resultados
posteriores a la fila 128. Compilar los tests no equivale a ejecutarlos.

Quedan pendientes la batería completa y la ejecución de los tests, además de:

- Primera apertura y apertura caliente, navegación/cierre con operaciones pendientes,
  cambios de tema/escala/tamaño/fuente y ráfagas de entrada.
- Medición de latencia, tiempos de frame p95/p99/máximos, CPU/despertares en reposo,
  memoria estable y asignaciones globales directas e indirectas.
- Prueba visual e interactiva real en Ubuntu con labwc 0.9.3 y Kali con labwc
  0.20.3, incluyendo errores de protocolo y conservación de estética/comportamiento.

En esta sesión `labwc --version` informa 0.20.3. Esto identifica el ejecutable
disponible; no demuestra una sesión gráfica verificada ni compatibilidad con
Ubuntu/labwc 0.9.3.

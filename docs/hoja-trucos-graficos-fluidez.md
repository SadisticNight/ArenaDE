# Hoja de trucos — Gráficos y fluidez

Referencia de desarrollo y revisión para todas las interfaces de ArenaDE. El objetivo es responder inmediatamente al teclado y al ratón, mantener tiempos de frame estables y consumir pocos recursos en reposo, conservando la estética existente.

## Técnicas que revisar

| Técnica | Regla de implementación | Cómo comprobarla |
| --- | --- | --- |
| Actualizar solo lo que cambia | Comparar datos y marcar el estado afectado antes de recalcular texto, iconos o distribución. Invalidar también al cambiar tema, escala, tamaño o fuente. | Repetir un evento sin cambios no debe disparar trabajo visual innecesario; un cambio real debe verse inmediatamente. |
| Redibujar por eventos | Solicitar dibujo cuando cambia el contenido o hay una animación activa. Preferir señales y despertares de workers; justificar los temporizadores necesarios y detenerlos cuando ya no hagan falta. | Dejar la interfaz quieta y comprobar despertares, redibujados y CPU. No confundir un tick con un redibujado. |
| Cachés acotadas | Reutilizar medidas de texto, glifos, iconos, miniaturas y recursos preparados. Definir capacidad, clave, invalidación y descarte. | Comparar primera apertura y aperturas calientes; cambiar tema, escala y contenido sin mostrar resultados obsoletos ni crecimiento ilimitado. |
| Memoria preparada | Usar `CycleArena` para temporales y `FixedSlotArena` / `InlineStr` para estado persistente. Revisar también las funciones llamadas desde `frame(...)` para evitar asignaciones globales indirectas. | Verificar calentamiento y estabilidad posterior. Los tests de crecimiento de arena no prueban por sí solos cero asignaciones del heap global. |
| Trabajo pesado fuera de la interacción | Sacar lecturas de disco, decodificación, consultas bloqueantes y operaciones largas del camino de dibujo y entrada. Reutilizar workers y despertar la UI al recibir resultados. | Navegar, escribir y cerrar mientras hay trabajo pendiente; descartar respuestas antiguas y acotar colas para que no acumulen trabajo inútil. |
| Agrupar actualizaciones | Consumir cambios pendientes y consolidar el estado antes de dibujar. Conservar el orden de acciones relevantes y no añadir esperas perceptibles para agrupar. | Una ráfaga de eventos no debe provocar un dibujo completo por cada evento ni perder la última actualización. |
| Procesar solo lo visible | En listas grandes, limitar dibujo y, cuando corresponda, preparación de elementos al área visible y un margen acotado. Evitar recorrer todo el conjunto en cada frame. | Comparar desplazamiento en carpetas pequeñas y grandes; probar selección, búsqueda y cambios de tamaño. |
| Preparar efectos gráficos | Reutilizar fondos y efectos preparados; regenerarlos al cambiar sus entradas, fuera del frame habitual. | Comprobar que dibujo repetido no vuelve a decodificar imágenes ni calcular desenfoques. |

Aplicar las técnicas donde correspondan: una caché o un worker sin beneficio medido también puede añadir coste. Compartir mecanismos mediante `core-ui` cuando sea apropiado y evitar implementaciones duplicadas en cada panel.

## Referencias existentes en el código

Estas referencias identifican implementaciones y tests que consultar, no certifican que todos los componentes cumplan ni que los binarios instalados estén actualizados.

- `bins/rx-fm/src/directory.rs`: snapshots de directorios preparados en un worker, despertar de la UI y caché de filtros.
- `bins/rx-fm/src/lib.rs` y `extras.rs`: integración de trabajo en segundo plano, miniaturas y previsualizaciones. Consultar los tests `zero_arena_growth_over_100_frames_after_warmup` e `idle_frame_does_not_retrigger_poll_background_redraw`.
- `crates/core-ui/src/canvas.rs`: caché de disposición y medidas de texto, glifos y dibujo de fondos preparados.
- `crates/core-ui/src/icons.rs` e `icon_snapshot.rs`: caché acotada de iconos, carga en segundo plano y snapshots persistentes.
- `crates/core-ui/src/materials.rs`: carga e invalidación de materiales preparados.
- `crates/core-ui/src/wayland.rs`: gestión de `needs_redraw`, despertares y tiempos de espera. Revisar cada tipo de ventana: existen temporizadores y no se debe asumir ausencia total de polling.
- `bins/rx-panel/src/lib.rs`: detección de cambios en bandeja y estadísticas; conserva comprobaciones periódicas. Incluye `zero_arena_growth_over_100_frames_after_warmup`.
- `bins/rx-notify/src/lib.rs`: tests de estabilidad de arena para notificaciones y centro de acciones.

Artcraft figura como aplicación externa para abrir documentos. Sus técnicas internas quedan pendientes de inspección; no atribuirle mecanismos sin revisar su código.

## Verificación de cada cambio

1. Revisar cada técnica sobre el componente afectado y registrar **cumple**, **no aplica** (con motivo), o **pendiente** (con limitación concreta). No declarar una auditoría global a partir de un componente.
2. Comparar antes y después con el mismo contenido y entorno: primera apertura, calentamiento, reposo, interacción rápida y ráfagas de actualizaciones. Registrar latencia de entrada, tiempos de frame (incluidos p95/p99 o máximos cuando se puedan medir), CPU en reposo y memoria estable. Separar lo medido de la impresión visual; no inventar cifras ni umbrales universales.
3. Probar carpetas o listas grandes, cachés frías y calientes, cambios de tema/escala/tamaño y cierre con trabajo pendiente cuando sean aplicables. Comprobar ausencia de bloqueos, contenido obsoleto y acumulación de trabajo.
4. Para cambios en crates o binarios, ejecutar `./scripts/verify-limited.sh`, conforme a `AGENTS.md`, con un job y la cuota agregada del 50% de un núcleo. No sustituir la batería por una selección de tests.
5. Para UI o protocolos Wayland, realizar la prueba visual e interactiva en Ubuntu con labwc 0.9.3 y Kali con labwc 0.20.3. Registrar versión efectiva, entorno y pendientes; una versión o compositor distinto no demuestra compatibilidad con ambos.

No considerar una mejora verificada si faltan comprobaciones aplicables. Informar explícitamente qué quedó pendiente y por qué. Los cambios exclusivamente documentales requieren revisar enlaces, coherencia y diff; no requieren compilar por sí solos.

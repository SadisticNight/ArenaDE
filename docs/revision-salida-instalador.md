# Cuadro de salida de rx-install

La salida final se muestra en un cuadro de solo lectura, desplazable con rueda,
barra y flechas. «Copiar salida» copia todo el contenido retenido, también las
líneas fuera de la vista. Se conserva el límite existente: últimos 4000 bytes
del registro de APT. El cuadro no permite selección parcial de texto.

## Revisión de gráficos y fluidez

Estados de implementación revisados sobre rx-install; no equivalen a mediciones
ni a compatibilidad visual ya demostrada.

| Técnica | Estado | Aplicación y evidencia de código |
| --- | --- | --- |
| Actualizar solo lo que cambia | Cumple | Compara el resultado con details antes de reconstruir el índice. El frame no vuelve a contar ni buscar las líneas anteriores. El estado de desplazamiento persiste. |
| Redibujar por eventos | Cumple | Sin temporizadores añadidos. Resultados y copia despiertan la UI con WakeHandle; poll_background devuelve false cuando no recibe cambios. El bucle XDG de core-ui dibuja con needs_redraw. Existe un fallback compartido de consulta de configuración cada 400 ms si falla el watcher; no se añadió ni se puede afirmar ausencia global de polling. |
| Cachés acotadas e invalidación | Cumple | Índice fijo de 4096 posiciones u16 (8 KiB), sin crecimiento del heap. Se reconstruye al cambiar el texto; contenido vacío descarta las entradas anteriores por su contador. Las posiciones son bytes UTF-8 y no dependen de tema, escala o tamaño; el viewport se calcula con las dimensiones actuales y usa TextEngine/Theme de core-ui. |
| Memoria preparada | Cumple en el código añadido; medición pendiente | Texto persistente en InlineStr y metadatos en almacenamiento fijo dentro de Installer; sin Vec/String ni procesos/canales en frame. No necesita temporales de arena para indexar. Se valida as_str una vez para el cuerpo, evitando repetir la validación completa por fila. No se afirma cero asignaciones globales de las llamadas indirectas de dibujo. |
| Trabajo pesado fuera de la interacción | Cumple | APT, inspección y copia usan workers. El índice de como máximo 4096 bytes se prepara al recibir un texto diferente, fuera del frame. Copia con estado visible «Copiando…», sin bloquear la entrada y permitiendo cerrar la ventana. |
| Agrupar actualizaciones | Cumple | Una operación de copia a la vez y un resultado consolidado por operación, sin temporizador para agrupar ni colas de trabajo ilimitadas. |
| Procesar solo lo visible | Cumple | Acceso directo por índice a las filas de la página visible; no recorre las filas anteriores. El desplazamiento se limita al viewport actual. |
| Preparar efectos gráficos | No aplica | No introduce desenfoques, imágenes ni efectos nuevos. Conserva los colores y widgets del tema existente. |

El índice añade 8 KiB fijos por ventana a cambio de evitar recorridos repetidos
del registro al desplazar o redibujar. No se ha medido todavía el beneficio en
tiempo de frame. Se conserva wl-copy, la integración ya utilizada por el
escritorio; no se añade una dependencia nueva ni un proceso periódico.

## Comprobaciones y pendientes

- Aplicado rustfmt y revisado git diff --check, sin errores de espacios.
- Añadidos tests de equivalencia con str::lines para Unicode, CRLF, líneas
  vacías y salto final; invalidación al reemplazar contenido; capacidad máxima
  de 4096 líneas y acceso directo a la última; ausencia de redibujado solicitado
  por poll_background en 100 consultas sin cambios. No ejecutados todavía.
- Por indicación del usuario, la batería completa y el release quedan a su
  cargo. La ejecución anterior de verify-limited.sh se detuvo esperando el
  bloqueo de compilación, antes de completar Clippy. Los cambios nuevos no se
  han compilado ni se han probado en pantalla.
- Entorno disponible consultado anteriormente: labwc 0.20.3. Pendientes las
  sesiones reales Ubuntu/labwc 0.9.3 y Kali/labwc 0.20.3: rol y posición,
  rueda, arrastre, flechas, copia/pegado en otra aplicación, cierre durante una
  copia pendiente, estado de error de copia y ausencia de errores en stderr.
- Pendientes comparación antes/después con el mismo registro, frío/caliente,
  tema/escala, ráfagas de entrada y tamaño del viewport; latencia y tiempos
  de frame p95/p99, CPU/memoria en reposo y asignaciones globales indirectas.
  Los tests añadidos no sustituyen estas mediciones ni la batería completa.
- La ventana sigue siendo de tamaño fijo. No hay lista de carpetas, selección
  parcial ni búsqueda; no aplica probar esas funciones en este componente.

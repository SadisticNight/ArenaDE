# Revisión de luz nocturna — 2026-12-20

## Cambio y diagnóstico

La sesión disponible es Kali GNU/Linux 2026.4, labwc 0.20.3 y wlroots 0.20.2,
con DRM `vmwgfx`. El usuario informa que el botón no cambia la imagen. Una prueba
directa del protocolo en esa sesión confirma que anuncia una LUT de 256 entradas
y acepta `set_gamma` sin emitir `failed`, incluso después de esperar otro frame.
Esa aceptación no acredita un cambio visible: el fallback anterior solo se
activaba ante rechazo, por lo que no cubría este caso.

En equipos cuyos dispositivos DRM son exclusivamente `vmwgfx`, `WlrGammaState`
selecciona su overlay existente al conectar, si layer-shell está disponible.
No cambia la estética del panel ni añade dependencias o procesos. Equipos físicos,
mixtos o sin identificación suficiente conservan la selección anterior.
El overlay es un tinte cálido compuesto por el compositor; no equivale a una
transformación calibrada de temperatura de color por canal.

También se rebobina el descriptor de la LUT antes de enviarlo. Evita una lectura
vacía en implementaciones que usan la posición compartida del descriptor. La
prueba directa en labwc 0.20.3 acepta también el descriptor sin rebobinar: este
segundo cambio es de compatibilidad y no demuestra la causa del fallo local.

## Hoja de gráficos y fluidez

| Técnica | Estado | Aplicación al cambio |
| --- | --- | --- |
| Actualizar solo cambios | Cumple | Conserva las acciones existentes; la detección del driver ocurre una vez al conectar. |
| Redibujar por eventos | Cumple | El tinte se aplica por acción; no añade temporizadores ni polling. |
| Cachés acotadas | No aplica | No se añade caché; reutiliza las superficies por salida existentes. |
| Memoria preparada | Cumple en el cambio | Archivos y detección se ejecutan en el worker, fuera de `frame`; no se modifica el render del panel. No se midieron asignaciones globales. |
| Trabajo fuera de interacción | Cumple | Conserva el worker de ajustes rápidos y su canal acotado. |
| Agrupar actualizaciones | No aplica | No modifica las colas ni la agrupación existente. |
| Procesar solo visible | No aplica | No añade listas ni recorridos por frame; solo inspección inicial de dispositivos DRM. |
| Efectos preparados | Cumple | Reutiliza el buffer uniforme y la superficie de tinte existentes hasta la siguiente acción. |

## Verificación

- Regresión del descriptor: un descriptor duplicado debe entregar la tabla completa
  desde su posición actual, con luz nocturna, brillo y filtro de color.
- Regresión DRM: directorio vacío, VMware, conectores, render nodes, GPU física
  adicional y driver desconocido; no activar la excepción en equipos mixtos.
- Batería completa: en curso mediante `./scripts/verify-limited.sh`; Clippy release pasó sin warnings. La ejecución compartida registra sus resultados en `/tmp/arenade-languages-verify.log`. Respeta
  un job, prioridad baja y cuota del 50 % de un núcleo. La primera ejecución propia
  terminó por SIGTERM mientras esperaba el bloqueo; se sigue la ejecución
  compartida reiniciada después del cambio, sin compilaciones simultáneas.
- Prueba visual e interactiva Kali/labwc 0.20.3: pendiente con el binario actualizado.
- Ubuntu/labwc 0.9.3: pendiente; no hay una sesión de ese entorno disponible.
- Referencia de reposo antes del cambio: `rx-panel` PID 6019, muestra de 14,63 s,
  CPU del proceso 0,342 % de un núcleo y RSS de 16.252.928 bytes al principio
  y al final. Es una muestra puntual, no una garantía ni una medida del compositor.
  Comparación posterior, frío/caliente y latencias p95/p99: pendientes.
  No atribuir cifras a la inspección de código ni a los tests de arena.

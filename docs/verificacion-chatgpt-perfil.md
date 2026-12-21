# ChatGPT: app_id con perfil Chromium

La normalización compartida de core-ui elimina el sufijo ` (...)` únicamente
cuando el identificador termina en `)`, antes de quitar `.desktop` y `-app`.
Las rutas absolutas de iconos se conservan. La resolución del panel, los pines
y el fallback de IconCache reutilizan esa función sin nuevas asignaciones.
Las regresiones incluyen `chatgpt (/home/luis/.config/Codex)` y su combinación
con los sufijos de lanzador, además de las variantes anteriores.
El instalador establece `StartupWMClass=Chatgpt` en la sección principal de
los lanzadores de ChatGPT de usuario o copiados del sistema, conservando Exec
y el respaldo original.

## Revisión de gráficos y fluidez (alcance del cambio)

| Técnica | Estado y motivo |
| --- | --- |
| Actualización por cambios | Cumple: se conserva la resolución existente al cambiar la identidad; la normalización usa préstamos de texto. |
| Redibujado por eventos | Cumple: no se introducen redibujados, temporizadores ni polling. |
| Cachés e invalidación | Cumple: se reutilizan los índices y cachés existentes; no cambia su capacidad ni invalidación. |
| Arenas y asignaciones indirectas | Cumple en el cambio: normalización sin heap, sin cambios en frame ni en IconRef. Los tests de arena no demuestran cero asignaciones globales. |
| Trabajo fuera de la interacción | Cumple: no se añaden lecturas ni decodificación al renderizado; se conservan los workers existentes. |
| Agrupación de eventos | No aplica: no se modifica consumo ni orden de eventos. |
| Procesamiento visible | No aplica: no se modifican listas ni recorridos de dibujo. |
| Efectos preparados | No aplica: no se modifican efectos ni recursos gráficos. |

## Entornos y pruebas

Entorno disponible: Kali GNU/Linux Rolling 2026.4, `labwc 0.20.3`
(wlroots 0.20.2). Ubuntu/labwc 0.9.3 no está disponible en este equipo.
Pendiente la prueba visual e interactiva completa en ambas versiones,
incluidos clic, teclado, activación, cierre y controles de red.
Pendientes las mediciones comparativas en frío/caliente, latencia y percentiles
de frame, CPU/memoria en reposo y respuesta durante trabajo pendiente;
no se atribuyen cifras a la inspección de código ni a los tests unitarios.

Pruebas del instalador: 18 tests correctos (`python3 scripts/tests/test_install.py`).
Batería completa: iniciada con `./scripts/verify-limited.sh` (un job y
CPUQuota=50%). Auditorías y Clippy estricto correctos. Interrumpida durante
la compilación de tests a petición del usuario, que realizará la compilación
y verificación. No se completaron los tests del workspace, el build final
ni el smoke test Wayland. No se reinstaló ni reinició rx-panel; tras instalar,
reiniciarlo para cargar el binario nuevo.

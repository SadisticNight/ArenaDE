# Eliminación del cálculo sin uso de desktop_tiles

Alcance: se elimina de `rx-panel::popup_frame` una llamada a
`desktop_flyout_tiles` cuyo resultado no se usaba. La función solo lee el
estado y calcula un número; no tiene efectos secundarios. No se modifica
la disposición, apariencia, entrada ni el protocolo Wayland.

Revisión conforme a [Gráficos y fluidez](hoja-trucos-graficos-fluidez.md):

| Técnica | Evaluación para esta eliminación |
| --- | --- |
| Actualizar solo lo que cambia | Cumple por inspección: se elimina un cálculo redundante en cada dibujo del popup. |
| Redibujar por eventos | No aplica: no se cambian solicitudes de dibujo ni temporizadores. |
| Cachés e invalidación | No aplica: el cálculo eliminado no usa cachés. |
| Arenas y asignaciones indirectas | Cumple por inspección del código eliminado: solo aritmética y lecturas de campos; no se añaden asignaciones. |
| Trabajo fuera de la interacción | No aplica: no se añaden lecturas, decodificación ni operaciones bloqueantes. |
| Agrupación de eventos | No aplica: no se modifica el procesamiento de eventos. |
| Procesamiento visible | No aplica: no cambia el conjunto de escritorios dibujados. |
| Efectos preparados | No aplica: no se modifican imágenes ni efectos. |

No se atribuyen mejoras medidas de CPU, memoria o latencia a esta eliminación.
No corrige ni verifica el fallo de asociación del icono de ChatGPT en Ubuntu.
Las pruebas visuales de ese fallo en Ubuntu/labwc 0.9.3 y Kali/labwc 0.20.3
siguen pendientes; la versión local consultada es labwc 0.20.3 en Kali.

Verificación ejecutada: `./scripts/verify-limited.sh`, un job,
`CPUQuotaPerSecUSec=500ms` y `CPUWeight=1`. Las auditorías iniciales pasaron,
pero Clippy terminó con E0609 en `bins/rx-fm/src/lib.rs:3836`: un test accede
a `app.tab_mut().view`, campo inexistente en `TabState`. Los archivos de
`rx-fm` presentaban cambios externos a esta corrección y se conservaron.
Por este bloqueo no se alcanzaron los tests, la compilación release ni
la prueba anidada en KWin. Registro: `/tmp/arenade-verify-desktop-tiles.log`.

# Revisión de «Ocultar todos» en la bandeja

Alcance: botón adicional en el popup de iconos ocultos de `rx-panel`.
Referencia: [Hoja de trucos — Gráficos y fluidez](hoja-trucos-graficos-fluidez.md).
Se conserva el estilo de `ButtonWidget` y se amplía el popup 36 píxeles para
mantener el espacio de los iconos y añadir una segunda fila de acciones.
La acción oculta los iconos de aplicaciones presentes, conserva las preferencias
anteriores y excluye los controles nativos de audio, red y energía mediante
`set_tray_hidden`. El popup se cierra al activar la acción.

| Técnica | Estado en este cambio |
| --- | --- |
| Actualizar solo lo que cambia | Cumple por inspección: se omiten los iconos ya ocultos. |
| Redibujar por eventos | Cumple por inspección: acción al clic con cierre del popup; no se añaden temporizadores ni sondeos. |
| Cachés e invalidación | No aplica: se reutilizan botones y recursos del tema, sin nuevas cachés. |
| Memoria preparada | Cumple por inspección para la lista temporal de slots: `ArenaVec` en `Bump`, creada solo al pulsar. Las preferencias usan el `InlineStr` existente. Pendiente medir asignaciones indirectas, incluido el canal de guardado existente. |
| Trabajo pesado fuera de interacción | Cumple por inspección: se reutiliza el worker D-Bus para persistir las preferencias; no se escribe a disco desde el botón. |
| Agrupar actualizaciones | Cumple por inspección para el estado visual: se aplican todos los cambios antes de cerrar. El guardado existente envía una orden por icono modificado; conjunto limitado por la capacidad de la bandeja. |
| Procesar solo lo visible | No aplica a la acción masiva: debe recorrer todos los iconos registrados para ocultarlos. No se añade recorrido al dibujo habitual. |
| Preparar efectos gráficos | No aplica: no se añaden ni modifican efectos. |

Compilación y verificación a cargo del usuario por instrucción expresa. Quedan
pendientes `./scripts/verify-limited.sh`, la prueba visual e interactiva en Ubuntu
con labwc 0.9.3 y Kali con labwc 0.20.3, y las mediciones de CPU, memoria,
asignaciones y latencia en frío, tras calentamiento y en reposo. No se ha
verificado ninguna versión de labwc para este cambio. Comprobar ambos botones,
persistencia tras reiniciar el panel, tema/escala y que los controles nativos
permanecen visibles.

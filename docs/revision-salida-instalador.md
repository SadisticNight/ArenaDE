# Cuadro de salida de rx-install

La salida final se muestra en un cuadro de solo lectura, desplazable con rueda,
barra y flechas. «Copiar salida» copia todo el contenido retenido, también las
líneas fuera de la vista. Se conserva el límite existente: últimos 4000 bytes
del registro de APT. El cuadro no permite selección parcial de texto.

## Revisión de gráficos y fluidez

- Actualización por cambios: cumple; la recepción del resultado y la copia
  despiertan la ventana. El estado de desplazamiento persiste entre eventos.
- Redibujado por eventos: cumple en el cambio; no añade polling ni temporizadores.
- Cachés e invalidación: reutiliza TextEngine y el tema de core-ui; mediciones
  de caché fría/caliente pendientes.
- Arenas y asignaciones indirectas: estado acotado con InlineStr y escalares;
  el dibujo reutiliza widgets de core-ui. La creación de procesos, canales e I/O
  se ejecuta en poll_background y el worker. Pendiente medir asignaciones
  globales indirectas del renderizado; no se afirma cero asignaciones medidas.
- Trabajo fuera de la interacción: cumple; copia mediante wl-copy en un worker,
  con aviso de éxito o error. Reutiliza la integración existente del escritorio.
- Agrupación de eventos: cumple; una sola copia pendiente por vez y un resultado
  consolidado por operación.
- Procesamiento visible: cumple para dibujo; solo dibuja las filas visibles.
  El recorrido de líneas está acotado por los 4096 bytes del estado.
- Efectos preparados: no aplica; no se introducen efectos nuevos.

## Verificación pendiente

Por indicación del usuario, la verificación y el release quedan a su cargo.
La batería verify-limited.sh se detuvo antes de completar Clippy (esperaba el
bloqueo de compilación). Formato aplicado y diff sin errores de espacios.
El entorno disponible informa labwc 0.20.3; no se realizó prueba visual.
Pendientes Ubuntu/labwc 0.9.3 y Kali/labwc 0.20.3: dibujo, rueda, arrastre,
flechas, copia y pegado en otra aplicación, cierre y stderr. También quedan
pendientes CPU/memoria en reposo, respuesta con operaciones pendientes y
comparación en frío/caliente. No se preparó ni publicó un release.

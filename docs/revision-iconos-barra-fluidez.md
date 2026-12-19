# Revisión de iconos de la barra y fluidez

Alcance: resolución de iconos de ventanas en `rx-panel` y conexión de workers al
bucle de superficies persistentes en `core-ui`. Referencia:
[Hoja de trucos — Gráficos y fluidez](hoja-trucos-graficos-fluidez.md).

Esta revisión es de código. No certifica resultados de ejecución ni el resto del
panel. La compilación y verificación quedan a cargo del usuario por instrucción
expresa; no se ejecutaron para esta ampliación.

| Técnica | Estado y evidencia de implementación |
| --- | --- |
| Actualizar solo lo que cambia | Cumple por inspección: actualizar el título conserva el icono; las ventanas de la misma aplicación comparten el resultado. Solo se invalida dibujo al aplicar un icono diferente. |
| Redibujar por eventos | Cumple por inspección para los nuevos workers: duermen esperando solicitudes y despiertan el bucle mediante `WakeHandle`. No se añaden temporizadores. Los ticks existentes del panel permanecen fuera del alcance. |
| Cachés acotadas | Cumple por inspección: 64 asociaciones app ID → icono con descarte circular, incluidos resultados sin launcher; invalidación al recargar configuración. La caché de imágenes existente usa claves por nombre, tamaño y color e invalida al cambiar tema. |
| Memoria preparada | Cumple por inspección en la resolución añadida: solicitudes y resultados tienen capacidad fija para 32 aplicaciones, cadenas `InlineStr`, un buzón de última solicitud y un resultado. No se buscan launchers desde `frame()`. Pendiente medir asignaciones indirectas y estabilidad del panel completo. |
| Trabajo pesado fuera de interacción | Cumple por inspección en este alcance: lectura de launchers en `panel-task-icons`; búsqueda y decodificación de imágenes mediante el worker existente de `IconCache`. Los mutex del buzón solo protegen intercambios de datos fijos, nunca lecturas de disco. |
| Agrupar actualizaciones | Cumple por inspección: deduplicación de aplicaciones, una señal pendiente y sustitución de solicitudes por la última instantánea. Se descartan lotes superados y se aplican resultados antes de dibujar. |
| Procesar solo lo visible | No aplica a listas grandes: el conjunto ya está limitado a las 32 ventanas que admite el panel. Se preparan también iconos de escritorios no activos para disponer de ellos al cambiar de escritorio. |
| Preparar efectos gráficos | No aplica: no se modifican fondos ni efectos. Las imágenes se decodifican fuera del dibujo y reutilizan la caché existente. |

## Límites explícitos

- La asociación se refresca al recargar configuración o reiniciar el panel;
  no se añade un sondeo de directorios de aplicaciones. Cambiar un launcher
  externamente sin recargar puede conservar la asociación anterior en caché.
- Los nombres/rutas conservan el límite de 96 bytes de la caché de iconos existente.
  Se corrige el truncamiento previo a 48 bytes de la ruta de ChatGPT, sin afirmar
  soporte para rutas arbitrariamente largas.
- Si no se puede crear el worker de resolución, se registra el error y queda
  el nombre de aplicación como alternativa, sin búsqueda síncrona en la UI.

## Verificación pendiente

Se añadieron pruebas para conservación de rutas largas, cambios de título,
reutilización entre ventanas, caché e invalidación, descarte a capacidad fija,
coalescencia, resultados obsoletos y ausencia de redibujado por resultados iguales.
Están pendientes de ejecución.

El usuario ejecutará `./scripts/verify-limited.sh`. También quedan pendientes:

- Comparación antes/después de apertura fría y caliente, reposo, ráfagas de títulos,
  cierre o cambio de identidad mientras se resuelven iconos, tema, escala y tamaño.
- Mediciones de latencia, tiempos de frame, CPU, memoria y asignaciones del heap;
  no se han obtenido cifras.
- Prueba visual e interactiva en Ubuntu con labwc 0.9.3 y Kali con labwc 0.20.3,
  incluidos iconos de ChatGPT, clics, teclado, cierre y ausencia de errores Wayland.
  La versión observada previamente en este equipo fue labwc 0.20.3 en Kali;
  eso no valida los nuevos cambios ni sustituye la prueba en Ubuntu.

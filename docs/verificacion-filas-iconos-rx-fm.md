# Filas visibles de iconos en rx-fm

El cálculo anterior exigía un hueco después de la última fila y dibujaba solo filas completas. En un área de 524 px, con tarjetas de 160 px, separación de 8 px y márgenes de 12 px, descartaba la tercera fila aunque cabe (520 px en total).

Se cuentan las filas completas sin separación final para desplazamiento y revelado de la selección. El dibujo incluye además la fila parcialmente visible. Las regiones de interacción y destino de arrastre se recortan al área de contenido. La barra inferior se dibuja después del contenido, conservando su cobertura y apariencia. No cambia el tamaño de iconos, tarjetas, fuentes ni colores.

La prueba `icon_grid_uses_last_complete_row_and_draws_partial_row` usa 42 carpetas y un ancho de 880 px: verifica cinco elementos en la tercera fila a alturas de 524 y 400 px, y regiones de interacción de 160 y 52 px respectivamente.

## Revisión de gráficos y fluidez

| Técnica | Resultado para este cambio |
| --- | --- |
| Actualización por cambios | Cumple en el alcance del cambio: cálculo derivado del área actual en cada dibujo; no añade estado ni invalidaciones diferidas. |
| Redibujado por eventos | Cumple en el alcance del cambio: no añade temporizadores, polling ni peticiones de dibujo. |
| Cachés acotadas | No aplica al cálculo aritmético: conserva las rutas existentes de iconos, miniaturas y texto; no introduce cachés. |
| Memoria preparada | Cumple para el cálculo y recorte añadidos: escalares y rectángulos en pila. Queda pendiente medir las asignaciones indirectas al dibujar una fila adicional; no se afirma cero asignaciones globales. |
| Trabajo fuera de la interacción | Cumple en el alcance del cambio: no añade E/S ni decodificación síncrona; reutiliza las rutas existentes. |
| Agrupación de eventos | No aplica: no modifica recepción, orden ni consolidación de eventos. |
| Procesamiento visible | Cumple por inspección: dibuja únicamente las filas que intersectan el área visible, incluida la última parcial; interacción limitada a la parte visible. |
| Efectos preparados | No aplica: conserva los efectos existentes sin añadir preparación o regeneración. |

Pendientes de medición: CPU y memoria en reposo, latencia y tiempos de frame, cachés frías/calientes, carpetas grandes, cambios de tema/escala y cierre con operaciones pendientes. Las pruebas funcionales no sustituyen esas mediciones.

## Entornos y verificación

Entorno disponible: Kali GNU/Linux Rolling 2026.4, `labwc 0.20.3 (+xwayland +nls +rsvg +libsfdo) wlroots-0.20.2`. La sesión activa ejecuta labwc. Ubuntu con labwc 0.9.3 no está disponible en este entorno y queda pendiente.

Batería completa: `./scripts/verify-limited.sh`, con un job, prioridad baja y cuota de CPU del 50% de un núcleo. Auditorías iniciales y Clippy estricto en release completados sin errores. Batería detenida durante la compilación de tests por petición del usuario, quien realizará la compilación y verificación. Tests (incluida la regresión nueva), build final e instalación pendientes. Registro parcial en `/tmp/arenade-fm-verify.log`.

Prueba visual e interactiva en Kali: pendiente, a cargo del usuario junto con la compilación. Ubuntu: pendiente por falta del entorno de referencia.

# Recortes: Guardar como desde el explorador

El botón y Ctrl+Mayús+S abren directamente `rx-fm --save-file`, sin el
modal intermedio. El explorador conserva navegación, edición de nombre,
cancelación y confirmación de sobrescritura. La extensión elegida determina
la codificación PNG o JPEG (.png, .jpg, .jpeg). La codificación y escritura
se ejecutan después de elegir destino, en el worker existente.

## Revisión de gráficos y fluidez

| Técnica | Estado y alcance |
| --- | --- |
| Actualización por cambios | Cumple por inspección: la respuesta del selector cambia estado y solicita dibujo una sola vez. |
| Redibujado por eventos | Cumple por inspección: conserva canal y WakeHandle; no añade temporizadores ni polling periódico. |
| Cachés e invalidación | No aplica: no incorpora recursos ni cachés visuales; reutiliza rx-fm. |
| Arenas y asignaciones indirectas | Pendiente de medición del heap global: copia una instantánea al iniciar la acción, no por frame en reposo; elimina la codificación estimada del modal. No se afirma cero asignaciones globales. |
| Trabajo fuera de la interacción | Cumple para codificación, espera del selector y escritura en worker; la recomposición y copia inicial siguen en el hilo de UI, pendiente medir latencia con capturas grandes. |
| Agrupación de eventos | Cumple por inspección: solo admite un selector pendiente y consume un resultado. |
| Procesamiento visible | No aplica al editor modificado: se elimina un modal, sin añadir listas; no se certifica aquí el explorador. |
| Efectos preparados | No aplica: no añade efectos y elimina el fondo/sombra del modal. |

## Verificación y límites

La primera ejecución de `scripts/verify-limited.sh` se detuvo en Clippy por
`trim_split_whitespace` en `bins/rx-panel/src/desktops.rs:31`, un archivo
concurrente ajeno a este cambio. Una segunda ejecución se detuvo en Clippy
por la variable sin uso `desktop_tiles` en `bins/rx-panel/src/lib.rs:3932`.
Repetir la batería después de resolver los cambios concurrentes.

Entorno disponible: sesión ArenaDE con `WAYLAND_DISPLAY=wayland-0` y
`labwc --version`: 0.20.3. Pendientes pruebas visuales e interactivas con
los binarios actualizados en Kali/labwc 0.20.3 y Ubuntu/labwc 0.9.3;
no se certifica compatibilidad por comprobar únicamente la versión instalada.
Pendientes medidas antes/después de CPU, memoria, latencia y frames en frío,
caliente, reposo y cierre con trabajo pendiente. La revisión de código no
sustituye esas mediciones ni las pruebas reales de ambas versiones.

# Iconos de invitados VirtualBox

La identidad compartida de VirtualBox reconoce una consola; no decide el icono
del sistema invitado. Cada clave del worker incluye app_id, nombre de VM e is_vm.
El nombre se extrae del título quitando el sufijo de VirtualBox y el estado.
Se consulta la entrada de esa máquina en VirtualBox.xml y el OSType de su .vbox;
si no se encuentra, se conservan las heurísticas del nombre y el icono genérico.

Cambios: reconocimiento de títulos con y sin estado, variantes Oracle VM
VirtualBox, identidades reverse-DNS y perfiles normalizados, y VBOX_USER_HOME.
Las ventanas del administrador sin título de consola conservan su agrupación.
La prueba añadida usa tres VMs Lab1/Lab2/Lab3 con el mismo app_id y distintos
OSType Debian/Ubuntu/Fedora, y comprueba la aplicación de iconos al panel,
la separación de tareas y que no coincidan con el pin del administrador.
Otra regresión cubre siete invitados, estados y variantes de identidad/título.

## Revisión de gráficos y fluidez

| Técnica | Estado |
| --- | --- |
| Actualización por cambios | Cumple en código: misma clave por VM, sin recalcular por cambios del estado del título. |
| Redibujado por eventos | Cumple en código: sin nuevos temporizadores ni polling. |
| Cachés e invalidación | Cumple en código: se conserva la caché acotada del worker, incluyendo el nombre de VM en la clave. |
| Arenas y asignaciones indirectas | Cumple en el cambio: análisis del título por referencias, IconRef para iconos; sin trabajo nuevo en frame. No se midieron asignaciones globales. |
| Trabajo fuera de la interacción | Cumple en código: lecturas de configuración permanecen en el worker de iconos. |
| Agrupación de eventos | Cumple en código: se conserva el buzón que consolida solicitudes y descarta resultados antiguos. |
| Procesamiento visible | No aplica: no cambia el recorrido de dibujo ni la capacidad de ventanas. |
| Efectos preparados | No aplica: no cambia efectos ni imágenes. |

## Verificación pendiente

Por instrucción del usuario, compilación y verificación quedan a su cargo.
No se ejecutaron Clippy ni los tests nuevos ni la batería completa para este cambio.
Solo se ejecutaron rustfmt sobre el archivo modificado y git diff --check.
Pendientes ./scripts/verify-limited.sh, tests de core-ui/rx-panel/rx-menu,
python3 scripts/tests/test_install.py, mediciones frío/caliente y reposo,
y prueba visual/interactiva real en labwc 0.9.3 (Ubuntu) y 0.20.3 (Kali).
No se ha confirmado que estas variantes sean la causa del fallo observado
por el usuario: no hay una consola VirtualBox abierta en este entorno.
Tras compilar e instalar es necesario reiniciar rx-panel para cargar el cambio.

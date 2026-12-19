# Entradas independientes de máquinas virtuales en la barra

Cambio: `rx-panel` conserva un botón por ventana para las identidades de consola reconocidas: VirtualBoxVM, VirtualBox Machine, virtualbox-machine, vmware-vmx/mks, VMware View/Player, virt-viewer/remote-viewer y QEMU. Los gestores (VirtualBox Manager, VMware Workstation, virt-manager y Boxes) conservan la política normal de agrupación y anclaje, por aplicación. Para el identificador compartido VirtualBox se reconoce además el título de consola con el formato `nombre [estado] - …VirtualBox`. La clasificación se recalcula sobre el título actual, sin caché que pueda quedar obsoleta.

El cálculo de anchura usa la misma identidad que agrupación, previsualizaciones y acciones. No cambia colores, iconos ni menú contextual. La detección depende del app_id y título entregados por el compositor. Si un proveedor comparte identificador entre gestor y consola sin una señal reconocida (por ejemplo ciertas ventanas de virt-manager, Boxes o VMware), se conserva la agrupación normal: queda pendiente capturar sus metadatos reales y definir una distinción fiable; no se infiere el rol por exclusión de títulos traducidos. Las pestañas internas de una aplicación no son ventanas Wayland independientes y no pueden producir botones separados por este mecanismo.

## Revisión de técnicas

| Técnica | Estado y alcance |
| --- | --- |
| Actualización por cambios | Cumple para esta modificación: conserva los eventos de apertura, actualización y cierre existentes; no añade sondeos. |
| Redibujado por eventos | Cumple para esta modificación: no introduce solicitudes de dibujo ni temporizadores adicionales. |
| Cachés e invalidación | No aplica a la nueva clasificación: comparación de cadenas prestadas sin recursos cacheados. Conserva la resolución de iconos existente. |
| Arenas y asignaciones indirectas | Cumple por inspección del código añadido: comparaciones prestadas e `InlineStr` sin asignación global, usando las arenas existentes para los botones. Los tests de arena no prueban ausencia global de asignaciones en todo el frame. |
| Trabajo fuera de la interacción | Cumple: no añade E/S, procesos, decodificación ni trabajo bloqueante. |
| Agrupación de eventos | Cumple para esta modificación: conserva el procesamiento existente; únicamente separa la identidad de ventanas de VM. |
| Procesamiento visible | Cumple para esta modificación: conserva filtros por escritorio y límite espacial; almacenamiento de ventanas acotado a 32. |
| Efectos preparados | No aplica: no modifica ni introduce efectos gráficos. |

## Verificación

Se añade una regresión que dibuja dos ventanas del mismo proveedor con agrupación Always y lanzador anclado, comprueba dos botones y una ventana por grupo, y vuelve a dibujar tras cerrar una de ellas. Cubre identidades de consola VirtualBox, VMware, virt-viewer y QEMU. Se añade una regresión complementaria para comprobar que los gestores conservan agrupación y asociación con su lanzador anclado.

Entorno disponible: Kali GNU/Linux Rolling 2026.4; `labwc --version`: 0.20.3, wlroots 0.20.2. No hay ejecutables `virtualbox` ni `VBoxManage` disponibles en PATH. Pendiente prueba visual e interactiva con VMs reales en Kali/labwc 0.20.3 y Ubuntu/labwc 0.9.3; no se dispone aquí del segundo entorno. Pendientes mediciones comparativas en frío/caliente, latencia y p95/p99, CPU y memoria en reposo, y respuesta con operaciones pendientes. No se atribuyen mediciones de rendimiento a la inspección estática.

Se ejecutó `./scripts/verify-limited.sh` con un job, prioridad baja y CPUQuota=50%. Las auditorías iniciales pasaron; Clippy se detuvo en `rx-settings` por ausencia del módulo `shortcut_runtime` e importaciones sin uso. El panel llegó a comprobarse sin errores reportados. Se inició una ejecución de tests de `rx-panel` y `rx-notify`, cancelada a petición del usuario, que realizará la compilación y verificación. No se completaron tests ni build release en esta revisión.

Afinado posterior: por petición del usuario no se ejecutó compilación ni batería de verificación para esta revisión. Se formateó únicamente el archivo modificado y se revisó el diff; los tests añadidos quedan pendientes de ejecución por el usuario.

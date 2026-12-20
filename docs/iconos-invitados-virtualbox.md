# Iconos de sistemas invitados de VirtualBox

Colección ArenaDE-Cobre: Debian, Fedora, Windows, Ubuntu, Kali, Arch, openSUSE y Linux genérico. Cada símbolo conserva su silueta y colores, con cristal luminoso, biseles y reflejos iridiscentes como el icono de VirtualBox aprobado. Generados con la herramienta integrada `imagegen`.

Los PNG RGBA transparentes se guardan en `assets/icons/ArenaDE-Cobre/scalable/apps/vbox-<sistema>.png` (256 px) y `assets/icons/ArenaDE-Cobre/32x32/apps/vbox-<sistema>.png` (32 px). Los identificadores son `debian`, `fedora`, `windows`, `ubuntu`, `kali`, `arch`, `opensuse` y `linux`.

## Aplicación a una VM

Con la VM apagada, VirtualBox permite asignar un PNG mediante `VBoxManage modifyvm --icon-file`. Ejemplo desde la raíz del repositorio:

```bash
VBoxManage modifyvm "Debian" --icon-file="$PWD/assets/icons/ArenaDE-Cobre/scalable/apps/vbox-debian.png"
```

Usar el nombre real de la VM y la ruta absoluta del icono elegido. Mantener el PNG en esa ubicación. La colección no modifica configuraciones de máquinas existentes ni sustituye los recursos internos de VirtualBox. Añadir los PNG al tema no selecciona automáticamente un icono por sistema invitado en la barra de ArenaDE.

Referencia: [VBoxManage, manual de Oracle](https://docs.oracle.com/en/virtualization/virtualbox/7.1/user/vboxmanage.html).

## Alcance de la revisión gráfica

Consultada `hoja-trucos-graficos-fluidez.md`. Esta entrega añade imágenes estáticas y documentación, sin cambios de código, renderizado, entrada ni protocolos. Actualización por cambios, redibujado por eventos, cachés e invalidación, arenas, trabajo fuera de la interacción, agrupación de eventos y procesamiento visible: **no aplica**, porque no se modifica su implementación ni se añade trabajo de ejecución. Efectos preparados: **cumple** para los nuevos recursos, pues reflejos y biseles están horneados en los PNG y no requieren efectos por frame.

Comprobación de archivos: dimensiones y canal alfa de los PNG, inspección visual de las imágenes. No se atribuyen resultados de rendimiento a estas comprobaciones. Pendiente aplicación e inspección en VMs reales: `VBoxManage` no está disponible en el entorno de creación. Pendiente comprobación visual en Ubuntu/labwc 0.9.3 y Kali/labwc 0.20.3; no se ejecutaron sesiones de compositor para esta entrega de recursos.

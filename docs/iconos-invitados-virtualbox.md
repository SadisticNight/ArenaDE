# Iconos de sistemas invitados de VirtualBox

Colección ArenaDE-Cobre: Debian, Fedora, Windows, Ubuntu, Kali, Arch, openSUSE y Linux genérico. Cada símbolo conserva su silueta y colores, con cristal luminoso, biseles y reflejos iridiscentes como el icono de VirtualBox aprobado. Generados con la herramienta integrada `imagegen`.

Los PNG RGBA transparentes se guardan en `assets/icons/ArenaDE-Cobre/scalable/apps/vbox-<sistema>.png` (256 px) y `assets/icons/ArenaDE-Cobre/32x32/apps/vbox-<sistema>.png` (32 px). Los identificadores son `debian`, `fedora`, `windows`, `ubuntu`, `kali`, `arch`, `opensuse` y `linux`.

## Aplicación a una VM

Corrección de despliegue de Kali: la barra usa `ArenaDE-Cobre-Panel/32x32/apps/vbox-kali.png`, que conservaba el dragón anterior. Se sincronizó con el PNG de 32 px del tema principal, y se actualizaron las tres copias instaladas de Kali en ambos temas. La resolución por título y metadatos ya selecciona `vbox-kali`; no se modificó código. Se regeneró la caché GTK del tema del panel (correcta); la herramienta GTK rechazó la del tema principal como inválida, pendiente de revisión independiente. Se solicitó el reinicio del panel supervisado para descartar su raster en memoria. La comprobación visual final queda a cargo del usuario.

Revisión de Kali: se reemplazó el dragón genérico por una adaptación cristalina de la silueta oficial obtenida de `https://www.kali.org/images/kali-dragon-icon.svg`: trazos blancos/plateados, cuernos largos hacia la izquierda, cuerpo fino y arco azul posterior. Se modificaron únicamente los dos PNG `vbox-kali`. Las variantes compuestas VirtualBox+Ubuntu y VirtualBox+Kali descartadas no se instalaron y sus imágenes generadas se eliminaron. Ubuntu conserva su icono anterior. Prompt de esta revisión: reproducir fielmente la geometría del dragón oficial en cristal blanco/plateado, arco zafiro, biseles luminosos y reflejos iridiscentes, exterior transparente; herramienta integrada `imagegen`.

La barra actual ya resuelve `vbox-kali` y `vbox-ubuntu` para las VMs reconocidas; esta revisión solo sustituye el recurso gráfico de Kali. Verificación de dimensiones, RGBA y transparencia completada; tests, compilación y comprobación en sesión real quedan a cargo del usuario por su instrucción en este chat.

Con la VM apagada, VirtualBox permite asignar un PNG mediante `VBoxManage modifyvm --icon-file`. Ejemplo desde la raíz del repositorio:

```bash
VBoxManage modifyvm "Debian" --icon-file="$PWD/assets/icons/ArenaDE-Cobre/scalable/apps/vbox-debian.png"
```

Usar el nombre real de la VM y la ruta absoluta del icono elegido. Mantener el PNG en esa ubicación. La colección no modifica configuraciones de máquinas existentes ni sustituye los recursos internos de VirtualBox. Añadir los PNG al tema no selecciona automáticamente un icono por sistema invitado en la barra de ArenaDE.

Referencia: [VBoxManage, manual de Oracle](https://docs.oracle.com/en/virtualization/virtualbox/7.1/user/vboxmanage.html).

## Alcance de la revisión gráfica

Consultada `hoja-trucos-graficos-fluidez.md`. Esta entrega añade imágenes estáticas y documentación, sin cambios de código, renderizado, entrada ni protocolos. Actualización por cambios, redibujado por eventos, cachés e invalidación, arenas, trabajo fuera de la interacción, agrupación de eventos y procesamiento visible: **no aplica**, porque no se modifica su implementación ni se añade trabajo de ejecución. Efectos preparados: **cumple** para los nuevos recursos, pues reflejos y biseles están horneados en los PNG y no requieren efectos por frame.

Comprobación de archivos: dimensiones y canal alfa de los PNG, inspección visual de las imágenes. No se atribuyen resultados de rendimiento a estas comprobaciones. Pendiente aplicación e inspección en VMs reales: `VBoxManage` no está disponible en el entorno de creación. Pendiente comprobación visual en Ubuntu/labwc 0.9.3 y Kali/labwc 0.20.3; no se ejecutaron sesiones de compositor para esta entrega de recursos.

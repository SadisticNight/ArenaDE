# rx-terminal

Terminal Wayland multi-pestaña y multipanel para ArenaDE, escrita en 100% Safe Rust (`#![forbid(unsafe_code)]`), diseñada 1:1 siguiendo la estética **Windows 11 Fluent** y la experiencia de **Microsoft Windows Terminal**, con soporte nativo para **Zsh** (perfil principal predeterminado), **Bash**, **PowerShell (`pwsh`)**, **Fish** y **POSIX Shell (`sh`)**.

```sh
rx-terminal
rx-terminal -e /bin/sh -c 'printf "Hola\n"; exec /bin/sh'
```

## Características principales

- **Barra de títulos CSD Windows 11 + Pestañas integradas:** pestañas redondeadas Fluent con icono de perfil, indicador de progreso (`OSC 9;4`), barra de desplazamiento con marcas (`OSC 133` y coincidencias de búsqueda), botón `+` + selector `▾` de perfiles, reordenado por arrastre, renombrado inline y menú contextual con paleta de 16 colores de Windows Terminal.
- **Perfiles y esquemas oficiales de Windows Terminal:** autodetección de `/usr/bin/zsh` (predeterminado), `/usr/bin/bash`, `/usr/bin/pwsh`, `/usr/bin/fish` y `/bin/sh`, junto a los 13 esquemas de color de `defaults.json` (*Campbell*, *Campbell Powershell*, *One Half Dark/Light*, *Solarized Dark/Light*, *Tango Dark/Light*, *Vintage*, *Dark+*, *VSCode Dark Modern*, *Dimidium*, *Kali Dark*).
- **Configuración interactiva (`Ctrl+,`) y JSONC:** pestaña gráfica de Configuración con navegación lateral, tarjetas Fluent, selector de esquemas y persistencia atómica en `~/.config/arenade/terminal/settings.json` (`Ctrl+Shift+,` abre el JSON).
- **Paleta de comandos (`Ctrl+Shift+P`):** búsqueda fuzzy, badges de atajos y modo línea de comandos `>` (`> new-tab`, `> split-pane -H`, `> split-pane -V`, `> focus-tab 1`).
- **Paneles divididos (Splits):** `Alt+Shift+D` (auto), `Alt+Shift++` (derecha), `Alt+Shift+-` (abajo), `Alt+Flechas` (foco), `Alt+Shift+Flechas` (redimensionar), `Ctrl+Shift+W` (cerrar panel), con atenuado de paneles inactivos.
- **Búsqueda flotante (`Ctrl+Shift+F`):** contador de coincidencias, `↑`/`↓`, `Aa` (mayúsculas) y `.*` (expresiones).
- **Integración con Zsh y Bash:** hooks livianos (`OSC 7` para CWD en duplicar/dividir pestañas y `OSC 133;A/C/D` para marcas de prompt/estado) compatibles con Powerlevel10k, Oh-My-Zsh y Starship.
- **Motor VT/PTY:** `portable-pty` + `vt100` (Unicode/CJK/emoji, ligaduras opcionales, 6 formas de cursor WT, `OSC 8` enlaces, `OSC 9;4`/`9;9`/`52`, ratón SGR/píxel e IME Wayland).

Los ajustes principales de `tarenaconf` están en **Ctrl+, → Apariencia**:
idioma, familia monoespaciada, tamaño de fuente, transparencia y paso de zoom
para `Ctrl++`, `Ctrl+-` y sus equivalentes del teclado numérico. Cada clic en la
familia recorre las fuentes cargadas por el motor, sin escanear fontconfig.
**Guardar** aplica y conserva la selección; **Descartar** cancela los cambios.
Los cambios generales actualizan los perfiles que conservaban los valores
predeterminados anteriores; los perfiles también tienen controles individuales.

El servidor gráfico y la sincronización se muestran como información: la terminal
nativa usa Wayland y los callbacks de frame del compositor. Las antiguas claves
`linux_display_server` y `sync_to_monitor` no seleccionaban otro backend ni
cambiaban esa sincronización.

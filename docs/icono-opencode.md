# Icono de OpenCode

Adaptación artística para ArenaDE-Cobre del [logo de OpenCode](https://opencode.ai/brand). Generado con la herramienta integrada `imagegen`: cristal blanco y ahumado, biseles luminosos y reflejos iridiscentes; conserva la silueta rectangular del símbolo.

Archivos: `assets/icons/ArenaDE-Cobre/scalable/apps/opencode.png` (256 px) y `assets/icons/ArenaDE-Cobre/32x32/apps/opencode.png` (32 px), RGBA con exterior transparente. Alias relativos: `OpenCode.png`, `ai.opencode.desktop.png` y `opencode-desktop.png`. Los lanzadores instalados usan `Icon=opencode`; no se modifican sus archivos `.desktop`.

## Revisión de gráficos y fluidez

Consultada `hoja-trucos-graficos-fluidez.md`. Actualización por cambios, redibujado por eventos, cachés e invalidación, arenas y asignaciones indirectas, trabajo fuera de la interacción, agrupación de eventos y procesamiento visible: **no aplica** a esta entrega de PNG y enlaces estáticos; no se modifica código ni se añade trabajo de ejecución. Efectos preparados: **cumple** para los nuevos recursos; reflejos y biseles están incluidos en los PNG.

Dimensiones, RGBA y transparencia comprobados. La inspección de PNG no demuestra rendimiento ni integración en una sesión. Entorno disponible: Kali Rolling 2026.4, labwc 0.20.3, wlroots 0.20.2. Pendiente inspección del icono dentro de sesiones reales de ArenaDE en Kali/labwc 0.20.3 y Ubuntu/labwc 0.9.3. No se compilaron cambios propios en crates o binarios.

## Verificación de regresión

Se inició `cargo test --release -p core-ui -p rx-panel -p rx-menu` con un job, prioridad baja y CPUQuota=50%. Se canceló durante la compilación a petición del usuario, que realizará la verificación y el release. No se completaron los tests de Cargo ni se ejecutó `python3 scripts/tests/test_install.py`.

## Prompt final

```text
Use case: logo-brand. Create a custom OpenCode desktop icon for ArenaDE. IMAGE 1 is the OFFICIAL SUBJECT REFERENCE: preserve its exact simple 4:5 tall rectangular geometric OpenCode symbol, thick white square-cornered rectangular border, narrow dark horizontal upper inner slot and taller smoky grey lower inner panel. The outer light area in the reference is the actual thick logo frame, not a separate background. IMAGE 2 is MATERIAL reference only: match the clear optical crystal quality, luminous icy white bevels, internal reflections and fine cyan/magenta/violet spectral edge glints of the VirtualBox letters. Render OpenCode's own thick rectangular logo frame in clear icy silver/white optical glass, the interior lower panel in semi-transparent smoky quartz, the upper slot dark with clear depth. Keep OpenCode's neutral white/charcoal identity; prismatic edge reflections only, not saturated orange or blue main colors. Exact straight-on geometry with square corners, 4:5 symbol proportions, centered with 12% transparent margins on a square canvas. No wordmark, no extra letters, no added border outside the actual logo, no cube, no hexagon, no plaque, no pedestal, no backdrop. True transparent exterior background. Elegant refractive cut glass, sharp crisp small desktop icon readable at 32px. Preserve reference geometry over ornament.
```

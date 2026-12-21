# Bandeja: batería, Recortes y ESP

Batería y Recortes usan la bandeja ocultable existente, a la izquierda de
«Iconos ocultos». ESP se dibuja por separado inmediatamente a la izquierda
de RX-NET y no participa en los gestos de ocultación. Se conservan tema,
iconos, menú contextual y acciones de los controles.

Recortes ocupa un slot nativo acotado, creado al cargar la configuración
cuando están habilitados `tray` y `screenshot`. No necesita servicio D-Bus,
worker ni temporizador nuevos. Sin bandeja conserva su botón independiente.

## Revisión de gráficos y fluidez

| Técnica | Estado y alcance |
| --- | --- |
| Actualización por cambios | Cumple en el cambio: el slot de Recortes se sincroniza al construir/recargar configuración, sin recrearlo por frame. |
| Redibujado por eventos | Cumple en el cambio: reutiliza entrada e invalidación existentes; no añade polling. El polling previo del panel permanece. |
| Cachés acotadas | Cumple: conserva IconCache y el icono existente de Recortes; no introduce cachés. |
| Arenas y asignaciones indirectas | Cumple en el estado añadido: FixedSlotArena e InlineStr; reutiliza ArenaVec en CycleArena para disposición y popup. Pendiente medir heap global; el crecimiento de arena no lo demuestra. |
| Trabajo fuera de interacción | Cumple: no añade disco, decodificación ni consultas bloqueantes al dibujo; la captura sigue lanzándose solo al pulsar. |
| Agrupación de eventos | Cumple: conserva el drenado existente de eventos y los gestos nativos de bandeja. |
| Procesamiento visible | Cumple: mantiene VISIBLE_TRAY_ITEMS y el popup acotado por los slots disponibles. |
| Efectos preparados | No aplica: no cambia fondos ni efectos. |

## Verificación

Prueba de regresión `power_and_screenshot_hide_left_of_fixed_keyboard_and_network`:
orden, ocultación/restauración de batería y Recortes, persistencia visual de ESP
y ausencia de duplicación de Recortes al recargar configuración. Se mantienen
las pruebas existentes de arrastre, iconos largos y crecimiento de arenas.

Entorno disponible: Kali Rolling, labwc 0.20.3 (wlroots 0.20.2), comprobado
con `labwc --version`. Pendiente prueba visual e interactiva del cambio en
Kali y en Ubuntu/labwc 0.9.3; este último entorno no está disponible aquí.
Pendientes mediciones comparativas de frío/caliente, latencia, CPU y memoria
en reposo; no se presentan observaciones visuales como mediciones.

Se inició `./scripts/verify-limited.sh`: pasaron las auditorías de arquitectura,
i18n y Clippy estricto en release. Se detuvo durante la compilación de tests
por indicación del usuario, que realizará la compilación y verificación.
La prueba de regresión nueva todavía no tiene resultado de ejecución; tampoco
se completaron el build final, la instalación ni la prueba de KWin.

## Restauración por arrastre desde los iconos ocultos

Se detectó que el gesto convertía coordenadas locales con la posición solicitada
al abrir el popup, ignorando los ajustes de posición de labwc. `core-ui` ahora
comunica los límites reales recibidos en `xdg_popup.configure`; la bandeja los
usa para el arrastre, la figura del icono y las zonas de destino. La geometría
se invalida al abrir/cerrar el popup. Se añadió una regresión con popup desplazado
y con popup invertido al otro lado de la barra, incluyendo Release + Leave.

Revisión del cambio: actualización por cambios y redibujado por eventos
**cumple** (notificación en configure, sin polling); memoria preparada **cumple**
(un Option<UiRect> fijo, sin asignaciones nuevas en el gesto); cachés **no aplica**
(no añade recursos); trabajo pesado fuera de interacción **cumple** (solo
aritmética); agrupación **cumple** (conserva coordenadas de Release + Leave);
procesamiento visible y efectos preparados **no aplica** (no cambia listas,
dibujo ni efectos). Mediciones de fluidez, pruebas reales en ambas versiones
de labwc y batería completa **pendientes**: el usuario indicó que compila y
verifica; no se ejecutaron compilaciones ni tests para este ajuste.

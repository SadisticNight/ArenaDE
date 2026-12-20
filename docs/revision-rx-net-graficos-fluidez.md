# Revisión de gráficos y fluidez de rx-net

Fecha: 2026-12-19. Alcance: menús nativos, panel de cinco pestañas, editor de conexiones, diálogo de secretos y recepción de señales de la bandeja.

## Cambios

- Las consultas y operaciones de NetworkManager, ModemManager y BlueZ, así como la importación de VPN, se ejecutan en un worker reutilizado con conexión D-Bus persistente. Peticiones y respuestas usan canales de capacidad uno; los argumentos se copian en `InlineStr` y se rechazan si exceden su capacidad.
- El panel y el menú importan resultados antes de dibujar y comparan el contenido del snapshot. Las respuestas repetidas sin cambios no invalidan el panel. La selección de red se conserva cuando cambia el orden de intensidad; las respuestas no borran texto nuevo escrito durante una operación.
- La apertura del menú ya no espera una consulta D-Bus: muestra carga y ajusta la geometría al recibir datos. Las acciones del menú y el lanzamiento del editor se despachan fuera de `frame`.
- Los cambios de NetworkManager despiertan la UI, incluidos objetos secundarios de dispositivos, AP y perfiles. Una marca atómica agrupa ráfagas. Se mantiene una consulta de respaldo cada 30 segundos para recuperar señales perdidas y observar cambios de BlueZ/ModemManager que no emiten señales de NetworkManager.
- La clave de actualización SNI incluye el contenido de todos los snapshots, no solo sus cantidades: sustituir una red o perfil manteniendo el mismo número de filas invalida también la bandeja. Se comprueba con un test específico.
- Los ticks de 250 ms del menú comprueban el cierre solicitado por el socket; los de 500 ms del panel permiten comprobar el respaldo, sin dibujar por el mero paso del tiempo. El diálogo de secretos tampoco solicita redibujados periódicos. La bandeja conserva su respaldo existente de cuatro segundos; sus señales también se agrupan.
- Menús y editor reutilizan `IconCache::new_persistent_background`: resolución y rasterizado en segundo plano, snapshots validados, clave por recurso/tamaño/tinte y descarte LRU. Se conservan tema, iconos, colores y disposición.

## Técnicas de la hoja

| Técnica | Estado | Evidencia y límites |
| --- | --- | --- |
| Actualizar solo lo que cambia | Cumple en los snapshots del panel y del menú | `NetState::same_content` compara escalares y colecciones; tests de snapshots repetidos y selección tras reordenación. La escala, tamaño y configuración siguen el ciclo de invalidación de `core-ui`; falta completar su matriz visual. |
| Redibujar por eventos | Cumple en panel, menú y diálogo de secretos | `on_tick` deja de devolver `true` incondicionalmente; resultados e iconos despiertan el bucle. Los temporizadores conservados están justificados arriba. La bandeja conserva su polling de respaldo. |
| Cachés acotadas | Cumple en implementación; validación visual parcial | Caché compartida de 512 slots, con carga asíncrona y snapshots. No se añade otra caché de texto: se reutiliza `TextEngine`. Falta completar cambios de escala, tema y fuentes en ambos entornos de referencia. |
| Memoria preparada | Pendiente de certificación completa | Snapshots en `FixedSlotArena`, estado y acciones en `InlineStr`, temporales en `Bump`. Los tests de estabilidad de arena no certifican cero asignaciones globales indirectas, especialmente en cachés frías y dependencias compartidas. |
| Trabajo pesado fuera de la interacción | Cumple para consultas, operaciones, importación e iconos | Worker persistente con canales acotados; despacho de acciones fuera del dibujo. Las operaciones siguen sujetas al timeout de D-Bus. El cierre no espera un `join` del worker. |
| Agrupar actualizaciones | Cumple en implementación | Señales consolidadas con marca atómica; una petición pendiente; tests de ráfagas y conservación de la primera acción. Las peticiones del panel que llegan mientras está ocupado reciben un aviso para reintentar. |
| Procesar solo lo visible | Cumple con conjuntos acotados | `ListWidget` y editor dibujan filas visibles; el menú detiene el dibujo al alcanzar su altura. La preparación recorre snapshots acotados: 48 AP/perfiles guardados y 128 perfiles del editor, no listas sin límite. Falta prueba visual con todas las capacidades llenas. |
| Preparar efectos gráficos | No aplica a efectos propios | rx-net dibuja fondos planos y bordes; no incorpora decodificación de fondos ni desenfoques propios. Los materiales y el blur del compositor siguen el mecanismo compartido de `core-ui`. |

## Verificación

Se ejecutó `./scripts/verify-limited.sh`, con un job y cuota de CPU del 50 % de un núcleo. Las auditorías y Clippy estricto pasan. La batería se detiene en dos tests existentes de `core-ui`:

- `config::tests::roundtrip_toml_preserves_theme_power_and_autostart`: el bloque final compara la plantilla declarativa (14 px, interlineado 20) con el fallback `arena_dark` (13,5 px, interlineado 18).
- `sync::tests::syncs_kwin_qt_gtk_files_preserving_unrelated_keys`: espera 10,5 puntos a partir del tamaño anterior de 14 px, mientras el fallback actual de 13,5 px produce 10,125 puntos.

Los archivos `config.rs`, `sync.rs` y `theme.rs` no tienen cambios en esta revisión. Se conservan los valores existentes de apariencia. Se ejecutó además toda la batería en una copia temporal del script con `cargo test --workspace --release --no-fail-fast` y continuación tras los fallos, para registrar el resto de tests, el build, los self-tests y la prueba complementaria de KWin. Esta ejecución conserva el resultado fallido de los tests y no sustituye ni convierte en aprobada la batería original. El árbol contenía cambios ajenos a esta revisión en rx-fm y rx-panel; la batería verifica el workspace completo, sin atribuir esos cambios a rx-net.

Resultado de todos los tests con `--no-fail-fast`: **501 aprobados, 7 fallidos y 2 ignorados**. `rx-net`: **24/24 aprobados**, incluidos los tests de crecimiento de arena, snapshots sin cambios, selección tras reordenación, conservación de texto, cola acotada y clave SNI. También pasan los tests de crecimiento de arena de `rx-panel` y `rx-notify`.

Además de los dos fallos de `core-ui` anteriores, quedan estos fallos fuera de los archivos modificados para rx-net:

- `rx-config::tests::default_toml_roundtrips_cleanly`: espera el acento azul anterior; la configuración declarativa actual tiene el acento rosa.
- `rx-panel::tests::hidden_icons_drag_back_to_panel_without_hover_timeout_or_activation`.
- `rx-panel::tests::status_drag_preserves_widths_and_reorders_tray_icons_individually`.
- `rx-panel::tests::tray_restore_accepts_press_motion_release_leave_in_one_native_frame`.
- `rx-panel::tests::vm_managers_keep_normal_grouping_and_pinned_matching`.

Los fallos de rx-panel se registran sin atribuirles una causa que esta revisión no ha aislado. Ese archivo ya tenía un cambio local al comenzar el trabajo y se conserva.

Entorno disponible: Kali GNU/Linux Rolling 2026.4, sesión real de ArenaDE con `labwc 0.20.3 (+xwayland +nls +rsvg +libsfdo)`, wlroots 0.20.2. Ubuntu con labwc 0.9.3 no está disponible y queda pendiente; la prueba complementaria de KWin no sustituye ninguno de los dos entornos.

El build release, los self-tests del script y el smoke test complementario de KWin terminaron correctamente. La ejecución ampliada conserva salida **101** por los siete tests fallidos; no hay una batería global aprobada. Binario multicall instalado: **19.184.776 bytes** (`rx-net` enlaza a `arenade`). Se mantienen `opt-level = "z"`, `lto = "fat"`, `codegen-units = 1`, `panic = "abort"` y `strip = "symbols"`; no se añaden dependencias, fuentes embebidas ni fontconfig.

### Prueba visual e interactiva en Kali / labwc 0.20.3

Se comprobó el ejecutable nuevo en la sesión real existente:

- Panel de red de 480 × 540 en la esquina inferior derecha, conservando colores, fuente, iconos y distribución. Consulta inicial y navegación entre pestañas correctas.
- Menú contextual: carga asíncrona y cambio de tamaño de 244 × 64 a 244 × 184 mediante layer-shell; ratón, flecha arriba, Enter sobre «Acerca de» y Escape funcionan. La solicitud del socket conserva su comprobación periódica de cierre.
- Editor XDG: lista e iconos preparados, navegación con teclado, lectura de un perfil y salida con Escape desde formulario y lista. Se recibió también configure de maximización; la matriz visual de tamaños no se considera completa.
- Diálogo de autenticación: texto de prueba enmascarado, aceptación con Enter, salida 0 y resultado igual al valor sintético introducido.
- Respuesta durante trabajo pendiente: se introdujo como importación una FIFO temporal sin escritor. El worker quedó en `wait_for_partner`, mientras la UI mostró «Operación en curso…», cambió a Info por clic y cerró limpiamente con Escape (salida 0). La FIFO se eliminó después; no se entregó contenido de VPN ni se creó una conexión con esta prueba.
- El botón Cerrar cerró también el panel con salida 0. En los logs de estas aplicaciones no aparecen errores de protocolo Wayland ni panics. No se observaron reinicios de los procesos de prueba. No había procesos `nm-applet` ni `blueman-applet` en la comprobación de procesos; el smoke de KWin también comprobó que se omite el applet de red externo de su fixture.

No se validaron conexiones físicas Wi-Fi/802.1X, WWAN, Bluetooth ni activación de VPN. Tampoco se completaron cachés frías controladas, cambios de tema/fuente/escala ni listas a capacidad máxima en ambos entornos. Ubuntu con labwc 0.9.3 sigue pendiente.

### Mediciones de reposo

Se usó `WAYLAND_DEBUG=client` para contar envíos `wl_surface.attach(wl_buffer…)`, y `/proc/<pid>/stat` y `status` para CPU y RSS. Cada proceso llevaba al menos uno o dos segundos abierto antes de medir. Mismo entorno, salida, tema y pestaña Wi-Fi, con Ethernet conectado y sin AP detectados.

| Ejecutable y muestra | Tiempo | CPU contabilizada | RSS inicial → final | Presentaciones de buffer |
| --- | ---: | ---: | ---: | ---: |
| Ejecutable anterior disponible | 6,006 s | 0,02 s | 21.784 → 21.784 KiB | 12 |
| Nuevo ejecutable | 6,015 s | 0,00 s | 21.692 → 21.692 KiB | 0 |
| Nuevo, otra apertura incluyendo respaldo de 30 s | 36,049 s | 0,01 s | 22.324 → 22.356 KiB | 0 |

La muestra larga registra **+32 KiB**, no crecimiento cero de RSS. La CPU tiene la resolución de los ticks de `/proc`; 0,00 s no certifica consumo absolutamente nulo. Las presentaciones de buffer no son tiempos de frame ni una medida de latencia. El ejecutable anterior se conservó antes del build, pero no se certificó su correspondencia exacta con un commit ni se controlaron las cachés del sistema operativo. Los resultados son observaciones comparables de esas ejecuciones, no un benchmark causal completo.

No se midieron p95/p99 ni latencia de entrada. Falta instrumentación del heap global y observación prolongada para certificar estabilidad completa de memoria; los tests de arena aprobados no sustituyen esas comprobaciones.

Logs temporales: `/tmp/arenade-rx-net-verify-final.log`, `/tmp/arenade-rx-net-verify-continue.log`, `/tmp/arenade-net-*-interactive.log` y `/tmp/arenade-net-*-metrics.json`. Capturas locales de las pruebas: `/tmp/arenade-net-after.png`, `/tmp/arenade-net-context-about.png`, `/tmp/arenade-net-info-pending.png`, `/tmp/arenade-net-editor-form.png` y `/tmp/arenade-net-secret-masked.png`.

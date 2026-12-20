# Corrección de consultas de red y entorno de sesión

## Alcance

- `rx-daemon` y `rx-net` usan `poll_network_status`: estado, conectividad,
  conexiones activas, dispositivos y únicamente el AP activo de la conexión
  primaria. No consulta perfiles guardados, inventario de APs, IPs detalladas,
  ModemManager ni BlueZ. El inventario completo permanece en los workers de
  las interfaces de red abiertas bajo demanda.
- Las reglas D-Bus restringen emisor, interfaz `Properties`, miembro
  `PropertiesChanged` y arg0 a cuatro interfaces relevantes. Se descartan
  propiedades de escaneo; los APs no están suscritos. La intensidad del AP
  primario se actualiza con el respaldo de 60 s; no genera consultas por señal.
  Los consumidores agrupan ráfagas durante 80 ms, manteniendo el lector activo.
- El panel obtiene interfaces e IPv4 con `if-addrs` (envoltura segura de
  `getifaddrs`), sin procesos externos ni NetworkManager. Conserva el worker de
  estadísticas de 1,5 s para actualizar la IP y el catálogo de interfaces.
  Esta lectura local sigue activa aunque el indicador muestre CPU.
- El servidor de control del daemon se crea una sola vez fuera del bucle.
- El arranque deja de exportar `MALLOC_ARENA_MAX`, `GIO_USE_VFS` y
  `GVFS_DISABLE_FUSE`; tampoco propaga las dos últimas al entorno de activación
  D-Bus. `rx-session` deja de inyectar el ajuste de allocator en sus hijos:
  panel, menú y otros componentes pueden lanzar aplicaciones descendientes.
  Se respetan los valores definidos explícitamente por el usuario.

## Revisión de gráficos y fluidez

Referencia: [Hoja de trucos](hoja-trucos-graficos-fluidez.md).

| Técnica | Estado y alcance |
| --- | --- |
| Actualizar solo cambios | Cumple en el código revisado: se conserva comparación de contenido de bandeja y snapshots de estadísticas. Pendiente observación visual con los binarios finales. |
| Redibujar por eventos | Cumple para señales relevantes de red; respaldo de 60 s para recuperación y señal Wi-Fi. El worker del panel conserva su periodo de 1,5 s para estadísticas e IP local. Pendiente medición final de CPU. |
| Cachés acotadas | No aplica a recursos nuevos: no se añaden cachés gráficas; se conservan slots acotados de estado. |
| Memoria preparada | No se modifican frames ni arenas de dibujo. Las lecturas locales y deserialización D-Bus asignan en workers, fuera del renderizado. Pendientes tests finales; no se afirma cero asignaciones globales. |
| Trabajo fuera de interacción | Cumple en código: consultas en daemon/worker de estadísticas; inventario completo en workers de popup/editor. Pendiente interacción real durante consultas. |
| Agrupar eventos | Cumple en código: dirty atómico, cola de señales acotada y ventana de 80 ms; comparación antes de actualizar la bandeja. Pendiente ejecutar regresión de ráfagas. |
| Procesar solo visible | No se cambian listas ni su renderizado. El tray no prepara inventario completo oculto; el panel mantiene un snapshot local acotado también para su catálogo. |
| Efectos preparados | No aplica: no se añaden ni modifican efectos, fuentes o materiales. |

## Verificación y pendientes

El usuario asumió la compilación y verificación, por lo que se detuvo la
batería en curso. No se certifica la revisión final como compilada o probada.
Una pasada de Clippy release anterior a los últimos ajustes terminó sin
warnings; la batería completa, tests, build e instalación finales quedan
pendientes. No se reiniciaron los componentes de la sesión activa.

Se comprobó la sintaxis de `dist/arenade-start` y pasó la regresión de entorno
con un `rx-session` de prueba: el arranque no inyecta las tres variables.
La prueba con NetworkManager simulado está preparada, pero no ejecutada con
el binario final. Verifica cinco consultas de estado para un dispositivo Wi-Fi,
ninguna consulta adicional ante 400 señales irrelevantes y una sola renovación
ante una ráfaga de 100 señales relevantes.

Comandos de verificación pendientes:

```sh
./scripts/verify-limited.sh
python3 scripts/tests/test_install.py
python3 scripts/tests/test_network_idle.py
```

La prueba D-Bus aislada necesita `python3-dbus` y `python3-gi`, además del
binario release `target/release/rx-net`. La batería completa incluye tests de
`core-ui`, `rx-panel`, `rx-menu` y crecimiento de arena de panel/notificaciones.

Entorno identificado: Kali Rolling, `labwc --version` devuelve 0.20.3 con
wlroots 0.20.2. Pendientes prueba visual e interactiva de la revisión final en
Kali/labwc 0.20.3 y Ubuntu/labwc 0.9.3: posiciones, ratón, teclado, activación,
cierre limpio, red nativa sin duplicados, stderr, frío/caliente y estabilidad
de memoria. No se midieron latencias ni tiempos de frame finales.

Pendiente medir 60 s de reposo con binarios finales para `rx-daemon`,
`rx-panel`, NetworkManager y el D-Bus de sistema. El intento de monitorización
global D-Bus fue rechazado por la política del bus para este usuario; no se
presenta un contador vacío como evidencia de cero tráfico.

La sesión activa conserva las tres variables antiguas por herencia. Instalar
los archivos no elimina el entorno de procesos existentes. Para comprobar el
entorno de aplicaciones reales lanzadas desde panel/menú, entrar en una sesión
nueva y revisar `/proc/PID/environ` de una aplicación recién lanzada; verificar
que no contiene los valores impuestos anteriormente por ArenaDE.

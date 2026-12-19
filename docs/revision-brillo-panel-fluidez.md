# Brillo integrado en ajustes rápidos

Se elimina el applet independiente de brillo y su popup. El brillo se controla
con el deslizador existente de ajustes rápidos, junto a Wi-Fi y sonido. La
configuración predeterminada deja de incluir `backlight`; las configuraciones
antiguas con `backlight` o `brightness` conservan acceso mediante la bandeja,
sin duplicarla ni desplazarla si ya existe. Preferencias deja de ofrecer el
applet antiguo. Se elimina la lectura periódica redundante de retroiluminación
del recolector de estadísticas y el lanzamiento de procesos desde su popup.

| Técnica | Estado para este cambio |
| --- | --- |
| Actualizar solo lo que cambia | Cumple: se elimina el estado duplicado y su invalidación; el deslizador integrado conserva snapshots y objetivos pendientes. |
| Redibujar por eventos | Cumple en la integración: se reutilizan los despertares del worker de ajustes; no se añade un temporizador. Se conserva su refresco de respaldo de cinco segundos mientras está abierto. |
| Cachés acotadas | Cumple por reutilización del control existente y su caché compartida; no se añaden recursos. Pendiente la comprobación visual de cambios de tema y escala. |
| Memoria preparada | Cumple en la migración: array fijo y análisis al cargar configuración, fuera del frame. Pendiente medición de asignaciones globales del deslizador existente; crecimiento de arena no la sustituye. |
| Trabajo fuera de la interacción | Cumple: desaparece el spawn del popup antiguo; el brillo integrado usa el worker existente. |
| Agrupar actualizaciones | Cumple por reutilización de las acciones y snapshots de ajustes rápidos, sin otra cola ni otro estado de brillo. |
| Procesar solo lo visible | No aplica a la eliminación de un botón y popup; no se introducen listas. |
| Preparar efectos | Cumple por reutilización del popup de ajustes y materiales de core-ui, sin efectos nuevos. |

Verificación automatizada: `./scripts/verify-limited.sh`, con un job,
CPUQuota=50% y prioridad baja. La primera ejecución se detuvo en clippy por una referencia al applet eliminado
en las preferencias del panel; se corrigió. Por indicación posterior del usuario,
la compilación y toda verificación restante quedan a su cargo; no se reejecutó.
Se añade un test de migración de ambos alias con y sin bandeja existente.

Entorno disponible: Kali 2026.4, `labwc --version` devuelve 0.20.3.
Pendientes las pruebas visuales e interactivas del binario modificado en Kali
con labwc 0.20.3 y Ubuntu con labwc 0.9.3. No hay dispositivo en
`/sys/class/backlight` en este equipo, por lo que el brillo físico requiere
otro hardware. Pendientes mediciones de CPU, memoria, latencia y tiempos de
frame en frío y caliente, ráfagas de entrada y cierre con trabajo pendiente.
No se atribuyen cifras ni resultados visuales a pruebas automatizadas.

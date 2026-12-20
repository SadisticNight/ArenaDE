# Apariencia de navegadores y temas personalizados

## Uso y alcance

En **Configuración → Apariencia → Navegadores** se añade una elección persistente:

- **Automática** (predeterminada): Firefox aplica el material de ArenaDE mientras
  no tenga un tema personalizado efectivo. Al activar uno, todas nuestras reglas
  de color, textura y botones dejan de coincidir. Al volver al tema predeterminado
  vuelven a aplicarse. Brave conserva su tema y cualquier elección previa de marco.
- **ArenaDE**: Firefox mantiene el CSS de ArenaDE aunque haya un tema personalizado;
  Brave selecciona el marco del sistema sin instalar ni sustituir el tema elegido.
- **Propia**: el archivo CSS generado de Firefox no contiene reglas visuales y Brave
  no se modifica. Se conserva el CSS personalizado del usuario.

La opción se guarda como `browser_appearance = "automatic" | "arenade" | "own"`
en `[theme]`. Se carga desde la misma configuración que usa `rx-config --sync-theme`,
por lo que no hace falta duplicar lógica en el instalador. Aplicar la opción y
reiniciar el navegador permite recargar su CSS; después, el cambio entre un tema
personalizado y el predeterminado en Firefox es inmediato.

La barra de título que dibuja labwc sigue el tema del escritorio. Este cambio no
incorpora soporte de fondos PNG a labwc ni instala un tema/extensión Mica en Brave.
Por tanto, no se afirma que Brave tenga textura Mica en sus pestañas ni que la barra
de título del compositor haya adquirido Mica. Se mantienen Wayland y la separación
entre el marco del escritorio y el tema del navegador.

## Respeto a preferencias existentes

Firefox usa `:root:not([lwtheme])` en **todos** los selectores del modo automático,
incluidos estados inactivos y botones. El atributo lo actualiza el propio navegador:
no hay un servicio vigilando perfiles, polling ni lectura de disco por frame.
También se respetan temas personalizados que solo cambian colores, sin imagen.

La migración reconoce el CSS antiguo generado directamente en `userChrome.css` y
retira ese bloque, conservando el contenido agregado por el usuario y una copia
previa. El CSS nuevo sigue en `chrome/arenade-fluent.css`, importado al principio.
Las reglas del usuario permanecen después de la importación.

Los valores iniciales de Firefox se escriben en `prefs.js`, nunca como una nueva
imposición permanente en `user.js`. Se eliminan **una sola vez**, en perfiles con
huella de CSS ArenaDE, las asignaciones exactas antiguas de `inTitlebar=0` y
`stylesheets=true`. Se conservan los valores efectivos ya guardados en `prefs.js`;
si no existían, se trasladan los valores necesarios. No se eliminan otras claves.
Un archivo `.arenade-browser-appearance-v1` distingue la migración y la inicialización
completadas: un valor que el navegador omita después de volver a sus valores
predeterminados tampoco se vuelve a imponer. Propia no inicializa valores nuevos.
Los perfiles bloqueados aplazan la escritura de preferencias. Las escrituras de
archivos del usuario son atómicas, con respaldo y conservación de permisos.

Brave usa `.arenade-frame-initialized` en cada perfil para recordar la inicialización.
En Automática solo se añade `custom_chrome_frame=false` si faltaba; si ya había
una selección explícita se conserva. Después no se vuelve a escribir, aunque el
usuario restaure los valores predeterminados y desaparezca la clave. El identificador
y el contenido del tema nunca se modifican. En ArenaDE se solicita explícitamente
el marco del sistema; en Propia no se toca el perfil. Se mantiene la protección
por `SingletonLock` y la edición atómica existentes.

## Verificación de Firefox

Se comprobó una sesión real ArenaDE en Kali con **labwc 0.20.3**, wlroots 0.20.2,
Firefox **153.5.1esr**, usando un perfil temporal y una prueba aislada del selector
CSS de modo automático, con la textura Mica ya preparada. Esta prueba no ejecuta
el generador Rust nuevo ni la migración compilada.

Resultados obtenidos mediante el DOM de la interfaz del navegador:

| Estado | `lwtheme` | Fondo calculado de `navigator-toolbox` |
| --- | --- | --- |
| Tema predeterminado | false | URI de `arenade/materials/mica.png` |
| Tema temporal personalizado solo de colores | true | `none`: nuestra imagen deja de aplicarse |
| Retirar ese tema | false | URI de Mica de nuevo |

Se inspeccionaron las capturas del estado inicial y del tema verde personalizado.
La activación y retirada ocurrieron dentro del mismo proceso, sin reinicio. Firefox
terminó con código 0. Evidencias temporales:
`/tmp/arenade-browser-auto-review/theme-check.log`, `default.png`, `custom.png` y
`restored.png`. El identificador efectivo del tema también consta en el log.
No se modificaron los perfiles personales de Firefox ni Brave.

La documentación de Firefox describe `lwtheme` como marca de tema efectivo de
WebExtension: [Design Tokens](https://source.firefox.dev/docs/toolkit/themes/shared/design-system/docs/README.design-tokens.stories.html).

## Verificación de configuración y de Brave

Se añadieron tests Rust para los tres valores de configuración, selectores
condicionados, conservación de CSS/preferencias, migración única y respeto a
preferencias que el navegador elimina al restaurar sus valores predeterminados.
Brave incluye comprobaciones de conservación de `extensions.theme.id`, selección
previa de marco y ausencia de reinicialización posterior. No se ejecutaron estos
tests porque el usuario indicó que compilará al final.

Se comprobaron el formato/sintaxis con `rustfmt --check` y el diff de los archivos
editados. Pasaron los **16 tests Python del instalador**, sin compilar y sin instalaciones
reales. La auditoría de fuentes no encontró coincidencias de `unsafe` fuera de
`#![forbid(unsafe_code)]`. No se modificó el instalador en este
cambio: reutiliza la sincronización existente.

Pendientes: compilación, Clippy y batería completa mediante `verify-limited.sh`;
prueba de la nueva página de Configuración y de la migración Rust instalada;
prueba visual de temas de Brave; repetición en **Ubuntu/labwc 0.9.3**. La prueba de
Firefox en Kali no certifica esos apartados ni otras versiones del navegador.

## Revisión de gráficos y fluidez

Revisión aplicada al alcance según `hoja-trucos-graficos-fluidez.md`:

| Técnica | Estado y motivo |
| --- | --- |
| Actualizar solo lo que cambia | Cumple en configuración: se comparan archivos antes de escribir; marcadores evitan reinicializar preferencias. |
| Redibujar por eventos | Cumple en el diseño: Firefox invalida estilos al cambiar `lwtheme`; la página usa los eventos/widgets existentes y no introduce temporizadores. Pendiente probar la página compilada. |
| Cachés acotadas e invalidación | Cumple en reutilización: se usa el PNG Mica preparado existente. No se crea otra caché ni un watcher. |
| Arenas y asignaciones indirectas | Cumple por inspección de la nueva página: etiquetas estáticas, botones y enum; no hay lectura de perfiles ni creación de String/Vec por frame. Pendiente medición y batería de arenas. |
| Trabajo fuera de interacción | Cumple en el diseño: archivos y CSS se procesan en la sincronización de apariencia existente, no desde el dibujo o los botones. |
| Agrupar eventos | No aplica: no se añade una cola ni procesamiento de ráfagas; lo resuelve el motor de estilos del navegador. |
| Procesar solo lo visible | Cumple por alcance: la nueva página solo dibuja tres opciones y texto cuando está seleccionada; no introduce listas. |
| Efectos preparados | Cumple por reutilización: referencia a la textura Mica existente, sin desenfoque o captura nuevos por frame. |

No se midieron latencias p95/p99, CPU o memoria en reposo/frío/caliente. La
observación visual y los estilos calculados demuestran el cambio de prioridad en
Firefox, no cero asignaciones globales ni la fluidez de la interfaz Rust nueva.

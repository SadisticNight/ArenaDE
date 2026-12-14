# Materiales Arena

`core-material` es la biblioteca Rust compartida de desenfoque por CPU y composición RGBA premultiplicada. El código propio prohíbe bloques inseguros. No requiere OpenGL, Vulkan ni aceleración 3D.

- **Sólido:** superficie opaca.
- **Transparente:** superficie con alfa configurable, sin desenfoque.
- **Mica:** fondo de pantalla desenfocado y teñido, compartido por las superficies nativas Arena y los temas GTK3/GTK4 Arena. No es una captura de las ventanas detrás de la aplicación.
- **Acrylic del menú (opción específica para capturar el escritorio):** captura asíncrona del escritorio, sin bloquear la apertura del menú; conserva la ruta por CPU cuando el compositor no ofrece blur nativo. Usa el mismo motor `BlurTexture`.

En **Configuración → Apariencia → Estilo GTK/Qt**, elegir el material y ajustar opacidad e intensidad. **Aplicar** actualiza el tema GTK; algunas aplicaciones abiertas necesitan reiniciarse para recargar su CSS. Se mantienen Hack Nerd Font y los iconos Fluent existentes.

Los campos `window_material`, `material_opacity` (0–100) y `material_blur_radius` (0–48) se guardan en `[theme]` de `config.toml`. El PNG preparado queda en `.config/arenade/materials/mica.png`; las hojas de estilo generadas lo referencian con una URI escapada. Las preferencias se aplican al generar los temas, sin manipular GTK desde el renderizador Rust.

## Usar desde Rust

`core_material::BlurTexture::from_pixmap(&source, radius)` prepara una textura de hasta 1024 píxeles por lado. El código limita la fuente a 16 777 216 píxeles y usa tres pasadas separables de box blur. `sample`, `sample_cover` y `composite_over` no reservan memoria. Preparar o reemplazar materiales fuera de `frame()`; la generación del tema lo hace al aplicar y Configuración al terminar de ajustar la intensidad.

`core_ui::materials::PreparedMaterial::from_config` carga el wallpaper con límites de decodificación al generar el tema. `cached` es la ruta de apertura: valida `mica.key` y carga el pequeño PNG ya preparado, sin decodificar el wallpaper ni volver a desenfocarlo. Una caché ausente o desactualizada usa el degradado configurado hasta el siguiente Aplicar. El menú usa `core_ui::backdrop::Backdrop` para capturar, preparar y recortar sus esquinas.

## Usar desde otros lenguajes

Se proporciona un puente por proceso, evitando una ABI C que obligue a introducir código inseguro:

```sh
arenade rx-material --input fondo.png --output material.png --radius 24
```

También está disponible el enlace `rx-material`. La salida es una textura PNG reducida, destinada a escalarse y cubrir la superficie. Python, C, C++ u otros lenguajes pueden ejecutarlo con argumentos separados y cargar el PNG resultante. El puente prepara imágenes; no implementa captura automática del escritorio ni blur en vivo de aplicaciones ajenas.

## Integración nativa y límites de recursos

El runtime Wayland compartido configura el material antes de `frame()` y comparte la textura mediante `Arc` con sus popups. Los cambios de configuración actualizan las superficies abiertas. Las aplicaciones usan `SurfaceCanvas::clear_window` para ventanas y `RectWidget::draw_surface` / `draw_material_surface` para paneles, notificaciones y emergentes. Los botones, campos y listas siguen usando los widgets y tokens comunes de `core-ui`.

Cada superficie materializada conserva como máximo 2 097 152 píxeles de fondo (8 MiB RGBA); las superficies mayores usan su color de fondo sin reservar otra imagen del mismo tamaño. El fondo se prepara al abrir, redimensionar o cambiar el tema. Repintarlo copia píxeles, sin reservas de memoria ni blur por frame. Las zonas transparentes de los overlays y sus esquinas se conservan.

La terminal, el contenido del visor de imágenes, las áreas de documentos y archivos y la pantalla de bloqueo mantienen fondos apropiados para su contenido. Las barras y menús del explorador sí usan el material. Los colores, fuentes y controles continúan siguiendo el tema general. La barra inferior y el menú de inicio siguen el material y la opacidad generales; la barra ya no impone una transparencia fija ni un degradado diferente.

Configuración reutiliza la misma caché y sólo recompone el fondo cuando cambia el material. Ajustar opacidad reutiliza la textura. Arrastrar la intensidad no vuelve a decodificar el wallpaper en cada movimiento: lo prepara al soltar el control.

GTK3/GTK4 cargan el PNG generado; Qt recibe la paleta y fuentes a través de la sincronización existente. Los estilos propios de aplicaciones externas pueden limitar qué partes adoptan el tema del sistema.

El menú prepara su superficie local fuera de `frame()` y reutiliza el fondo al abrir o repintar. En Mica no inicia capturas del escritorio, aunque esté activada la preferencia antigua de blur del menú; esa preferencia corresponde al modo Acrylic. El menú mantiene transparentes las esquinas y el resto del overlay. La barra inferior usa la misma textura y configuración de material que las ventanas.

## Barras de título

Las ventanas nativas que antes pedían una decoración del servidor usan ahora una barra Arena compartida de 36 px, con Mica y controles de minimizar, maximizar/restaurar y cerrar. La barra se envía como prefijo del búfer SHM: no necesita una copia intermedia de toda la ventana ni una captura del escritorio. Las coordenadas del contenido, popups, entrada de texto y arrastre se ajustan al alto de la barra. El gestor de archivos y la terminal conservan sus propias pestañas y controles; la barra de la terminal usa el material común.

GTK3/GTK4 aplican el PNG preparado a `headerbar` y `.titlebar`, también cuando la ventana está inactiva. Firefox recibe el mismo material en su caja de herramientas y deja transparente la barra de pestañas. Firefox y aplicaciones ya abiertas pueden necesitar reiniciarse para cargar la nueva hoja de estilo.

Las barras externas que dibuja labwc para aplicaciones ajenas siguen limitadas por su motor de temas, que admite colores y degradados pero no la textura PNG de Mica. No se sustituye el blur por un degradado ni se modifica el compositor.

## Aviso nativo de batería

El aviso lo dibuja `rx-power` con los renderizadores Rust de Arena sobre Wayland. Usa el material propio y no carga GTK ni depende de un tema externo. El fondo sigue las opciones generales de material, opacidad y desenfoque; el oscurecimiento del escritorio queda fuera del aviso.

Tanto la apertura automática como `--low-battery-alert` y su notificación alternativa requieren que `XDG_CURRENT_DESKTOP` identifique una sesión ArenaDE. Tener ArenaDE instalado mientras se usa otro escritorio no abre este aviso.

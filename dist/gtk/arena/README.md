# Arena GTK

Tema propio de ArenaDE para aplicaciones GTK 3 y GTK 4. Incluye colores, botones,
campos de texto, menús, pestañas, listas, barras de desplazamiento, controles de
selección, sliders y barras de título. Usa los recursos GTK del sistema como
base funcional para conservar indicadores y estados de accesibilidad.

- **Arena-Dark:** superficies oscuras cálidas, tarjetas y acento rosa.
- **Arena-Light:** variante clara con acento frambuesa y contraste legible.
- **Arena-Acrylic:** base oscura translúcida; los textos y controles siguen opacos.

## Instalar y activar

```sh
python3 dist/gtk/arena/install.py --activate Arena-Dark
```

Sin `--activate`, solo instala los tres temas en `$XDG_DATA_HOME/themes`.
Los temas aparecen en Configuración de ArenaDE → Apariencia → Estilo GTK/Qt.
Reabre Configuración si estaba abierta durante la instalación.
El instalador conserva las demás preferencias y crea un `restore.sh` en
`$XDG_STATE_HOME/arenade/gtk-backups/` para recuperar la selección anterior.
Las aplicaciones abiertas deben reiniciarse para recoger su tema nuevo.

Para probar una aplicación sin cambiar preferencias:

```sh
GTK_THEME=Arena-Dark gtk3-widget-factory
GTK_THEME=Arena-Light gtk3-widget-factory
GTK_THEME=Arena-Acrylic gtk3-widget-factory
```

## Transparencia y desenfoque

Acrylic utiliza colores RGBA, no opacidad sobre toda la ventana. Un compositor
sin composición o una aplicación que pinte un fondo opaco puede impedir ver
la transparencia. **Un tema GTK no solicita blur por protocolo Wayland**: el
compositor y/o la aplicación deben proporcionar ese efecto. Este paquete no
promete desenfoque en aplicaciones GTK arbitrarias ni usa propiedades CSS de
navegador que GTK no soporta. Dark y Light son alternativas opacas.

Libadwaita mantiene su propia apariencia y no garantiza compatibilidad con temas
GTK de terceros. Los sandbox Flatpak pueden necesitar acceso al tema mediante
una extensión o configuración propia. No se reemplaza el CSS personal del usuario.

## Editar y reconstruir

`widgets.css.in` define los componentes y `generate.py` las paletas. Ejecutar:

```sh
python3 dist/gtk/arena/generate.py
```

Cada paquete contiene `index.theme`, `gtk-3.0/gtk.css`, `gtk-4.0/gtk.css` y sus
entradas `gtk-dark.css`. No necesita compilar ArenaDE ni agregar GTK a sus crates.

## Verificación con GTK real

```sh
/usr/bin/python3 dist/gtk/arena/validate.py --gtk 3
/usr/bin/python3 dist/gtk/arena/validate.py --gtk 4
/usr/bin/python3 dist/gtk/arena/preview.py --gtk 4 --theme Arena-Dark
```

`validate.py` falla ante cualquier error o advertencia del parser CSS. `preview.py`
abre controles GTK reales y permite comprobar escritura, selección y clics sin
modificar las preferencias del escritorio. Requieren PyGObject y los respectivos
bindings de GTK. GTK no se añade como dependencia de los binarios Rust.

Si ArenaDE ya gestiona `arena-win11.css`, el instalador conserva sus temas
generados (incluidos el acento y el tinte personalizados). Con `--activate`
aplica la selección mediante `rx-settings --apply`. Los paquetes estáticos son
la alternativa para instalaciones que todavía no disponen de esa integración.

## Ajuste a la referencia de Configuración

Se conserva la familia tipográfica configurada (Hack Nerd Fonts). La página de
comparación usa iconos Fluent de `assets/icons/fluent-menu`, con su licencia en
`fluent/`. Los glifos de ventana se generan como vectores independientes del tema
de iconos del sistema.

Las reglas compartidas de `reference-geometry.css` se usan tanto en el generador
Rust como en los paquetes estáticos: filas de ajustes de 68 px incluyendo borde,
controles de 32 px, interruptores de 40 × 20 px, esquinas de 4 px, estados de foco,
selección y menús emergentes. Las aplicaciones pueden usar las clases
`settings-row`, `settings-copy`, `settings-title`, `settings-subtitle` y
`settings-group` para conservar esas proporciones.

`preview.py` reproduce la estructura de la referencia de Personalización →
Colores con componentes GTK interactivos. Es una comparación visual: cambiar
los controles no guarda ajustes del escritorio. El tinte de fondo es una
superficie CSS; no se presenta como desenfoque real del compositor.

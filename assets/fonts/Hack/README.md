# Hack Nerd Font

Fuentes externas al binario, distribuidas con ArenaDE para instalaciones sin red.

Origen: https://github.com/ryanoasis/nerd-fonts/releases/tag/v3.4.0
Archivo original: `Hack.tar.xz`. Se incluyen las cuatro variantes de la familia
`Hack Nerd Font`; licencias originales en [LICENSE.md](LICENSE.md).

El instalador copia los archivos a `~/.local/share/fonts/NerdFonts`, una ruta
que `core-ui::TextEngine` carga directamente al arrancar, sin consultar fontconfig.
APT `fonts-hack` proporciona Hack sin los glifos Nerd y no sustituye estos archivos.

SHA-256:

```
7fb835cbd3273d509868dcd4e03eab3dc98679ac0bdffd52ef23411244396082  HackNerdFont-Bold.ttf
1a6fdc79f82beb3ca3a0bc2088568a24b094b55f0f93cbf9731bf8e1ede85d6b  HackNerdFont-BoldItalic.ttf
b65edfcbdce25a6f359b6ad129f51fc0b7c59e4893676fc3b75a4f49e3a12b18  HackNerdFont-Italic.ttf
7e6b5d86baee613984b10cef14c8d6aee86c976a3d1cbd87abffd424d6ec4c64  HackNerdFont-Regular.ttf
```

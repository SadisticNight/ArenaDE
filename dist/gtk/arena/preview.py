#!/usr/bin/env python3
"""Real GTK reference page. Its controls change this preview, not desktop preferences."""
import argparse
import os
from pathlib import Path
parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('--gtk', choices=('3', '4'), default='4')
parser.add_argument('--theme', choices=('Arena-Dark', 'Arena-Light', 'Arena-Acrylic'), default='Arena-Dark')
args = parser.parse_args()
os.environ['GTK_THEME'] = args.theme
import gi
gi.require_version('Gtk', args.gtk + '.0')
from gi.repository import Gtk, Gdk, Gio, GdkPixbuf
ROOT = Path(__file__).resolve().parent

def box(vertical=True, gap=0):
    return Gtk.Box(orientation=Gtk.Orientation.VERTICAL if vertical else Gtk.Orientation.HORIZONTAL, spacing=gap)

def add(parent, w, expand=False):
    if args.gtk == '4':
        parent.append(w)
    else:
        parent.pack_start(w, expand, True, 0)
    return w

def child(parent, w):
    if args.gtk == '4':
        parent.set_child(w)
    else:
        parent.add(w)

def css(w, *names):
    for name in names:
        if args.gtk == '4':
            w.add_css_class(name)
        else:
            w.get_style_context().add_class(name)
    return w

def label(text, *names):
    return css(Gtk.Label(label=text, xalign=0), *names)

def margin(w, top=0, right=0, bottom=0, left=0):
    for side, v in [('top', top), ('end', right), ('bottom', bottom), ('start', left)]:
        getattr(w, 'set_margin_' + side)(v)
    return w

def icon(name, size=22):
    foreground = '#1a1a1a' if args.theme == 'Arena-Light' else '#f5f2f3'
    svg = (ROOT / 'fluent' / (name + '-symbolic.svg')).read_text().replace('currentColor', foreground)
    loader = GdkPixbuf.PixbufLoader.new_with_type('svg')
    loader.set_size(size, size)
    loader.write(svg.encode())
    loader.close()
    w = Gtk.Image.new_from_pixbuf(loader.get_pixbuf())
    w.set_pixel_size(size)
    w.set_size_request(size, size)
    w.set_valign(Gtk.Align.CENTER)
    return w

def activate(app):
    data = Path(os.environ.get('XDG_DATA_HOME', Path.home() / '.local/share'))
    native = Gtk.CssProvider()
    native.load_from_path(str(data / 'themes' / args.theme / ('gtk-' + args.gtk + '.0') / 'gtk.css'))
    extra = Gtk.CssProvider()
    extra.load_from_data(((ROOT / 'reference-geometry.css').read_text() + (ROOT / 'reference-preview.css').read_text()).encode())
    rose = Gtk.CssProvider()
    rose.load_from_data(b'@define-color accent_bg_color #ed91aa; @define-color accent_color #ed91aa; @define-color accent_fg_color #201c1d;')
    for provider, offset in [(native, 1), (extra, 2), (rose, 3)]:
        if args.gtk == '4':
            Gtk.StyleContext.add_provider_for_display(Gdk.Display.get_default(), provider, Gtk.STYLE_PROVIDER_PRIORITY_USER + offset)
        else:
            Gtk.StyleContext.add_provider_for_screen(Gdk.Screen.get_default(), provider, Gtk.STYLE_PROVIDER_PRIORITY_USER + offset)
    win = Gtk.ApplicationWindow(application=app, title='Colores — Tema GTK Arena')
    win.set_default_size(1496, 960)
    header = css(Gtk.HeaderBar(), 'settings-header')
    if args.gtk == '4':
        header.set_show_title_buttons(True)
    else:
        header.set_show_close_button(True)
    caption = box(False, 16)
    back = css(Gtk.Button(), 'flat', 'settings-navigation')
    child(back, icon('arrow_left', 16))
    add(caption, back)
    add(caption, label('Configuración', 'title'))
    header.pack_start(caption)
    search = Gtk.SearchEntry()
    search.set_property('placeholder-text', 'Buscar una opción de configuración')
    search.set_size_request(516, 32)
    if args.gtk == '4':
        header.set_title_widget(search)
    else:
        header.set_custom_title(search)
    win.set_titlebar(header)
    root = box(False)
    sidebar = css(box(), 'sidebar')
    sidebar.set_size_request(313, -1)
    account = margin(box(False, 14), 12, 16, 24, 16)
    add(account, icon('person', 60))
    details = box(True, 4)
    add(details, label('ArenaDE', 'settings-section-heading'))
    add(details, label('Cuenta local', 'dim-label'))
    add(account, details)
    add(sidebar, account)
    nav = Gtk.ListBox()
    for title, name in [('Inicio', 'desktop'), ('Sistema', 'settings'), ('Bluetooth y dispositivos', 'bluetooth'), ('Red e Internet', 'wifi_1'), ('Personalización', 'color'), ('Aplicaciones', 'desktop'), ('Cuentas', 'person'), ('Hora e idioma', 'keyboard'), ('Accesibilidad', 'accessibility'), ('Privacidad y seguridad', 'lock_closed')]:
        row = Gtk.ListBoxRow()
        r = box(False, 16)
        add(r, icon(name))
        add(r, label(title))
        child(row, r)
        if args.gtk == '4':
            nav.append(row)
        else:
            nav.add(row)
    nav.select_row(nav.get_row_at_index(4))
    add(sidebar, nav)
    add(root, sidebar)
    scroll = Gtk.ScrolledWindow()
    scroll.set_policy(Gtk.PolicyType.NEVER, Gtk.PolicyType.AUTOMATIC)
    scroll.set_hexpand(True)
    scroll.set_vexpand(True)
    content = margin(box(), 16, 83, 32, 85)
    crumb = margin(box(False, 16), bottom=18)
    add(crumb, label('Personalización', 'title-1', 'dim-label'))
    add(crumb, icon('chevron_right', 20))
    add(crumb, label('Colores', 'title-1'))
    add(content, crumb)
    desktop = css(Gtk.Fixed(), 'settings-preview', 'arena-desktop-preview')
    desktop.set_size_request(250, 140)
    desktop.set_halign(Gtk.Align.START)
    miniature = css(box(True, 6), 'arena-mini-window')
    miniature.set_size_request(104, 112)
    for width in (72, 72, 50):
        line = css(Gtk.Separator(orientation=Gtk.Orientation.HORIZONTAL), 'arena-preview-line')
        line.set_size_request(width, 1)
        add(miniature, line)
    dot = css(Gtk.Button(), 'suggested-action', 'arena-preview-accent')
    dot.set_size_request(24, 8)
    dot.set_halign(Gtk.Align.END)
    add(miniature, margin(dot, top=24))
    desktop.put(miniature, 136, 14)
    add(content, margin(desktop, bottom=16))
    status = label('Vista previa GTK · Los cambios de esta ventana no se guardan.', 'dim-label')

    def changed(*_):
        status.set_text('Vista previa actualizada · Sin cambios en la configuración del escritorio.')

    def row(title, subtitle='', name='color', control=None):
        r = css(box(False, 16), 'card', 'settings-row')
        if name:
            add(r, margin(icon(name), left=18, right=2))
        text = css(box(True, 3), 'settings-copy')
        text.set_hexpand(True)
        add(text, label(title, 'settings-title'))
        if subtitle:
            add(text, label(subtitle, 'settings-subtitle', 'dim-label'))
        if not name:
            text.set_margin_start(58)
        add(r, text, True)
        if control is not None:
            control.set_valign(Gtk.Align.CENTER)
            add(r, margin(control, right=16))
        return r

    def dropdown(values, selected=0):
        c = Gtk.ComboBoxText()
        for value in values:
            c.append_text(value)
        c.set_active(selected)
        c.set_size_request(130, 32)
        c.connect('changed', changed)
        return c
    mode = dropdown(['Claro', 'Oscuro', 'Acrylic'], 0 if args.theme == 'Arena-Light' else 2 if args.theme == 'Arena-Acrylic' else 1)
    add(content, margin(row('Elige tu modo', 'Cambiar los colores que aparecen en las aplicaciones', 'color', mode), bottom=4))
    togglebox = box(False, 28)
    enabled = label('Activado')
    toggle = Gtk.Switch()
    toggle.set_active(True)
    toggle.connect('notify::active', lambda sw, *_: (enabled.set_text('Activado' if sw.get_active() else 'Desactivado'), changed()))
    add(togglebox, enabled)
    add(togglebox, toggle)
    add(content, margin(row('Efectos de transparencia', 'Las ventanas y las superficies se muestran translúcidas', 'brightness_high', togglebox), bottom=4))
    group = css(box(), 'card', 'settings-group')
    add(group, row('Color de énfasis', control=dropdown(['Automático', 'Manual'])))
    add(group, Gtk.Separator(orientation=Gtk.Orientation.HORIZONTAL))
    palette = margin(box(), 16, 58, 20, 58)
    add(palette, margin(label('Colores recientes'), bottom=6))
    providers = []

    def choose(button, value):
        provider = Gtk.CssProvider()
        provider.load_from_data(f'@define-color accent_bg_color {value}; @define-color accent_color {value}; @define-color accent_fg_color #201c1d;'.encode())
        if args.gtk == '4':
            Gtk.StyleContext.add_provider_for_display(Gdk.Display.get_default(), provider, Gtk.STYLE_PROVIDER_PRIORITY_USER + 4)
        else:
            Gtk.StyleContext.add_provider_for_screen(Gdk.Screen.get_default(), provider, Gtk.STYLE_PROVIDER_PRIORITY_USER + 4)
        providers.append(provider)
        changed()

    def swatch(value):
        b = css(Gtk.Button(), 'settings-swatch')
        b.set_tooltip_text(value)
        provider = Gtk.CssProvider()
        provider.load_from_data(f'button {{background-color:{value};background-image:none;}}'.encode())
        b.get_style_context().add_provider(provider, Gtk.STYLE_PROVIDER_PRIORITY_USER + 5)
        providers.append(provider)
        b.connect('clicked', choose, value)
        return b
    recent = box(False, 3)
    for value in ['#d13e5a', '#00b5bd', '#494846', '#ed0028', '#ec006c']:
        add(recent, swatch(value))
    add(palette, margin(recent, bottom=30))
    add(palette, margin(label('Colores de Arena'), bottom=6))
    grid = Gtk.Grid(column_spacing=3, row_spacing=3)
    values = ['#ffb900', '#ff8c00', '#f7630c', '#ca5010', '#da3b01', '#ef6950', '#d13438', '#ff4343', '#e74856', '#e81123', '#ea005e', '#c30052', '#e3008c', '#bf0077', '#c239b3', '#9a0089', '#0078d4', '#0063b1', '#8e8cd8', '#6b69d6', '#8764b8', '#744da9', '#b146c2', '#881798', '#0099bc', '#2d7d9a', '#00b7c3', '#038387', '#00b294', '#018574', '#00cc6a', '#10893e', '#7a7574', '#5d5a58', '#68768a', '#515c6b', '#567c73', '#486860', '#498205', '#107c10', '#767676', '#4c4a48', '#69797e', '#4a5459', '#647c64', '#525e54', '#847545', '#7e735f']
    for i, value in enumerate(values):
        grid.attach(swatch(value), i % 9, i // 9, 1, 1)
    add(palette, grid)
    add(group, palette)
    for title in ['Mostrar color de énfasis en Inicio y en la barra de tareas', 'Mostrar color de énfasis en barras de título y bordes de ventana']:
        add(group, Gtk.Separator(orientation=Gtk.Orientation.HORIZONTAL))
        sw = Gtk.Switch()
        sw.connect('notify::active', changed)
        add(group, row(title, name=None, control=sw))
    add(content, group)
    add(content, margin(label('Configuración relacionada', 'settings-section-heading'), top=32, bottom=10))
    add(content, row('Temas de contraste', 'Temas de color para deficiencia visual, sensibilidad a la luz', 'accessibility', icon('chevron_right', 18)))
    add(content, margin(status, top=24))
    child(scroll, content)
    add(root, scroll, True)
    child(win, root)
    back.connect('clicked', lambda *_: win.close())
    if args.gtk == '3':
        win.show_all()
    else:
        win.present()
app = Gtk.Application(application_id='org.arenade.GtkReference' + args.gtk, flags=Gio.ApplicationFlags.NON_UNIQUE)
app.connect('activate', activate)
app.run([])

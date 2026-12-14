#!/usr/bin/env python3
"""Parse every Arena stylesheet with a real GTK parser. Run once per GTK version."""
import argparse
from pathlib import Path
import sys
import os
import gi
p = argparse.ArgumentParser(description=__doc__)
p.add_argument('--gtk', choices=('3', '4'), required=True)
p.add_argument('--installed', action='store_true', help='Validate the active installed packages instead of the static distribution')
a = p.parse_args()
gi.require_version('Gtk', a.gtk + '.0')
from gi.repository import Gtk
errors = []
root = (Path(os.environ.get('XDG_DATA_HOME', Path.home() / '.local/share')) / 'themes') if a.installed else Path(__file__).resolve().parent
for css in sorted(root.glob(f'Arena-*/gtk-{a.gtk}.0/gtk*.css')):
    provider = Gtk.CssProvider()
    provider.connect('parsing-error', lambda _, section, error, path=css: errors.append(f'{path}: {error}'))
    provider.load_from_path(str(css))
    print('Parsed', css.relative_to(root))
for error in errors: print(error, file=sys.stderr)
sys.exit(bool(errors))

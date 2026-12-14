#!/usr/bin/env python3
"""Install Arena GTK themes; optionally activate one with recoverable backups."""
import argparse
import datetime
import os
from pathlib import Path
import re
import shutil
import subprocess

ROOT = Path(__file__).resolve().parent
NAMES = ('Arena-Dark', 'Arena-Light', 'Arena-Acrylic')
parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('--activate', choices=NAMES)
args = parser.parse_args()
home = Path.home()
data = Path(os.environ.get('XDG_DATA_HOME', home / '.local/share'))
config = Path(os.environ.get('XDG_CONFIG_HOME', home / '.config'))
state = Path(os.environ.get('XDG_STATE_HOME', home / '.local/state'))
integrated = (config / 'gtk-4.0/arena-win11.css').is_file()
for name in NAMES:
    if integrated and (data / 'themes' / name / 'index.theme').is_file():
        print(f'Preserved native ArenaDE theme: {name}')
        continue
    shutil.copytree(ROOT / name, data / 'themes' / name, dirs_exist_ok=True)
    print(f'Installed {data / "themes" / name}')
if not args.activate:
    raise SystemExit(0)
backup = state / 'arenade/gtk-backups' / datetime.datetime.now().strftime('%Y%m%d-%H%M%S-%f')
backup.mkdir(parents=True)
restore = ['#!/bin/sh', 'set -eu']
import shlex

def write(path, text):
    previous = path.read_text() if path.exists() else None
    if previous == text:
        return
    number = len(restore)
    if previous is not None:
        saved = backup / str(number)
        shutil.copy2(path, saved)
        restore.append(f'cp -- {shlex.quote(str(saved))} {shlex.quote(str(path))}')
    else:
        restore.append(f'rm -f -- {shlex.quote(str(path))}')
    path.parent.mkdir(parents=True, exist_ok=True)
    temp = path.with_name(path.name + '.arena-tmp')
    temp.write_text(text)
    if path.exists(): shutil.copymode(path, temp)
    temp.replace(path)

def set_ini(text, key, value):
    lines = text.splitlines()
    in_settings = False
    found = False
    result = []
    for line in lines:
        if line.strip().startswith('['):
            if in_settings and not found:
                result.append(f'{key}={value}')
                found = True
            in_settings = line.strip() == '[Settings]'
        if in_settings and re.match(r'\s*' + re.escape(key) + r'\s*=', line):
            if not found: result.append(f'{key}={value}')
            found = True
        else: result.append(line)
    if not found:
        if not in_settings: result += ['', '[Settings]']
        result.append(f'{key}={value}')
    return '\n'.join(result) + '\n'

for version in (3, 4):
    path = config / f'gtk-{version}.0/settings.ini'
    text = path.read_text() if path.exists() else ''
    text = set_ini(text, 'gtk-theme-name', args.activate)
    text = set_ini(text, 'gtk-application-prefer-dark-theme', '0' if args.activate == 'Arena-Light' else '1')
    write(path, text)
# ArenaDE's own session exports GTK_THEME; keep its source of truth consistent.
path = config / 'arenade/config.toml'
text = path.read_text() if path.exists() else ''
text, count = re.subn(r'(?m)^\s*gtk_theme\s*=.*$', f'gtk_theme = "{args.activate}"', text)
if not count: text = f'gtk_theme = "{args.activate}"\n' + text
write(path, text)
path = config / 'labwc/environment'
if path.exists():
    text, count = re.subn(r'(?m)^\s*GTK_THEME\s*=.*$', 'GTK_THEME=' + args.activate, path.read_text())
    if not count: text += '\nGTK_THEME=' + args.activate + '\n'
    write(path, text)
# Record the desktop preference for applications that use GSettings/XSettings.
if shutil.which('gsettings') and os.environ.get('DBUS_SESSION_BUS_ADDRESS'):
    old = subprocess.run(['gsettings', 'get', 'org.gnome.desktop.interface', 'gtk-theme'], capture_output=True, text=True)
    if old.returncode == 0:
        restore.append('gsettings set org.gnome.desktop.interface gtk-theme ' + shlex.quote(old.stdout.strip()))
        subprocess.run(['gsettings', 'set', 'org.gnome.desktop.interface', 'gtk-theme', args.activate], check=True)
restore_path = backup / 'restore.sh'
restore_path.write_text('\n'.join(restore) + '\n')
restore_path.chmod(0o700)
if integrated:
    native_settings = home / '.local/bin/rx-settings'
    if native_settings.is_file():
        subprocess.run([str(native_settings), '--apply'], check=True)
print(f'Activated {args.activate}. Restart GTK applications to use it.')
print(f'Restore previous configuration: {restore_path}')

#!/bin/sh
set -eu
umask 077
if [ "$(id -u)" = 0 ]; then
    echo "Ejecutá el script sin sudo desde tu sesión ArenaDE. Va a pedir la contraseña cuando haga falta." >&2
    exit 1
fi
if [ "${1:-}" = "--sin-sudo" ]; then
    export ARENADE_DIAG_SKIP_SUDO=1
    shift
fi
exec python3 - "$0" "${1:-resultado.txt}" <<'PY'
import os, sys, re, subprocess, socket, getpass, hashlib, tempfile, shutil
from pathlib import Path
from collections import Counter
import xml.etree.ElementTree as ET
home=Path.home()
env=os.environ
cfg=Path(env.get('XDG_CONFIG_HOME') or home/'.config')
data=Path(env.get('XDG_DATA_HOME') or home/'.local/share')
state=Path(env.get('XDG_STATE_HOME') or home/'.local/state')
bin_dir=home/'.local/bin'
out=Path(sys.argv[2]).absolute()
if out.suffix!='.txt' or out.is_symlink() or (out.exists() and not out.read_bytes()[:100].startswith(b'ArenaDE | Diagnostico')):
    sys.exit('Elegí otro archivo .txt de salida. No se sobrescribe un archivo ajeno.')
report=[]
def show(*a): report.append(' '.join(map(str,a)))
def section(s): show('\n=== '+s+' ===')
def read(p,n=200000):
    try:
        with p.open('rb') as f:
            f.seek(max(0,os.fstat(f.fileno()).st_size-n))
            return f.read().decode(errors='replace')
    except OSError: return ''
def run(*args):
    try:
        r=subprocess.run(args,stdout=subprocess.PIPE,stderr=subprocess.DEVNULL,timeout=6,env={**env,'LC_ALL':'C','GIT_OPTIONAL_LOCKS':'0'})
        return r.stdout.decode(errors='replace').strip() if not r.returncode else ''
    except (OSError,subprocess.TimeoutExpired): return ''
def digest(p):
    try:
        h=hashlib.sha256()
        with p.open('rb') as f:
            for b in iter(lambda:f.read(262144),b''): h.update(b)
        return h.hexdigest()[:16]
    except OSError: return 'ausente o ilegible'
show('ArenaDE | Diagnostico de sesion v1')
show(run('date','-Iseconds'))
section('Sistema y sesion')
for l in read(Path('/etc/os-release')).splitlines():
    if l.startswith(('PRETTY_NAME=','VERSION_ID=','ID=')): show(l)
show('Kernel',run('uname','-rm'))
keys='XDG_CURRENT_DESKTOP XDG_SESSION_TYPE WAYLAND_DISPLAY ARENADE_WM GTK_THEME GTK_CSD QT_QPA_PLATFORMTHEME QT_QPA_PLATFORM QT_SCALE_FACTOR GDK_SCALE GDK_DPI_SCALE XCURSOR_THEME XCURSOR_SIZE WLR_RENDERER KWIN_COMPOSE'.split()
for k in keys: show(k,env.get(k,'-'))
processes=Counter()
for p in Path('/proc').glob('[0-9]*'):
    try:
        if p.stat().st_uid!=os.getuid(): continue
        name=read(p/'comm').strip()
        if not re.fullmatch(r'rx-[\w-]+|arenade|labwc|kwin_wayland|cosmic-comp|Xwayland|lxqt-session|nm-tray|nm-applet|pipewire|wireplumber|xdg-desktop-por',name): continue
        processes[name]+=1
        if name in ('rx-panel','rx-session','labwc','kwin_wayland'):
            show(name,'ejecutable',os.readlink(p/'exe'))
            for item in read(p/'environ').split('\0'):
                k,_,v=item.partition('=')
                if k in keys and v!=env.get(k): show(name,k,v)
    except OSError: pass
show('Procesos',dict(processes))
if not env.get('WAYLAND_DISPLAY') or 'ArenaDE' not in env.get('XDG_CURRENT_DESKTOP',''): show('AVISO: no se detecta una sesion ArenaDE Wayland')
section('Versiones y dependencias')
for cmd in ('labwc','kwin_wayland','cargo','rustc','python3'):
    show(cmd,run(cmd,'--version') or 'no disponible')
packages='build-essential pkg-config libxkbcommon-dev libxkbcommon0 xwayland labwc kwin-wayland breeze qt5ct qt6ct qtwayland5 qt6-wayland fonts-hack librsvg2-common libgtk-3-bin python3-gi gir1.2-gtk-3.0 dbus-user-session network-manager bluez udisks2 upower polkitd pkexec pulseaudio-utils brightnessctl grim wl-clipboard xdg-desktop-portal xdg-desktop-portal-gtk xdg-desktop-portal-kde xdg-desktop-portal-wlr lightdm sddm'.split()
installed={}
for line in run('dpkg-query','-W','-f=${Package} ${db:Status-Abbrev} ${Version}\\n').splitlines():
    parts=line.split()
    if len(parts)==3 and parts[1]=='ii': installed[parts[0]]=parts[2]
for k in packages: show(k,installed.get(k,'-'))
show('xkbcommon pkg-config',run('pkg-config','--modversion','xkbcommon') or '-')
show('Fuente',run('fc-match','Hack Nerd Font') or '-')
section('Instalacion y checkout')
repo=next((d for d in [Path(sys.argv[1]).resolve().parent.parent,Path.cwd(),home/'ArenaDE'] if (d/'bins/rx-panel/Cargo.toml').is_file()),None)
if repo:
    show('Git HEAD',run('git','-C',str(repo),'rev-parse','HEAD') or '-')
    show('Cambios locales por estado',dict(Counter(l[:2].strip() for l in run('git','-C',str(repo),'status','--porcelain').splitlines())))
    show('Build local',digest(repo/'target/release/arenade'))
    show('Arranque del checkout',digest(repo/'dist/arenade-start'))
else: show('Checkout no localizado')
for p in [bin_dir/'arenade',bin_dir/'arenade-start',Path('/usr/local/bin/arenade-session'),Path('/usr/share/wayland-sessions/arenade.desktop')]:
    show(p,digest(p),'ejecutable',os.access(p,os.X_OK))
    if p.name!='arenade':
        for l in read(p).splitlines():
            if re.match(r'^\s*(export ARENADE_WM=|Exec=|exec .*arenade-start)',l): show(l)
show('Enlaces rotos',[p.name for p in bin_dir.glob('rx-*') if not p.exists()])
section('Apariencia efectiva')
allowed=set('preset theme_preset icon_theme panel_icon_theme panel_menu_icon panel_icon_size panel_height panel_position panel_menu_show_text gtk_theme gtk_csd gtk_overlay_scrolling window_manager font_family font_size font_dpi font_hinting cursor_theme cursor_size qt_platform_theme bg_window bg_panel accent border_radius material_opacity window_material menu_follow_gtk menu_blur menu_transparency menu_color session_modules gtk-theme-name gtk-icon-theme-name gtk-font-name gtk-decoration-layout style theme library ButtonsOnRight ColorScheme'.split())
for rel in ['arenade/config.toml','gtk-3.0/settings.ini','gtk-4.0/settings.ini','qt5ct/qt5ct.conf','qt6ct/qt6ct.conf','kwinrc','kdeglobals','labwc/environment']:
    p=cfg/rel
    show(rel,digest(p))
    for l in read(p).splitlines():
        k,sep,v=l.partition('=')
        if sep and k.strip() in allowed.union(keys): show(k.strip(),v.strip()[:250])
try:
    root=ET.parse(cfg/'labwc/rc.xml')
    for k in ['core/decoration','theme/name','theme/cornerRadius','theme/titlebar/layout','theme/keepBorder','theme/dropShadows']:
        show(k,root.findtext(k,'-'))
except (OSError,ET.ParseError) as e: show('labwc rc.xml',type(e).__name__)
for rel in ['labwc/themerc-override','gtk-3.0/gtk.css','gtk-4.0/gtk.css','gtk-3.0/arenade-fluent.css','gtk-4.0/arenade-fluent.css']:
    show(rel,digest(cfg/rel))
for rel in ['arenade/lock-avatars/ubuntu.png','arenade/lock-avatars/arenade.png','icons/ArenaDE-Cobre/index.theme','icons/ArenaDE-Cobre-Panel/index.theme','icons/ArenaDE-Cobre-Panel/32x32/apps/start-here.png','icons/ArenaDE-Cobre/32x32/apps/start-here.png','themes/Arena-Dark/gtk-3.0/gtk.css','themes/Arena-Dark/gtk-4.0/gtk.css','themes/ArenaDE-Fluent-Dark/labwc/themerc','themes/ArenaDE-Fluent-Dark/labwc/close-active.svg','themes/ArenaDE-Fluent-Dark/labwc/max-active.svg']:
    show(rel,digest(data/rel))
section('Graficos y protocolos')
for l in run('lspci').splitlines():
    if re.search('VGA compatible|3D controller|Display controller',l): show(l)
wl=run('wayland-info')
if not wl: show('wayland-info no disponible o sin conexion')
for l in wl.splitlines():
    if re.search(r'interface:.*(wl_output|layer_shell|window_management|foreign_toplevel|decoration_manager|fractional_scale|viewporter|screencopy)|scale:|width:.*height:.*current',l): show(l.strip())
for unit in ['xdg-desktop-portal','xdg-desktop-portal-gtk','pipewire','wireplumber']:
    show(unit,run('systemctl','--user','show',unit+'.service','-p','ActiveState','--value') or '-')
section('Errores y avisos recientes de ArenaDE')
def errors(src,raw):
    lines=[]
    for l in raw.splitlines():
        if not re.search(r'error|fail|warn|aviso|conflict|panic|denied|not found|missing|invalid|segfault|crash|cannot|unsupported|no se pudo|no such|broken|critical|assertion|timeout',l,re.I): continue
        if re.search(r'autostart|password|passphrase|secret|token|authorization|cookie|ssid|credential|private.key|bearer|cmdline|command.line',l,re.I): continue
        lines.append(l.split(' vs ')[0][:350])
    show(src,len(lines),'coincidencias en la muestra')
    for l,n in Counter(lines).most_common(80): show(n,'x',l)
errors('session.log' if (state/'arenade/session.log').is_file() else 'session.log ausente',read(state/'arenade/session.log',1000000))
journal=run('journalctl','--user','-b','--no-pager','-o','cat','-n','350','--grep=rx-|arenade|labwc|kwin_wayland|xdg-desktop-portal')
errors('journal de usuario' if journal else 'journal sin datos disponibles',journal)
section('GPU y permisos del usuario')
for device in sorted(Path('/dev/dri').glob('*')):
    if device.is_char_device():
        show(device,oct(device.stat().st_mode & 0o777),'lectura',os.access(device,os.R_OK),'escritura',os.access(device,os.W_OK))
for card in Path('/sys/class/drm').glob('card[0-9]*'):
    if (card/'device/driver').exists():
        show(card.name,'controlador',(card/'device/driver').resolve().name)
for unit in ('display-manager','systemd-logind','polkit','NetworkManager','udisks2','bluetooth','upower'):
    show(unit,run('systemctl','show',unit+'.service','-p','ActiveState','-p','Result','--value').replace('\n',' ') or '-')
section('Registros de sistema del arranque actual')
def authorize():
    if env.get('ARENADE_DIAG_SKIP_SUDO')=='1' or not Path('/usr/bin/sudo').is_file():
        return False
    print('Se pedirá sudo para leer el journal de este arranque. Ctrl+C omite esta parte.',flush=True)
    try:
        with open('/dev/tty','rb') as tty:
            return subprocess.run(['/usr/bin/sudo','-v'],stdin=tty,timeout=90).returncode==0
    except (OSError,KeyboardInterrupt,subprocess.TimeoutExpired):
        return False
def system_report():
    import json
    for title,filters,pattern in [
        ('Kernel gráfico',['-k','-p','warning'],r'(?i)drm|amdgpu|i915|nouveau|nvidia|vmwgfx|virtio_gpu|vboxvideo|\bgpu\b|\bxe\b'),
        ('Gestor de sesión',['-u','lightdm.service','-u','sddm.service','-u','gdm.service','-u','gdm3.service','-u','greetd.service','-p','warning'],None),
        ('Fallos de procesos',['SYSLOG_IDENTIFIER=systemd-coredump'],None),
    ]:
        cmd=['/usr/bin/sudo','-n','--','/usr/bin/journalctl','-b','--no-pager','-n','200','-o','json','--output-fields=MESSAGE,COREDUMP_COMM,COREDUMP_SIGNAL,COREDUMP_UID',*filters]
        try:
            result=subprocess.run(cmd,capture_output=True,timeout=12)
        except (OSError,subprocess.TimeoutExpired,KeyboardInterrupt):
            show(title,'consulta interrumpida o no disponible')
            continue
        if result.returncode:
            show(title,'consulta no disponible o permiso denegado')
            continue
        counts=Counter()
        for line in result.stdout.splitlines():
            try: entry=json.loads(line)
            except (ValueError,UnicodeError): continue
            if not isinstance(entry,dict): continue
            if 'SYSLOG_IDENTIFIER=systemd-coredump' in filters:
                name=str(entry.get('COREDUMP_COMM',''))
                if str(entry.get('COREDUMP_UID'))==str(os.getuid()) and re.fullmatch(r'arenade|rx-[a-z-]+|labwc|kwin_wayland|Xwayland|xdg-desktop-por',name):
                    counts[name+' señal '+str(entry.get('COREDUMP_SIGNAL','?'))]+=1
                continue
            msg=entry.get('MESSAGE')
            if not isinstance(msg,str) or (pattern and not re.search(pattern,msg)): continue
            if re.search(r'(?i)pam_|authentication|user(name)?[ =]|session opened|session closed|password|secret|token|authorization|cookie|ssid|credential|private.key|bearer|cmdline|command.line|serial|edid',msg): continue
            counts[msg.splitlines()[0][:260] if msg else '(sin texto)']+=1
        show(title,sum(counts.values()),'avisos o fallos seleccionados')
        for msg,n in counts.most_common(40): show(n,'x',msg)
if authorize():
    system_report()
else:
    show('Consultas con sudo omitidas. El diagnóstico de usuario sigue disponible.')
text='\n'.join(report)+'\n'
for value in [str(home),socket.gethostname(),getpass.getuser()]:
    if len(value)>1: text=re.sub(r'(?<![\w-])'+re.escape(value)+r'(?![\w-])','[local]',text,flags=re.I)
text=re.sub(r'/home/[^/\s]+','/home/[usuario]',text)
text=re.sub(r'(?i)\b(?:https?|file)://\S+|[\w.+-]+@[\w.-]+\.[a-z]{2,}|\b(?:\d{1,3}\.){3}\d{1,3}\b|(?:[0-9a-f]{2}:){5}[0-9a-f]{2}|\b[A-Za-z0-9_+/=-]{48,}', '[oculto]',text)
with tempfile.NamedTemporaryFile('w',dir=out.parent,delete=False) as f:
    f.write(text)
os.replace(f.name,out)
print('Informe guardado en',out)
PY

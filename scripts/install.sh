#!/bin/sh
set -eu

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT_DIR"

NO_BUILD=0
USER_ONLY=0
WM_CHOICE=""
INSTALL_DEPS=0
REPAIR_APPEARANCE=0
RUNTIME_CHOICE=private
RUNTIME_ARCHIVE=""
usage() {
    cat <<'HELP'
Uso: ./scripts/install.sh [opciones]
  --install-deps       Instala dependencias con APT antes de compilar.
  --repair-appearance  Aplica el logo, los iconos del panel y las decoraciones de ArenaDE.
  --user-only          Instala solo para el usuario; no registra la sesión de login.
  --no-build           Reutiliza target/release/arenade; falla si no existe.
  --runtime=private    Compila/activa labwc 0.20.3 + wlroots 0.20.2 privados (predeterminado).
  --runtime=system     Usa el compositor del sistema, sin compilar el runtime privado.
  --runtime-archive=RUTA Importa un runtime privado local para la misma distribución/arquitectura.
  --wm=labwc           Selecciona labwc, también en una configuración existente.
  --wm=kwin_wayland    Selecciona KWin, también en una configuración existente.
  -h, --help           Muestra esta ayuda.
Sin --user-only registra ArenaDE y configura el remontaje obligatorio de / al arrancar.
Ejecuta como usuario normal: sudo se solicita solo para archivos del sistema.
HELP
}
while [ "$#" -gt 0 ]; do
    case "$1" in
        --no-build) NO_BUILD=1 ;;
        --runtime=private) RUNTIME_CHOICE=private ;;
        --runtime=system) RUNTIME_CHOICE=system ;;
        --runtime-archive=*) RUNTIME_ARCHIVE="${1#--runtime-archive=}"; RUNTIME_CHOICE=private ;;
        --install-deps) INSTALL_DEPS=1 ;;
        --repair-appearance) REPAIR_APPEARANCE=1 ;;
        -h|--help) usage; exit 0 ;;
        --user-only) USER_ONLY=1 ;;
        --wm=*) WM_CHOICE="${1#--wm=}" ;;
        --wm)
            shift
            if [ "$#" -eq 0 ]; then
                echo "Error: --wm requiere un valor (ej. --wm=labwc o --wm=kwin_wayland)" >&2
                exit 1
            fi
            WM_CHOICE="$1"
            ;;
        *) echo "Error: opción desconocida: $1" >&2; usage >&2; exit 2 ;;
    esac
    shift
done
case "$WM_CHOICE" in
    ""|labwc|kwin_wayland) ;;
    *) echo "Error: --wm debe ser labwc o kwin_wayland." >&2; exit 2 ;;
esac
if [ "$(id -u)" -eq 0 ]; then
    echo "Error: ejecuta este instalador como usuario normal, sin sudo. Se pedirá sudo para los archivos del sistema." >&2
    exit 1
fi
if [ "$INSTALL_DEPS" -eq 1 ]; then
    "$ROOT_DIR/scripts/install-deps.sh" "${WM_CHOICE:-auto}"
    if [ "$RUNTIME_CHOICE" = private ] && [ "$WM_CHOICE" != kwin_wayland ] && [ -z "$RUNTIME_ARCHIVE" ]; then
        "$ROOT_DIR/scripts/install-runtime-deps.sh"
    fi
fi
for tool in python3; do
    if ! command -v "$tool" >/dev/null 2>&1; then
        echo "Error: falta $tool. Ejecuta ./scripts/install.sh --install-deps" >&2
        exit 1
    fi
done
if [ "$NO_BUILD" -eq 1 ] && [ ! -x "./target/release/arenade" ]; then
    echo "Error: --no-build requiere target/release/arenade. Ejecuta sin --no-build para compilar." >&2
    exit 1
fi
# Protect every system installation from an incomplete fstab-generator run.
# Keep --user-only free of privileged/system changes.
if [ "$USER_ONLY" -eq 0 ]; then
    echo "=== Preparando remontaje de / para el arranque ==="
    # Start first: / may still be read-only, so /etc cannot be updated yet.
    sudo systemctl start systemd-remount-fs.service
    case "$(findmnt -n -o OPTIONS /)" in
        rw|rw,*|*,rw|*,rw,*) ;;
        *)
            echo "Error: / sigue en solo lectura; no se puede instalar ArenaDE. Revisá journalctl -b -u systemd-remount-fs.service." >&2
            exit 1
            ;;
    esac
    # Persistent Requires + the service's Before=local-fs.target ensure that a
    # failed remount prevents normal local-fs startup (OnFailure=emergency.target).
    # add-requires is idempotent and does not alter the distribution's unit.
    sudo systemctl add-requires local-fs.target systemd-remount-fs.service
    sudo systemctl daemon-reload
    sudo systemctl is-active --quiet systemd-remount-fs.service
fi

run_limited() {
    systemd-run --user --scope --quiet -p CPUQuota=50% -p CPUWeight=1 \
        nice -n 19 env CARGO_BUILD_JOBS=1 CMAKE_BUILD_PARALLEL_LEVEL=1 "$@"
}
prepare_runtime() {
    if [ -n "$RUNTIME_ARCHIVE" ]; then
        "$ROOT_DIR/scripts/build-labwc-runtime.sh" --import-archive "$RUNTIME_ARCHIVE" "$@"
    else
        "$ROOT_DIR/scripts/build-labwc-runtime.sh" "$@"
    fi
}
# Prepare and validate the compositor before changing the installed shell.
# This uses its own immutable prefix and never replaces a host library.
if [ "$RUNTIME_CHOICE" = private ] && [ "$WM_CHOICE" != kwin_wayland ]; then
    prepare_runtime --prepare-only
fi
if [ "$NO_BUILD" -eq 0 ]; then
    for tool in cargo rustc cc pkg-config systemd-run; do
        if ! command -v "$tool" >/dev/null 2>&1; then
            echo "Error: falta $tool. Ejecuta ./scripts/install.sh --install-deps; consulta README.md para el toolchain Rust y systemd." >&2
            exit 1
        fi
    done
    if ! run_limited true; then
        echo "Error: no se pudo crear la cuota de CPU. Ejecuta el instalador desde una sesión con systemd de usuario activo." >&2
        exit 1
    fi
    if ! pkg-config --exists xkbcommon; then
        echo "Error: pkg-config no encuentra xkbcommon. Ejecuta ./scripts/install.sh --install-deps" >&2
        exit 1
    fi
    if ! pkg-config --exists libpipewire-0.3; then
        echo "Error: falta libpipewire-0.3-dev (requerido para rx-portal). Ejecuta ./scripts/install.sh --install-deps" >&2
        exit 1
    fi
    if command -v cc >/dev/null 2>&1; then
        if ! printf 'int main(void){return 0;}\n' | run_limited cc -x c - -L"$ROOT_DIR/.sys-libs" -lxkbcommon -o /dev/null 2>/dev/null; then
            echo "Error: falta libxkbcommon-dev para enlazar ArenaDE (-lxkbcommon)." >&2
            echo "Ejecuta: ./scripts/install.sh --install-deps (incluye libxkbcommon-dev)" >&2
            exit 1
        fi
    fi
    echo "=== [1/4] Compilando ArenaDE (release) ==="
    run_limited cargo build --workspace --release --locked
else
    echo "=== [1/4] Usando ./target/release/arenade existente (--no-build) ==="
fi

# Validate an independent staged copy before replacing the running installation.
# An interrupted linker can leave an executable-sized file with an invalid header;
# Cargo's cached output and the executable permission bit do not prove validity.
BIN_DIR="$HOME/.local/bin"
mkdir -p "$BIN_DIR"
STAGED_BIN_DIR="$(mktemp -d "$BIN_DIR/.arenade-install.XXXXXX")"
trap 'rm -rf "$STAGED_BIN_DIR"' EXIT
trap 'exit 1' HUP INT TERM
install -m755 "./target/release/arenade" "$STAGED_BIN_DIR/arenade"
ln -s arenade "$STAGED_BIN_DIR/rx-clip"
if ! "$STAGED_BIN_DIR/rx-clip" --self-test >/dev/null; then
    echo "Error: falló la autocomprobación de rx-clip en el binario preparado; no se reemplazó la instalación existente." >&2
    echo "Si el artefacto está dañado, ejecuta cargo clean -p arenade --release y vuelve a instalar sin --no-build." >&2
    exit 1
fi

# Select the already validated compositor only after the staged shell self-test passed.
if [ "$RUNTIME_CHOICE" = private ] && [ "$WM_CHOICE" != kwin_wayland ]; then
    prepare_runtime
fi
RUNTIME_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/arenade/runtime"
mkdir -p "$RUNTIME_DIR"
printf '%s\n' "$RUNTIME_CHOICE" > "$RUNTIME_DIR/mode"

# Back up existing appearance/configuration before the sync or an explicit --wm update.
CONFIG_BASE="${XDG_CONFIG_HOME:-$HOME/.config}"
BACKUP_DIR="${XDG_STATE_HOME:-$HOME/.local/state}/arenade/install-backups/$(date +%Y%m%d-%H%M%S)-$$"
mkdir -p "$BACKUP_DIR"
for config in arenade labwc gtk-3.0 gtk-4.0 qt5ct qt6ct; do
    if [ -d "$CONFIG_BASE/$config" ]; then
        cp -a "$CONFIG_BASE/$config" "$BACKUP_DIR/$config"
    fi
done
for config in kwinrc kdeglobals kcminputrc; do
    if [ -f "$CONFIG_BASE/$config" ]; then
        cp -a "$CONFIG_BASE/$config" "$BACKUP_DIR/$config"
    fi
done
for launcher in "${XDG_DATA_HOME:-$HOME/.local/share}"/applications/*.desktop; do
    case "$(basename "$launcher")" in
        chatgpt.desktop|ChatGPT.desktop|antigravity.desktop|Antigravity.desktop)
            if [ -f "$launcher" ]; then
                mkdir -p "$BACKUP_DIR/applications"
                cp "$launcher" "$BACKUP_DIR/applications/"
            fi
            ;;
    esac
done
echo "Respaldo de configuración: $BACKUP_DIR"

echo "=== [2/4] Instalando binario multi-call y symlinks en ~/.local/bin ==="
BIN_DIR="$HOME/.local/bin"
mkdir -p "$BIN_DIR"

# Install selectable GTK 3/4 Arena themes without changing the selected theme.
python3 "$ROOT_DIR/dist/gtk/arena/install.py"

MENU_ICON_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/arenade/menu-icons"
mkdir -p "$MENU_ICON_DIR"
install -m644 "$ROOT_DIR"/assets/icons/fluent-menu/*.svg "$ROOT_DIR"/assets/icons/fluent-menu/LICENSE "$MENU_ICON_DIR/"

mv -f "$STAGED_BIN_DIR/arenade" "$BIN_DIR/arenade"
if [ -f "$ROOT_DIR/dist/tarenaconf" ]; then
    install -m755 "$ROOT_DIR/dist/tarenaconf" "$BIN_DIR/tarenaconf"
fi

install -m755 "$ROOT_DIR/dist/arenade-limit" "$BIN_DIR/arenade-limit"
install -m755 "$ROOT_DIR/dist/target" "$BIN_DIR/target"
install -m755 "$ROOT_DIR/dist/arenade-limit-ui" "$BIN_DIR/arenade-limit-ui"
install -m755 "$ROOT_DIR/dist/arenade-refresh-display" "$BIN_DIR/arenade-refresh-display"

# Keep this path aligned with TextEngine's direct user-font lookup. Ship the
# patched fonts locally: fonts-hack from APT does not contain Nerd Font glyphs.
FONT_DIR="$HOME/.local/share/fonts/NerdFonts"
install -d "$FONT_DIR"
for face in Regular Bold Italic BoldItalic; do
    install -m644 "$ROOT_DIR/assets/fonts/Hack/HackNerdFont-$face.ttf" "$FONT_DIR/"
done
install -m644 "$ROOT_DIR/assets/fonts/Hack/LICENSE.md" "$FONT_DIR/Hack-LICENSE.md"

# Seed terminal appearance without replacing the user's settings.
TERMINAL_CONFIG_DIR="${XDG_CONFIG_HOME:-$HOME/.config}/arenade"
mkdir -p "$TERMINAL_CONFIG_DIR"
if [ ! -e "$TERMINAL_CONFIG_DIR/terminal.conf" ]; then
    install -m644 "$ROOT_DIR/dist/terminal.conf" "$TERMINAL_CONFIG_DIR/terminal.conf"
fi

AVATAR_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/arenade/lock-avatars"
install -d "$AVATAR_DIR"
install -m644 "$ROOT_DIR"/assets/icons/lock-avatars/256x256/*.png "$AVATAR_DIR/"

# Keep startup WAVs external to the executable, honoring the XDG data directory.
SOUND_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/arenade/sounds/startup"
mkdir -p "$SOUND_DIR"
for sound in 1 2 3 4; do
    install -m644 "$ROOT_DIR/SONIDO-STARTUP/Retro_1990s_$sound.wav" "$SOUND_DIR/"
done

# Install full ArenaDE-Cobre and ArenaDE-Cobre-Panel icon themes.
ICON_THEME_BASE="${XDG_DATA_HOME:-$HOME/.local/share}/icons"
mkdir -p "$ICON_THEME_BASE"
for theme in ArenaDE-Cobre ArenaDE-Cobre-Panel; do
    if [ -d "$ROOT_DIR/assets/icons/$theme" ]; then
        rm -rf "$ICON_THEME_BASE/$theme"
        cp -a "$ROOT_DIR/assets/icons/$theme" "$ICON_THEME_BASE/$theme"
        rm -f "$ICON_THEME_BASE/$theme/icon-theme.cache" "$ICON_THEME_BASE/$theme/.icon-theme.cache"
        if command -v gtk-update-icon-cache >/dev/null 2>&1; then
            gtk-update-icon-cache -f -t "$ICON_THEME_BASE/$theme" >/dev/null 2>&1 || true
        fi
    fi
done

# Install bundled wallpapers.
WALLPAPER_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/arenade/wallpapers"
mkdir -p "$WALLPAPER_DIR"
for wp in "$ROOT_DIR"/WALLPAPER/*.png; do
    [ -f "$wp" ] && install -m644 "$wp" "$WALLPAPER_DIR/$(basename "$wp")"
done

# Seed initial config.toml if absent so first boot has wallpaper, icons, and GTK theme.
CONFIG_FILE="${XDG_CONFIG_HOME:-$HOME/.config}/arenade/config.toml"
if [ ! -e "$CONFIG_FILE" ]; then
    mkdir -p "$(dirname "$CONFIG_FILE")"
    DEFAULT_WP="$WALLPAPER_DIR/Arena0.png"
    AUTO_WM="$WM_CHOICE"
    if [ -z "$AUTO_WM" ] && [ "$RUNTIME_CHOICE" = private ]; then
        AUTO_WM=labwc
    fi
    if [ -z "$AUTO_WM" ] && command -v labwc >/dev/null 2>&1 && command -v kwin_wayland >/dev/null 2>&1; then
        LABWC_VER="$(labwc --version 2>/dev/null | awk '{for (i=1; i<=NF; i++) if ($i ~ /^[0-9]+\.[0-9]+/) {print $i; exit}}')"
        LABWC_MAJ="$(printf '%s' "$LABWC_VER" | cut -d. -f1 | tr -cd '0-9')"
        LABWC_MIN="$(printf '%s' "$LABWC_VER" | cut -d. -f2 | tr -cd '0-9')"
        LABWC_PAT="$(printf '%s' "$LABWC_VER" | cut -d. -f3 | tr -cd '0-9')"
        if [ "${LABWC_MAJ:-0}" -eq 0 ] && { [ "${LABWC_MIN:-0}" -lt 20 ] || { [ "${LABWC_MIN:-0}" -eq 20 ] && [ "${LABWC_PAT:-0}" -lt 3 ]; }; }; then
            AUTO_WM="kwin_wayland"
        fi
    fi
    cat > "$CONFIG_FILE" << EOF
# ArenaDE declarative configuration (~/.config/arenade/config.toml)

schema_version = 1

[theme]
preset = "arena-dark"
icon_theme = "ArenaDE-Cobre"
window_material = "mica"

[panel]
panel_icon_theme = "ArenaDE-Cobre-Panel"
panel_menu_icon = "distro"

[wallpaper]
wallpaper_png = "$DEFAULT_WP"
wallpaper_mode = "zoom"

[session]
gtk_theme = "Arena-Dark"
gtk_csd = true

[menu]
menu_blur = true
menu_follow_gtk = true
EOF
    if [ -n "$AUTO_WM" ]; then
        sed -i "/^\[session\]$/a window_manager = \"$AUTO_WM\"" "$CONFIG_FILE"
    fi
elif [ -n "$WM_CHOICE" ]; then
    python3 - "$CONFIG_FILE" "$WM_CHOICE" <<'PYWM'
import pathlib, re, sys
path = pathlib.Path(sys.argv[1])
text = path.read_text()
value = 'window_manager = "' + sys.argv[2] + '"'
# ArenaConfig recognizes keys independently of section; remove all old assignments.
text = re.sub(r'(?m)^\s*window_manager\s*=.*\n?', '', text)
if re.search(r'(?m)^\[session\]\s*$', text):
    text = re.sub(r'(?m)^(\[session\])[ \t]*$', lambda m: m[1] + '\n' + value, text, count=1)
else:
    text = text.rstrip() + '\n\n[session]\n' + value + '\n'
path.write_text(text)
PYWM
    echo "Compositor configurado: $WM_CHOICE"
fi
if [ -f "./dist/arenade-start" ]; then
    cp -f "./dist/arenade-start" "$BIN_DIR/arenade-start"
    chmod +x "$BIN_DIR/arenade-start"
fi

if [ -f "$ROOT_DIR/dist/kwin-workarea/metadata.json" ] && [ -f "$ROOT_DIR/dist/kwin-workarea/contents/code/main.js" ]; then
    KWIN_SCRIPT_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/kwin/scripts/arenade_workarea"
    install -d "$KWIN_SCRIPT_DIR/contents/code"
    install -m644 "$ROOT_DIR/dist/kwin-workarea/metadata.json" "$KWIN_SCRIPT_DIR/metadata.json"
    install -m644 "$ROOT_DIR/dist/kwin-workarea/contents/code/main.js" "$KWIN_SCRIPT_DIR/contents/code/main.js"
    KWIN_CFG_DIR="${XDG_CONFIG_HOME:-$HOME/.config}"
    mkdir -p "$KWIN_CFG_DIR"
    if command -v kwriteconfig6 >/dev/null 2>&1; then
        kwriteconfig6 --file "$KWIN_CFG_DIR/kwinrc" --group Plugins --key arenade_workareaEnabled true
    elif command -v python3 >/dev/null 2>&1; then
        python3 - "$KWIN_CFG_DIR/kwinrc" <<'PY'
import pathlib, sys
p = pathlib.Path(sys.argv[1])
lines = p.read_text().splitlines() if p.exists() else []
out = []
in_plugins = False
found_plugins = False
wrote_key = False
for line in lines:
    stripped = line.strip()
    if stripped.startswith("[") and stripped.endswith("]"):
        if in_plugins and not wrote_key:
            out.append("arenade_workareaEnabled=true")
            wrote_key = True
        in_plugins = stripped == "[Plugins]"
        if in_plugins:
            found_plugins = True
        out.append(line)
    elif in_plugins and stripped.startswith("arenade_workareaEnabled="):
        if not wrote_key:
            out.append("arenade_workareaEnabled=true")
            wrote_key = True
    else:
        out.append(line)
if not found_plugins:
    if out and out[-1] != "":
        out.append("")
    out.extend(["[Plugins]", "arenade_workareaEnabled=true"])
elif in_plugins and not wrote_key:
    out.append("arenade_workareaEnabled=true")
p.write_text("\n".join(out) + "\n")
PY
    fi
fi

if [ "$NO_BUILD" -eq 0 ] && command -v kwin_wayland >/dev/null 2>&1; then
    if [ -r "${ARENADE_KWIN_SDK:-/usr}/include/kwin/config-kwin.h" ]; then
        if ! run_limited "$ROOT_DIR/scripts/install-kwin-snap.sh"; then
            echo "ArenaDE se instaló sin actualizar el menú de distribuciones de KWin." >&2
        fi
    fi
    if [ -x "$ROOT_DIR/scripts/install-kwin-shot.sh" ]; then
        if ! run_limited "$ROOT_DIR/scripts/install-kwin-shot.sh"; then
            echo "ArenaDE se instaló sin actualizar arenade_shot (captura KWin QPainter)." >&2
        fi
    fi
fi

if [ -x "$ROOT_DIR/dist/cosmic-comp" ] && [ ! -e "$BIN_DIR/cosmic-comp" ]; then
    ln -sf "$ROOT_DIR/dist/cosmic-comp" "$BIN_DIR/cosmic-comp"
fi

for bin in rx-power rx-net rx-leave rx-polkit rx-runner rx-notify rx-session rx-audio rx-shot rx-fm rx-image rx-config rx-bg rx-lock rx-display rx-clip rx-material rx-menu rx-mount rx-settings rx-sudo rx-tasks rx-askpass rx-install rx-globalkeys rx-about rx-calc rx-admin-time rx-admin-user rx-daemon rx-terminal rx-dm rx-snap rx-portal; do
    ln -sf arenade "$BIN_DIR/$bin"
done

# KWin matches screenshot permissions to the canonical executable path.
ln -fT "$BIN_DIR/arenade" "$BIN_DIR/rx-panel"
ln -fT "$BIN_DIR/arenade" "$BIN_DIR/rx-shot"

if ! "$BIN_DIR/rx-clip" --self-test >/dev/null; then
    echo "Error: falló la autocomprobación de rx-clip ($BIN_DIR/rx-clip --self-test)." >&2
    exit 1
fi

if [ "$REPAIR_APPEARANCE" -eq 1 ]; then
    python3 - "$CONFIG_FILE" "$CONFIG_BASE/labwc/rc.xml" <<'PYAPPEARANCE'
from pathlib import Path
import re
import sys
import xml.etree.ElementTree as ET

config, labwc = map(Path, sys.argv[1:])
text = config.read_text()
for section, settings in {
    "panel": {"panel_menu_icon": '"distro"', "panel_icon_theme": '"ArenaDE-Cobre-Panel"'},
    "session": {"gtk_csd": "true"},
}.items():
    for key in settings:
        text = re.sub(rf"(?m)^[ \t]*{key}[ \t]*=.*(?:\n|$)", "", text)
    header = f"[{section}]"
    values = "\n".join(f"{key} = {value}" for key, value in settings.items())
    text, found = re.subn(
        rf"(?m)^{re.escape(header)}[ \t]*$", lambda _: header + "\n" + values, text, count=1
    )
    if not found:
        text = text.rstrip() + "\n\n" + header + "\n" + values + "\n"
if labwc.is_file():
    try:
        parser = ET.XMLParser(target=ET.TreeBuilder(insert_comments=True, insert_pis=True))
        tree = ET.parse(labwc, parser=parser)
    except ET.ParseError as error:
        sys.exit(f"No se pudo leer {labwc}: {error}")
    root = tree.getroot()
    if root.tag == "labwc_config":
        core = root.find("core")
        if core is None:
            core = ET.SubElement(root, "core")
        decoration = core.find("decoration")
        if decoration is None:
            decoration = ET.SubElement(core, "decoration")
        decoration.text = "server"
        tree.write(labwc, encoding="utf-8", xml_declaration=True)
config.write_text(text)
PYAPPEARANCE
fi

# Ensure rx-clip is never excluded or disabled when migrating or repairing config.toml.
if [ -f "$CONFIG_FILE" ]; then
    python3 - "$CONFIG_FILE" <<'PYCLIP'
import pathlib, re, sys

path = pathlib.Path(sys.argv[1])
text = path.read_text()

def ensure_rx_clip(match):
    prefix, quote, raw_value = match.group(1), match.group(2), match.group(3)
    modules = [item.strip() for item in raw_value.split(",") if item.strip()]
    if "rx-clip" in modules:
        return match.group(0)
    modules.append("rx-clip")
    return f"{prefix}{quote}{','.join(modules)}{quote}"

updated = re.sub(
    r'(?m)^([ \t]*session_modules[ \t]*=[ \t]*)(["\'])([^"\']*)\2',
    ensure_rx_clip,
    text,
)
if updated != text:
    path.write_text(updated)
PYCLIP
fi

# The same native migration runs at session startup: Firefox profiles (including
# external profiles.ini paths) and Brave Preferences keep unrelated settings.
# Brave profiles with SingletonLock are deferred until a login with Brave closed.
# Sync GTK, Qt, browser frames, and labwc theme/rc.xml before first login.
if ! "$BIN_DIR/rx-config" --sync-theme; then
    echo "Error: no se pudo aplicar el tema. Revisa la salida anterior; respaldo en $BACKUP_DIR." >&2
    exit 1
fi

echo "=== [3/4] Instalando lanzadores .desktop en ~/.local/share/applications ==="
APP_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
mkdir -p "$APP_DIR"
APP_ICON_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/icons/hicolor"
APP_ICON_SOURCE="$ROOT_DIR/assets/icons/ArenaDE-Cobre"
install -d "$APP_ICON_DIR/256x256/apps" "$APP_ICON_DIR/32x32/apps"
for name in rx-calc rx-settings rx-tasks arenade-cobre-recortes kali-nmap kali-zenmap-root chatgpt antigravity; do
    install -m644 "$APP_ICON_SOURCE/scalable/apps/$name.png" "$APP_ICON_DIR/256x256/apps/$name.png"
    install -m644 "$APP_ICON_SOURCE/32x32/apps/$name.png" "$APP_ICON_DIR/32x32/apps/$name.png"
done
# Preserve launch commands while using ArenaDE themed icons for known application launchers.
python3 - "$APP_DIR" "$BACKUP_DIR/applications" <<'PYICONS'
import os
from pathlib import Path
import re
import sys

applications = Path(sys.argv[1])
backup_dir = Path(sys.argv[2])
ALIASES = {
    "chatgpt": "chatgpt",
    "com.openai.chatgpt": "chatgpt",
    "openai-chatgpt": "chatgpt",
    "openai-codex-electron": "chatgpt",
    "chatgpt-desktop": "chatgpt",
    "antigravity": "antigravity",
    "antigravity-app": "antigravity",
    "com.google.antigravity": "antigravity",
    "google-antigravity": "antigravity",
}


def resolve_canonical(stem: str):
    norm = stem.strip().casefold()
    if norm.endswith("-app") and len(norm) > 4:
        norm = norm[:-4]
    leaf = norm.rsplit(".", 1)[-1]
    if leaf.endswith("-app") and len(leaf) > 4:
        leaf = leaf[:-4]
    return ALIASES.get(norm) or ALIASES.get(leaf)


roots = [applications]
roots.extend(Path(root) / "applications" for root in os.environ.get("XDG_DATA_DIRS", "/usr/local/share:/usr/share").split(":") if root)
seen = set()
for root in roots:
    if not root.is_dir():
        continue
    for source in sorted(root.glob("*.desktop")):
        canonical = resolve_canonical(source.stem)
        if not canonical or source.name in seen:
            continue
        seen.add(source.name)
        text = source.read_text()
        if canonical == "chatgpt":
            # Set the main-section class while preserving Exec and desktop actions.
            entry = False
            updated = []
            for line in text.splitlines():
                if line.strip().startswith("["):
                    entry = line.strip() == "[Desktop Entry]"
                    updated.append(line)
                    if entry:
                        updated.append("StartupWMClass=Chatgpt")
                elif not (entry and re.match(r"^StartupWMClass\s*=", line)):
                    updated.append(line)
            text = "\n".join(updated) + "\n"
        section = ""
        lines = []
        inserted = False
        for line in text.splitlines():
            if line.strip().startswith("["):
                if section == "[Desktop Entry]" and not inserted:
                    lines.append(f"Icon={canonical}")
                    inserted = True
                section = line.strip()
            if section == "[Desktop Entry]" and re.match(r"^Icon\s*=", line):
                if not inserted:
                    lines.append(f"Icon={canonical}")
                    inserted = True
            else:
                lines.append(line)
        if section == "[Desktop Entry]" and not inserted:
            lines.append(f"Icon={canonical}")
        target = applications / source.name
        if target.is_file():
            backup_dir.mkdir(parents=True, exist_ok=True)
            backup_file = backup_dir / source.name
            if not backup_file.exists():
                backup_file.write_text(source.read_text())
        target.write_text("\n".join(lines) + "\n")
PYICONS
# Apply the host-side VirtualBox clipboard workaround, including desktop actions.
python3 "$ROOT_DIR/scripts/install-virtualbox-launcher.py" "$APP_DIR" "$BACKUP_DIR/applications"
install -m644 "$ROOT_DIR/dist/rx-calc.desktop" "$APP_DIR/rx-calc.desktop"
install -m644 "$ROOT_DIR/dist/rx-install.desktop" "$APP_DIR/rx-install.desktop"
install -m644 "$ROOT_DIR/dist/arenade-limit-ui.desktop" "$APP_DIR/arenade-limit-ui.desktop"

cat > "$APP_DIR/rx-fm.desktop" << 'EOF'
[Desktop Entry]
Type=Application
Name=Archivos (ArenaDE)
Comment=Gestor de archivos de ArenaDE
Exec=rx-fm %U
Icon=system-file-manager
Terminal=false
Categories=System;FileManager;
MimeType=inode/directory;
EOF

cat > "$APP_DIR/rx-image.desktop" << 'EOF'
[Desktop Entry]
Type=Application
Name=Visor de imágenes (ArenaDE)
Comment=Visor de imágenes ligero de ArenaDE
Exec=rx-image %f
Icon=rx-image
Terminal=false
Categories=Graphics;Viewer;
MimeType=image/png;image/jpeg;image/webp;image/gif;image/bmp;image/svg+xml;
EOF

cat > "$APP_DIR/rx-terminal.desktop" << 'EOF'
[Desktop Entry]
Type=Application
Name=TArena
Comment=TArena — Terminal Wayland de ArenaDE
Exec=rx-terminal
Icon=rx-terminal
Terminal=false
Categories=System;TerminalEmulator;
Keywords=terminal;shell;console;tarena;rx-terminal;
X-TerminalArgExec=-e
X-TerminalArgDir=--working-directory
EOF

if [ -f "$ROOT_DIR/dist/shortcuts/arenade-term.desktop" ]; then
    install -m644 "$ROOT_DIR/dist/shortcuts/arenade-term.desktop" "$APP_DIR/arenade-term.desktop"
fi

cat > "$APP_DIR/rx-tasks.desktop" << 'EOF'
[Desktop Entry]
Type=Application
Name=Monitor de procesos (ArenaDE)
Comment=Monitor de procesos, CPU y RAM
Exec=rx-tasks
Icon=rx-tasks
Terminal=false
Categories=System;Monitor;
EOF

cat > "$APP_DIR/rx-settings.desktop" << 'EOF'
[Desktop Entry]
Type=Application
Name=Centro de ajustes (ArenaDE)
Comment=Configuración de ArenaDE
Exec=rx-settings
Icon=rx-settings
Terminal=false
Categories=Settings;DesktopSettings;
EOF

cat > "$APP_DIR/arenade-shell.desktop" << EOF
[Desktop Entry]
Name=ArenaDE Shell
Type=Application
NoDisplay=true
Exec=$BIN_DIR/arenade
X-KDE-Wayland-Interfaces=org_kde_plasma_window_management
X-KDE-DBUS-Restricted-Interfaces=org.kde.kwin.Screenshot,org.kde.KWin.ScreenShot2
EOF

cat > "$APP_DIR/rx-panel.desktop" << EOF
[Desktop Entry]
Name=ArenaDE Panel
Type=Application
NoDisplay=true
Exec=$BIN_DIR/rx-panel
X-KDE-Wayland-Interfaces=org_kde_plasma_window_management
X-KDE-DBUS-Restricted-Interfaces=org.kde.KWin.ScreenShot2
EOF

cat > "$APP_DIR/rx-shot.desktop" << EOF
[Desktop Entry]
Type=Application
Name=Recortes de pantalla (ArenaDE)
Comment=Capturar pantalla o área en Wayland
Exec=$BIN_DIR/rx-shot
Icon=arenade-cobre-recortes
Terminal=false
Categories=Utility;
X-KDE-Wayland-Interfaces=org_kde_plasma_window_management
X-KDE-DBUS-Restricted-Interfaces=org.kde.kwin.Screenshot,org.kde.KWin.ScreenShot2
EOF

cat > "$APP_DIR/arenade-shot.desktop" << EOF
[Desktop Entry]
Type=Application
Name=ArenaDE Screenshot
Icon=arenade-cobre-recortes
Comment=Abre el panel de recortes de ArenaDE
Exec=$BIN_DIR/rx-shot
NoDisplay=true
X-KDE-GlobalAccel-CommandShortcut=true
X-KDE-Shortcuts=Print
X-KDE-Wayland-Interfaces=org_kde_plasma_window_management
X-KDE-DBUS-Restricted-Interfaces=org.kde.kwin.Screenshot,org.kde.KWin.ScreenShot2
EOF

echo "=== [4/4] Asociando tipos MIME por defecto (XDG) ==="
if command -v xdg-mime >/dev/null 2>&1; then
    xdg-mime default rx-fm.desktop inode/directory
    xdg-mime default rx-image.desktop image/png image/jpeg image/webp image/gif image/bmp image/svg+xml
fi
if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database "$APP_DIR" 2>/dev/null || true
fi
if command -v kbuildsycoca6 >/dev/null 2>&1; then
    kbuildsycoca6 --noincremental >/dev/null 2>&1 || true
fi

case ":${XDG_CURRENT_DESKTOP:-}:" in
    *:ArenaDE:*)
        if command -v pkill >/dev/null 2>&1; then
            if pkill -TERM -u "$(id -u)" -x rx-clip 2>/dev/null; then
                echo "rx-clip reiniciado (SIGTERM) para aplicar el binario actualizado; rx-session lo relanzará automáticamente."
            fi
        fi
        ;;
esac

if [ "$USER_ONLY" -eq 0 ]; then
    echo "=== [5/5] Registrando sesión Wayland en /usr/share/wayland-sessions/arenade.desktop ==="
    SUDO=""
    if [ "$(id -u)" -ne 0 ]; then
        SUDO="sudo"
    fi
    # Replace historical wrappers that forced ARENADE_WM, but keep a copy first.
    for registered in /usr/local/bin/arenade-session /usr/share/wayland-sessions/arenade.desktop; do
        if [ -f "$registered" ]; then
            cp "$registered" "$BACKUP_DIR/$(basename "$registered")"
        fi
    done
    $SUDO install -d /usr/local/bin /usr/share/wayland-sessions
    $SUDO install -d /usr/local/share/arenade/lock-avatars
    $SUDO install -m644 "$ROOT_DIR"/assets/icons/lock-avatars/256x256/*.png /usr/local/share/arenade/lock-avatars/
    GREETER_OWNER="${SUDO_USER:-$(id -un)}"
    $SUDO install -d -m755 -o "$GREETER_OWNER" /usr/local/share/arenade/greeter
    if [ -x /usr/local/bin/rx-dm ] || [ -f /etc/greetd/config.toml ]; then
        $SUDO install -m755 "$ROOT_DIR/target/release/arenade" /usr/local/bin/rx-dm
    fi
    "$BIN_DIR/rx-dm" --sync-greeter >/dev/null 2>&1 || true
    $SUDO tee /usr/local/bin/arenade-session >/dev/null << 'EOF'
#!/bin/sh
# The user configuration selects the compositor; do not force ARENADE_WM here.
exec "$HOME/.local/bin/arenade-start"
EOF
    $SUDO chmod +x /usr/local/bin/arenade-session
    $SUDO tee /usr/share/wayland-sessions/arenade.desktop >/dev/null << 'EOF'
[Desktop Entry]
Name=ArenaDE
Comment=ArenaDE Wayland Desktop
Exec=/usr/local/bin/arenade-session
Type=Application
DesktopNames=ArenaDE
EOF
    $SUDO tee /usr/local/bin/arenade-portal >/dev/null << 'EOF'
#!/bin/sh
exec "$HOME/.local/bin/rx-portal"
EOF
    $SUDO chmod +x /usr/local/bin/arenade-portal
    $SUDO install -d /usr/share/dbus-1/services /usr/share/xdg-desktop-portal/portals
    $SUDO tee /usr/share/dbus-1/services/org.freedesktop.impl.portal.desktop.arenade.service >/dev/null << 'EOF'
[D-Bus Service]
Name=org.freedesktop.impl.portal.desktop.arenade
Exec=/usr/local/bin/arenade-portal
EOF
    $SUDO tee /usr/share/xdg-desktop-portal/portals/arenade.portal >/dev/null << 'EOF'
[portal]
DBusName=org.freedesktop.impl.portal.desktop.arenade
Interfaces=org.freedesktop.impl.portal.ScreenCast;
UseIn=ArenaDE;
EOF
fi

echo ""
if [ "$USER_ONLY" -eq 1 ]; then
    echo "Listo: instalación de usuario. No se registró ni actualizó la sesión del sistema."
    echo "Para registrarla sin recompilar: ./scripts/install.sh --no-build"
else
    echo "Listo. Cierra sesión y elige ArenaDE en el selector de sesiones de LightDM/SDDM."
    echo "La sesión lee el compositor desde tu configuración; no hace falta editar arenade-start."
fi

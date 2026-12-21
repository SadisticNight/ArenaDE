#!/bin/sh
set -eu

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT_DIR"

# Keep the whole check/build/doctest sequence exclusive, not just each Cargo call.
# --close prevents graphical children from retaining the lock after the script exits.
if [ "${ARENADE_VERIFY_SERIALIZED:-}" != "$ROOT_DIR" ]; then
    mkdir -p "$ROOT_DIR/target"
    exec flock --close "$ROOT_DIR/target/.verify-all.lock" \
        env ARENADE_VERIFY_SERIALIZED="$ROOT_DIR" "$ROOT_DIR/scripts/verify-all.sh" "$@"
fi

echo "=== [1/7] Auditoria #![forbid(unsafe_code)] y 0 bloques unsafe ==="
UNSAFE_MATCHES="$(grep -rn "unsafe" crates/ bins/ | grep -v '#!\[forbid(unsafe_code)\]' || true)"
if [ -n "$UNSAFE_MATCHES" ]; then
    echo "ERROR: se encontraron usos prohibidos de unsafe:" >&2
    echo "$UNSAFE_MATCHES" >&2
    exit 1
fi
grep -rn "unsafe" crates/ bins/
if grep -rnE '#!?\[allow\([^]]*dead_code' crates/ bins/; then
    echo "ERROR: no se permite silenciar dead_code" >&2
    exit 1
fi

echo ""
echo "=== [2/7] Auditoria de crates prohibidos (ARCHITECTURE.md) ==="
python3 - <<'PY'
import glob, re, sys

FORBIDDEN = {
    "tokio", "egui", "eframe", "iced", "slint", "winit", "wry", "tauri",
    "gtk", "gtk4", "gtk-rs", "qt", "fontconfig", "serde", "serde_json",
    "toml", "wgpu",
}
DEP_SECTIONS = {
    "dependencies", "workspace.dependencies", "dev-dependencies", "build-dependencies",
}

manifests = ["Cargo.toml"] + sorted(glob.glob("crates/*/Cargo.toml")) + sorted(glob.glob("bins/*/Cargo.toml"))
violations = []
for path in manifests:
    in_deps = False
    with open(path, "r", encoding="utf-8") as fh:
        for lineno, raw in enumerate(fh, 1):
            line = raw.split("#", 1)[0].strip()
            if not line:
                continue
            if line.startswith("[") and line.endswith("]"):
                sec = line[1:-1].strip()
                in_deps = sec in DEP_SECTIONS or sec.endswith(".dependencies")
                continue
            if not in_deps or "=" not in line:
                continue
            dep = line.split("=", 1)[0].strip().strip('"').strip("'")
            dep_norm = dep.replace("_", "-")
            if dep in FORBIDDEN or dep_norm in FORBIDDEN:
                violations.append(f"{path}:{lineno}: forbidden dependency '{dep}'")

if violations:
    print("ERROR: dependencias prohibidas detectadas:", file=sys.stderr)
    for v in violations:
        print(f"  {v}", file=sys.stderr)
    sys.exit(1)
print(f"OK: {len(manifests)} Cargo.toml auditados sin crates prohibidos.")
PY

echo ""
echo "=== [3/7] Auditoria de i18n (Es / En / Ia / Eo) ==="
python3 - <<'PY'
import glob, re, sys

with open("crates/core-ui/src/i18n.rs", "r", encoding="utf-8") as fh:
    i18n_src = fh.read()
for lang in ("Self::Es", "Self::En", "Self::Ia", "Self::Eo"):
    if lang not in i18n_src:
        print(f"ERROR: falta {lang} en crates/core-ui/src/i18n.rs", file=sys.stderr)
        sys.exit(1)

pick_re = re.compile(
    r'\.pick\(\s*"((?:[^"\\]|\\.)*)"\s*,\s*"((?:[^"\\]|\\.)*)"\s*,\s*"((?:[^"\\]|\\.)*)"\s*,\s*"((?:[^"\\]|\\.)*)"\s*,?\s*\)'
)
checked = 0
empty_hits = []
for path in sorted(glob.glob("crates/**/*.rs", recursive=True) + glob.glob("bins/**/*.rs", recursive=True)):
    with open(path, "r", encoding="utf-8") as fh:
        src = fh.read()
    for m in pick_re.finditer(src):
        checked += 1
        langs = ("Es", "En", "Ia", "Eo")
        for idx, val in enumerate(m.groups()):
            if val.strip() == "":
                line = src.count("\n", 0, m.start()) + 1
                empty_hits.append(f"{path}:{line}: texto vacio para {langs[idx]} en .pick(...)")

if empty_hits:
    print("ERROR: traducciones vacias detectadas en .pick():", file=sys.stderr)
    for h in empty_hits:
        print(f"  {h}", file=sys.stderr)
    sys.exit(1)
print(f"OK: 4 idiomas verificados en core-ui::i18n y {checked} llamadas .pick(...) sin huecos.")
PY

echo ""
echo "=== [4/7] Clippy estricto (-D warnings) ==="
cargo clippy --workspace --all-targets --release -- -D warnings

echo ""
echo "=== [5/7] Tests unitarios + auditoria de 0 asignaciones en renderizado ==="
cargo test --workspace --release
python3 scripts/tests/test_install.py
python3 scripts/tests/test_labwc_runtime.py

echo ""
echo "=== [6/7] Release build, instalacion multi-call arenade + symlinks en ~/.local/bin y control de tamanos ==="
cargo build --workspace --release
mkdir -p "$HOME/.local/bin"

# Install selectable GTK 3/4 Arena themes without changing the selected theme.
python3 "$ROOT_DIR/dist/gtk/arena/install.py"

MENU_ICON_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/arenade/menu-icons"
mkdir -p "$MENU_ICON_DIR"
install -m644 "$ROOT_DIR"/assets/icons/fluent-menu/*.svg "$ROOT_DIR"/assets/icons/fluent-menu/LICENSE "$MENU_ICON_DIR/"

install -m755 "./target/release/arenade" "$HOME/.local/bin/arenade"
if [ -f "$ROOT_DIR/dist/tarenaconf" ]; then
    install -m755 "$ROOT_DIR/dist/tarenaconf" "$HOME/.local/bin/tarenaconf"
fi

install -m755 "$ROOT_DIR/dist/arenade-limit" "$HOME/.local/bin/arenade-limit"
install -m755 "$ROOT_DIR/dist/target" "$HOME/.local/bin/target"
install -m755 "$ROOT_DIR/dist/arenade-limit-ui" "$HOME/.local/bin/arenade-limit-ui"
install -m755 "$ROOT_DIR/dist/arenade-refresh-display" "$HOME/.local/bin/arenade-refresh-display"
if [ -f "$ROOT_DIR/dist/arenade-start" ]; then
    install -m755 "$ROOT_DIR/dist/arenade-start" "$HOME/.local/bin/arenade-start"
fi
if [ -x "$ROOT_DIR/dist/cosmic-comp" ] && [ ! -e "$HOME/.local/bin/cosmic-comp" ]; then
    ln -sf "$ROOT_DIR/dist/cosmic-comp" "$HOME/.local/bin/cosmic-comp"
fi

# Seed terminal appearance without replacing the user's settings.
TERMINAL_CONFIG_DIR="${XDG_CONFIG_HOME:-$HOME/.config}/arenade"
mkdir -p "$TERMINAL_CONFIG_DIR"
if [ ! -e "$TERMINAL_CONFIG_DIR/terminal.conf" ]; then
    install -m644 "$ROOT_DIR/dist/terminal.conf" "$TERMINAL_CONFIG_DIR/terminal.conf"
fi

# Keep startup WAVs external to the executable, honoring the XDG data directory.
SOUND_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/arenade/sounds/startup"
mkdir -p "$SOUND_DIR"
for sound in 1 2 3 4; do
    install -m644 "$ROOT_DIR/SONIDO-STARTUP/Retro_1990s_$sound.wav" "$SOUND_DIR/"
done
# Keep the executable identities that KWin uses for screenshot permissions.
ln -fT "$HOME/.local/bin/arenade" "$HOME/.local/bin/rx-panel"
ln -fT "$HOME/.local/bin/arenade" "$HOME/.local/bin/rx-shot"
APP_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
mkdir -p "$APP_DIR"
install -m644 "$ROOT_DIR/dist/rx-calc.desktop" "$APP_DIR/rx-calc.desktop"
install -m644 "$ROOT_DIR/dist/rx-install.desktop" "$APP_DIR/rx-install.desktop"
install -m644 "$ROOT_DIR/dist/arenade-limit-ui.desktop" "$APP_DIR/arenade-limit-ui.desktop"
cat > "$APP_DIR/arenade-shell.desktop" <<EOF
[Desktop Entry]
Name=ArenaDE Shell
Type=Application
NoDisplay=true
Exec=$HOME/.local/bin/arenade
X-KDE-Wayland-Interfaces=org_kde_plasma_window_management
X-KDE-DBUS-Restricted-Interfaces=org.kde.kwin.Screenshot,org.kde.KWin.ScreenShot2
EOF
cat > "$APP_DIR/rx-panel.desktop" <<EOF
[Desktop Entry]
Name=ArenaDE Panel
Type=Application
NoDisplay=true
Exec=$HOME/.local/bin/rx-panel
X-KDE-Wayland-Interfaces=org_kde_plasma_window_management
X-KDE-DBUS-Restricted-Interfaces=org.kde.KWin.ScreenShot2
EOF
cat > "$APP_DIR/rx-shot.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=Recortes de pantalla (ArenaDE)
Comment=Capturar pantalla o área en Wayland
Exec=$HOME/.local/bin/rx-shot
Icon=arenade-cobre-recortes
Terminal=false
Categories=Utility;
X-KDE-Wayland-Interfaces=org_kde_plasma_window_management
X-KDE-DBUS-Restricted-Interfaces=org.kde.kwin.Screenshot,org.kde.KWin.ScreenShot2
EOF
cat > "$APP_DIR/arenade-shot.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=ArenaDE Screenshot
Icon=arenade-cobre-recortes
Comment=Abre el panel de recortes de ArenaDE
Exec=$HOME/.local/bin/rx-shot
NoDisplay=true
X-KDE-GlobalAccel-CommandShortcut=true
X-KDE-Shortcuts=Print
X-KDE-Wayland-Interfaces=org_kde_plasma_window_management
X-KDE-DBUS-Restricted-Interfaces=org.kde.kwin.Screenshot,org.kde.KWin.ScreenShot2
EOF
if command -v kbuildsycoca6 >/dev/null 2>&1; then
    kbuildsycoca6 --noincremental >/dev/null 2>&1 || true
fi
for bin in rx-power rx-net rx-leave rx-polkit rx-runner rx-notify rx-panel rx-session rx-audio rx-shot rx-fm rx-image rx-config rx-bg rx-lock rx-display rx-clip rx-material rx-menu rx-mount rx-settings rx-sudo rx-tasks rx-askpass rx-install rx-globalkeys rx-about rx-calc rx-admin-time rx-admin-user rx-daemon rx-terminal rx-snap; do
    ln -sf arenade "./target/release/$bin"
    if [ "$bin" != rx-panel ] && [ "$bin" != rx-shot ]; then
        ln -sf arenade "$HOME/.local/bin/$bin"
    fi
    "$HOME/.local/bin/$bin" --self-test
done
ls -lh target/release/arenade "$HOME/.local/bin/arenade"

echo ""
echo "=== [7/7] Prueba real en kwin_wayland anidado ==="
if command -v kwin_wayland >/dev/null 2>&1; then
    SMOKE_LOG="${ARENADE_SMOKE_LOG:-/tmp/arenade-kwin-smoke.log}"
    VERIFY_SOCKET="${ARENADE_VERIFY_SOCKET:-wayland-arenade-verify}"
    ARENADE_SMOKE_LOG="$SMOKE_LOG" WAYLAND_DISPLAY= timeout 25 \
        dbus-run-session kwin_wayland --virtual --xwayland --no-lockscreen --width 1280 --height 720 \
        --socket "$VERIFY_SOCKET" --exit-with-session "$ROOT_DIR/scripts/smoke-kwin-session.sh"
else
    echo "ADVERTENCIA: kwin_wayland no esta instalado; omitiendo smoke test Wayland en vivo." >&2
    exit 1
fi

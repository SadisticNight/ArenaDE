#!/bin/sh
set -eu

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
BIN_DIR="$ROOT_DIR/target/release"
LOG_FILE="${ARENADE_SMOKE_LOG:-/tmp/arenade-kwin-smoke.log}"
: > "$LOG_FILE"

export PATH="$BIN_DIR:$PATH"
export XDG_CURRENT_DESKTOP="ArenaDE"
export XDG_SESSION_TYPE="wayland"

SMOKE_XDG_DIR="/tmp/arenade-smoke-xdg-$$"
mkdir -p "$SMOKE_XDG_DIR/autostart"
cat > "$SMOKE_XDG_DIR/autostart/arenade-smoke-test.desktop" <<'EOF'
[Desktop Entry]
Type=Application
Name=ArenaDE Smoke Test
OnlyShowIn=ArenaDE;
Exec=/bin/true
EOF
# A renamed distribution launcher must not start a second network interface.
mkdir -p "$SMOKE_XDG_DIR/bin" "$SMOKE_XDG_DIR/arenade"
cat > "$SMOKE_XDG_DIR/bin/nm-applet" <<EOF
#!/bin/sh
touch "$SMOKE_XDG_DIR/foreign-network-started"
EOF
chmod +x "$SMOKE_XDG_DIR/bin/nm-applet"
printf 'autostart = "%s/bin/nm-applet"\n' "$SMOKE_XDG_DIR" > "$SMOKE_XDG_DIR/arenade/config.toml"
cat > "$SMOKE_XDG_DIR/autostart/distribution-network.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=Distribution Network Applet
Exec=/usr/bin/env GDK_BACKEND=x11 $SMOKE_XDG_DIR/bin/nm-applet --indicator
EOF
export XDG_CONFIG_HOME="$SMOKE_XDG_DIR"
export XDG_CONFIG_DIRS="$SMOKE_XDG_DIR"
trap 'rm -rf "$SMOKE_XDG_DIR"' EXIT

echo "[kwin-smoke] WAYLAND_DISPLAY=${WAYLAND_DISPLAY:-unset}"
if [ -z "${WAYLAND_DISPLAY:-}" ]; then
    echo "[kwin-smoke] ERROR: WAYLAND_DISPLAY is unset inside kwin_wayland session" >&2
    exit 1
fi

"$BIN_DIR/rx-session" >"$LOG_FILE" 2>&1 &
SESSION_PID=$!

sleep 2.5

# Open ephemeral xdg_toplevel windows briefly so org_kde_plasma_window_management fires events to rx-panel
# and rx-settings / rx-mount --popup render cleanly under kwin_wayland.
"$BIN_DIR/rx-runner" >>"$LOG_FILE" 2>&1 &
RUNNER_PID=$!
"$BIN_DIR/rx-settings" >>"$LOG_FILE" 2>&1 &
SETTINGS_PID=$!
"$BIN_DIR/rx-mount" --popup >>"$LOG_FILE" 2>&1 &
MOUNT_POPUP_PID=$!
"$BIN_DIR/rx-power" --low-battery-alert >>"$LOG_FILE" 2>&1 &
LOW_BAT_PID=$!
"$BIN_DIR/rx-terminal" -e /bin/sh -c 'printf "\033[32mArenaDE PTY smoke\033[0m\n"; sleep 10' >>"$LOG_FILE" 2>&1 &
TERMINAL_PID=$!
"$BIN_DIR/rx-calc" >>"$LOG_FILE" 2>&1 &
CALC_PID=$!
"$BIN_DIR/rx-fm" >>"$LOG_FILE" 2>&1 &
FM_PID=$!
"$BIN_DIR/rx-shot" >>"$LOG_FILE" 2>&1 &
SHOT_PID=$!
sleep 0.8
if ! kill -0 "$LOW_BAT_PID" 2>/dev/null; then
    echo "[kwin-smoke] ERROR: rx-power --low-battery-alert exited prematurely" >>"$LOG_FILE"
fi
if ! kill -0 "$TERMINAL_PID" 2>/dev/null; then
    echo "[kwin-smoke] ERROR: rx-terminal exited prematurely" >>"$LOG_FILE"
fi
if ! kill -0 "$CALC_PID" 2>/dev/null; then
    echo "[kwin-smoke] ERROR: rx-calc exited prematurely" >>"$LOG_FILE"
fi
if ! kill -0 "$FM_PID" 2>/dev/null; then
    echo "[kwin-smoke] ERROR: rx-fm exited prematurely" >>"$LOG_FILE"
fi
if ! kill -0 "$SHOT_PID" 2>/dev/null; then
    echo "[kwin-smoke] ERROR: rx-shot exited prematurely" >>"$LOG_FILE"
fi
kill "$SHOT_PID" "$CALC_PID" "$FM_PID" "$RUNNER_PID" "$SETTINGS_PID" "$MOUNT_POPUP_PID" "$LOW_BAT_PID" "$TERMINAL_PID" >/dev/null 2>&1 || true
wait "$SHOT_PID" "$CALC_PID" "$FM_PID" "$RUNNER_PID" "$SETTINGS_PID" "$MOUNT_POPUP_PID" "$LOW_BAT_PID" "$TERMINAL_PID" >/dev/null 2>&1 || true

sleep 0.5

# Confirm core graphical clients stayed alive under kwin_wayland.
FAILED=0
if [ -e "$SMOKE_XDG_DIR/foreign-network-started" ]; then
    echo "[kwin-smoke] ERROR: a foreign network applet started alongside rx-net" >&2
    FAILED=1
fi
if ! kill -0 "$SESSION_PID" 2>/dev/null; then
    echo "[kwin-smoke] ERROR: rx-session exited prematurely" >&2
    FAILED=1
fi
for proc_name in rx-bg rx-panel rx-notify rx-daemon; do
    if ! pgrep -P "$SESSION_PID" -x "$proc_name" >/dev/null 2>&1; then
        echo "[kwin-smoke] ERROR: $proc_name is not running under rx-session" >&2
        FAILED=1
    fi
done

kill "$SESSION_PID" >/dev/null 2>&1 || true
wait "$SESSION_PID" >/dev/null 2>&1 || true

# Check stderr log for Wayland protocol errors, panics, or restart loops.
if grep -E "rx-shot exited prematurely|rx-fm exited prematurely|rx-calc exited prematurely|rx-terminal exited prematurely|rx-power --low-battery-alert exited prematurely|panicked at|wayland present error|Wayland error:|wl_display.*error|restarting in" "$LOG_FILE" >/dev/null 2>&1; then
    echo "[kwin-smoke] ERROR: detected runtime/protocol error in stderr:" >&2
    cat "$LOG_FILE" >&2
    exit 1
fi

if [ "$FAILED" -ne 0 ]; then
    cat "$LOG_FILE" >&2
    exit 1
fi

echo "[kwin-smoke] OK: rx-session, rx-bg, rx-panel, rx-notify, rx-runner, rx-terminal, rx-calc, rx-fm verified on live kwin_wayland"
cat "$LOG_FILE"

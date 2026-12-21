#!/bin/sh
# Run from verify-limited's budget or an equivalent limited scope, never on the live socket.
set -eu
ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
if [ "${ARENADE_PREVIEW_SMOKE_LIMITED:-}" != "$ROOT_DIR" ] &&
   [ "${ARENADE_VERIFY_SERIALIZED:-}" != "$ROOT_DIR" ]; then
    exec systemd-run --user --scope --quiet -p CPUQuota=50% -p CPUWeight=1 \
        nice -n 19 flock --close "$ROOT_DIR/target/.verify-all.lock" \
        env ARENADE_PREVIEW_SMOKE_LIMITED="$ROOT_DIR" "$0" "$@"
fi
if [ "$#" -ne 2 ]; then
    echo "Uso: $0 /ruta/runtime/bin/labwc /ruta/test-bin-rx-panel" >&2
    exit 2
fi
export ARENADE_TEST_COMPOSITOR="$1"
export ARENADE_TEST_BINARY="$2"
export ARENADE_TEST_SHELL="$ROOT_DIR/target/release/arenade"
export ARENADE_TEST_ROOT="$ROOT_DIR"
export ARENADE_PREVIEW_TEST=1
export ARENADE_PREVIEW_TEST_OUTPUT="${ARENADE_PREVIEW_TEST_OUTPUT:-/tmp/arenade-native-preview-proof}"
mkdir -p "$ARENADE_PREVIEW_TEST_OUTPUT"
rm -f "$ARENADE_PREVIEW_TEST_OUTPUT/.capture-complete"
for index in 0 1 2 3; do
    rm -f "$ARENADE_PREVIEW_TEST_OUTPUT/window-$index-updated.png"
done
WORK="$(mktemp -d "${TMPDIR:-/tmp}/arenade-preview-session.XXXXXX")"
trap 'rm -rf "$WORK"' EXIT
trap 'exit 1' HUP INT TERM
mkdir -m700 "$WORK/runtime" "$WORK/config"
printf '<labwc_config/>\n' > "$WORK/config/rc.xml"
: > "$WORK/config/autostart"
: > "$WORK/config/shutdown"
: > "$WORK/config/environment"
cat > "$WORK/session" <<'SESSION'
#!/bin/sh
set -eu
"$ARENADE_TEST_SHELL" rx-terminal -e /bin/sh -c 'printf "\033[?25l\033[41mArenaDE native window one\033[0m\n"; n=0; while [ "$n" -lt 80 ]; do sleep 0.2; n=$((n+1)); printf "update %s\n" "$n"; done; sleep 35' > "$ARENADE_PREVIEW_TEST_OUTPUT/client-1.log" 2>&1 &
ONE=$!
"$ARENADE_TEST_SHELL" rx-terminal -e /bin/sh -c 'printf "\033[?25l\033[44mArenaDE native window two\033[0m\n"; sleep 55' > "$ARENADE_PREVIEW_TEST_OUTPUT/client-2.log" 2>&1 &
TWO=$!
xmessage -title 'ArenaDE XWayland' -buttons OK:0 'ArenaDE XWayland window content' > "$ARENADE_PREVIEW_TEST_OUTPUT/client-x11.log" 2>&1 &
THREE=$!
PANEL=""
trap '[ -z "$PANEL" ] || kill "$PANEL" 2>/dev/null || true; kill "$ONE" "$TWO" "$THREE" 2>/dev/null || true; wait "$ONE" "$TWO" "$THREE" 2>/dev/null || true' EXIT
trap 'exit 1' HUP INT TERM
timeout 15 wlrctl toplevel waitfor 'title:ArenaDE XWayland'
sleep 2
python3 "$ARENADE_TEST_ROOT/scripts/tests/smoke_toplevel_identity.py"
# Exercise the first ever external image capture after minimization, before any
# panel/hover or other capture client has warmed the compositor's image source.
wlrctl toplevel minimize
ARENADE_PREVIEW_EXPECT_MINIMIZED=1 ARENADE_PREVIEW_TEST_OUTPUT="$ARENADE_PREVIEW_TEST_OUTPUT/cold-minimized" \
    python3 "$ARENADE_TEST_ROOT/scripts/tests/smoke_toplevel_identity.py"
ARENADE_PREVIEW_TEST_OUTPUT="$ARENADE_PREVIEW_TEST_OUTPUT/cold-minimized" \
    "$ARENADE_TEST_BINARY" real_window_pixels_are_captured_by_stable_identifier --ignored --nocapture
wlrctl toplevel focus
ARENADE_PREVIEW_REQUIRE_DAMAGE=1 "$ARENADE_TEST_BINARY" real_window_pixels_are_captured_by_stable_identifier --ignored --nocapture
wlrctl toplevel minimize
ARENADE_PREVIEW_EXPECT_MINIMIZED=1 ARENADE_PREVIEW_TEST_OUTPUT="$ARENADE_PREVIEW_TEST_OUTPUT/minimized" \
    python3 "$ARENADE_TEST_ROOT/scripts/tests/smoke_toplevel_identity.py"
# A fresh connection/session must capture minimized content when labwc retains the buffers.
ARENADE_PREVIEW_TEST_OUTPUT="$ARENADE_PREVIEW_TEST_OUTPUT/minimized" \
    "$ARENADE_TEST_BINARY" real_window_pixels_are_captured_by_stable_identifier --ignored --nocapture
if [ "${ARENADE_PREVIEW_UI:-0}" = 1 ]; then
    wlrctl toplevel focus app_id:Xmessage
    "$ARENADE_TEST_SHELL" rx-panel > "$ARENADE_PREVIEW_TEST_OUTPUT/panel.log" 2>&1 &
    PANEL=$!
    sleep 3
    grim "$ARENADE_PREVIEW_TEST_OUTPUT/panel.png"
    wlrctl pointer move -10000 -10000
    wlrctl pointer move "${ARENADE_PREVIEW_HOVER_X:-656}" "${ARENADE_PREVIEW_HOVER_Y:-700}"
    sleep 1
    grim "$ARENADE_PREVIEW_TEST_OUTPUT/hover-1.png"
    sleep 1
    grim "$ARENADE_PREVIEW_TEST_OUTPUT/hover-2.png"
    wlrctl pointer move -10000 -10000
    sleep 1
    PANEL_PID="$PANEL" python3 - <<'PROFILE'
import json, os, time
from pathlib import Path
pids = {'panel': os.environ['PANEL_PID']}
if os.environ.get('LABWC_PID'): pids['compositor'] = os.environ['LABWC_PID']
def sample(pid):
    stat = Path(f'/proc/{pid}/stat').read_text().split(')', 1)[1].split()
    rss = next(line.split()[1] for line in Path(f'/proc/{pid}/status').read_text().splitlines() if line.startswith('VmRSS:'))
    return int(stat[11]) + int(stat[12]), int(rss) * 1024
start = time.monotonic()
before = {name: sample(pid) for name, pid in pids.items()}
time.sleep(3)
after = {name: sample(pid) for name, pid in pids.items()}
elapsed = time.monotonic() - start
result = dict(seconds=elapsed, context='hover closed; Xmessage active; headless Pixman', processes={})
for name in pids:
    cpu0, rss0 = before[name]
    cpu1, rss1 = after[name]
    result['processes'][name] = dict(cpu_percent=(cpu1-cpu0)/os.sysconf('SC_CLK_TCK')/elapsed*100,
                                   rss_before=rss0, rss_after=rss1)
Path(os.environ['ARENADE_PREVIEW_TEST_OUTPUT'], 'panel-idle.json').write_text(json.dumps(result, indent=2)+'\n')
PROFILE
    kill "$PANEL"
    wait "$PANEL" 2>/dev/null || true
    PANEL=""
fi
printf 'ok\n' > "$ARENADE_PREVIEW_TEST_OUTPUT/.capture-complete"
SESSION
chmod +x "$WORK/session"
env XDG_RUNTIME_DIR="$WORK/runtime" WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=1 \
    XDG_CONFIG_HOME="$WORK/xdg-config" XDG_STATE_HOME="$WORK/state" XDG_CACHE_HOME="$WORK/cache" \
    WLR_RENDERER=pixman WAYLAND_DISPLAY= DISPLAY= \
    timeout 50 dbus-run-session -- "$ARENADE_TEST_COMPOSITOR" -C "$WORK/config" -S "$WORK/session" \
    > "$ARENADE_PREVIEW_TEST_OUTPUT/compositor.log" 2>&1
# labwc exits normally when the session child fails too: demand actual evidence.
if [ ! -s "$ARENADE_PREVIEW_TEST_OUTPUT/.capture-complete" ]; then
    echo "La sesión aislada no completó las pruebas de captura:" >&2
    tail -30 "$ARENADE_PREVIEW_TEST_OUTPUT/compositor.log" >&2
    exit 1
fi
test -f "$ARENADE_PREVIEW_TEST_OUTPUT/identities.json"
for phase in "" minimized/ cold-minimized/; do
    for index in 0 1 2; do
        test -s "$ARENADE_PREVIEW_TEST_OUTPUT/$phase/window-$index.png"
    done
done
python3 - <<'PY'
import os
from pathlib import Path
root = Path(os.environ['ARENADE_PREVIEW_TEST_OUTPUT'])
def snapshots(folder):
    pairs = [(folder.joinpath(f'window-{i}.id').read_text(),
              folder.joinpath(f'window-{i}.png').read_bytes()) for i in range(3)]
    assert len({key for key, _ in pairs}) == 3, 'duplicate capture identities'
    assert len({pixels for _, pixels in pairs}) == 3, 'duplicate window contents'
    return dict(pairs)
assert snapshots(root).keys() == snapshots(root / 'minimized').keys() == snapshots(root / 'cold-minimized').keys(), 'identities changed after minimization'
assert list(root.glob('window-*-updated.png')), 'stationary hover did not receive compositor damage'
PY
if grep -Ei 'protocol error|invalid (object|opcode)([^[:alpha:]]|$)|wl_display.*error' "$ARENADE_PREVIEW_TEST_OUTPUT/compositor.log"; then
    exit 1
fi
echo "Capturas reales Wayland/XWayland, identidades duplicadas y minimizadas: $ARENADE_PREVIEW_TEST_OUTPUT"

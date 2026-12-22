#!/bin/sh
set -eu

ARENADE_REPO="${ARENADE_REPO:-SadisticNight/ArenaDE}"
ARENADE_TAG="${ARENADE_TAG:-ci-latest}"
BIN_DIR="${ARENADE_BIN_DIR:-$HOME/.local/bin}"

for cmd in curl sha256sum; do
    if ! command -v "$cmd" >/dev/null 2>&1; then
        echo "ERROR: falta '$cmd' en PATH." >&2
        exit 1
    fi
done

TMP_DIR="$(mktemp -d)"
trap 'rm -rf "$TMP_DIR"' EXIT

BASE_URL="https://github.com/${ARENADE_REPO}/releases/download/${ARENADE_TAG}"
echo "=== Descargando ArenaDE (${ARENADE_TAG}) desde ${ARENADE_REPO} ==="
curl -fsSL -L "${BASE_URL}/arenade-linux-x86_64" -o "${TMP_DIR}/arenade-linux-x86_64"
curl -fsSL -L "${BASE_URL}/arenade-linux-x86_64.sha256" -o "${TMP_DIR}/arenade-linux-x86_64.sha256"

echo "=== Verificando SHA-256 ==="
(cd "$TMP_DIR" && sha256sum -c arenade-linux-x86_64.sha256)

echo "=== Instalando en ${BIN_DIR} ==="
mkdir -p "$BIN_DIR"
install -m755 "${TMP_DIR}/arenade-linux-x86_64" "${BIN_DIR}/arenade"

# Mantener identidades reales para permisos de captura en KWin.
ln -fT "${BIN_DIR}/arenade" "${BIN_DIR}/rx-panel"
ln -fT "${BIN_DIR}/arenade" "${BIN_DIR}/rx-shot"

for bin in rx-power rx-net rx-leave rx-polkit rx-runner rx-notify rx-session rx-audio rx-fm rx-image rx-config rx-bg rx-lock rx-display rx-clip rx-material rx-menu rx-mount rx-settings rx-sudo rx-tasks rx-askpass rx-install rx-globalkeys rx-about rx-calc rx-admin-time rx-admin-user rx-daemon rx-terminal rx-snap rx-portal; do
    ln -sf arenade "${BIN_DIR}/${bin}"
done

"${BIN_DIR}/rx-terminal" --self-test
ls -lh "${BIN_DIR}/arenade"

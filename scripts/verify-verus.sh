#!/bin/sh
set -eu

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT_DIR"

VERUS_BIN="${VERUS_BIN:-$(command -v verus || true)}"
if [ -z "$VERUS_BIN" ]; then
    echo "ERROR: 'verus' no esta instalado o no figura en PATH." >&2
    echo "Instala Verus (incluye solver Z3) y vuelve a ejecutar, o define VERUS_BIN=/ruta/a/verus." >&2
    echo "Guia oficial: https://verus-lang.github.io/verus/guide/getting_started.html" >&2
    exit 1
fi

echo "=== Verificacion formal con Verus + Z3 ==="
"$VERUS_BIN" --crate-type=lib bins/rx-terminal/src/verified.rs
"$VERUS_BIN" --crate-type=lib bins/rx-portal/src/verified.rs
"$VERUS_BIN" --crate-type=lib crates/core-comp/src/verified.rs

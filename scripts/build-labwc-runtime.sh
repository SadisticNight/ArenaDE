#!/bin/sh
# Private compositor builds share the verification lock and resource budget.
set -eu
ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
mkdir -p "$ROOT_DIR/target"
exec systemd-run --user --scope --quiet -p CPUQuota=50% -p CPUWeight=1 \
    nice -n 19 flock --close "$ROOT_DIR/target/.verify-all.lock" \
    python3 "$ROOT_DIR/scripts/build-labwc-runtime.py" "$@"

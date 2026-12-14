#!/bin/sh
set -eu
ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
exec systemd-run --user --scope --quiet \
    -p CPUQuota=50% -p CPUWeight=1 \
    nice -n 19 env CARGO_BUILD_JOBS=1 "$ROOT_DIR/scripts/verify-all.sh" "$@"

#!/bin/sh
# Compatibility entry point: keep one installer for dependencies and session registration.
set -eu
ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
exec "$ROOT_DIR/scripts/install.sh" --install-deps "$@"

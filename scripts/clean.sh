#!/usr/bin/env bash
# Remove build caches (Rust target, node_modules, frontend output).
set -euo pipefail
cd "$(dirname "$0")/.."
rm -rf src-tauri/target node_modules dist viewer/dist src-tauri/gen release
echo "Cleaned."

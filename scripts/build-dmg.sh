#!/usr/bin/env bash
# Build Extendo.app (arm64), sign it with the stable "Extendo Dev" identity, and pack Extendo.dmg.
set -euo pipefail
cd "$(dirname "$0")/.."
ROOT=$(pwd)
NAME="Extendo Dev"
KC="$HOME/Library/Keychains/extendo-signing.keychain-db"

bash scripts/setup-signing.sh
security unlock-keychain -p extendo "$KC"

[ "${SKIP_BUILD:-}" = 1 ] || npx tauri build --bundles app --target aarch64-apple-darwin
APP="$ROOT/src-tauri/target/aarch64-apple-darwin/release/bundle/macos/Extendo.app"

# The self-signed cert is untrusted by design, so sign by its SHA-1 hash.
HASH=$(security find-identity -p codesigning "$KC" | grep -F "\"$NAME\"" | head -1 | awk '{print $2}')
[ -n "$HASH" ] || { echo "signing identity not found"; exit 1; }
codesign --force --deep --timestamp=none -s "$HASH" "$APP"
codesign --verify --deep --strict "$APP"
codesign -dr - "$APP" 2>&1 | tail -1

mkdir -p "$ROOT/release"
STAGE=$(mktemp -d)
trap 'rm -rf "$STAGE"' EXIT
cp -R "$APP" "$STAGE/"
ln -s /Applications "$STAGE/Applications"
DMG="$ROOT/release/Extendo.dmg"
rm -f "$DMG"
hdiutil create -volname Extendo -srcfolder "$STAGE" -ov -format UDZO "$DMG" >/dev/null
echo "DMG: $DMG ($(du -h "$DMG" | cut -f1))"

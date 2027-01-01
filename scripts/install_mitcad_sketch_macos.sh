#!/usr/bin/env bash
# Rebuilds Narwhal 3D with the MitCad-style Sketch feature (vendored
# mitcad-sketch stack in native/mitcad_*) from this source tree and installs
# it into /Applications/Narwhal 3D.app.
#
# WHY: official Narwhal updates overwrite the app bundle, which removes this
# feature. Re-running this script after an update rebuilds from the patched
# source in this repo and reinstalls. There is no plugin API in Narwhal that
# could host viewport-native sketching (previews, gizmo, popups, timeline),
# so a rebuild-and-reinstall script is the durable, easiest route.
#
# Usage:  ./scripts/install_mitcad_sketch_macos.sh
# Env overrides:
#   APP_PATH=/path/to/Narwhal 3D.app   (default: /Applications/Narwhal 3D.app)
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
APP_PATH="${APP_PATH:-/Applications/Narwhal 3D.app}"
MACOS="$APP_PATH/Contents/MacOS"
BACKUP_DIR="$HOME/GITHUB/narwhal-macos-build"
OCCT_INCLUDE="$ROOT/native/geometry_core/target/release/build/narwhal-geometry-core-3dbd346819417c3f/out/occt-include"

if [[ ! -d "$MACOS" ]]; then
  echo "error: app bundle not found at $APP_PATH" >&2
  exit 1
fi
if [[ ! -d "$OCCT_INCLUDE" ]]; then
  echo "error: flattened OCCT headers not found under $OCCT_INCLUDE" >&2
  echo "Build native/geometry_core once first (its build script generates them)." >&2
  exit 1
fi

common_env=(
  CXX_aarch64-apple-darwin=c++
  AR_aarch64-apple-darwin=ar
  CXX=c++
  AR=ar
  "NARWHAL_OCCT_SOURCE_DIR=$ROOT/tools/occt-patched/src"
  "NARWHAL_OCCT_LIB_DIR=$ROOT/tools/occt-patched/lib"
  "NARWHAL_OCCT_INCLUDE_DIR=$OCCT_INCLUDE"
  "NARWHAL_OPENNURBS_TREE=$HOME/GITHUB/narwhal-macos-build/opennurbs/src-aarch64-apple-darwin/rhino3dm-8.35.0"
  "NARWHAL_OPENNURBS_BUILD=$HOME/GITHUB/narwhal-macos-build/opennurbs/build-aarch64-apple-darwin"
)

echo "==> [1/4] Building libnarwhal_geometry_core.dylib"
env "${common_env[@]}" \
  cargo build --release --lib --manifest-path "$ROOT/native/geometry_core/Cargo.toml"

GC_DYLIB="$ROOT/native/geometry_core/target/release/libnarwhal_geometry_core.dylib"
[[ -f "$GC_DYLIB" ]] || { echo "error: $GC_DYLIB not built" >&2; exit 1; }

echo "==> [2/4] Building narwhal-host (exact,dialogs, with geometry_core linked)"
# NARWHAL_GEOMETRY_CORE_DIR is REQUIRED: without it host_document compiles
# its exact-transform calls to the "geometry_core not linked" stub
# (Gumball/exact ops then fail by name at runtime).
env "${common_env[@]}" \
  "NARWHAL_GEOMETRY_CORE_LIBRARY=$GC_DYLIB" \
  "NARWHAL_GEOMETRY_CORE_DIR=$(dirname "$GC_DYLIB")" \
  cargo build --release --features exact,dialogs \
    --manifest-path "$ROOT/native/narwhal_host/Cargo.toml"

HOST_BIN="$ROOT/native/narwhal_host/target/release/narwhal-host"
if ! otool -L "$HOST_BIN" | grep -q '@rpath/libnarwhal_geometry_core.dylib'; then
  echo "error: built host does not link @rpath/libnarwhal_geometry_core.dylib:" >&2
  otool -L "$HOST_BIN" | grep -i geometry_core >&2 || true
  exit 1
fi

echo "==> [3/4] Installing into $APP_PATH (backup first)"
mkdir -p "$BACKUP_DIR"
stamp="$(date +%Y%m%d%H%M%S)"
cp "$MACOS/narwhal-host" "$BACKUP_DIR/narwhal-host.bak-sketch-$stamp"
cp "$MACOS/libnarwhal_geometry_core.dylib" "$BACKUP_DIR/libnarwhal_geometry_core.dylib.bak-sketch-$stamp" 2>/dev/null || true

cp "$GC_DYLIB" "$MACOS/libnarwhal_geometry_core.dylib.sketch-new"
mv "$MACOS/libnarwhal_geometry_core.dylib.sketch-new" "$MACOS/libnarwhal_geometry_core.dylib"
cp "$HOST_BIN" "$MACOS/narwhal-host.sketch-new"
mv "$MACOS/narwhal-host.sketch-new" "$MACOS/narwhal-host"
codesign -s - --force "$MACOS/libnarwhal_geometry_core.dylib" "$MACOS/narwhal-host"

echo "==> [4/4] Verifying"
otool -L "$MACOS/narwhal-host" | grep -i geometry_core
otool -D "$MACOS/libnarwhal_geometry_core.dylib"
"$MACOS/narwhal-host" --build-features
"$MACOS/narwhal-host" --preflight

echo
echo "Done. Quit and reopen Narwhal 3D. After any official Narwhal update,"
echo "re-run this script to restore the MitCad Sketch feature."

#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Cross-builds the Windows x86_64 native host WITH the exact OCCT kernel on Linux, no
# Windows machine needed (docs/windows-build.md, "Exact native host cross build"):
#
#   scripts/cross_build_windows_exact.sh RHINO3DM_8_35_SDIST WORK_DIR [JOBS]
#
# 1. the pinned OCCT 8.0.1 source (vendor/occt-src, commit checked) + the whole
#    native/geometry_core/occt_patches series, built STATIC with MinGW-w64;
# 2. geometry_core -> narwhal_geometry_core.dll (OCCT + libstdc++ inside);
# 3. openNURBS (scripts/build_opennurbs_cross.sh, sdist hash-checked);
# 4. narwhal-host.exe --features exact,dialogs for x86_64-pc-windows-gnu;
# 5. WORK_DIR/dist: the exe and the DLL; then, if wine is present, --build-features and
#    --preflight (exact cylinder) under a private WINEPREFIX.
# Offline: nothing is downloaded (cargo --offline --locked). Toolchain: MinGW-w64 GCC
# (msvcrt), cmake, ninja, rust 1.95.0 with the x86_64-pc-windows-gnu target; the versions
# used are recorded in WORK_DIR/dist/BUILD-INFO. The pinned container recipe that provides
# exactly these is scripts/windows-cross.Containerfile. Never publishes anything.
set -euo pipefail
if [[ $# -lt 2 ]]; then
  echo 'usage: cross_build_windows_exact.sh RHINO3DM_8_35_SDIST WORK_DIR [JOBS]' >&2
  exit 2
fi
ROOT=$(realpath "$(dirname "$0")/..")
SDIST=$(realpath "$1")
mkdir -p "$2"
WORK=$(realpath "$2")
JOBS=${3:-4}
TARGET=x86_64-pc-windows-gnu
OCCT_COMMIT=b8f597c677811d1f9f4d8a97f5ae2825c0353a42
OCCT_SOURCE=${NARWHAL_OCCT_PRISTINE_SOURCE:-$ROOT/vendor/occt-src}
SERIES=$ROOT/native/geometry_core/occt_patches/mitcad-occt-8.0.1.series
export CC=x86_64-w64-mingw32-gcc CXX=x86_64-w64-mingw32-g++ AR=x86_64-w64-mingw32-ar
export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=x86_64-w64-mingw32-gcc
for tool in "$CC" "$CXX" "$AR" x86_64-w64-mingw32-windres cmake ninja cargo; do
  command -v "$tool" >/dev/null || { echo "error: $tool is required" >&2; exit 2; }
done
log() { printf '== %s\n' "$*" >&2; }

# ---- 1. patched OCCT, static, MinGW ---------------------------------------------------
actual=$(git -C "$OCCT_SOURCE" rev-parse HEAD 2>/dev/null || echo none)
[[ $actual == "$OCCT_COMMIT" ]] || {
  echo "error: $OCCT_SOURCE is at $actual, expected OCCT V8_0_1 $OCCT_COMMIT" >&2; exit 2; }
STAMP="occt $OCCT_COMMIT series $(sha256sum "$SERIES" | cut -d' ' -f1) $("$CXX" -dumpversion) static TKDEIGES"
OCCT_SRC=$WORK/occt-src
OCCT_LIB=$WORK/occt-build/win64/gcc/lib
if [[ -f $WORK/occt-build/STAMP && $(cat "$WORK/occt-build/STAMP") == "$STAMP" ]]; then
  log "patched OCCT for Windows is current"
else
  log "patching OCCT $OCCT_COMMIT"
  rm -rf "$OCCT_SRC" "$WORK/occt-build"
  cp -a "$OCCT_SOURCE/." "$OCCT_SRC"
  rm -rf "$OCCT_SRC/.git"
  "$ROOT/scripts/source_tools.sh" occt-patches apply --source "$OCCT_SRC"
  modules=()
  for m in FoundationClasses ModelingData ModelingAlgorithms ApplicationFramework \
           DataExchange Visualization Draw; do modules+=("-DBUILD_MODULE_$m=OFF"); done
  log "configuring OCCT (static, MinGW-w64)"
  cmake -G Ninja -S "$OCCT_SRC" -B "$WORK/occt-build" -DCMAKE_SYSTEM_NAME=Windows \
    -DCMAKE_C_COMPILER="$CC" -DCMAKE_CXX_COMPILER="$CXX" \
    -DCMAKE_RC_COMPILER=x86_64-w64-mingw32-windres -DCMAKE_BUILD_TYPE=Release \
    -DBUILD_LIBRARY_TYPE=Static -DCMAKE_CXX_FLAGS=-Wa,-mbig-obj \
    -DUSE_FREETYPE=OFF -DUSE_FREEIMAGE=OFF -DUSE_OPENGL=OFF -DUSE_GLES2=OFF -DUSE_D3D=OFF \
    -DUSE_TBB=OFF -DUSE_VTK=OFF -DUSE_TK=OFF -DUSE_TCL=OFF -DUSE_XLIB=OFF \
    -DBUILD_DOC_Overview=OFF "${modules[@]}" \
    "-DBUILD_ADDITIONAL_TOOLKITS=TKBin;TKFillet;TKOffset;TKDESTEP;TKDEIGES;TKXSBase;TKDE;TKBool;TKHLR;TKMesh;TKBO;TKShHealing;TKGeomAlgo;TKPrim;TKTopAlgo;TKBRep;TKGeomBase;TKG3d;TKG2d;TKMath;TKernel" \
    >"$WORK/occt-configure.log"
  log "building OCCT ($JOBS jobs)"
  ninja -C "$WORK/occt-build" -j "$JOBS" >"$WORK/occt-build.log"
  [[ -f $OCCT_LIB/libTKernel.a && -f $OCCT_LIB/libTKDESTEP.a &&
     -f $OCCT_LIB/libTKDEIGES.a ]] || {
    echo "error: no static OCCT archives in $OCCT_LIB" >&2; exit 1; }
  printf '%s\n' "$STAMP" >"$WORK/occt-build/STAMP"
fi

# ---- 2. geometry_core DLL ------------------------------------------------------------
log "building narwhal_geometry_core.dll (patched-occt)"
GC_TARGET=$WORK/target-geometry-core
NARWHAL_OCCT_SOURCE_DIR=$OCCT_SRC NARWHAL_OCCT_LIB_DIR=$OCCT_LIB \
  cargo build --offline --locked --release --target "$TARGET" -j "$JOBS" \
  --manifest-path "$ROOT/native/geometry_core/Cargo.toml" --target-dir "$GC_TARGET" >&2
GC_DLL=$GC_TARGET/$TARGET/release/narwhal_geometry_core.dll
[[ -f $GC_DLL ]] || { echo "error: no $GC_DLL" >&2; exit 1; }
# the flattened headers geometry_core leaves in its OUT_DIR (newest build script run)
OCCT_INCLUDE=$(ls -dt "$GC_TARGET/$TARGET"/release/build/narwhal-geometry-core-*/out/occt-include | head -1)
[[ -f $OCCT_INCLUDE/Standard_Version.hxx ]] || { echo "error: no flattened OCCT headers" >&2; exit 1; }

# ---- 3. openNURBS --------------------------------------------------------------------
log "building openNURBS"
eval "$("$ROOT/scripts/build_opennurbs_cross.sh" "$TARGET" "$SDIST" "$WORK/opennurbs" | grep '^NARWHAL_OPENNURBS_' | sed 's/^/export /')"

# ---- 4. narwhal-host.exe --features exact,dialogs -----------------------------------
log "building narwhal-host.exe (exact,dialogs)"
HOST_TARGET=$WORK/target-host
NARWHAL_OCCT_INCLUDE_DIR=$OCCT_INCLUDE NARWHAL_OCCT_LIB_DIR=$OCCT_LIB \
NARWHAL_GEOMETRY_CORE_LIBRARY=$GC_DLL NARWHAL_GEOMETRY_CORE_DIR="$(dirname "$GC_DLL")" \
NARWHAL_HOSTDOC_REQUIRE_GEOMETRY_CORE=1 \
NARWHAL_HOST_REQUIRE_OPENNURBS=1 NARWHAL_HOSTDOC_REQUIRE_OPENNURBS=1 \
  cargo build --offline --locked --release --target "$TARGET" -j "$JOBS" \
  --manifest-path "$ROOT/native/narwhal_host/Cargo.toml" --target-dir "$HOST_TARGET" \
  --features exact,dialogs --bin narwhal-host >&2
EXE=$HOST_TARGET/$TARGET/release/narwhal-host.exe
log "building narwhal-converter-supervisor.exe (the exact Cap worker supervisor)"
cargo build --offline --locked --release --target "$TARGET" -j "$JOBS" \
  --manifest-path "$ROOT/native/converter_supervisor/Cargo.toml" --target-dir "$WORK/target-supervisor" >&2
SUPERVISOR=$WORK/target-supervisor/$TARGET/release/narwhal-converter-supervisor.exe

# ---- 5. dist + Wine checks -----------------------------------------------------------
DIST=$WORK/dist
rm -rf "$DIST"; mkdir -p "$DIST"
cp "$EXE" "$GC_DLL" "$SUPERVISOR" "$DIST/"
{
  echo "source $(git -C "$ROOT" rev-parse HEAD 2>/dev/null || echo unknown)"
  echo "$STAMP"
  echo "mingw $("$CXX" --version | head -1)"
  echo "rust $(rustc --version)"
  echo "cmake $(cmake --version | head -1)"
  (cd "$DIST" && sha256sum narwhal-host.exe narwhal_geometry_core.dll narwhal-converter-supervisor.exe)
} >"$DIST/BUILD-INFO"
log "imports of narwhal-host.exe:"
x86_64-w64-mingw32-objdump -p "$DIST/narwhal-host.exe" | awk '/DLL Name/{print "   " $3}' >&2
if command -v wine >/dev/null; then
  export WINEPREFIX=$WORK/wineprefix WINEDEBUG=-all
  # a container has no session runtime directory, and wine refuses to start without one
  if [[ -z ${XDG_RUNTIME_DIR:-} || ! -d $XDG_RUNTIME_DIR ]]; then
    export XDG_RUNTIME_DIR=$WORK/xdg-runtime
    mkdir -p -m 700 "$XDG_RUNTIME_DIR"
  fi
  # wineboot is not a separate command in the pinned container: run it through wine,
  # or a fresh prefix initialises during --build-features and that first run prints nothing
  wine wineboot -i >/dev/null 2>&1 || true
  features=$(timeout 300 wine "$DIST/narwhal-host.exe" --build-features | tr -d "\r")
  echo "build features: $features"
  [[ $features == *exact* && $features == *dialogs* ]] || { echo "error: features marker lacks exact,dialogs" >&2; exit 1; }
  timeout 600 wine "$DIST/narwhal-host.exe" --preflight 2>&1 | tr -d '\r'
else
  log "wine not found: built only, nothing run"
fi
echo "dist: $DIST"

#!/usr/bin/env bash
# Build the ONE OCCT kernel Narwhal uses: the pinned V8_0_1 source with the whole
# native/geometry_core/occt_patches series applied (README there), as shared
# libraries for geometry_core's default `patched-occt` feature.
#
#   scripts/build_patched_occt.sh [--source vendor/occt-src] [--dest tools/occt-patched] [--jobs N]
#
# Result: DEST/src (patched source, NARWHAL_OCCT_SOURCE_DIR) and DEST/lib (the toolkits
# geometry_core links, NARWHAL_OCCT_LIB_DIR). Sonames are unversioned (libTKernel.so) so
# one directory serves the linker and the loader. Rebuilt only when the pinned source
# revision or the series changes (DEST/STAMP). Only the toolkits build.rs links are built.
# Each toolkit carries RUNPATH $ORIGIN (CMAKE_BUILD_RPATH_USE_ORIGIN), so the toolkits find each
# other wherever DEST/lib is linked from, without LD_LIBRARY_PATH.
# macOS (Darwin) is supported the same way with .dylib toolkits and @loader_path
# RUNPATHs; the library directory is discovered from the build tree instead of the
# Linux lin64/gcc layout.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
SOURCE="$ROOT/vendor/occt-src"
DEST="$ROOT/tools/occt-patched"
JOBS=4
while (($#)); do
  case "$1" in
    --source) SOURCE="$2"; shift 2 ;;
    --dest) DEST="$2"; shift 2 ;;
    --jobs) JOBS="$2"; shift 2 ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
done
SERIES="$ROOT/native/geometry_core/occt_patches/mitcad-occt-8.0.1.series"
[[ -d "$SOURCE/src" ]] || { echo "error: no OCCT source at $SOURCE (scripts/setup_dev_native.sh fetches it)" >&2; exit 2; }
command -v cmake >/dev/null && command -v ninja >/dev/null || {
  echo "error: building the patched OCCT kernel needs cmake and ninja" >&2; exit 2; }

case "$(uname -s)" in
  Linux) LIB_EXT=so ;;
  Darwin) LIB_EXT=dylib ;;
  *) echo "error: unsupported host $(uname -s); Linux or macOS only" >&2; exit 2 ;;
esac

REVISION="$(git -C "$SOURCE" rev-parse HEAD 2>/dev/null || echo unknown)"
STAMP="revision $REVISION series $(sha256sum "$SERIES" | cut -d' ' -f1) rpath origin TKDEIGES"
if [[ -f "$DEST/STAMP" && "$(cat "$DEST/STAMP")" == "$STAMP" && -f "$DEST/lib/libTKernel.$LIB_EXT" ]]; then
  echo "patched OCCT is current: $DEST"
  exit 0
fi

rm -rf "$DEST/src" "$DEST/build" "$DEST/lib" "$DEST/STAMP"
mkdir -p "$DEST"
cp -a "$SOURCE/." "$DEST/src"
rm -rf "$DEST/src/.git"
"$ROOT/scripts/source_tools.sh" occt-patches apply --source "$DEST/src"

TOOLKITS=(TKernel TKMath TKG2d TKG3d TKGeomBase TKBRep TKGeomAlgo TKTopAlgo TKPrim TKBO TKBool
          TKShHealing TKFillet TKOffset TKMesh TKHLR TKBinL TKBin TKDE TKXSBase TKDESTEP
          TKDEIGES)
if [[ "$(uname -s)" == Darwin ]]; then
  # ld64 has no -Bsymbolic-functions equivalent (the spelling is rejected as
  # an unknown option); macOS toolkits link without local symbol binding.
  SYMBOLIC=""
else
  SYMBOLIC="-Wl,-Bsymbolic-functions"
fi
cmake -G Ninja -S "$DEST/src" -B "$DEST/build" -DCMAKE_BUILD_TYPE=Release \
  -DBUILD_MODULE_Visualization=OFF -DBUILD_MODULE_Draw=OFF -DUSE_FREETYPE=OFF -DUSE_TK=OFF \
  -DUSE_TCL=OFF -DUSE_OPENGL=OFF -DUSE_XLIB=OFF -DBUILD_DOC_Overview=OFF \
  -DCMAKE_PLATFORM_NO_VERSIONED_SONAME=ON -DCMAKE_BUILD_RPATH_USE_ORIGIN=ON \
  -DCMAKE_SHARED_LINKER_FLAGS="$SYMBOLIC" >/dev/null
ninja -C "$DEST/build" -j "$JOBS" "${TOOLKITS[@]}"
if [[ "$(uname -s)" == Darwin ]]; then
  LIBRARY_DIR="$(dirname "$(find "$DEST/build" -name "libTKernel.$LIB_EXT" -print | head -1)")"
  [[ -n "$LIBRARY_DIR" && -d "$LIBRARY_DIR" ]] || {
    echo "error: could not locate libTKernel.$LIB_EXT under $DEST/build" >&2; exit 1; }
  ln -sfn "${LIBRARY_DIR#$DEST/}" "$DEST/lib"
else
  ln -sfn build/lin64/gcc/lib "$DEST/lib"
fi
[[ -f "$DEST/lib/libTKernel.$LIB_EXT" && -f "$DEST/lib/libTKDESTEP.$LIB_EXT" &&
   -f "$DEST/lib/libTKDEIGES.$LIB_EXT" ]] || {
  echo "error: the patched OCCT build produced no libraries in $DEST/lib" >&2; exit 1; }
printf '%s\n' "$STAMP" > "$DEST/STAMP"
echo "patched OCCT built: $DEST (source $DEST/src, libraries $DEST/lib)"

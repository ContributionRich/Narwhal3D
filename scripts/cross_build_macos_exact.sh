#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Cross-builds the macOS native host WITH the exact OCCT kernel on Linux, with osxcross
# (docs/macos-build.md, "Exact native host cross build"):
#
#   scripts/cross_build_macos_exact.sh toolchain SDK_TARBALL OSXCROSS_DIR [JOBS]
#   scripts/cross_build_macos_exact.sh build ARCH RHINO3DM_8_35_SDIST WORK_DIR [JOBS]
#
# toolchain: builds osxcross (the pinned checkout in $NARWHAL_OSXCROSS_SOURCE, default
#   /opt/osxcross-src from scripts/macos-cross.Containerfile) against the Apple SDK tarball
#   the maintainer supplies, into OSXCROSS_DIR. The SDK is licensed to the maintainer: it
#   stays in OSXCROSS_DIR, outside the repository and outside every image.
# build: ARCH is arm64 or x86_64; the osxcross toolchain is $NARWHAL_OSXCROSS (an
#   OSXCROSS_DIR from the toolchain step). Builds
#   1. the pinned OCCT 8.0.1 source (vendor/occt-src, commit checked) + the whole
#      native/geometry_core/occt_patches series as dylibs with @rpath install names;
#   2. geometry_core -> libnarwhal_geometry_core.dylib (install name @rpath/...);
#   3. openNURBS (scripts/build_opennurbs_cross.sh, sdist hash-checked);
#   4. narwhal-host --features exact,dialogs (rpaths @loader_path, @loader_path/occt);
#   5. narwhal-converter-supervisor, then the helpers narwhal-library-core,
#      narwhal-picture-trace, narwhal-document-core and narwhal-welcome;
#   6. WORK_DIR/dist-ARCH: narwhal-host, the supervisor, libnarwhal_geometry_core.dylib and
#      occt/, then checks without a Mac: Mach-O architecture, every load command resolves
#      inside dist or the system (/usr/lib, /System), no build path in any rpath or
#      install name, and the --build-features marker string in the binary.
#   Nothing is run: a Mac is needed for --build-features / --preflight.
# Offline: nothing is downloaded (cargo --offline --locked). Never publishes anything.
set -euo pipefail
ROOT=$(realpath "$(dirname "$0")/..")
log() { printf '== %s\n' "$*" >&2; }
usage() {
  sed -n '5,6p' "$0" | sed 's/^# *//' >&2
  exit 2
}
[[ $# -ge 1 ]] || usage

if [[ $1 == pdf-fetch ]]; then
  [[ $# -ge 2 ]] || usage
  mkdir -p "$2"
  while read -r sum file url; do
    [[ -z $sum || $sum == \#* ]] && continue
    [[ -f $2/$file ]] || curl -sSLf -o "$2/$file.part" "$url" && { [[ ! -f $2/$file.part ]] || mv "$2/$file.part" "$2/$file"; }
    echo "$sum  $2/$file" | sha256sum -c --quiet - || { echo "error: $file does not match macos-pdf.lock" >&2; exit 1; }
  done <"$(dirname "$0")/../packaging/macos-pdf.lock"
  echo "pdf sources: $2"
  exit 0
fi

if [[ $1 == toolchain ]]; then
  [[ $# -ge 3 ]] || usage
  SDK_TARBALL=$(realpath "$2")
  mkdir -p "$3"
  OUT=$(realpath "$3")
  JOBS=${4:-4}
  SRC=${NARWHAL_OSXCROSS_SOURCE:-/opt/osxcross-src}
  [[ -f $SRC/build.sh ]] || { echo "error: no osxcross checkout at $SRC" >&2; exit 2; }
  [[ -f $SDK_TARBALL ]] || { echo "error: no SDK tarball $SDK_TARBALL" >&2; exit 2; }
  # osxcross builds in its own tree: work on a copy so the pinned checkout stays clean
  rm -rf "$OUT/src"
  cp -a "$SRC" "$OUT/src"
  cp "$SDK_TARBALL" "$OUT/src/tarballs/"
  log "building osxcross into $OUT/target ($JOBS jobs)"
  (cd "$OUT/src" && TARGET_DIR="$OUT/target" UNATTENDED=1 JOBS=$JOBS ./build.sh) >"$OUT/build.log" 2>&1 || {
    tail -20 "$OUT/build.log" >&2; exit 1; }
  rm -rf "$OUT/src"   # the build tree holds an extracted SDK copy too
  ls "$OUT"/target/bin/*-apple-darwin*-clang >&2
  echo "osxcross: $OUT/target (pass it as NARWHAL_OSXCROSS)"
  exit 0
fi

[[ $1 == build && $# -ge 4 ]] || usage
ARCH=$2
case "$ARCH" in
  arm64) TARGET=aarch64-apple-darwin; TOOL_ARCH=aarch64 ;;
  x86_64) TARGET=x86_64-apple-darwin; TOOL_ARCH=x86_64 ;;
  *) echo "error: ARCH must be arm64 or x86_64, not $ARCH" >&2; exit 2 ;;
esac
SDIST=$(realpath "$3")
[[ -f $SDIST ]] || { echo "error: no rhino3dm sdist $SDIST" >&2; exit 2; }
mkdir -p "$4"
WORK=$(realpath "$4")
JOBS=${5:-4}
OSXCROSS=$(realpath "${NARWHAL_OSXCROSS:?set NARWHAL_OSXCROSS to the osxcross target directory}")
OCCT_COMMIT=b8f597c677811d1f9f4d8a97f5ae2825c0353a42
OCCT_SOURCE=${NARWHAL_OCCT_PRISTINE_SOURCE:-$ROOT/vendor/occt-src}
SERIES=$ROOT/native/geometry_core/occt_patches/mitcad-occt-8.0.1.series
export MACOSX_DEPLOYMENT_TARGET=${MACOSX_DEPLOYMENT_TARGET:-11.3}

# ---- toolchain ----------------------------------------------------------------------
shopt -s nullglob
clangs=("$OSXCROSS"/bin/"$TOOL_ARCH"-apple-darwin[0-9]*[0-9]-clang)
shopt -u nullglob
[[ ${#clangs[@]} == 1 ]] || { echo "error: expected one $TOOL_ARCH-apple-darwin*-clang in $OSXCROSS/bin" >&2; exit 2; }
PREFIX=${clangs[0]%-clang}
SDKS=("$OSXCROSS"/SDK/MacOSX*.sdk)
[[ -d ${SDKS[0]} ]] || { echo "error: no SDK in $OSXCROSS/SDK" >&2; exit 2; }
export SDKROOT=${SDKS[0]}
export PATH=$OSXCROSS/bin:$PATH
export CC=$PREFIX-clang CXX=$PREFIX-clang++ AR=$PREFIX-ar RANLIB=$PREFIX-ranlib
triple_env=${TARGET//-/_}
export "CC_$triple_env=$CC" "CXX_$triple_env=$CXX" "AR_$triple_env=$AR"
export "CARGO_TARGET_${triple_env^^}_LINKER=$CC"
OTOOL=$PREFIX-otool
for tool in "$CC" "$CXX" "$AR" "$RANLIB" "$OTOOL" "$PREFIX-install_name_tool" cmake ninja cargo; do
  command -v "$tool" >/dev/null || { echo "error: $tool is required" >&2; exit 2; }
done

# ---- 1. patched OCCT, dylibs, @rpath install names -----------------------------------
actual=$(git -C "$OCCT_SOURCE" rev-parse HEAD 2>/dev/null || echo none)
[[ $actual == "$OCCT_COMMIT" ]] || {
  echo "error: $OCCT_SOURCE is at $actual, expected OCCT V8_0_1 $OCCT_COMMIT" >&2; exit 2; }
SRC_STAMP="occt $OCCT_COMMIT series $(sha256sum "$SERIES" | cut -d' ' -f1)"
STAMP="occt $OCCT_COMMIT series $(sha256sum "$SERIES" | cut -d' ' -f1) $TARGET $("$CXX" -dumpversion) $MACOSX_DEPLOYMENT_TARGET install-rpath @loader_path TKDEIGES"
OCCT_SRC=$WORK/occt-src
OCCT_BUILD=$WORK/occt-build-$ARCH
TOOLKITS=(TKBin TKFillet TKOffset TKDESTEP TKDEIGES TKXSBase TKDE TKBool TKHLR TKMesh TKBO TKShHealing
          TKGeomAlgo TKPrim TKTopAlgo TKBRep TKGeomBase TKG3d TKG2d TKMath TKernel)
if [[ -f $OCCT_BUILD/STAMP && $(cat "$OCCT_BUILD/STAMP") == "$STAMP" ]]; then
  log "patched OCCT for $TARGET is current"
else
  if [[ ! -f $OCCT_SRC/SERIES-STAMP || $(cat "$OCCT_SRC/SERIES-STAMP") != "$SRC_STAMP" ]]; then
    log "patching OCCT $OCCT_COMMIT"
    rm -rf "$OCCT_SRC"
    cp -a "$OCCT_SOURCE/." "$OCCT_SRC"
    rm -rf "$OCCT_SRC/.git"
    "$ROOT/scripts/source_tools.sh" occt-patches apply --source "$OCCT_SRC"
  fi
  rm -rf "$OCCT_BUILD"
  log "configuring OCCT (shared, $TARGET)"
  cmake -G Ninja -S "$OCCT_SRC" -B "$OCCT_BUILD" -DCMAKE_SYSTEM_NAME=Darwin \
    -DCMAKE_SYSTEM_PROCESSOR="$ARCH" -DCMAKE_OSX_ARCHITECTURES="$ARCH" \
    -DCMAKE_OSX_DEPLOYMENT_TARGET="$MACOSX_DEPLOYMENT_TARGET" -DCMAKE_OSX_SYSROOT="$SDKROOT" \
    -DCMAKE_C_COMPILER="$CC" -DCMAKE_CXX_COMPILER="$CXX" -DCMAKE_AR="$(command -v "$AR")" \
    -DCMAKE_RANLIB="$(command -v "$RANLIB")" \
    -DCMAKE_INSTALL_NAME_TOOL="$(command -v "$PREFIX-install_name_tool")" \
    -DCMAKE_FIND_ROOT_PATH="$SDKROOT" -DCMAKE_FIND_ROOT_PATH_MODE_PROGRAM=NEVER \
    -DCMAKE_FIND_ROOT_PATH_MODE_LIBRARY=ONLY -DCMAKE_FIND_ROOT_PATH_MODE_INCLUDE=ONLY \
    -DCMAKE_BUILD_TYPE=Release -DBUILD_LIBRARY_TYPE=Shared \
    -DCMAKE_PLATFORM_NO_VERSIONED_SONAME=ON -DCMAKE_MACOSX_RPATH=ON \
    -DCMAKE_INSTALL_NAME_DIR=@rpath -DCMAKE_BUILD_WITH_INSTALL_NAME_DIR=ON \
    -DCMAKE_BUILD_WITH_INSTALL_RPATH=ON -DCMAKE_INSTALL_RPATH=@loader_path \
    -DUSE_FREETYPE=OFF -DUSE_FREEIMAGE=OFF -DUSE_OPENGL=OFF -DUSE_GLES2=OFF \
    -DUSE_TBB=OFF -DUSE_VTK=OFF -DUSE_TK=OFF -DUSE_TCL=OFF -DUSE_XLIB=OFF \
    -DBUILD_MODULE_Visualization=OFF -DBUILD_MODULE_Draw=OFF -DBUILD_MODULE_ApplicationFramework=OFF \
    -DBUILD_DOC_Overview=OFF >"$WORK/occt-configure-$ARCH.log"
  log "building OCCT ($JOBS jobs)"
  ninja -C "$OCCT_BUILD" -j "$JOBS" "${TOOLKITS[@]}" >"$WORK/occt-build-$ARCH.log"
  kernel=$(find "$OCCT_BUILD" -name libTKernel.dylib -print -quit)
  [[ -n $kernel ]] || { echo "error: no libTKernel.dylib under $OCCT_BUILD" >&2; exit 1; }
  ln -sfn "$(dirname "$kernel")" "$OCCT_BUILD/lib"
  printf '%s\n' "$SRC_STAMP" >"$OCCT_SRC/SERIES-STAMP"
  printf '%s\n' "$STAMP" >"$OCCT_BUILD/STAMP"
fi
OCCT_LIB=$OCCT_BUILD/lib
for tk in "${TOOLKITS[@]}"; do
  [[ -f $OCCT_LIB/lib$tk.dylib ]] || { echo "error: no lib$tk.dylib in $OCCT_LIB" >&2; exit 1; }
done

# ---- 2. geometry_core dylib -----------------------------------------------------------
log "building libnarwhal_geometry_core.dylib (patched-occt, $TARGET)"
GC_TARGET=$WORK/target-geometry-core
NARWHAL_OCCT_SOURCE_DIR=$OCCT_SRC NARWHAL_OCCT_LIB_DIR=$OCCT_LIB \
  cargo build --offline --locked --release --target "$TARGET" -j "$JOBS" --lib \
  --manifest-path "$ROOT/native/geometry_core/Cargo.toml" --target-dir "$GC_TARGET" >&2
GC_DYLIB=$GC_TARGET/$TARGET/release/libnarwhal_geometry_core.dylib
[[ -f $GC_DYLIB ]] || { echo "error: no $GC_DYLIB" >&2; exit 1; }
OCCT_INCLUDE=$(ls -dt "$GC_TARGET/$TARGET"/release/build/narwhal-geometry-core-*/out/occt-include | head -1)
[[ -f $OCCT_INCLUDE/Standard_Version.hxx ]] || { echo "error: no flattened OCCT headers" >&2; exit 1; }

# ---- 3. openNURBS --------------------------------------------------------------------
log "building openNURBS ($TARGET)"
eval "$(CARGO_BUILD_JOBS=$JOBS "$ROOT/scripts/build_opennurbs_cross.sh" "$TARGET" "$SDIST" "$WORK/opennurbs" | grep '^NARWHAL_OPENNURBS_' | sed 's/^/export /')"

# ---- 4. narwhal-host --features exact,dialogs ---------------------------------------
log "building narwhal-host (exact,dialogs, $TARGET)"
HOST_TARGET=$WORK/target-host
NARWHAL_OCCT_INCLUDE_DIR=$OCCT_INCLUDE NARWHAL_OCCT_LIB_DIR=$OCCT_LIB \
NARWHAL_GEOMETRY_CORE_LIBRARY=$GC_DYLIB \
NARWHAL_GEOMETRY_CORE_DIR="$(dirname "$GC_DYLIB")" NARWHAL_HOSTDOC_REQUIRE_GEOMETRY_CORE=1 \
NARWHAL_HOST_REQUIRE_OPENNURBS=1 NARWHAL_HOSTDOC_REQUIRE_OPENNURBS=1 \
  cargo build --offline --locked --release --target "$TARGET" -j "$JOBS" \
  --manifest-path "$ROOT/native/narwhal_host/Cargo.toml" --target-dir "$HOST_TARGET" \
  --features exact,dialogs --bin narwhal-host >&2
HOST=$HOST_TARGET/$TARGET/release/narwhal-host

# ---- 5. converter supervisor ---------------------------------------------------------
log "building narwhal-converter-supervisor ($TARGET)"
cargo build --offline --locked --release --target "$TARGET" -j "$JOBS" \
  --manifest-path "$ROOT/native/converter_supervisor/Cargo.toml" --target-dir "$WORK/target-supervisor" >&2
SUPERVISOR=$WORK/target-supervisor/$TARGET/release/narwhal-converter-supervisor

# ---- 5b. helper programs the host finds beside itself (packaged::sibling) ------------
# Same set as the Linux AppImage (narwhal-picture-pdf and its renderer: step 5c).
HELPERS=()
build_helper() { # crate-dir binary
  log "building $2 ($TARGET)"
  cargo build --offline --locked --release --target "$TARGET" -j "$JOBS" \
    --manifest-path "$ROOT/native/$1/Cargo.toml" --target-dir "$WORK/target-$1" --bin "$2" >&2
  HELPERS+=("$WORK/target-$1/$TARGET/release/$2")
}
build_helper library_core narwhal-library-core
build_helper picture_trace narwhal-picture-trace
build_helper document_core narwhal-document-core
build_helper welcome narwhal-welcome
build_helper automation_core narwhal-automation

# ---- 5c. PDF Picture renderer: static pdfinfo + pdftoppm from pinned upstream source ---
# packaging/macos-pdf.lock pins every tarball by sha256; NARWHAL_MACOS_PDF_SOURCES holds
# them (fetch: scripts/cross_build_macos_exact.sh pdf-fetch DIR, needs network once).
# Poppler is static (Splash only, libjpeg-turbo, OpenJPEG, libpng, FreeType; zlib from the
# SDK), so pdfinfo/pdftoppm load only system libraries. OURS: no fontconfig on macOS
# (generic font configuration): fonts a PDF does not embed are not substituted.
PDF_SRC=$(realpath "${NARWHAL_MACOS_PDF_SOURCES:?set NARWHAL_MACOS_PDF_SOURCES to the macos-pdf.lock tarballs}")
PDF_LOCK=$ROOT/packaging/macos-pdf.lock
PDF=$WORK/pdf-$ARCH
PDF_PREFIX=$PDF/prefix
PDF_STAMP="$(sha256sum "$PDF_LOCK" | cut -d' ' -f1) $TARGET $("$CXX" -dumpversion) $MACOSX_DEPLOYMENT_TARGET static-v1"
pdf_cmake() { # src build extra-args...
  local s=$1 b=$2; shift 2
  cmake -G Ninja -S "$s" -B "$b" -DCMAKE_SYSTEM_NAME=Darwin \
    -DCMAKE_SYSTEM_PROCESSOR="$ARCH" -DCMAKE_OSX_ARCHITECTURES="$ARCH" \
    -DCMAKE_OSX_DEPLOYMENT_TARGET="$MACOSX_DEPLOYMENT_TARGET" -DCMAKE_OSX_SYSROOT="$SDKROOT" \
    -DCMAKE_C_COMPILER="$CC" -DCMAKE_CXX_COMPILER="$CXX" -DCMAKE_AR="$(command -v "$AR")" \
    -DCMAKE_RANLIB="$(command -v "$RANLIB")" \
    -DCMAKE_INSTALL_NAME_TOOL="$(command -v "$PREFIX-install_name_tool")" \
    -DCMAKE_FIND_ROOT_PATH="$PDF_PREFIX;$SDKROOT" -DCMAKE_PREFIX_PATH="$PDF_PREFIX" \
    -DCMAKE_FIND_ROOT_PATH_MODE_PROGRAM=NEVER -DCMAKE_FIND_ROOT_PATH_MODE_LIBRARY=ONLY \
    -DCMAKE_FIND_ROOT_PATH_MODE_INCLUDE=ONLY -DCMAKE_FIND_ROOT_PATH_MODE_PACKAGE=ONLY \
    -DCMAKE_BUILD_TYPE=Release -DCMAKE_INSTALL_PREFIX="$PDF_PREFIX" \
    -DBUILD_SHARED_LIBS=OFF -DCMAKE_POSITION_INDEPENDENT_CODE=ON "$@" >"$b.configure.log" 2>&1 || {
      tail -30 "$b.configure.log" >&2; exit 1; }
  ninja -C "$b" -j "$JOBS" install >"$b.build.log" 2>&1 || { tail -30 "$b.build.log" >&2; exit 1; }
}
if [[ -f $PDF/STAMP && $(cat "$PDF/STAMP") == "$PDF_STAMP" ]]; then
  log "PDF renderer for $TARGET is current"
else
  rm -rf "$PDF"; mkdir -p "$PDF/src"
  while read -r sum file _url; do
    [[ -z $sum || $sum == \#* ]] && continue
    echo "$sum  $PDF_SRC/$file" | sha256sum -c --quiet - || { echo "error: $file does not match macos-pdf.lock" >&2; exit 1; }
    mkdir -p "$PDF/src/${file%%.tar.*}"
    tar -xf "$PDF_SRC/$file" -C "$PDF/src/${file%%.tar.*}" --strip-components=1
  done <"$PDF_LOCK"
  log "building the PDF renderer libraries ($TARGET)"
  pdf_cmake "$PDF/src/libjpeg-turbo-3.0.4" "$PDF/b-jpeg" -DENABLE_SHARED=OFF -DWITH_SIMD=OFF -DWITH_TURBOJPEG=OFF
  pdf_cmake "$PDF/src/libpng-1.6.44" "$PDF/b-png" -DPNG_SHARED=OFF -DPNG_TESTS=OFF -DPNG_TOOLS=OFF -DPNG_FRAMEWORK=OFF
  pdf_cmake "$PDF/src/freetype-2.13.3" "$PDF/b-freetype" -DFT_DISABLE_HARFBUZZ=ON -DFT_DISABLE_BROTLI=ON \
    -DFT_DISABLE_BZIP2=ON -DFT_REQUIRE_PNG=ON -DFT_REQUIRE_ZLIB=ON
  pdf_cmake "$PDF/src/openjpeg-2.5.2" "$PDF/b-openjpeg" -DBUILD_CODEC=OFF -DBUILD_TESTING=OFF
  log "building Poppler pdfinfo + pdftoppm ($TARGET)"
  pdf_cmake "$PDF/src/poppler-24.08.0" "$PDF/b-poppler" -DENABLE_UTILS=ON -DENABLE_CPP=OFF \
    -DENABLE_GLIB=OFF -DENABLE_GOBJECT_INTROSPECTION=OFF -DENABLE_QT5=OFF -DENABLE_QT6=OFF \
    -DENABLE_BOOST=OFF -DENABLE_LCMS=OFF -DENABLE_LIBCURL=OFF -DENABLE_NSS3=OFF -DENABLE_GPGME=OFF \
    -DENABLE_LIBTIFF=OFF -DENABLE_DCTDECODER=libjpeg -DENABLE_LIBOPENJPEG=openjpeg2 \
    -DFONT_CONFIGURATION=generic -DBUILD_GTK_TESTS=OFF -DBUILD_QT5_TESTS=OFF -DBUILD_QT6_TESTS=OFF \
    -DBUILD_CPP_TESTS=OFF -DBUILD_MANUAL_TESTS=OFF -DENABLE_ZLIB_UNCOMPRESS=OFF \
    -DRUN_GPERF_IF_PRESENT=OFF -DCMAKE_INSTALL_RPATH=@loader_path
  mkdir -p "$PDF/licenses"
  cp "$PDF/src/poppler-24.08.0/COPYING" "$PDF/licenses/poppler-COPYING"
  cp "$PDF/src/freetype-2.13.3/LICENSE.TXT" "$PDF/licenses/freetype-LICENSE.TXT"
  cp "$PDF/src/freetype-2.13.3/docs/FTL.TXT" "$PDF/licenses/freetype-FTL.TXT"
  cp "$PDF/src/libpng-1.6.44/LICENSE" "$PDF/licenses/libpng-LICENSE"
  cp "$PDF/src/libjpeg-turbo-3.0.4/LICENSE.md" "$PDF/licenses/libjpeg-turbo-LICENSE.md"
  cp "$PDF/src/openjpeg-2.5.2/LICENSE" "$PDF/licenses/openjpeg-LICENSE"
  cp "$PDF_LOCK" "$PDF/licenses/SOURCES.lock"
  printf '%s\n' "$PDF_STAMP" >"$PDF/STAMP"
fi
for t in pdfinfo pdftoppm; do HELPERS+=("$PDF_PREFIX/bin/$t"); done
build_helper picture_pdf narwhal-picture-pdf

# ---- 6. dist + checks without a Mac --------------------------------------------------
DIST=$WORK/dist-$ARCH
rm -rf "$DIST"; mkdir -p "$DIST/occt"
cp "$HOST" "$SUPERVISOR" "$GC_DYLIB" "${HELPERS[@]}" "$DIST/"
# every toolkit ninja built: the 20 named ones and their dependencies (TKBinL, TKCAF, ...);
# the load-command check below proves the set is closed
cp -L "$OCCT_LIB"/libTK*.dylib "$DIST/occt/"
# data files the app keeps in Contents/Resources (macos-release assemble copies Resources/)
mkdir -p "$DIST/Resources/pdf-licenses"
cp "$PDF/licenses/"* "$DIST/Resources/pdf-licenses/"
cpu=$ARCH
mach_o=()
while IFS= read -r -d '' f; do mach_o+=("$f"); done < <(find "$DIST" -type f -not -path "$DIST/Resources/*" -print0 | sort -z)
fail=0
for f in "${mach_o[@]}"; do
  rel=${f#$DIST/}
  file_arch=$("$OTOOL" -hv "$f" | awk 'NR==4{print $2}')
  [[ $file_arch == "${cpu^^}" || ($cpu == arm64 && $file_arch == ARM64) ]] || {
    echo "FAIL $rel: cpu $file_arch, expected $cpu" >&2; fail=1; }
  # Apple silicon refuses to load unsigned code: ld64 signs ad hoc; nothing may strip it
  [[ $cpu != arm64 || $("$OTOOL" -l "$f" | grep -c LC_CODE_SIGNATURE) == 1 ]] || {
    echo "FAIL $rel: no code signature" >&2; fail=1; }
  dir=$(dirname "$f")
  rpaths=$("$OTOOL" -l "$f" | awk '/cmd LC_RPATH/{getline; getline; print $2}')
  while read -r rp; do
    [[ -z $rp || $rp == @loader_path* ]] || { echo "FAIL $rel: rpath $rp (build path)" >&2; fail=1; }
  done <<<"$rpaths"
  id=$("$OTOOL" -D "$f" | sed -n 2p)
  [[ -z $id || $id == @rpath/* ]] || { echo "FAIL $rel: install name $id" >&2; fail=1; }
  # every dependency: system, or @rpath/X found through this image's rpaths inside dist
  while read -r dep; do
    case "$dep" in
      /usr/lib/*|/System/Library/*) ;;
      @rpath/*)
        name=${dep#@rpath/}; found=
        while read -r rp; do
          [[ -n $rp && -f ${rp/@loader_path/$dir}/$name ]] && found=1
        done <<<"$rpaths"
        [[ -n $found ]] || { echo "FAIL $rel: $dep not found via its rpaths in dist" >&2; fail=1; } ;;
      *) echo "FAIL $rel: dependency $dep outside dist and the system" >&2; fail=1 ;;
    esac
  done < <("$OTOOL" -L "$f" | tail -n +2 | awk '{print $1}' | grep -vxF "${id:-//}")
done
grep -aq 'NARWHAL_HOST_BUILD_FEATURES_V1=exact,dialogs;' "$DIST/narwhal-host" || {
  echo "FAIL narwhal-host: no exact,dialogs build-features marker" >&2; fail=1; }
[[ $fail == 0 ]] || { echo "error: dist checks failed" >&2; exit 1; }
{
  echo "source ${NARWHAL_SOURCE_REVISION:-$(git -C "$ROOT" rev-parse HEAD 2>/dev/null || echo unknown)}"
  echo "target $TARGET deployment $MACOSX_DEPLOYMENT_TARGET"
  echo "$STAMP"
  echo "clang $("$CXX" --version | head -1)"
  echo "sdk $(basename "$SDKROOT")"
  echo "rust $(rustc --version)"
  echo "cmake $(cmake --version | head -1)"
  (cd "$DIST" && find . -type f ! -name BUILD-INFO -print0 | sort -z | xargs -0 sha256sum)
} >"$DIST/BUILD-INFO"
log "narwhal-host load commands:"
"$OTOOL" -L "$DIST/narwhal-host" | tail -n +2 >&2
echo "checks passed (Mach-O $ARCH, signed ad hoc on arm64, all dependencies inside dist or the system, no build paths, exact,dialogs marker)"
echo "not run: --build-features and --preflight need a Mac"
echo "dist: $DIST"

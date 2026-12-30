#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# PDF Picture renderer for Windows x86_64: static pdfinfo.exe + pdftoppm.exe from pinned
# upstream source, cross-built on Linux with MinGW-w64 (the Windows counterpart of
# scripts/cross_build_macos_exact.sh step 5c).
#
#   scripts/build_windows_pdf.sh SOURCES_DIR WORK_DIR [JOBS]
#
# SOURCES_DIR holds every tarball of packaging/windows-pdf.lock (each is sha256-checked);
# fetch them once with:  scripts/build_windows_pdf.sh --fetch SOURCES_DIR
# Output: WORK_DIR/pdf/out/{pdfinfo.exe,pdftoppm.exe,pdf-licenses/,pdf-source/}. Poppler is static
# (Splash only; libjpeg-turbo, OpenJPEG, libpng, FreeType, zlib) and linked with
# -static, so both programs import only Windows system DLLs (verify-exact checks this).
# OURS: FONT_CONFIGURATION=win32 -- fonts a PDF does not embed are substituted from the
# Windows fonts folder (Linux uses its bundled fontconfig; macOS substitutes none).
set -euo pipefail
ROOT=$(realpath "$(dirname "$0")/..")
LOCK=$ROOT/packaging/windows-pdf.lock
if [[ ${1:-} == --fetch ]]; then
  mkdir -p "$2"
  while read -r sum file url; do
    [[ -z $sum || $sum == \#* ]] && continue
    [[ -f $2/$file ]] || curl -sSfL -o "$2/$file" "$url"
    echo "$sum  $2/$file" | sha256sum -c --quiet -
  done <"$LOCK"
  exit 0
fi
[[ $# -ge 2 ]] || { echo 'usage: build_windows_pdf.sh SOURCES_DIR WORK_DIR [JOBS] | --fetch DIR' >&2; exit 2; }
SRC=$(realpath "$1")
mkdir -p "$2"
WORK=$(realpath "$2")
JOBS=${3:-4}
log() { printf '== %s\n' "$*" >&2; }
TRIPLE=x86_64-w64-mingw32
for tool in $TRIPLE-gcc $TRIPLE-g++ $TRIPLE-ar $TRIPLE-ranlib $TRIPLE-windres cmake ninja; do
  command -v "$tool" >/dev/null || { echo "error: $tool is required" >&2; exit 2; }
done
PDF=$WORK/pdf
PREFIX=$PDF/prefix
STAMP="$(sha256sum "$LOCK" "$0" | sha256sum | cut -d' ' -f1) $($TRIPLE-g++ -dumpversion) static-v1"
OUT=$PDF/out
if [[ -f $PDF/STAMP && $(cat "$PDF/STAMP") == "$STAMP" && -f $OUT/pdftoppm.exe ]]; then
  log "Windows PDF renderer is current"; echo "$OUT"; exit 0
fi
rm -rf "$PDF"; mkdir -p "$PDF/src" "$OUT/pdf-licenses"
while read -r sum file _url; do
  [[ -z $sum || $sum == \#* ]] && continue
  echo "$sum  $SRC/$file" | sha256sum -c --quiet - || { echo "error: $file does not match windows-pdf.lock" >&2; exit 1; }
  mkdir -p "$PDF/src/${file%%.tar.*}"
  tar -xf "$SRC/$file" -C "$PDF/src/${file%%.tar.*}" --strip-components=1
done <"$LOCK"
pdf_cmake() { # src build extra-args...
  local s=$1 b=$2; shift 2
  cmake -G Ninja -S "$s" -B "$b" -DCMAKE_SYSTEM_NAME=Windows -DCMAKE_SYSTEM_PROCESSOR=x86_64 \
    -DCMAKE_C_COMPILER=$TRIPLE-gcc -DCMAKE_CXX_COMPILER=$TRIPLE-g++ \
    -DCMAKE_RC_COMPILER=$TRIPLE-windres -DCMAKE_AR="$(command -v $TRIPLE-ar)" \
    -DCMAKE_RANLIB="$(command -v $TRIPLE-ranlib)" \
    -DCMAKE_FIND_ROOT_PATH="$PREFIX;/usr/$TRIPLE/sys-root/mingw;/usr/$TRIPLE" -DCMAKE_PREFIX_PATH="$PREFIX" \
    -DCMAKE_FIND_ROOT_PATH_MODE_PROGRAM=NEVER -DCMAKE_FIND_ROOT_PATH_MODE_LIBRARY=ONLY \
    -DCMAKE_FIND_ROOT_PATH_MODE_INCLUDE=ONLY -DCMAKE_FIND_ROOT_PATH_MODE_PACKAGE=ONLY \
    -DCMAKE_IGNORE_PREFIX_PATH="/usr/$TRIPLE/sys-root/mingw" \
    -DCMAKE_BUILD_TYPE=Release -DCMAKE_INSTALL_PREFIX="$PREFIX" \
    -DBUILD_SHARED_LIBS=OFF -DCMAKE_EXE_LINKER_FLAGS="-static -static-libgcc -static-libstdc++" \
    "$@" >"$b.configure.log" 2>&1 || { tail -30 "$b.configure.log" >&2; exit 1; }
  ninja -C "$b" -j "$JOBS" install >"$b.build.log" 2>&1 || { tail -30 "$b.build.log" >&2; exit 1; }
}
log "building the Windows PDF renderer libraries"
pdf_cmake "$PDF/src/zlib-1.3.1" "$PDF/b-zlib" -DZLIB_BUILD_EXAMPLES=OFF
rm -f "$PREFIX"/lib/libzlib.dll.a "$PREFIX"/bin/libzlib*.dll   # static only
cp "$PREFIX/lib/libzlibstatic.a" "$PREFIX/lib/libz.a"
ZLIB=(-DZLIB_LIBRARY="$PREFIX/lib/libz.a" -DZLIB_INCLUDE_DIR="$PREFIX/include")
pdf_cmake "$PDF/src/libjpeg-turbo-3.0.4" "$PDF/b-jpeg" -DENABLE_SHARED=OFF -DWITH_SIMD=OFF -DWITH_TURBOJPEG=OFF
pdf_cmake "$PDF/src/libpng-1.6.44" "$PDF/b-png" -DPNG_SHARED=OFF -DPNG_TESTS=OFF -DPNG_TOOLS=OFF "${ZLIB[@]}"
pdf_cmake "$PDF/src/freetype-2.13.3" "$PDF/b-freetype" -DFT_DISABLE_HARFBUZZ=ON -DFT_DISABLE_BROTLI=ON \
  -DFT_DISABLE_BZIP2=ON -DFT_REQUIRE_PNG=ON -DFT_REQUIRE_ZLIB=ON "${ZLIB[@]}"
pdf_cmake "$PDF/src/openjpeg-2.5.2" "$PDF/b-openjpeg" -DBUILD_CODEC=OFF -DBUILD_TESTING=OFF
log "building Poppler pdfinfo.exe + pdftoppm.exe"
pdf_cmake "$PDF/src/poppler-24.08.0" "$PDF/b-poppler" -DENABLE_UTILS=ON -DENABLE_CPP=OFF \
  -DENABLE_GLIB=OFF -DENABLE_GOBJECT_INTROSPECTION=OFF -DENABLE_QT5=OFF -DENABLE_QT6=OFF \
  -DENABLE_BOOST=OFF -DENABLE_LCMS=OFF -DENABLE_LIBCURL=OFF -DENABLE_NSS3=OFF -DENABLE_GPGME=OFF \
  -DENABLE_LIBTIFF=OFF -DENABLE_DCTDECODER=libjpeg -DENABLE_LIBOPENJPEG=openjpeg2 \
  -DFONT_CONFIGURATION=win32 -DBUILD_GTK_TESTS=OFF -DBUILD_QT5_TESTS=OFF -DBUILD_QT6_TESTS=OFF \
  -DBUILD_CPP_TESTS=OFF -DBUILD_MANUAL_TESTS=OFF -DENABLE_ZLIB_UNCOMPRESS=OFF \
  -DRUN_GPERF_IF_PRESENT=OFF -DCMAKE_C_FLAGS=-DOPJ_STATIC -DCMAKE_CXX_FLAGS=-DOPJ_STATIC "${ZLIB[@]}"
for t in pdfinfo pdftoppm; do
  cp "$PREFIX/bin/$t.exe" "$OUT/"
  $TRIPLE-strip "$OUT/$t.exe"
  # only Windows system DLLs: no MinGW runtime, no Poppler/FreeType DLL
  bad=$($TRIPLE-objdump -p "$OUT/$t.exe" | awk '/DLL Name:/{print tolower($3)}' \
        | grep -vE '^(kernel32|user32|gdi32|advapi32|shell32|ole32|ws2_32|msvcrt|ucrtbase|api-ms-win-.*|bcrypt|crypt32|shlwapi|comdlg32)\.dll$' || true)
  [[ -z $bad ]] || { echo "error: $t.exe imports non-system DLLs: $bad" >&2; exit 1; }
done
L=$OUT/pdf-licenses
cp "$PDF/src/poppler-24.08.0/COPYING" "$L/poppler-COPYING"
cp "$PDF/src/freetype-2.13.3/LICENSE.TXT" "$L/freetype-LICENSE.TXT"
cp "$PDF/src/freetype-2.13.3/docs/FTL.TXT" "$L/freetype-FTL.TXT"
cp "$PDF/src/libpng-1.6.44/LICENSE" "$L/libpng-LICENSE"
cp "$PDF/src/libjpeg-turbo-3.0.4/LICENSE.md" "$L/libjpeg-turbo-LICENSE.md"
cp "$PDF/src/openjpeg-2.5.2/LICENSE" "$L/openjpeg-LICENSE"
cp "$PDF/src/zlib-1.3.1/LICENSE" "$L/zlib-LICENSE"
cp "$LOCK" "$L/SOURCES.lock"
cat >"$L/SOURCE-OFFER.txt" <<'EOF'
pdfinfo.exe and pdftoppm.exe are Poppler 24.08.0 (GPL-2.0-or-later; Narwhal 3D elects
GPLv3), statically linked with FreeType, libpng, libjpeg-turbo, OpenJPEG and zlib, built
unmodified from the upstream tarballs listed with their SHA-256 in SOURCES.lock.
CORRESPONDING SOURCE IS INCLUDED, as in the Linux release: app/pdf-source/ holds every
one of those tarballs and build_windows_pdf.sh, the exact build recipe (MinGW-w64
cross-build on Linux). The complete GPLv3 text is app/licenses/GPL-3.0-or-later.txt.
EOF
mkdir -p "$OUT/pdf-source"
while read -r sum file _url; do
  [[ -z $sum || $sum == \#* ]] && continue
  cp "$SRC/$file" "$OUT/pdf-source/"
done <"$LOCK"
cp "$0" "$OUT/pdf-source/build_windows_pdf.sh"
printf '%s\n' "$STAMP" >"$PDF/STAMP"
echo "$OUT"

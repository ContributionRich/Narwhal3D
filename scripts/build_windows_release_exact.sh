#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Builds the Windows x86_64 EXACT native-host release entirely on Linux (docs/windows-build.md,
# "Exact native host release"):
#
#   scripts/build_windows_release_exact.sh RHINO3DM_8_35_SDIST WORK_DIR VERSION [JOBS]
#
# NARWHAL_WINDOWS_PDF_SOURCES must name a folder holding the packaging/windows-pdf.lock
# tarballs (scripts/build_windows_pdf.sh --fetch DIR, network once): PDF Pictures need the
# static Poppler renderer, which verify-exact requires.
#
# 1. scripts/cross_build_windows_exact.sh: narwhal-host.exe (exact,dialogs), the patched-OCCT
#    narwhal_geometry_core.dll, narwhal-converter-supervisor.exe, openNURBS (MinGW-w64);
# 2. narwhal-welcome.exe (the launcher that runs the host's preflight, then supervises it);
#    2a. Narwhal3D.exe (native/windows_launcher), the top-level GUI launcher with the app icon;
# 3. brep_writer-windows-x86_64.exe, the exact-save helper, linked with the same openNURBS;
# 4. `narwhal-source-tools windows-release assemble-exact` lays out the portable folder and
#    writes the deterministic ZIP + .sha256, then `verify-exact` checks the ZIP (marker
#    exact,dialogs, every hash, every PE import shipped or a Windows system DLL);
# 5. narwhal3d-setup.exe (native/narwhal_windows_setup, the portable folder embedded) is
#    written next to the ZIP as NAME-Setup.exe (+ .sha256): its shortcut and .3dm association
#    start the welcome launcher, as Narwhal3D.cmd does;
# 6. if wine is present, in a private WINEPREFIX from the extracted ZIP (or the verified portable
#    folder when unzip is absent): the launcher's
#    native-paths report, narwhal-host --preflight and brep_writer --version; then
#    scripts/qualify_windows_installer.sh on the Setup.exe (install, launch the shortcut
#    target to a passing preflight, uninstall, nothing left behind).
# Toolchain: as cross_build_windows_exact.sh (scripts/windows-cross.Containerfile provides it),
# plus a host Rust toolchain for source_tools. Offline (cargo --offline --locked). No
# other installer format is built. Never publishes anything.
set -euo pipefail
if [[ $# -lt 3 ]]; then
  echo 'usage: build_windows_release_exact.sh RHINO3DM_8_35_SDIST WORK_DIR VERSION [JOBS]' >&2
  exit 2
fi
ROOT=$(realpath "$(dirname "$0")/..")
SDIST=$(realpath "$1")
mkdir -p "$2"
WORK=$(realpath "$2")
VERSION=$3
JOBS=${4:-4}
TARGET=x86_64-pc-windows-gnu
REVISION=$(git -C "$ROOT" rev-parse HEAD)
EPOCH=$(git -C "$ROOT" log -1 --format=%ct)
log() { printf '== %s\n' "$*" >&2; }

# ---- 1. host, geometry core, supervisor, openNURBS ----------------------------------
"$ROOT/scripts/cross_build_windows_exact.sh" "$SDIST" "$WORK" "$JOBS"
DIST=$WORK/dist
grep -q "^source $REVISION\$" "$DIST/BUILD-INFO" || {
  echo "error: $DIST/BUILD-INFO is not from $REVISION" >&2; exit 1; }

export CC=x86_64-w64-mingw32-gcc CXX=x86_64-w64-mingw32-g++ AR=x86_64-w64-mingw32-ar
export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=x86_64-w64-mingw32-gcc
# ---- 2. welcome launcher -------------------------------------------------------------
log "building narwhal-welcome.exe"
cargo build --offline --locked --release --target "$TARGET" -j "$JOBS" \
  --manifest-path "$ROOT/native/welcome/Cargo.toml" --target-dir "$WORK/target-welcome" >&2
WELCOME=$WORK/target-welcome/$TARGET/release/narwhal-welcome.exe
# ---- 2a. top-level Narwhal3D.exe (native/windows_launcher: GUI, icon + version resource) ----
log "building Narwhal3D.exe"
NARWHAL3D_VERSION=$VERSION cargo build --offline --locked --release --target "$TARGET" -j "$JOBS" \
  --manifest-path "$ROOT/native/windows_launcher/Cargo.toml" --target-dir "$WORK/target-launcher" >&2
LAUNCHER=$WORK/target-launcher/$TARGET/release/Narwhal3D.exe
# ---- 2b. helper programs (release_common::HOST_HELPERS; verify-exact requires each) ----
HELPERS=$WORK/helpers
mkdir -p "$HELPERS"
for pair in library_core:narwhal-library-core picture_trace:narwhal-picture-trace \
            document_core:narwhal-document-core automation_core:narwhal-automation \
            picture_pdf:narwhal-picture-pdf; do
  log "building ${pair#*:}.exe"
  cargo build --offline --locked --release --target "$TARGET" -j "$JOBS" \
    --manifest-path "$ROOT/native/${pair%%:*}/Cargo.toml" --target-dir "$WORK/target-${pair%%:*}" \
    --bin "${pair#*:}" >&2
  cp "$WORK/target-${pair%%:*}/$TARGET/release/${pair#*:}.exe" "$HELPERS/"
done

# ---- 2c. PDF Picture renderer: static pdfinfo.exe + pdftoppm.exe from pinned source ----
PDF_SOURCES=${NARWHAL_WINDOWS_PDF_SOURCES:?set NARWHAL_WINDOWS_PDF_SOURCES to the windows-pdf.lock tarballs}
PDF_RENDERER=$("$ROOT/scripts/build_windows_pdf.sh" "$PDF_SOURCES" "$WORK" "$JOBS" | tail -1)

# ---- 3. exact-save helper ------------------------------------------------------------
log "building brep_writer-windows-x86_64.exe"
ON_TREE=$(ls -d "$WORK"/opennurbs/src-$TARGET/*/src/lib/opennurbs | head -1)
ON_BUILD=$WORK/opennurbs/build-$TARGET
HELPER=$WORK/brep_writer/brep_writer-windows-x86_64.exe
mkdir -p "$(dirname "$HELPER")"
"$CXX" -std=c++17 -O2 -mcrtdll=ucrt -Wa,-mbig-obj -UWIN32 -DUNICODE -D_UNICODE \
  -DON_COMPILING_OPENNURBS=0 -I"$ON_TREE" "$ROOT/native/brep_writer/main.cpp" -o "$HELPER" \
  -Wl,--start-group "$ON_BUILD/libopennurbsStatic.a" "$ON_BUILD/zlib/libzlib.a" -Wl,--end-group \
  -static -static-libgcc -static-libstdc++ \
  -lshlwapi -lusp10 -lole32 -lrpcrt4 -luuid -lgdi32 -luser32 -ladvapi32 -lshell32 -ldwrite

# ---- 4. assemble + verify ------------------------------------------------------------
log "assembling the release"
unset CC CXX AR
cargo build --offline --locked --release -j "$JOBS" \
  --manifest-path "$ROOT/native/source_tools/Cargo.toml" --target-dir "$WORK/target-source-tools" >&2
TOOLS=$WORK/target-source-tools/release/narwhal-source-tools
OUT=$WORK/release
rm -rf "$OUT"
"$TOOLS" windows-release assemble-exact --dist "$DIST" --welcome "$WELCOME" --launcher "$LAUNCHER" \
  --exact-save-helper "$HELPER" --helpers "$HELPERS" --pdf-renderer "$PDF_RENDERER" --source-root "$ROOT" --version "$VERSION" \
  --source-revision "$REVISION" --source-date-epoch "$EPOCH" --output-dir "$OUT" >&2
NAME=Narwhal_3D-$VERSION-Windows-x86_64
"$TOOLS" windows-release verify-exact "$OUT/$NAME.zip" \
  --expected-version "$VERSION" --expected-source-revision "$REVISION"

# ---- 5. installer ---------------------------------------------------------------------
log "building $NAME-Setup.exe"
export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=x86_64-w64-mingw32-gcc
NARWHAL_INSTALL_PAYLOAD=$OUT/$NAME cargo build --offline --locked --release --target "$TARGET" -j "$JOBS" \
  --manifest-path "$ROOT/native/narwhal_windows_setup/Cargo.toml" --target-dir "$WORK/target-setup" >&2
SETUP=$OUT/$NAME-Setup.exe
cp "$WORK/target-setup/$TARGET/release/narwhal3d-setup.exe" "$SETUP"
(cd "$OUT" && sha256sum "$NAME-Setup.exe" > "$NAME-Setup.exe.sha256")

# ---- 6. Wine, from the extracted ZIP, then the installer ------------------------------
if command -v wine >/dev/null; then
  RUN=$WORK/wine-release
  rm -rf "$RUN"; mkdir -p "$RUN"
  if command -v unzip >/dev/null; then
    unzip -q "$OUT/$NAME.zip" -d "$RUN"; P=$RUN/$NAME
  else
    P=$OUT/$NAME   # verify-exact proved the ZIP holds exactly these bytes
  fi
  # the prefix cross_build_windows_exact.sh initialised (a fresh one can stall in wine.inf
  # setup inside the container); the payload itself is run from $P
  export WINEPREFIX=$WORK/wineprefix WINEDEBUG=-all \
         WINEDLLOVERRIDES='mscoree,mshtml=;winemenubuilder.exe=d'
  if [[ -z ${XDG_RUNTIME_DIR:-} || ! -d $XDG_RUNTIME_DIR ]]; then
    export XDG_RUNTIME_DIR=$RUN/xdg-runtime; mkdir -p -m 700 "$XDG_RUNTIME_DIR"
  fi
  log "launcher native-paths report (Narwhal3D.cmd)"
  NARWHAL3D_LAUNCHER_TEST=native-paths timeout 300 wine cmd /c "Z:${P//\//\\}\\Narwhal3D.cmd" \
    | tr -d '\r' | grep -q '^NARWHAL_GEOMETRY_CORE=.*narwhal_geometry_core.dll$' || {
      echo "error: the launcher does not resolve the packaged geometry core" >&2; exit 1; }
  log "launcher native-paths report (Narwhal3D.exe)"
  NARWHAL3D_LAUNCHER_TEST=native-paths timeout 300 wine "$P/Narwhal3D.exe" \
    | tr -d '\r' | grep -q '^NARWHAL_GEOMETRY_CORE=.*narwhal_geometry_core.dll$' || {
      echo "error: Narwhal3D.exe does not resolve the packaged geometry core" >&2; exit 1; }
  log "narwhal-host --preflight"
  timeout 600 wine "$P/app/runtime/windows-x86_64/bin/narwhal-host.exe" --preflight 2>&1 | tr -d '\r'
  log "narwhal-picture-pdf: packaged renderer, Job Object containment, public fixture"
  cp "$ROOT/native/picture_pdf/tests/fixtures/two-pages.pdf" "$RUN/two-pages.pdf"
  timeout 300 wine "$P/app/runtime/windows-x86_64/bin/narwhal-picture-pdf.exe" \
    "Z:${RUN//\//\\}\\two-pages.pdf" "Z:${RUN//\//\\}\\pdf-cache" 2>/dev/null | tr -d '\r' \
    | grep -q '"height":144,.*-ce180d256c4d2ec1b456035f8a13061f31783ec001cbc4591fff261d85198469.png' || {
      echo "error: the packaged PDF Picture renderer does not match the Linux raster" >&2; exit 1; }
  log "brep_writer --version"
  timeout 60 wine "$P/app/narwhal3d/kernel/bin/brep_writer-windows-x86_64.exe" --version | tr -d '\r' \
    | grep -q '^brep_writer ONBREP 1 ' || { echo "error: helper protocol" >&2; exit 1; }
  wineserver -k 2>/dev/null || true
  rm -rf "$RUN"
  log "installer: silent install, launch via the shortcut target, silent uninstall"
  wineserver -w 2>/dev/null || true
  QUALIFY_WINEPREFIX_TEMPLATE=$WORK/wineprefix timeout 1800 \
    "$ROOT/scripts/qualify_windows_installer.sh" "$SETUP" "$WORK/wine-setup" \
    > "$WORK/qualify-setup.log" 2>&1 || {
      tr -d '\r' < "$WORK/qualify-setup.log" | tail -40 >&2
      echo "error: installer qualification failed ($WORK/qualify-setup.log)" >&2; exit 1; }
  tail -1 "$WORK/qualify-setup.log"
  rm -rf "$WORK/wine-setup"
else
  log "wine not found: assembled and verified only, nothing run"
fi
echo "release: $OUT/$NAME.zip"
echo "portable: $OUT/$NAME"
echo "installer: $SETUP"

#!/usr/bin/env bash
# Build and stage the native components a source checkout needs to launch and test, after
# scripts/bootstrap_dev_linux.sh. Development only: release packages use the separately built and
# qualified components. Outputs go to gitignored artifacts/ and tools/ paths and to the user cache.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
RUNTIME="$ROOT/tools/blender-5.2.2-linux-x64"
PYTHON="$RUNTIME/5.2/python/bin/python3.13"
DEV_LOCK="$ROOT/packaging/linux-x86_64-dev.lock.json"
FETCHER="$ROOT/scripts/source_tools.sh"
CACHE="${XDG_CACHE_HOME:-$HOME/.cache}/narwhal3d"
INCLUDE="$ROOT/tools/cpython-3.13-include/python3.13"
CPYTHON_SOURCE="$ROOT/tools/cpython-3.13.13-src"
TOOLCHAIN=1.95.0
PATCHED="$ROOT/tools/blender-patched"
OCCT_SOURCE="$ROOT/vendor/occt-src"
OCCT_REPOSITORY=https://github.com/Open-Cascade-SAS/OCCT.git
# The exact official OCCT revision whose headers match the pinned OCP wheel libraries.
OCCT_REVISION=b8f597c677811d1f9f4d8a97f5ae2825c0353a42
PILLOW_VERSION=12.0.0
TRIPLE=x86_64-unknown-linux-gnu

usage() {
  cat <<'USAGE'
Usage: scripts/setup_dev_native.sh [--blender] [--plan] [--self-check] [-h|--help]

Default (the native host, no Blender): build and stage what ./narwhal3d.sh starts:
  * the pinned OCCT source, the patched OCCT kernel and the Rust geometry core
  * the pinned openNURBS source (rhino3dm 8.35.0) as a PIC static build
  * the converter supervisor (supervised exact Cap / tapered extrusion)
  * the native host, narwhal-host --features exact,dialogs (artifacts/narwhal_host)
  * the welcome window (artifacts/welcome) and the exact-save helper (artifacts/brep-writer)
then run the native host's own startup check (narwhal-host --preflight).
Needs: git, curl, rustup with toolchain 1.95.0, cmake, make, a C and C++ compiler.
--plan prints the native route's commands without running them.

--blender: after scripts/bootstrap_dev_linux.sh, build the Blender host's components:
  * CPython 3.13.13 headers (pinned python.org source, configured locally)
  * the Rust cores (pure, selection, platform, cdr, document, application, UI)
  * the document observer (qualified against the pinned rhino3dm source)
  * the patched application runtime (tools/blender-patched, from the pinned published AppImage)
  * the pinned OCCT source (vendor/occt-src) and the Rust geometry core
  * the automation library, the exact-save helper and a Pillow environment for icon tests
then check that the application's required native startup checks pass.

Needs: python3 (with venv), git, curl, rustup with toolchain 1.95.0 (rustfmt and clippy), cmake,
make, a C and C++ compiler, and about 4 GB of disk. The native gates bound compiler and test
memory with a systemd user scope when one works, else an address-space limit
(spike/memory_bound.py), so a container without a systemd user session works too.
podman or docker is used for the exact-save helper when available.
USAGE
}

SELF_CHECK=0 BLENDER_ROUTE=0 PLAN=0
for arg in "$@"; do
  case "$arg" in
    --self-check) SELF_CHECK=1 ;;
    --blender) BLENDER_ROUTE=1 ;;
    --plan) PLAN=1 ;;
    -h|--help) usage; exit 0 ;;
    *) echo "unknown argument: $arg" >&2; usage >&2; exit 2 ;;
  esac
done

if ((SELF_CHECK)); then
  [[ -f "$DEV_LOCK" && -x "$FETCHER" ]] || { echo "development lock or fetcher is missing" >&2; exit 2; }
  "$FETCHER" fetch-locked --self-check >/dev/null
  for script in source_tools.sh; do
    [[ -f "$ROOT/scripts/$script" ]] || { echo "missing scripts/$script" >&2; exit 2; }
  done
  [[ -f "$ROOT/native/document_observer/tests/Cargo.toml" ]] || {
    echo "missing native/document_observer/tests/Cargo.toml" >&2; exit 2; }
  echo "setup_dev_native.sh self-check: OK"
  exit 0
fi

step() { printf '\n==> %s\n' "$*"; }
need() { command -v "$1" >/dev/null 2>&1 || { echo "error: '$1' is required ($2)" >&2; exit 2; }; }

# The pinned OCCT source (vendor/occt-src), shared by both routes.
occt_source() {
  if [[ ! -d "$OCCT_SOURCE/src" ]] || [[ "$(git -C "$OCCT_SOURCE" rev-parse HEAD 2>/dev/null)" != "$OCCT_REVISION" ]]; then
    step "Pinned OCCT source (vendor/occt-src)"
    [[ -e "$OCCT_SOURCE" && ! -d "$OCCT_SOURCE/.git" ]] && {
      echo "error: $OCCT_SOURCE exists and is not a git checkout; move it away" >&2; exit 2; }
    if [[ ! -d "$OCCT_SOURCE/.git" ]]; then
      git init -q "$OCCT_SOURCE"
      git -C "$OCCT_SOURCE" remote add origin "$OCCT_REPOSITORY"
    fi
    git -C "$OCCT_SOURCE" fetch -q --depth 1 origin "$OCCT_REVISION"
    git -C "$OCCT_SOURCE" -c advice.detachedHead=false checkout -q --force "$OCCT_REVISION"
    [[ "$(git -C "$OCCT_SOURCE" rev-parse HEAD)" == "$OCCT_REVISION" ]] || {
      echo "error: OCCT checkout is not the pinned revision" >&2; exit 1; }
  fi
}

# --plan prints each native-route command instead of running it.
run() {
  if ((PLAN)); then
    printf '%q ' "$@"; printf '\n'
  else
    "$@"
  fi
}

# The native host's features: a build without either must never be staged or packaged.
HOST_FEATURES=exact,dialogs

native_route() {
  local occt_libs="$ROOT/tools/occt-patched/lib"
  local core_dir="$ROOT/native/geometry_core/target/release"
  local work="$CACHE/document-observer"
  local stage="$ROOT/artifacts/narwhal_host/linux-x86_64"
  local supervisor_target="$CACHE/converter-supervisor-target"
  local host_target="$CACHE/narwhal-host-target"
  if ((!PLAN)); then
    [[ "$(uname -s)-$(uname -m)" == "Linux-x86_64" ]] || { echo "error: Linux x86_64 only" >&2; exit 2; }
    need git "fetches the pinned OCCT source"
    need curl "downloads the pinned sources"
    need cargo "install rustup, then: rustup toolchain install $TOOLCHAIN --component rustfmt,clippy"
    need cmake "builds openNURBS"
    need make "builds openNURBS"
    need cc "C compiler"
    need c++ "C++ compiler"
    cargo +"$TOOLCHAIN" --version >/dev/null 2>&1 || {
      echo "error: Rust $TOOLCHAIN is not installed: rustup toolchain install $TOOLCHAIN --component rustfmt,clippy" >&2; exit 2; }
    mkdir -p "$CACHE/artifacts" "$work"
    occt_source
  fi

  step "Patched OCCT kernel and the Rust geometry core"
  run "$ROOT/scripts/build_patched_occt.sh" --source "$OCCT_SOURCE"
  run env NARWHAL_OCCT_SOURCE_DIR="$ROOT/tools/occt-patched/src" NARWHAL_OCCT_LIB_DIR="$occt_libs" \
    LD_LIBRARY_PATH="$occt_libs" \
    cargo +"$TOOLCHAIN" build --release --locked --manifest-path "$ROOT/native/geometry_core/Cargo.toml"
  run ln -sfn "$occt_libs" "$core_dir/occt"

  step "Pinned openNURBS source and its PIC static build ($work)"
  run "$FETCHER" fetch-locked --lock "$DEV_LOCK" --cache-dir "$CACHE/artifacts" rhino3dm-sdist
  if ((PLAN)) || [[ ! -d "$work/rhino3dm-8.35.0" ]]; then
    run tar -xzf "$CACHE/artifacts/rhino3dm-8.35.0.tar.gz" -C "$work"
  fi
  run cmake -S "$work/rhino3dm-8.35.0/src/lib/opennurbs" -B "$work/on-observe-pic" -DCMAKE_BUILD_TYPE=Release \
    -DCMAKE_POSITION_INDEPENDENT_CODE=ON -DCMAKE_CXX_FLAGS_RELEASE=-O2 -DCMAKE_C_FLAGS_RELEASE=-O2 \
    -DCMAKE_POLICY_VERSION_MINIMUM=3.5
  run cmake --build "$work/on-observe-pic" --target opennurbsStatic --parallel 2

  step "Converter supervisor (supervised exact Cap / tapered extrusion)"
  run cargo +"$TOOLCHAIN" build --release --locked --manifest-path "$ROOT/native/converter_supervisor/Cargo.toml" \
    --target-dir "$supervisor_target"

  # geometry_core's build exports the OCCT headers it compiled against (as run_tests.sh uses).
  local occt_include
  occt_include="$(ls -td "$core_dir"/build/narwhal-geometry-core-*/out/occt-include 2>/dev/null | head -1 || true)"
  [[ -n "$occt_include" ]] || occt_include="$core_dir/build/narwhal-geometry-core-*/out/occt-include"
  step "Native host (narwhal-host --features $HOST_FEATURES, staged in artifacts/narwhal_host)"
  # RUNPATH $ORIGIN and $ORIGIN/occt: the staged host finds the geometry core and the patched
  # kernel beside itself, without LD_LIBRARY_PATH.
  run env NARWHAL_OPENNURBS_TREE="$work/rhino3dm-8.35.0" NARWHAL_OPENNURBS_BUILD="$work/on-observe-pic" \
    NARWHAL_GEOMETRY_CORE_DIR="$core_dir" NARWHAL_GEOMETRY_CORE_LIBRARY="$core_dir/libnarwhal_geometry_core.so" \
    NARWHAL_OCCT_INCLUDE_DIR="$occt_include" NARWHAL_OCCT_LIB_DIR="$occt_libs" \
    RUSTFLAGS='-C link-arg=-Wl,-rpath,$ORIGIN -C link-arg=-Wl,-rpath,$ORIGIN/occt' \
    cargo +"$TOOLCHAIN" build --release --locked --manifest-path "$ROOT/native/narwhal_host/Cargo.toml" \
    --features "$HOST_FEATURES" --target-dir "$host_target"
  run mkdir -p "$stage"
  run cp "$host_target/release/narwhal-host" "$supervisor_target/release/narwhal-converter-supervisor" \
    "$core_dir/libnarwhal_geometry_core.so" "$stage/"
  run ln -sfn "$occt_libs" "$stage/occt"

  step "Welcome window (staged in artifacts/welcome)"
  run cargo +"$TOOLCHAIN" build --release --locked --manifest-path "$ROOT/native/welcome/Cargo.toml"
  run mkdir -p "$ROOT/artifacts/welcome/linux-x86_64"
  run cp "$ROOT/native/welcome/target/release/narwhal-welcome" "$ROOT/artifacts/welcome/linux-x86_64/"

  if ((PLAN)) || [[ ! -x "$ROOT/artifacts/brep-writer/linux-x86_64/brep_writer-linux-x86_64" ]]; then
    step "Exact-save helper (artifacts/brep-writer)"
    if command -v podman >/dev/null 2>&1 || command -v docker >/dev/null 2>&1; then
      run "$ROOT/scripts/build_brep_writer_source.sh"
    else
      run "$ROOT/scripts/build_brep_writer_source.sh" --host
    fi
  fi

  step "Required native startup checks (narwhal-host --preflight)"
  run env -u LD_LIBRARY_PATH "$stage/narwhal-host" --preflight
  ((PLAN)) || cat <<DONE

The native host is ready.
  Launch the app:   ./narwhal3d.sh
  Python tooling:   scripts/setup_dev_native.sh --blender (headers, observer, runtime tree for run_tests.sh)
DONE
}

if ((!BLENDER_ROUTE)); then
  native_route
  exit 0
fi
((PLAN)) && { echo "--plan is for the native route" >&2; exit 2; }

[[ "$(uname -s)-$(uname -m)" == "Linux-x86_64" ]] || { echo "error: Linux x86_64 only" >&2; exit 2; }
[[ -x "$PYTHON" ]] || { echo "error: run scripts/bootstrap_dev_linux.sh first (missing $PYTHON)" >&2; exit 2; }
need python3 "runs the locked fetcher"
need git "fetches the pinned OCCT source"
need curl "downloads the pinned openNURBS source for the exact-save helper"
need cargo "install rustup, then: rustup toolchain install $TOOLCHAIN --component rustfmt,clippy"
need cmake "builds openNURBS for the document observer"
need make "builds CPython configuration and openNURBS"
need cc "C compiler"
need c++ "C++ compiler"
cargo +"$TOOLCHAIN" --version >/dev/null 2>&1 || {
  echo "error: Rust $TOOLCHAIN is not installed: rustup toolchain install $TOOLCHAIN --component rustfmt,clippy" >&2; exit 2; }
# Say which memory bound the native gates will use: a systemd user scope, else RLIMIT_AS.
"$PYTHON" -I "$ROOT/spike/memory_bound.py" --max 1024M -- true || {
  echo "error: no memory bound is available for the native gates" >&2; exit 2; }
"$PYTHON" -c 'import sys; sys.exit(sys.version_info[:3] != (3, 13, 13))' || {
  echo "error: the bootstrapped runtime is not CPython 3.13.13; headers would not match" >&2; exit 2; }
mkdir -p "$CACHE/artifacts"

if [[ ! -f "$INCLUDE/Python.h" || ! -f "$INCLUDE/pyconfig.h" ]]; then
  step "CPython 3.13.13 headers"
  "$FETCHER" fetch-locked --lock "$DEV_LOCK" --cache-dir "$CACHE/artifacts" cpython-source \
    --extract "cpython-source=$CPYTHON_SOURCE"
  build="$(mktemp -d)"
  staging="$(mktemp -d "$ROOT/tools/.cpython-include.XXXXXX")"
  trap 'rm -rf "$build" "$staging"' EXIT
  (cd "$build" && "$CPYTHON_SOURCE/configure" --quiet >configure.log 2>&1) || {
    echo "error: CPython configure failed; see $build/configure.log" >&2; trap - EXIT; exit 1; }
  mkdir -p "$staging/python3.13"
  cp -R "$CPYTHON_SOURCE/Include/." "$staging/python3.13/"
  cp "$build/pyconfig.h" "$staging/python3.13/pyconfig.h"
  rm -rf "$ROOT/tools/cpython-3.13-include"
  mv "$staging" "$ROOT/tools/cpython-3.13-include"
  rm -rf "$build"
  trap - EXIT
fi

if [[ ! -x "$PATCHED/blender" ]]; then
  step "Patched application runtime (from the pinned published AppImage)"
  appimage="$("$FETCHER" fetch-locked --lock "$DEV_LOCK" --cache-dir "$CACHE/artifacts" narwhal-appimage-runtime | sed -n 's/^narwhal-appimage-runtime=//p')"
  extract="$(mktemp -d "$ROOT/tools/.patched-runtime.XXXXXX")"
  (cd "$extract" && APPIMAGE_EXTRACT_AND_RUN=1 "$appimage" --appimage-extract >/dev/null)
  [[ -x "$extract/squashfs-root/usr/lib/narwhal3d/tools/blender-patched/blender" ]] || {
    echo "error: the AppImage has no patched runtime" >&2; rm -rf "$extract"; exit 1; }
  mv "$extract/squashfs-root/usr/lib/narwhal3d/tools/blender-patched" "$PATCHED"
  rm -rf "$extract"
  printf '{"source": "%s", "purpose": "development runtime extracted from a published release"}\n' \
    "$(basename "$appimage")" > "$PATCHED/.narwhal3d-dev-origin.json"
fi

occt_source

step "Rust targets"
# The gate cross-checks the pure core and builds the platform core for Windows.
if command -v rustup >/dev/null 2>&1; then
  rustup target add --toolchain "$TOOLCHAIN" x86_64-pc-windows-gnu
fi

step "Rust cores"
cargo +"$TOOLCHAIN" build --release --locked --manifest-path "$ROOT/native/pure_core/Cargo.toml" --target "$TRIPLE"
for crate in selection_core platform_core cdr_core document_core; do
  cargo +"$TOOLCHAIN" build --release --locked --manifest-path "$ROOT/native/$crate/Cargo.toml"
done

step "Rust Library helper"
"$PYTHON" "$ROOT/scripts/build_library_core.py" --stage

step "Selection core (verified and staged in artifacts/selection-core)"
# run_tests.sh runs the selection-core ABI, adapter and pick suites only when this
# artifact exists; without it they were silently skipped on a fresh clone.
"$ROOT/scripts/source_tools.sh" selection-core build

step "Patched OCCT kernel (tools/occt-patched; the one kernel geometry_core uses)"
"$ROOT/scripts/build_patched_occt.sh" --source "$OCCT_SOURCE"
OCCT_LIBS="$ROOT/tools/occt-patched/lib"
NARWHAL_OCCT_SOURCE_DIR="$ROOT/tools/occt-patched/src" NARWHAL_OCCT_LIB_DIR="$OCCT_LIBS" LD_LIBRARY_PATH="$OCCT_LIBS" \
  cargo +"$TOOLCHAIN" build --release --locked --manifest-path "$ROOT/native/geometry_core/Cargo.toml"
# RUNPATH $ORIGIN/occt: the library finds the patched kernel wherever it is loaded from.
ln -sfn "$OCCT_LIBS" "$ROOT/native/geometry_core/target/release/occt"

step "PDF Picture rasterizer (staged in runtime/linux-x86_64/bin)"
cargo +"$TOOLCHAIN" build --release --locked --manifest-path "$ROOT/native/picture_pdf/Cargo.toml"
mkdir -p "$ROOT/runtime/linux-x86_64/bin"
cp "$ROOT/native/picture_pdf/target/release/narwhal-picture-pdf" "$ROOT/runtime/linux-x86_64/bin/"

step "Picture tracer (staged in artifacts/picture-trace)"
cargo +"$TOOLCHAIN" build --release --locked --manifest-path "$ROOT/native/picture_trace/Cargo.toml"
mkdir -p "$ROOT/artifacts/picture-trace/linux-x86_64"
cp "$ROOT/native/picture_trace/target/release/narwhal-picture-trace" "$ROOT/artifacts/picture-trace/linux-x86_64/"

step "Welcome window (staged in artifacts/welcome)"
cargo +"$TOOLCHAIN" build --release --locked --manifest-path "$ROOT/native/welcome/Cargo.toml"
mkdir -p "$ROOT/artifacts/welcome/linux-x86_64"
cp "$ROOT/native/welcome/target/release/narwhal-welcome" "$ROOT/artifacts/welcome/linux-x86_64/"

step "Automation library and server (staged in artifacts/automation)"
cargo +"$TOOLCHAIN" build --release --locked --manifest-path "$ROOT/native/automation_core/Cargo.toml"
mkdir -p "$ROOT/artifacts/automation/linux-x86_64"
cp "$ROOT/native/automation_core/target/release/libnarwhal_automation.so" \
   "$ROOT/native/automation_core/target/release/narwhal-automation" "$ROOT/artifacts/automation/linux-x86_64/"

step "Application core (qualified and staged in artifacts/application-core)"
"$ROOT/scripts/source_tools.sh" app-gate --stage-dev --target-dir "$CACHE/application-core-target"

step "UI core (qualified and staged in artifacts/ui-core)"
"$ROOT/scripts/source_tools.sh" ui-gate --target-dir "$CACHE/ui-core-target"
mkdir -p "$ROOT/artifacts/ui-core/linux-x86_64"
cp "$CACHE/ui-core-target/release/libnarwhal_ui_core.so" "$ROOT/artifacts/ui-core/linux-x86_64/"
cp "$CACHE/ui-core-target/release/ui-core-source.json" "$ROOT/artifacts/ui-core/linux-x86_64/" 2>/dev/null || true

step "Document observer (qualified and staged in artifacts/document-observer)"
"$FETCHER" fetch-locked --lock "$DEV_LOCK" --cache-dir "$CACHE/artifacts" rhino3dm-sdist >/dev/null
mkdir -p "$CACHE/document-observer"
cp -n "$CACHE/artifacts/rhino3dm-8.35.0.tar.gz" "$CACHE/document-observer/" 2>/dev/null || true
cargo +"$TOOLCHAIN" build --locked --offline --manifest-path "$ROOT/native/document_observer/tests/Cargo.toml" \
  --target-dir "$CACHE/document-observer-tools" --bin observer-gate --bin observer-qualify
"$CACHE/document-observer-tools/debug/observer-gate" --root "$ROOT" --python "$PYTHON" --python-include "$INCLUDE" \
  --work-dir "$CACHE/document-observer" --stage-dev

if [[ ! -x "$ROOT/artifacts/brep-writer/linux-x86_64/brep_writer-linux-x86_64" ]]; then
  step "Exact-save helper (artifacts/brep-writer)"
  if command -v podman >/dev/null 2>&1 || command -v docker >/dev/null 2>&1; then
    "$ROOT/scripts/build_brep_writer_source.sh"
  else
    "$ROOT/scripts/build_brep_writer_source.sh" --host
  fi
fi

if [[ ! -x "$CACHE/icon-test-venv/bin/python" ]]; then
  step "Pillow $PILLOW_VERSION environment for icon tests ($CACHE/icon-test-venv)"
  python3 -m venv "$CACHE/icon-test-venv"
  "$CACHE/icon-test-venv/bin/python" -m pip --disable-pip-version-check install -q "pillow==$PILLOW_VERSION"
fi

step "Required native startup checks"
NARWHAL_PURE_CORE="$ROOT/native/pure_core/target/$TRIPLE/release/libnarwhal_pure_core.so" \
NARWHAL_SELECTION_CORE="$ROOT/native/selection_core/target/release/libnarwhal_selection_core.so" \
NARWHAL_PLATFORM_CORE="$ROOT/native/platform_core/target/release/libnarwhal_platform_core.so" \
LD_LIBRARY_PATH="$OCCT_LIBS" \
  "$PATCHED/5.2/python/bin/python3.13" -I -B "$ROOT/launch/check_native.py"

cat <<DONE

Native development components are ready.
  Launch the app:   ./narwhal3d.sh
  Run the tests:    ./run_tests.sh
  Contributor guide: docs/contributing-with-ai.md
DONE

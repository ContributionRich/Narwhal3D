#!/usr/bin/env bash
# Reproducible build of rhino3dm 8.35.0 (cp313, Linux x86_64) from the hash-pinned sdist,
# optionally with the Narwhal document-snapshot patch.
#
#   rhino3dm_patches/build_rhino3dm.sh [--stock] [--patch FILE] [--out DIR] [--jobs N] [--keep-build]
#   rhino3dm_patches/build_rhino3dm.sh --rebuild --out DIR    # incremental, in a kept tree (mutate.sh)
#
# MEASURED (the PyPI wheel rhino3dm-8.35.0-cp313-...manylinux_2_28_x86_64): built by
# GCC 14.2.1 20250110 (Red Hat 14.2.1-11) in a manylinux_2_28 container from a checkout at
# /__w/rhino3dm/rhino3dm (embedded __FILE__ strings), as setup.py's DEBUG configuration:
# CMake Debug (`-g`, i.e. -O0, no NDEBUG, no LTO) followed by setup.py's Linux-debug
# `strip --strip-unneeded` (MEASURED: ~100k `mov %rdi,-N(%rbp)` spills in .text, a 13 MB text
# segment, .comment kept; a Release build is 9.5 MB with -O3 -flto and differs). We reproduce
# exactly that: the pinned manylinux_2_28 image (the same one scripts/build_linux_native.py
# pins, gcc-toolset-14 = 14.2.1-11), the same mount path, the same cmake arguments setup.py
# passes (cfg=Debug, CXXFLAGS=-DVERSION_INFO="8.35.0"), its build_temp directory and strip. setup.py's separate draco_static pre-build is skipped: on Linux
# the module links the draco_static target of add_subdirectory(lib/draco), never that build.
#
# Output (outside the project): $OUT/site/rhino3dm/{__init__.py,__init__.pyi,py.typed,_rhino3dm*.so}
# and $OUT/build.json (sdist/patch/image/compiler/flags/output hashes). Nothing is staged
# into tools/; staging is a separate qualified step (README.md).
set -euo pipefail
# The compiler runs in the pinned container; host preloads (a gate libm shim) would break podman.
unset LD_PRELOAD
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$HERE/.." && pwd)"
SDIST_SHA256=8315ec0c177ad4c69e8cc4e6d331c584110e8e8cc9bad294f121f18b4b7ec81a
IMAGE="quay.io/pypa/manylinux_2_28_x86_64@sha256:1e7b8460ad8fb3fb0fbe1cd818845159ac896b4fd17452d56e892c291f3b97a8"
SDIST="${NARWHAL_RHINO3DM_SDIST:-/var/tmp/nw-document-observer/rhino3dm-8.35.0.tar.gz}"
PATCH="$HERE/document_snapshot.patch"
STOCK=0
OUT=""
JOBS="${RHINO3DM_JOBS:-6}"
KEEP=0
REBUILD=0
while [[ $# -gt 0 ]]; do
    case "$1" in
        --stock) STOCK=1; shift ;;
        --patch) PATCH="$2"; shift 2 ;;
        --out) OUT="$2"; shift 2 ;;
        --jobs) JOBS="$2"; shift 2 ;;
        --keep-build) KEEP=1; shift ;;
        --rebuild) REBUILD=1; KEEP=1; shift ;;
        *) echo "unknown option: $1" >&2; exit 2 ;;
    esac
done
[[ "$(uname -s)-$(uname -m)" == "Linux-x86_64" ]] || { echo "this recipe builds the Linux x86_64 module only" >&2; exit 1; }
if [[ -z "$OUT" ]]; then
    if (( STOCK )); then OUT=/var/tmp/nw-rhino3dm/stock; else OUT=/var/tmp/nw-rhino3dm/patched; fi
fi
case "$(realpath -m "$OUT")/" in "$ROOT"/*) echo "build output must be outside the project: $OUT" >&2; exit 1 ;; esac
[[ -f "$SDIST" ]] || { echo "rhino3dm sdist missing: $SDIST" >&2; exit 1; }
[[ "$(sha256sum "$SDIST" | cut -d' ' -f1)" == "$SDIST_SHA256" ]] || { echo "rhino3dm sdist hash mismatch" >&2; exit 1; }
if (( ! STOCK )); then [[ -f "$PATCH" ]] || { echo "patch missing: $PATCH" >&2; exit 1; }; fi
command -v podman >/dev/null || { echo "podman is required" >&2; exit 1; }
podman image exists "$IMAGE" || { echo "pinned manylinux image missing: $IMAGE" >&2; exit 1; }

if (( REBUILD )); then
    [[ -d "$OUT/tree/src" ]] || { echo "--rebuild needs a tree kept by --keep-build: $OUT/tree" >&2; exit 1; }
    [[ -f "$OUT/source-provenance.json" ]] || { echo "legacy rebuild lacks unambiguous source provenance; use a fresh output directory" >&2; exit 1; }
else
    rm -rf "$OUT"
    mkdir -p "$OUT/tree" "$OUT/site/rhino3dm"
    tar -xzf "$SDIST" -C "$OUT/tree" --strip-components=1
    if (( ! STOCK )); then patch -d "$OUT/tree" -p1 --forward --batch < "$PATCH" > "$OUT/patch.log"; fi
fi

# Keep the patch input distinct from effective (possibly mutated) source content.
PROVENANCE_RECORD="$OUT/source-provenance.pending.json"
if (( REBUILD )); then cp "$OUT/source-provenance.json" "$PROVENANCE_RECORD"; fi
PROVENANCE_MODE=capture
(( ! REBUILD )) || PROVENANCE_MODE=rebuild
PROVENANCE_PATCH="$PATCH"
(( ! STOCK )) || PROVENANCE_PATCH=-
cargo run --offline --quiet --manifest-path "$ROOT/native/source_tools/Cargo.toml" \
    --target-dir "$ROOT/artifacts/snapshot-provenance-target" --bin snapshot-provenance -- \
    "$PROVENANCE_MODE" "$PROVENANCE_PATCH" "$OUT/tree" "$PROVENANCE_RECORD"

BUILD_TEMP=build/temp.linux-x86_64-cpython-313
podman run --rm --network=none --userns=keep-id --tmpfs /opt/_internal/cpython-3.13.15:rw,exec,mode=1777 --memory=12g --memory-swap=12g \
    -v "$OUT/tree:/__w/rhino3dm/rhino3dm:Z" -w /__w/rhino3dm/rhino3dm \
    -e JOBS="$JOBS" -e BUILD_TEMP="$BUILD_TEMP" "$IMAGE" bash -ec '
        # MEASURED: the wheel embeds /opt/_internal/cpython-3.13.15/include paths (setup.py
        # passes the RESOLVED interpreter). The pinned image carries 3.13.16; present it under
        # the prefix name of the wheel so the embedded header paths, and so the layout, match.
        cp -a /opt/_internal/cpython-3.13.16/* /opt/_internal/cpython-3.13.15/
        PY=/opt/_internal/cpython-3.13.15/bin/python3.13
        # MEASURED: the only remaining loaded-byte difference was __DATE__ in openNURBS
        # ("compiled on Sep 15 2026"), which every Write puts in the 3dm start section.
        # GCC takes __DATE__ from SOURCE_DATE_EPOCH: pin it to that day (UTC noon).
        export SOURCE_DATE_EPOCH=1789473600
        export CXXFLAGS=" -DVERSION_INFO=\\\"8.35.0\\\""
        mkdir -p "$BUILD_TEMP"
        cd "$BUILD_TEMP"
        cmake -DPYBIND11_FINDPYTHON=ON -DPython_EXECUTABLE:FILEPATH=$PY -DPYTHON_EXECUTABLE:FILEPATH=$PY \
              -DCMAKE_VERBOSE_MAKEFILE:BOOL=ON -DCMAKE_BUILD_TYPE=Debug /__w/rhino3dm/rhino3dm/src > cmake.log
        nice -n 19 cmake --build . --config Debug -- -j"$JOBS" > build.log 2>&1 || { tail -40 build.log; exit 1; }
        strip --strip-unneeded _rhino3dm.cpython-313-x86_64-linux-gnu.so
        strip --version | head -1 > strip.txt
        gcc --version | head -1 > compiler.txt
        grep -m1 -oE "c\+\+ .* -c /__w/rhino3dm/rhino3dm/src/bindings/bnd_extensions.cpp" build.log | sed -E "s/ -o [^ ]+//" > flags.txt || true
    '
# Refuse changes between capture and completion, before publishing provenance.
cargo run --offline --quiet --manifest-path "$ROOT/native/source_tools/Cargo.toml" \
    --target-dir "$ROOT/artifacts/snapshot-provenance-target" --bin snapshot-provenance -- \
    verify "$PROVENANCE_PATCH" "$OUT/tree" "$PROVENANCE_RECORD"
mv "$PROVENANCE_RECORD" "$OUT/source-provenance.json"
SO="$OUT/tree/$BUILD_TEMP/_rhino3dm.cpython-313-x86_64-linux-gnu.so"
[[ -f "$SO" ]] || { echo "build produced no module" >&2; exit 1; }
cp "$SO" "$OUT/site/rhino3dm/"
cp "$OUT/tree/src/rhino3dm/__init__.py" "$OUT/tree/src/rhino3dm/__init__.pyi" "$OUT/tree/src/rhino3dm/py.typed" "$OUT/site/rhino3dm/"
cp "$OUT/tree/$BUILD_TEMP/compiler.txt" "$OUT/tree/$BUILD_TEMP/flags.txt" "$OUT/tree/$BUILD_TEMP/strip.txt" "$OUT/"
gzip -c "$OUT/tree/$BUILD_TEMP/build.log" > "$OUT/build.log.gz"
PATCH_SHA=""
(( STOCK )) || PATCH_SHA="$(sha256sum "$PATCH" | cut -d' ' -f1)"
SO_SHA="$(sha256sum "$OUT/site/rhino3dm/_rhino3dm.cpython-313-x86_64-linux-gnu.so" | cut -d' ' -f1)"
cat > "$OUT/build.json" <<JSON
{"format": "narwhal-rhino3dm-build-2", "sdist_sha256": "$SDIST_SHA256", "patch_sha256": "$PATCH_SHA",
 "source_provenance": $(cat "$OUT/source-provenance.json"),
 "image": "$IMAGE", "compiler": "$(cat "$OUT/compiler.txt")", "cmake_build_type": "Debug", "strip": "$(cat "$OUT/strip.txt")",
 "module_sha256": "$SO_SHA"}
JSON
# A reproducible wheel (fixed mtimes and order) carrying the upstream METADATA unchanged, so the
# release/dev install flows (pip install --no-index <locked wheel>) stay as they are and the
# artifact is pinned by its own SHA-256. Tagged linux_x86_64: a local build, not PyPI's.
WHEEL_NAME=rhino3dm-8.35.0-cp313-cp313-linux_x86_64.whl
STAGE="$OUT/wheel-stage"; rm -rf "$STAGE"; mkdir -p "$STAGE/rhino3dm-8.35.0.dist-info/licenses"
mkdir -p "$STAGE/rhino3dm"; cp "$OUT/site/rhino3dm/"* "$STAGE/rhino3dm/"
DI="$STAGE/rhino3dm-8.35.0.dist-info"
tar -xzOf "$SDIST" rhino3dm-8.35.0/PKG-INFO > "$DI/METADATA"
tar -xzOf "$SDIST" rhino3dm-8.35.0/LICENSE > "$DI/licenses/LICENSE"
printf 'rhino3dm\n' > "$DI/top_level.txt"
printf 'Wheel-Version: 1.0\nGenerator: narwhal3d rhino3dm_patches/build_rhino3dm.sh\nRoot-Is-Purelib: false\nTag: cp313-cp313-linux_x86_64\n' > "$DI/WHEEL"
( cd "$STAGE" && find . -type f ! -name RECORD | sed 's#^\./##' | LC_ALL=C sort | while read -r f; do
      printf '%s,sha256=%s,%s\n' "$f" "$(openssl dgst -sha256 -binary "$f" | base64 -w0 | tr '+/' '-_' | tr -d '=')" "$(stat -c %s "$f")"
  done > rhino3dm-8.35.0.dist-info/RECORD
  printf 'rhino3dm-8.35.0.dist-info/RECORD,,\n' >> rhino3dm-8.35.0.dist-info/RECORD
  find . -exec touch -h -d @1789473600 {} +
  rm -f "$OUT/$WHEEL_NAME"
  find . -type f | sed 's#^\./##' | LC_ALL=C sort | TZ=UTC zip -X -q -D "$OUT/$WHEEL_NAME" -@ )
rm -rf "$STAGE"
WHEEL_SHA="$(sha256sum "$OUT/$WHEEL_NAME" | cut -d' ' -f1)"
sed -i "s#\"module_sha256\": \"$SO_SHA\"#\"module_sha256\": \"$SO_SHA\", \"wheel\": \"$WHEEL_NAME\", \"wheel_sha256\": \"$WHEEL_SHA\"#" "$OUT/build.json"
(( KEEP )) || rm -rf "$OUT/tree"
echo "RHINO3DM_WHEEL $OUT/$WHEEL_NAME $WHEEL_SHA"
echo "RHINO3DM_MODULE $OUT/site/rhino3dm $SO_SHA"

#!/usr/bin/env bash
# Build _narwhal_document_mirror (Linux x86_64 development only): the Rust policy
# staticlib (src/lib.rs) linked into a CPython 3.13 extension compiled against the SAME
# pinned inputs as the document observer/adapter (hash-verified rhino3dm 8.35.0 sdist
# tree, its pybind11/openNURBS headers and the observer's PIC openNURBS archives).
#
#   native/document_mirror/build.sh [--source FILE] [--crate DIR] [--out DIR] [--rust-target DIR]
#
# --source / --crate build mutated COPIES (mutate.sh); production files are never edited.
# Output defaults to $NARWHAL_MIRROR_WORK/build (default /var/tmp/nw-document-mirror),
# never inside the project. NARWHAL_OBSERVER_WORK (default /var/tmp/nw-document-observer)
# must hold the sdist + on-observe-pic made by the Rust observer-gate binary.
# NARWHAL_PYTHON_INCLUDE overrides the CPython 3.13 header directory.
set -euo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$HERE/../.." && pwd)"
SDIST_SHA256=8315ec0c177ad4c69e8cc4e6d331c584110e8e8cc9bad294f121f18b4b7ec81a
WORK="${NARWHAL_OBSERVER_WORK:-/var/tmp/nw-document-observer}"
MWORK="${NARWHAL_MIRROR_WORK:-/var/tmp/nw-document-mirror}"
SOURCE="$HERE/mirror.cpp"
CRATE="$HERE"
OUT=""
TARGET=""
while [[ $# -gt 0 ]]; do
    case "$1" in
        --source) SOURCE="$2"; shift 2 ;;
        --crate) CRATE="$2"; shift 2 ;;
        --out) OUT="$2"; shift 2 ;;
        --rust-target) TARGET="$2"; shift 2 ;;
        *) echo "unknown option: $1" >&2; exit 2 ;;
    esac
done
OUT="${OUT:-$MWORK/build}"
[[ "$(uname -s)-$(uname -m)" == "Linux-x86_64" ]] || { echo "document mirror is Linux x86_64 development only" >&2; exit 1; }
TARGET="${TARGET:-$OUT/rust-target}"
for dir in "$OUT" "$MWORK" "$TARGET"; do
    case "$(realpath -m "$dir")/" in "$ROOT"/*) echo "build output must be outside the project: $dir" >&2; exit 1 ;; esac
done

PYINC="${NARWHAL_PYTHON_INCLUDE:-$ROOT/tools/cpython-3.13-include/python3.13}"
[[ -f "$PYINC/Python.h" ]] || { echo "CPython 3.13 headers not found; set NARWHAL_PYTHON_INCLUDE" >&2; exit 1; }
ARCHIVE="$WORK/rhino3dm-8.35.0.tar.gz"
TREE="$WORK/rhino3dm-8.35.0"
PIC="$WORK/on-observe-pic"
[[ -f "$ARCHIVE" && -d "$TREE" && -f "$PIC/libopennurbsStatic.a" ]] || {
    echo "pinned rhino3dm sdist/PIC openNURBS missing under $WORK; run observer-gate first" >&2; exit 1; }
[[ "$(sha256sum "$ARCHIVE" | cut -d' ' -f1)" == "$SDIST_SHA256" ]] || { echo "rhino3dm sdist hash mismatch" >&2; exit 1; }
mismatch="$(tar -xzf "$ARCHIVE" --to-command='
    case "$TAR_FILENAME" in
        rhino3dm-8.35.0/src/bindings/*|rhino3dm-8.35.0/src/lib/opennurbs/*|rhino3dm-8.35.0/src/lib/pybind11/*)
            want=$(sha256sum | cut -d" " -f1)
            have=$(sha256sum "'"$WORK"'/$TAR_FILENAME" 2>/dev/null | cut -d" " -f1)
            [ "$want" = "$have" ] || echo "$TAR_FILENAME" ;;
        *) cat >/dev/null ;;
    esac' rhino3dm-8.35.0/src/bindings rhino3dm-8.35.0/src/lib/opennurbs rhino3dm-8.35.0/src/lib/pybind11 2>&1 | head -5)"
[[ -z "$mismatch" ]] || { echo "upstream source mismatch: $mismatch" >&2; exit 1; }
ARCHIVES=("$PIC/libopennurbsStatic.a" "$PIC/android_uuid/libandroid_uuid.a"
          "$PIC/freetype263/libopennurbs_public_freetype.a" "$PIC/zlib/libzlib.a")
for item in "${ARCHIVES[@]}"; do [[ -f "$item" ]] || { echo "missing $item" >&2; exit 1; }; done

mkdir -p "$OUT" "$MWORK"
CARGO_TARGET_DIR="$TARGET" nice -n 19 cargo build --offline --release --quiet -j "${CARGO_BUILD_JOBS:-2}" \
    --manifest-path "$CRATE/Cargo.toml" > "$OUT/cargo.log" 2>&1 || { cat "$OUT/cargo.log" >&2; exit 1; }
POLICY="$TARGET/release/libnarwhal_document_mirror.a"
LIBRARY="$OUT/_narwhal_document_mirror.so"
# The bound: a 1 GiB/no-swap systemd scope where a user manager exists, else an
# address-space rlimit (containers and sessions without one).
if systemd-run --user --scope --quiet -p MemoryMax=1024M -p MemorySwapMax=0 true >/dev/null 2>&1; then
  BOUND=(systemd-run --user --scope --quiet -p MemoryMax=1024M -p MemorySwapMax=0)
else
  BOUND=(bash -c 'ulimit -v 2097152; exec "$@"' bound)
FACADE_DIR="$(dirname "$SOURCE")"
FACADE_SRC="$FACADE_DIR/owned_mirror_facade.cpp"
[[ -f "$FACADE_SRC" ]] || FACADE_SRC="$HERE/owned_mirror_facade.cpp"
EXTRA_SOURCES=()
if [[ "$(realpath -m "$SOURCE")" != "$(realpath -m "$FACADE_SRC")" ]]; then
    EXTRA_SOURCES+=("$FACADE_SRC")
fi
# One bounded compiler job under a private lock, 1 GiB/no-swap scope and a timeout.
flock -w 300 "$MWORK/compile.lock" \
    "${BOUND[@]}" \
    timeout --kill-after=5s 300s nice -n 19 \
    g++ -std=c++17 -O2 -fPIC -shared -fvisibility=hidden -Wall -Wextra -Wno-unused-parameter \
        -Wl,--exclude-libs,ALL \
        -I"$FACADE_DIR" -I"$HERE" -I"$TREE/src/lib/opennurbs" \
        -I"$PYINC" -I"$TREE/src/bindings" -I"$TREE/src/lib/pybind11/include" \
        "$SOURCE" "${EXTRA_SOURCES[@]}" -Wl,--start-group "${ARCHIVES[@]}" "$POLICY" -Wl,--end-group -lpthread -ldl -lm \
        -o "$LIBRARY.tmp" 2> "$OUT/build.log" || { cat "$OUT/build.log" >&2; exit 1; }
mv "$LIBRARY.tmp" "$LIBRARY"
grep -E "(mirror|owned_mirror_facade)\.cpp.*(warning|error)" "$OUT/build.log" >&2 || true
echo "MIRROR_LIBRARY $LIBRARY $(sha256sum "$LIBRARY" | cut -d' ' -f1)"

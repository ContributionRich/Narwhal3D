#!/usr/bin/env bash
# Build _narwhal_document_adapter (Linux x86_64 only) against the SAME pinned inputs as
# the document observer: the hash-verified rhino3dm 8.35.0 sdist tree, its pybind11 and
# openNURBS headers, the observer's PIC openNURBS archives and CPython 3.13 headers.
#
#   native/document_adapter/build.sh [--fault after_insert|at_publish|compensation]
#                                    [--source FILE] [--out DIR]
#
# Output defaults to /var/tmp/nw-document-adapter/build[-<fault>]/ -- never inside the
# project. --fault builds are qualification-only and must never be staged. --source
# compiles a different copy of adapter.cpp (used for mutation testing; the production
# file is never edited).
#
# Environment: NARWHAL_OBSERVER_WORK (default /var/tmp/nw-document-observer) holds the
# sdist and on-observe-pic build made by the Rust observer-gate binary;
# NARWHAL_PYTHON_INCLUDE overrides the CPython 3.13 header directory.
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$HERE/../.." && pwd)"
SDIST_SHA256=8315ec0c177ad4c69e8cc4e6d331c584110e8e8cc9bad294f121f18b4b7ec81a
WORK="${NARWHAL_OBSERVER_WORK:-/var/tmp/nw-document-observer}"
SOURCE="$HERE/adapter.cpp"
FAULT=""
OUT=""
while [[ $# -gt 0 ]]; do
    case "$1" in
        --fault) FAULT="$2"; shift 2 ;;
        --source) SOURCE="$2"; shift 2 ;;
        --out) OUT="$2"; shift 2 ;;
        *) echo "unknown option: $1" >&2; exit 2 ;;
    esac
done
case "$FAULT" in
    "") DEFINE=(); SUFFIX="" ;;
    after_insert) DEFINE=(-DADAPTER_FAULT=1); SUFFIX="-after_insert" ;;
    at_publish) DEFINE=(-DADAPTER_FAULT=2); SUFFIX="-at_publish" ;;
    compensation) DEFINE=(-DADAPTER_FAULT=3); SUFFIX="-compensation" ;;
    *) echo "unknown fault: $FAULT" >&2; exit 2 ;;
esac
OUT="${OUT:-/var/tmp/nw-document-adapter/build$SUFFIX}"

[[ "$(uname -s)-$(uname -m)" == "Linux-x86_64" ]] || { echo "document adapter is qualified on Linux x86_64 only" >&2; exit 1; }
case "$(realpath -m "$OUT")/" in
    "$ROOT"/*) echo "build output must be outside the project: $OUT" >&2; exit 1 ;;
esac

PYINC="${NARWHAL_PYTHON_INCLUDE:-$ROOT/tools/cpython-3.13-include/python3.13}"
[[ -f "$PYINC/Python.h" ]] || PYINC="$ROOT/tools/blender-src/lib/linux_x64/python/include/python3.13"
[[ -f "$PYINC/Python.h" ]] || { echo "CPython 3.13 headers not found; set NARWHAL_PYTHON_INCLUDE" >&2; exit 1; }

ARCHIVE="$WORK/rhino3dm-8.35.0.tar.gz"
TREE="$WORK/rhino3dm-8.35.0"
PIC="$WORK/on-observe-pic"
[[ -f "$ARCHIVE" && -d "$TREE" && -f "$PIC/libopennurbsStatic.a" ]] || {
    echo "pinned rhino3dm sdist/PIC openNURBS missing under $WORK; run observer-gate first" >&2; exit 1; }
[[ "$(sha256sum "$ARCHIVE" | cut -d' ' -f1)" == "$SDIST_SHA256" ]] || { echo "rhino3dm sdist hash mismatch" >&2; exit 1; }
# Every upstream header we include must match the pinned sdist byte-for-byte.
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

mkdir -p "$OUT"
LIBRARY="$OUT/_narwhal_document_adapter.so"
# One bounded compiler job: a PRIVATE lock (never the shared heavy-build/GUI locks,
# so concurrent project gates are never blocked), 1 GiB/no-swap scope, timeout.
# The bound: a 1 GiB/no-swap systemd scope where a user manager exists, else an
# address-space rlimit (containers and sessions without one).
if systemd-run --user --scope --quiet -p MemoryMax=1024M -p MemorySwapMax=0 true >/dev/null 2>&1; then
  BOUND=(systemd-run --user --scope --quiet -p MemoryMax=1024M -p MemorySwapMax=0)
else
  BOUND=(bash -c 'ulimit -v 2097152; exec "$@"' bound)
fi
mkdir -p /var/tmp/nw-document-adapter
flock -w 300 /var/tmp/nw-document-adapter/compile.lock \
    "${BOUND[@]}" \
    timeout --kill-after=5s 240s \
    g++ -std=c++17 -O2 -fPIC -shared -fvisibility=hidden -Wall -Wextra -Wno-unused-parameter \
        -Wl,--exclude-libs,ALL "${DEFINE[@]}" \
        -I"$PYINC" -I"$TREE/src/bindings" -I"$TREE/src/lib/pybind11/include" \
        -I"$ROOT/native/command_core/include" \
        "$SOURCE" -Wl,--start-group "${ARCHIVES[@]}" -Wl,--end-group -lpthread -ldl \
        -o "$LIBRARY.tmp" 2> "$OUT/build.log" || { cat "$OUT/build.log" >&2; exit 1; }
mv "$LIBRARY.tmp" "$LIBRARY"
grep -E "adapter\.cpp.*(warning|error)" "$OUT/build.log" >&2 || true
echo "ADAPTER_LIBRARY $LIBRARY $(sha256sum "$LIBRARY" | cut -d' ' -f1) fault=${FAULT:-none}"

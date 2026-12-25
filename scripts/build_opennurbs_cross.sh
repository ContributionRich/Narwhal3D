#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Builds the pinned openNURBS (rhino3dm 8.35.0 sdist, hash-checked) as a static library for
# one target, so the native host's reader glue (native/narwhal_host/cpp/doc3dm.cpp and
# native/host_document/cpp/hostdoc.cpp) can link it:
#
#   scripts/build_opennurbs_cross.sh TARGET RHINO3DM_8_35_SDIST WORK_DIR
#
# TARGET: x86_64-unknown-linux-gnu | x86_64-pc-windows-gnu (MinGW-w64) | aarch64-apple-darwin | x86_64-apple-darwin
# (osxcross: set CXX, CC, AR to the osxcross tools and SDKROOT to the SDK on the build host;
# the SDK is never copied). Offline only: nothing is downloaded. The caller supplies the
# resource limits. Prints the two variables the cargo builds need:
#   NARWHAL_OPENNURBS_TREE=...  NARWHAL_OPENNURBS_BUILD=...
set -euo pipefail
if [[ $# != 3 ]]; then
    echo 'usage: build_opennurbs_cross.sh TARGET RHINO3DM_8_35_SDIST WORK_DIR' >&2
    exit 2
fi
target=$1
sdist=$(realpath "$2")
mkdir -p "$3"
work=$(realpath "$3")
root=$(realpath "$(dirname "$0")/..")
expected=8315ec0c177ad4c69e8cc4e6d331c584110e8e8cc9bad294f121f18b4b7ec81a
printf '%s  %s\n' "$expected" "$sdist" | sha256sum -c --quiet -
# Always a fresh extraction: a shared or earlier-patched tree cannot change the inputs.
tree=$work/src-$target/rhino3dm-8.35.0
rm -rf "$work/src-$target"
mkdir -p "$work/src-$target"
tar -xzf "$sdist" -C "$work/src-$target"
args=(-DCMAKE_BUILD_TYPE=Release -DCMAKE_POSITION_INDEPENDENT_CODE=ON -DCMAKE_DISABLE_PRECOMPILE_HEADERS=ON)
case "$target" in
    x86_64-unknown-linux-gnu)
        args+=(-DCMAKE_CXX_COMPILER="${CXX:-c++}" -DCMAKE_C_COMPILER="${CC:-cc}")
        ;;
    x86_64-pc-windows-gnu)
        # openNURBS 8.35 only knows MSVC on Windows; the patch selects the Win32 paths for
        # MinGW too (Win32 file/UUID/locale APIs, lower-case SDK header names).
        patch -s -d "$tree/src/lib/opennurbs" -p1 < "$root/native/narwhal_host/cpp/opennurbs-mingw.patch"
        # UCRT: openNURBS needs the locale-aware _vsscanf_s_l family, absent from MSVCRT.
        flags="-Wa,-mbig-obj -UWIN32 -DUNICODE -D_UNICODE -mcrtdll=ucrt"
        args+=(-DCMAKE_SYSTEM_NAME=Windows
               -DCMAKE_C_COMPILER="${CC:-x86_64-w64-mingw32-gcc}"
               -DCMAKE_CXX_COMPILER="${CXX:-x86_64-w64-mingw32-g++}"
               -DCMAKE_AR="$(command -v "${AR:-x86_64-w64-mingw32-ar}")"
               -DCMAKE_RC_COMPILER="${RC:-x86_64-w64-mingw32-windres}"
               "-DCMAKE_C_FLAGS=-mcrtdll=ucrt" "-DCMAKE_CXX_FLAGS=$flags")
        ;;
    aarch64-apple-darwin|x86_64-apple-darwin)
        arch=${target%%-*}; [[ $arch == aarch64 ]] && arch=arm64
        : "${CXX:?set CXX to the osxcross clang++}"
        : "${CC:?set CC to the osxcross clang}"
        : "${AR:?set AR to the osxcross ar}"
        : "${SDKROOT:?set SDKROOT on the build host; the SDK is never copied}"
        args+=(-DCMAKE_SYSTEM_NAME=Darwin -DCMAKE_SYSTEM_PROCESSOR="$arch"
               -DCMAKE_OSX_ARCHITECTURES="$arch" -DCMAKE_OSX_DEPLOYMENT_TARGET="${MACOSX_DEPLOYMENT_TARGET:-11.3}"
               -DCMAKE_OSX_SYSROOT="$SDKROOT" -DCMAKE_C_COMPILER="$CC"
               -DCMAKE_CXX_COMPILER="$CXX" -DCMAKE_AR="$(command -v "$AR")"
               -DCMAKE_RANLIB="$(command -v "${RANLIB:-${AR%ar}ranlib}")")
        ;;
    *) echo "unsupported reader target: $target" >&2; exit 2 ;;
esac
build=$work/build-$target
rm -rf "$build"
cmake -S "$tree/src/lib/opennurbs" -B "$build" "${args[@]}" >/dev/null
cmake --build "$build" --target opennurbsStatic --parallel "${CARGO_BUILD_JOBS:-2}" >/dev/null
test -f "$build/libopennurbsStatic.a"
printf 'NARWHAL_OPENNURBS_TREE=%s\nNARWHAL_OPENNURBS_BUILD=%s\n' "$tree" "$build"

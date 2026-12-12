#!/usr/bin/env bash
# Build the publishable native Narwhal 3D runtime from one exact Blender commit.
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PATCH_DIR="$ROOT_DIR/blender_patches"
BRANDING_PATCH="$PATCH_DIR/apply_narwhal3d_branding.py"
# blender_patches/branding_patcher.rs: qualified Linux branching engine (#813)
BRANDING_RUST_PATCH="$PATCH_DIR/branding_patcher.rs"
APP_DRAWN_PATCH="$PATCH_DIR/apply_app_drawn.py"
BOUNDARY_PATCH="$PATCH_DIR/apply_cad_boundary_wires.py"
DEFERRED_PRESENT_PATCH="$PATCH_DIR/apply_deferred_first_present.py"
STATUSBAR_HEIGHT_PATCH="$PATCH_DIR/apply_statusbar_height.py"
PRECLOSE_PATCH="$PATCH_DIR/apply_preclose.rs"
HOST_CORE_PATCH="$PATCH_DIR/apply_host_core.rs"
NATIVE_STARTUP_PATCH="$PATCH_DIR/apply_native_startup.rs"
NATIVE_PAINTER_PATCH="$PATCH_DIR/apply_native_painter.rs"
NATIVE_PAINTER_INPUTS=(
  "$PATCH_DIR/native_painter/WM_narwhal_painter.hh"
  "$PATCH_DIR/native_painter/wm_narwhal_painter.cc"
  "$PATCH_DIR/native_painter/bpy_narwhal_painter.hh"
  "$PATCH_DIR/native_painter/bpy_narwhal_painter.cc"
)
HOST_CORE_INPUTS=(
  "$ROOT_DIR/native/host_core/.gitignore"
  "$ROOT_DIR/native/host_core/Cargo.toml"
  "$ROOT_DIR/native/host_core/Cargo.lock"
  "$ROOT_DIR/native/host_core/README.md"
  "$ROOT_DIR/native/host_core/src/lib.rs"
  "$ROOT_DIR/native/host_core/src/scheduler.rs"
  "$ROOT_DIR/native/host_core/tests/scheduler.rs"
  "$ROOT_DIR/native/host_core/src/services.rs"
  "$ROOT_DIR/native/host_core/tests/services.rs"
  "$ROOT_DIR/native/host_core/src/input.rs"
  "$ROOT_DIR/native/host_core/tests/input.rs"
  "$ROOT_DIR/native/host_core/src/startup.rs"
  "$ROOT_DIR/native/host_core/tests/startup.rs"
  "$ROOT_DIR/native/host_core/src/scene.rs"
  "$ROOT_DIR/native/host_core/tests/scene.rs"
  "$ROOT_DIR/native/host_core/host/test_support/WM_api.hh"
  "$ROOT_DIR/native/host_core/include/host_core.h"
  "$ROOT_DIR/native/host_core/tests/abi.c"
  "$ROOT_DIR/native/host_core/host/WM_narwhal_host_core.hh"
  "$ROOT_DIR/native/host_core/host/wm_narwhal_host_core.cc"
  "$ROOT_DIR/native/host_core/host/WM_narwhal_startup.hh"
  "$ROOT_DIR/native/host_core/host/wm_narwhal_startup.cc"
  "$ROOT_DIR/native/host_core/host/wm_narwhal_scene.cc"
  "$ROOT_DIR/native/host_core/host/README.md"
  "$ROOT_DIR/native/host_core/host/tests.rs"
  "$ROOT_DIR/native/host_core/host/test_support/BKE_context.hh"
  "$ROOT_DIR/native/host_core/host/test_support/BLI_threads.h"
  "$ROOT_DIR/native/host_core/host/test_support/WM_types.hh"
  "$ROOT_DIR/native/host_core/host/test_support/DNA_windowmanager_types.h"
  "$ROOT_DIR/native/host_core/host/test_support/witness.cc"
)
HOST_CORE_ARCHIVE=""
ICON_SOURCE="$PATCH_DIR/narwhal3d_app_icon.svg"
WINDOW_ICON_BUNDLE="$PATCH_DIR/narwhal3d_window_icons.json"
WINDOW_OVERLAY_PATCH="$PATCH_DIR/apply_window_overlay.py"
REQUIRED_COMMIT="d13f752e3b9c4f8c261cda552b1021f8bcc0382c"
SOURCE_DIR=""
BUILD_DIR=""
INSTALL_DIR=""
EXPECTED_COMMIT="$REQUIRED_COMMIT"
SOURCE_DATE_EPOCH=""
JOBS=""
LIB_DIR=""
SELF_CHECK=0
RECORD_INSTALLED=0

usage() {
  cat <<'EOF'
Usage: scripts/build_blender_linux.sh OPTIONS

Apply every required Narwhal 3D patch to Blender 5.2.2 at commit
d13f752e3b9c4f8c261cda552b1021f8bcc0382c, then configure, compile, install,
validate native branding, and write .narwhal3d-native-runtime.json.

Required:
  --source-dir PATH         Blender checkout at the required commit (clean for build)
  --build-dir PATH          Out-of-tree build directory (build mode only)
  --install-dir PATH        Installation destination

Optional:
  --expected-commit SHA     Must equal the fixed required commit when supplied
  --source-date-epoch N     Optional native-build epoch recorded as build_source_date_epoch
  --jobs N                  Parallel build jobs
  --lib-dir PATH            Pinned precompiled library tree (default SOURCE/lib/linux_x64);
                            passed to CMake as LIBDIR so the audio pins and every other
                            Blender library come from the same tree
  --self-check              Validate patch inputs and local script logic only
  --record-installed-provenance
                            Attest an already patched, built and installed runtime;
                            validate and write its marker without patching/building.
                            Requires --source-dir and --install-dir. Caller must
                            have built/installed ALL current patch inputs from this
                            source; checks cannot prove source-to-binary equivalence.
  -h, --help                Show this help
EOF
}

while (($#)); do
  case "$1" in
    --source-dir|--build-dir|--install-dir|--expected-commit|--source-date-epoch|--jobs|--lib-dir)
      [[ $# -ge 2 ]] || { echo "missing value for $1" >&2; exit 2; }
      case "$1" in
        --source-dir) SOURCE_DIR="$2" ;;
        --build-dir) BUILD_DIR="$2" ;;
        --install-dir) INSTALL_DIR="$2" ;;
        --expected-commit) EXPECTED_COMMIT="$2" ;;
        --source-date-epoch) SOURCE_DATE_EPOCH="$2" ;;
        --jobs) JOBS="$2" ;;
        --lib-dir) LIB_DIR="$2" ;;
      esac
      shift 2
      ;;
    --record-installed-provenance)
      RECORD_INSTALLED=1
      shift
      ;;
    --self-check)
      SELF_CHECK=1
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "unknown argument: $1" >&2
      usage >&2
      exit 2
      ;;
  esac
done

[[ "$(uname -s)" == "Linux" ]] || { echo "native build requires Linux" >&2; exit 2; }
[[ "$(uname -m)" == "x86_64" ]] || { echo "native build requires x86_64" >&2; exit 2; }
for patch_input in "$BRANDING_PATCH" "$BRANDING_RUST_PATCH" "$APP_DRAWN_PATCH" "$BOUNDARY_PATCH" "$DEFERRED_PRESENT_PATCH" "$STATUSBAR_HEIGHT_PATCH" "$ICON_SOURCE" "$WINDOW_OVERLAY_PATCH" "$WINDOW_ICON_BUNDLE" "$PRECLOSE_PATCH" "$HOST_CORE_PATCH" "$NATIVE_STARTUP_PATCH" "${HOST_CORE_INPUTS[@]}" "$NATIVE_PAINTER_PATCH" "${NATIVE_PAINTER_INPUTS[@]}"; do
  [[ -f "$patch_input" && ! -L "$patch_input" ]] || { echo "required native patch input is missing or symlinked: $patch_input" >&2; exit 2; }
done

if ((SELF_CHECK)); then
  python3 - "$REQUIRED_COMMIT" "$BRANDING_PATCH" "$APP_DRAWN_PATCH" "$BOUNDARY_PATCH" "$DEFERRED_PRESENT_PATCH" "$STATUSBAR_HEIGHT_PATCH" "$ICON_SOURCE" "$WINDOW_OVERLAY_PATCH" "$WINDOW_ICON_BUNDLE" "$PRECLOSE_PATCH" "$HOST_CORE_PATCH" "$NATIVE_STARTUP_PATCH" "${HOST_CORE_INPUTS[@]}" "$NATIVE_PAINTER_PATCH" "${NATIVE_PAINTER_INPUTS[@]}" "$BRANDING_RUST_PATCH" <<'PY'
import ast
import hashlib
from pathlib import Path
import re
import sys

commit = sys.argv[1]
if not re.fullmatch(r"[0-9a-f]{40}", commit):
    raise SystemExit("invalid fixed Blender source commit")
if commit != "d13f752e3b9c4f8c261cda552b1021f8bcc0382c":
    raise SystemExit("fixed Blender source commit changed")
for value in sys.argv[2:]:
    path = Path(value)
    if path.suffix == ".py":
        ast.parse(path.read_text(encoding="utf-8"), filename=str(path))
for value in sys.argv[2:]:
    hashlib.sha256(Path(value).read_bytes()).hexdigest()
PY
  echo "build_blender_linux.sh self-check: OK"
  exit 0
fi

for command_name in git python3 rustc readelf; do
  command -v "$command_name" >/dev/null || { echo "required command is missing: $command_name" >&2; exit 2; }
done
[[ -n "$SOURCE_DIR" && -n "$INSTALL_DIR" ]] && { ((RECORD_INSTALLED)) || [[ -n "$BUILD_DIR" ]]; } || {
  echo "--source-dir and --install-dir are required; build mode also requires --build-dir" >&2
  exit 2
}
[[ "${EXPECTED_COMMIT,,}" == "$REQUIRED_COMMIT" ]] || {
  echo "--expected-commit must equal $REQUIRED_COMMIT" >&2
  exit 2
}
if [[ -n "$SOURCE_DATE_EPOCH" && ! "$SOURCE_DATE_EPOCH" =~ ^[0-9]+$ ]]; then
  echo "--source-date-epoch must be a non-negative integer" >&2
  exit 2
fi
if [[ -n "$JOBS" && ! "$JOBS" =~ ^[1-9][0-9]*$ ]]; then
  echo "--jobs must be a positive integer" >&2
  exit 2
fi

SOURCE_DIR="$(realpath "$SOURCE_DIR")"
if ((RECORD_INSTALLED)); then
  [[ -d "$INSTALL_DIR" ]] || { echo "installed runtime directory is missing: $INSTALL_DIR" >&2; exit 2; }
else
  for command_name in cmake ninja cargo; do
    command -v "$command_name" >/dev/null || { echo "required command is missing: $command_name" >&2; exit 2; }
  done
  mkdir -p "$BUILD_DIR" "$INSTALL_DIR"
  BUILD_DIR="$(realpath "$BUILD_DIR")"
fi
INSTALL_DIR="$(realpath "$INSTALL_DIR")"
[[ -f "$SOURCE_DIR/CMakeLists.txt" && -d "$SOURCE_DIR/.git" ]] || {
  echo "source directory is not a Blender Git checkout: $SOURCE_DIR" >&2
  exit 2
}
ACTUAL_COMMIT="$(git --no-pager -C "$SOURCE_DIR" rev-parse HEAD)"
[[ "${ACTUAL_COMMIT,,}" == "$REQUIRED_COMMIT" ]] || {
  echo "source commit mismatch: required $REQUIRED_COMMIT, got $ACTUAL_COMMIT" >&2
  exit 2
}
PRECLOSE_TOOL_DIR="$(mktemp -d)"
trap 'rm -rf -- "$PRECLOSE_TOOL_DIR"' EXIT
rustc --edition 2024 "$PRECLOSE_PATCH" -o "$PRECLOSE_TOOL_DIR/apply_preclose"
cargo build --manifest-path "$PATCH_DIR/branding_patcher/Cargo.toml" -o "$PRECLOSE_TOOL_DIR/branding_patcher"
export NARWHAL3D_BRANDING_PATCHER="$PRECLOSE_TOOL_DIR/branding_patcher"
rustc +1.95.0 --edition 2024 "$HOST_CORE_PATCH" -o "$PRECLOSE_TOOL_DIR/apply_host_core"
rustc +1.95.0 --edition 2024 "$NATIVE_STARTUP_PATCH" -o "$PRECLOSE_TOOL_DIR/apply_native_startup"
rustc +1.95.0 --edition 2024 "$NATIVE_PAINTER_PATCH" -o "$PRECLOSE_TOOL_DIR/apply_native_painter"

build_native() {
[[ -z "$(git --no-pager --no-optional-locks -C "$SOURCE_DIR" status --porcelain --untracked-files=no)" ]] || {
  echo "source checkout has tracked modifications; refusing a non-reproducible patch/build" >&2
  exit 2
}

python3 - "$SOURCE_DIR" "$BRANDING_PATCH" "$APP_DRAWN_PATCH" "$BOUNDARY_PATCH" "$DEFERRED_PRESENT_PATCH" "$STATUSBAR_HEIGHT_PATCH" "$ICON_SOURCE" "$WINDOW_OVERLAY_PATCH" <<'PY'
import importlib.util
from pathlib import Path
import sys

source = Path(sys.argv[1])
branding_path = Path(sys.argv[2])
app_drawn_path = Path(sys.argv[3])
boundary_path = Path(sys.argv[4])
deferred_path = Path(sys.argv[5])
statusbar_path = Path(sys.argv[6])
icon = Path(sys.argv[7])
overlay_path = Path(sys.argv[8])

def load(name: str, path: Path):
    spec = importlib.util.spec_from_file_location(name, path)
    if spec is None or spec.loader is None:
        raise SystemExit(f"cannot load native patch: {path}")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module

branding = load("narwhal3d_branding", branding_path)
changed = branding.apply(str(source), str(icon), qualified=True)
print(f"branding patch applied ({len(changed)} changed paths)")
for name, path in (("narwhal3d_app_drawn", app_drawn_path),
                   ("narwhal3d_boundary_wires", boundary_path),
                   ("narwhal3d_deferred_present", deferred_path)):
    module = load(name, path)
    module.SRC = str(source / "source" / "blender")
    module.main()
# Unlike the legacy patches, main() parses sys.argv. Call the explicit API so
# the build driver's positional arguments never reach the patch's argparse.
statusbar = load("narwhal3d_statusbar_height", statusbar_path)
changed = statusbar.apply(source / "source" / "blender")
print(f"statusbar-height patch applied ({len(changed)} changed paths)")
overlay = load("narwhal3d_window_overlay", overlay_path)
changed = overlay.apply(source / "source" / "blender")
print(f"window-overlay patch applied ({len(changed)} changed paths)")
PY

"$PRECLOSE_TOOL_DIR/apply_preclose" "$SOURCE_DIR/source/blender"
"$PRECLOSE_TOOL_DIR/apply_host_core" "$SOURCE_DIR/source/blender"
# Requires the host_core ABI header installed just above.
"$PRECLOSE_TOOL_DIR/apply_native_startup" "$SOURCE_DIR/source/blender"
# Stock anchors only: composes with every patch above in any order.
"$PRECLOSE_TOOL_DIR/apply_native_painter" "$SOURCE_DIR/source/blender"
# Isolate the archive from ambient Cargo target/target-dir configuration.
HOST_CORE_TARGET="$BUILD_DIR/narwhal-host-core"
cargo +1.95.0 build --manifest-path "$ROOT_DIR/native/host_core/Cargo.toml" \
  --release --locked --offline --target x86_64-unknown-linux-gnu --target-dir "$HOST_CORE_TARGET"
HOST_CORE_ARCHIVE="$HOST_CORE_TARGET/x86_64-unknown-linux-gnu/release/libnarwhal_host_core.a"
[[ -f "$HOST_CORE_ARCHIVE" && ! -L "$HOST_CORE_ARCHIVE" ]] || {
  echo "host-core static archive missing or symlinked: $HOST_CORE_ARCHIVE" >&2; exit 2;
}

# The pinned libraries ship libsndfile as a static archive whose FLAC, Opus, Vorbis and
# Ogg dependencies are separate static archives. Blender's Linux CMake links them only
# through the FFmpeg component list, which searches by name and would accept a system
# library (or a stray system libsndfile/libFLAC) when a pinned archive is absent. Keep
# both audio codecs on and pin every archive to the pinned library tree, so the
# release links exactly the pinned audio stack or refuses before configuring.
LIBDIR="${LIB_DIR:-$SOURCE_DIR/lib/linux_x64}"
[[ -d "$LIBDIR" ]] || { echo "pinned library tree is missing: $LIBDIR" >&2; exit 2; }
LIBDIR="$(realpath "$LIBDIR")"
CODEC_ARCHIVES=(
  "SNDFILE=$LIBDIR/sndfile/lib/libsndfile.a"
  "FLAC=$LIBDIR/sndfile/lib/libFLAC.a"
  "OPUS=$LIBDIR/ffmpeg/lib/libopus.a"
  "VORBIS=$LIBDIR/ffmpeg/lib/libvorbis.a"
  "VORBISENC=$LIBDIR/ffmpeg/lib/libvorbisenc.a"
  "VORBISFILE=$LIBDIR/ffmpeg/lib/libvorbisfile.a"
  "OGG=$LIBDIR/ffmpeg/lib/libogg.a"
)
CODEC_ARGS=("-DLIBDIR=$LIBDIR" -DWITH_CODEC_FFMPEG=ON -DWITH_CODEC_SNDFILE=ON
            "-DLIBSNDFILE_LIBRARY=$LIBDIR/sndfile/lib/libsndfile.a")
for codec in "${CODEC_ARCHIVES[@]}"; do
  [[ -f "${codec#*=}" && ! -L "${codec#*=}" ]] || {
    echo "pinned audio archive missing or symlinked: ${codec#*=}" >&2; exit 2;
  }
  CODEC_ARGS+=("-DFFMPEG_${codec%%=*}_LIBRARY=${codec#*=}")
done

if [[ -n "$SOURCE_DATE_EPOCH" ]]; then
  export SOURCE_DATE_EPOCH
fi
cmake -S "$SOURCE_DIR" -B "$BUILD_DIR" -G Ninja \
  -DCMAKE_BUILD_TYPE=Release \
  -DCMAKE_INSTALL_PREFIX="$INSTALL_DIR" \
  -DWITH_INSTALL_PORTABLE=ON \
  "${CODEC_ARGS[@]}" \
  -DNARWHAL_HOST_CORE_ARCHIVE="$HOST_CORE_ARCHIVE"
if [[ -n "$JOBS" ]]; then
  cmake --build "$BUILD_DIR" --parallel "$JOBS"
else
  cmake --build "$BUILD_DIR" --parallel
fi
cmake --install "$BUILD_DIR"
}

if ((RECORD_INSTALLED)); then
  # Read-only anchor verification: do not repair source after its binary was built.
  python3 - "$SOURCE_DIR/source/blender" "$STATUSBAR_HEIGHT_PATCH" "$WINDOW_OVERLAY_PATCH" <<'PY'
import importlib.util
from pathlib import Path
import sys

source = Path(sys.argv[1])
for name, patch_path in (("statusbar", sys.argv[2]), ("window-overlay", sys.argv[3])):
    spec = importlib.util.spec_from_file_location(name, patch_path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    for relative, old, new in module.EDITS:
        path = source / relative
        text = path.read_text(encoding="utf-8") if path.is_file() else ""
        if text.count(new) != 1 or text.count(old) != new.count(old):
            raise SystemExit(f"installed provenance requires the current {name} patch in source: {relative}")
    if name == "window-overlay":
        header = source / module.HEADER
        if not header.is_file() or header.read_text(encoding="utf-8") != module.HEADER_TEXT:
            raise SystemExit(f"installed provenance requires the current window-overlay header: {module.HEADER}")
PY
  "$PRECLOSE_TOOL_DIR/apply_preclose" "$SOURCE_DIR/source/blender" --check
  "$PRECLOSE_TOOL_DIR/apply_host_core" "$SOURCE_DIR/source/blender" --check
"$PRECLOSE_TOOL_DIR/apply_native_startup" "$SOURCE_DIR/source/blender" --check
"$PRECLOSE_TOOL_DIR/apply_native_painter" "$SOURCE_DIR/source/blender" --check
else
  build_native
fi

BRANDED_BINARY="$INSTALL_DIR/blender"
[[ -x "$BRANDED_BINARY" && ! -L "$BRANDED_BINARY" ]] || {
  echo "installed native executable is missing or symlinked: $BRANDED_BINARY" >&2
  exit 2
}
VERSION_FIRST_LINE="$("$BRANDED_BINARY" --version | sed -n '1p')"
case "$VERSION_FIRST_LINE" in
  "Narwhal 3D 5.2.2"*) ;;
  *) echo "native version banner mismatch: $VERSION_FIRST_LINE" >&2; exit 2 ;;
esac
LC_ALL=C grep -aFq " - Narwhal 3D" "$BRANDED_BINARY" || {
  echo "installed executable lacks the Narwhal window-title marker" >&2
  exit 2
}
LC_ALL=C grep -aFq "Narwhal 3D quit" "$BRANDED_BINARY" || {
  echo "installed executable lacks the Narwhal quit marker" >&2
  exit 2
}

# The audio stack is linked statically from the pinned tree. A dynamic dependency on a
# system codec means the link silently resolved against the build host instead.
DYNAMIC_SECTION="$(readelf -d "$BRANDED_BINARY")" || {
  echo "cannot read the installed executable's dynamic section" >&2; exit 2;
}
if grep -Eo 'Shared library: \[(libsndfile|libFLAC|libogg|libvorbis[a-z]*|libopus|libmp3lame|libav[a-z]+|libsw[a-z]+)\.so[^]]*\]' <<<"$DYNAMIC_SECTION"; then
  echo "installed executable links a system audio/video codec instead of the pinned static archives" >&2
  exit 2
fi

for native_marker in NARWHAL3D_DEFER_FIRST_PRESENT NARWHAL3D_STATUSBAR_HEIGHT RNA_WINDOW_DRAW_HANDLE narwhal_defer_close NARWHAL_HOST_CORE_PILOT_V1 NARWHAL_NATIVE_STARTUP_V1 NARWHAL_NATIVE_PAINTER_V1; do
  LC_ALL=C grep -aFq "$native_marker" "$BRANDED_BINARY" || {
    echo "installed executable lacks the native patch marker: $native_marker" >&2
    exit 2
  }
done

python3 - \
  "$INSTALL_DIR/.narwhal3d-native-runtime.json" \
  "$BRANDED_BINARY" \
  "$REQUIRED_COMMIT" \
  "$SOURCE_DATE_EPOCH" \
  "$VERSION_FIRST_LINE" \
  "$BRANDING_PATCH" \
  "$APP_DRAWN_PATCH" \
  "$BOUNDARY_PATCH" \
  "$DEFERRED_PRESENT_PATCH" \
  "$STATUSBAR_HEIGHT_PATCH" \
  "$ICON_SOURCE" \
  "$WINDOW_OVERLAY_PATCH" "$PRECLOSE_PATCH" \
  "$ROOT_DIR" "$WINDOW_ICON_BUNDLE" "$HOST_CORE_PATCH" "$NATIVE_STARTUP_PATCH" "${HOST_CORE_INPUTS[@]}" "$NATIVE_PAINTER_PATCH" "${NATIVE_PAINTER_INPUTS[@]}" "$BRANDING_RUST_PATCH" <<'PY'
from datetime import datetime, timezone
import hashlib
import json
from pathlib import Path
import sys

marker_path = Path(sys.argv[1])
binary = Path(sys.argv[2])
commit = sys.argv[3]
epoch_text = sys.argv[4]
version_first_line = sys.argv[5]
logical_inputs = (
    ("blender_patches/apply_narwhal3d_branding.py", Path(sys.argv[6])),
    ("blender_patches/apply_app_drawn.py", Path(sys.argv[7])),
    ("blender_patches/apply_cad_boundary_wires.py", Path(sys.argv[8])),
    ("blender_patches/apply_deferred_first_present.py", Path(sys.argv[9])),
    ("blender_patches/apply_statusbar_height.py", Path(sys.argv[10])),
    ("blender_patches/narwhal3d_app_icon.svg", Path(sys.argv[11])),
    ("blender_patches/narwhal3d_window_icons.json", Path(sys.argv[15])),
    ("blender_patches/apply_window_overlay.py", Path(sys.argv[12])),
    ("blender_patches/apply_preclose.rs", Path(sys.argv[13])),
)
logical_inputs += tuple((str(path.relative_to(Path(sys.argv[14]))), path) for path in map(Path, sys.argv[16:]))
records = []
aggregate = hashlib.sha256()
for name, path in sorted(logical_inputs):
    digest = hashlib.sha256(path.read_bytes()).hexdigest()
    records.append({"path": name, "sha256": digest})
    aggregate.update(name.encode("utf-8") + b"\0" + digest.encode("ascii") + b"\n")
build_source_date_epoch = int(epoch_text) if epoch_text else None
if build_source_date_epoch is None:
    timestamp = datetime.now(timezone.utc)
else:
    timestamp = datetime.fromtimestamp(build_source_date_epoch, timezone.utc)
marker = {
    "schema": 1,
    "product": "Narwhal 3D",
    "platform": "linux-x86_64",
    "runtime_flavor": "native-narwhal-runtime",
    "blender_version": "5.2.2",
    "blender_source_commit": commit,
    "build_source_date_epoch": build_source_date_epoch,
    "build_timestamp_utc": timestamp.isoformat().replace("+00:00", "Z"),
    "version_first_line": version_first_line,
    "binary_sha256": hashlib.sha256(binary.read_bytes()).hexdigest(),
    "patch_inputs": records,
    "patch_aggregate_sha256": aggregate.hexdigest(),
}
temporary = marker_path.with_suffix(marker_path.suffix + ".tmp")
temporary.write_text(json.dumps(marker, indent=2, sort_keys=True) + "\n", encoding="utf-8")
temporary.replace(marker_path)
PY

echo "Native Narwhal 3D runtime provenance recorded: $INSTALL_DIR"

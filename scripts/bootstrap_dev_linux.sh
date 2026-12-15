#!/usr/bin/env bash
# Bootstrap the official Blender runtime for development only; never for release packaging.
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
LOCK_FILE="$ROOT_DIR/packaging/linux-x86_64.lock.json"
FETCHER="$ROOT_DIR/scripts/source_tools.sh"
CACHE_DIR="${XDG_CACHE_HOME:-$HOME/.cache}/narwhal3d/artifacts"
RUNTIME_DIR="$ROOT_DIR/tools/blender-5.2.2-linux-x64"
OFFLINE=0
SELF_CHECK=0
SDK_SOURCE=""
SDK_BUILD=""
SDK_LEGACY=0

usage() {
  cat <<'EOF'
Usage: scripts/bootstrap_dev_linux.sh [OPTIONS]

Fetch the locked official Blender 5.2.2 Linux x86_64 runtime for local
DEVELOPMENT ONLY, then install the locked CPython 3.13 wheels. Publishable
AppImages must use the separately built native Narwhal runtime and will reject
this official runtime and its provenance markers.

Options:
  --sdk-source MODE  Required: stock (unpatched baseline) or snapshot (local build)
  --sdk-build PATH   Snapshot wheel/build.json directory; never downloaded
  --sdk-legacy-evidence  Allow exact legacy receipt as packaging evidence, not qualification
  --cache-dir PATH    Artifact cache (default: XDG cache outside repository)
  --runtime-dir PATH  Extracted runtime destination
  --offline           Refuse network access; require a complete verified cache
  --self-check        Validate local lock/bootstrap configuration without downloads
  -h, --help          Show this help
EOF
}

while (($#)); do
  case "$1" in
    --sdk-source) SDK_SOURCE="$2"; shift 2 ;;
    --sdk-build) SDK_BUILD="$2"; shift 2 ;;
    --sdk-legacy-evidence) SDK_LEGACY=1; shift ;;
    --cache-dir)
      [[ $# -ge 2 ]] || { echo "missing value for --cache-dir" >&2; exit 2; }
      CACHE_DIR="$2"
      shift 2
      ;;
    --runtime-dir)
      [[ $# -ge 2 ]] || { echo "missing value for --runtime-dir" >&2; exit 2; }
      RUNTIME_DIR="$2"
      shift 2
      ;;
    --offline)
      OFFLINE=1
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

[[ "$(uname -s)" == "Linux" ]] || { echo "bootstrap requires Linux" >&2; exit 2; }
[[ "$(uname -m)" == "x86_64" ]] || { echo "bootstrap requires x86_64" >&2; exit 2; }
[[ -f "$LOCK_FILE" && -x "$FETCHER" ]] || { echo "packaging lock or fetcher is missing" >&2; exit 2; }

if ((SELF_CHECK)); then
  "$FETCHER" fetch-locked --self-check
  echo "bootstrap_dev_linux.sh self-check: OK"
  exit 0
fi

[[ "$SDK_SOURCE" == stock || "$SDK_SOURCE" == snapshot ]] || { echo "explicit --sdk-source stock|snapshot required (no fallback)" >&2; exit 2; }
sdk_args=(--sdk-source "$SDK_SOURCE")
sdk_legacy_args=()
if [[ "$SDK_SOURCE" == snapshot ]]; then
  [[ -n "$SDK_BUILD" ]] || { echo "snapshot requires --sdk-build" >&2; exit 2; }
  sdk_args+=(--sdk-build "$SDK_BUILD")
  if ((SDK_LEGACY)); then sdk_args+=(--sdk-legacy-evidence); sdk_legacy_args+=(--legacy-evidence); fi
else
  [[ -z "$SDK_BUILD" && "$SDK_LEGACY" == 0 ]] || { echo "snapshot options cannot select stock" >&2; exit 2; }
  SDK_BUILD="$CACHE_DIR"
fi
mkdir -p "$CACHE_DIR"
fetch_args=(
  fetch-locked
  --lock "$LOCK_FILE"
  --cache-dir "$CACHE_DIR"
  blender-runtime rhino3dm cadquery-ocp-novtk cadquery-ocp-proxy
  --extract "blender-runtime=$RUNTIME_DIR"
)
if ((OFFLINE)); then
  fetch_args+=(--offline)
fi
"$FETCHER" "${fetch_args[@]}" "${sdk_args[@]}"

BLENDER="$RUNTIME_DIR/blender"
PYTHON="$RUNTIME_DIR/5.2/python/bin/python3.13"
[[ -x "$BLENDER" ]] || { echo "locked runtime has no executable Blender binary: $BLENDER" >&2; exit 2; }
[[ -x "$PYTHON" ]] || { echo "locked runtime has no CPython 3.13 interpreter: $PYTHON" >&2; exit 2; }

# Never turn bootstrap into an implicit installed-runtime SDK switch.
[[ ! -e "$RUNTIME_DIR/5.2/python/lib/python3.13/site-packages/rhino3dm" ]] || {
  echo "runtime already contains rhino3dm; use a fresh destination, no in-place SDK switch" >&2
  exit 2
}
"$PYTHON" -m ensurepip --upgrade
"$PYTHON" -m pip --disable-pip-version-check install \
  --no-index --no-deps --no-compile \
  "$CACHE_DIR/cadquery_ocp_proxy-8.0.1.0.0-py3-none-any.whl" \
  "$CACHE_DIR/cadquery_ocp_novtk-8.0.1.0.0-cp313-cp313-manylinux_2_28_x86_64.whl"

SDK_ACTION=install
[[ "$SDK_SOURCE" != stock ]] || SDK_ACTION=install-stock
cargo run --offline --quiet --manifest-path "$ROOT_DIR/native/source_tools/Cargo.toml" \
  --target-dir "$ROOT_DIR/artifacts/snapshot-packaging-target" --bin snapshot-package -- \
  "$SDK_ACTION" "$SDK_BUILD" "$RUNTIME_DIR/5.2/python/lib/python3.13/site-packages" "$PYTHON" "${sdk_legacy_args[@]}"

"$PYTHON" - <<'PY'
import importlib.metadata
import sys

if sys.version_info[:2] != (3, 13):
    raise SystemExit(f"expected CPython 3.13, got {sys.version}")
import rhino3dm  # noqa: F401
import OCP  # noqa: F401
expected = {
    "rhino3dm": "8.35.0",
    "cadquery-ocp-novtk": "8.0.1.0.0",
    "cadquery-ocp-proxy": "8.0.1.0.0",
}
for distribution, version in expected.items():
    actual = importlib.metadata.version(distribution)
    if actual != version:
        raise SystemExit(f"{distribution}: expected {version}, got {actual}")
PY

"$PYTHON" - "$LOCK_FILE" "$RUNTIME_DIR/.narwhal3d-runtime.json" "$SDK_SOURCE" "$ROOT_DIR/packaging/linux-x86_64-snapshot-sdk.json" <<'PY'
import hashlib
import json
from pathlib import Path
import sys

lock_path = Path(sys.argv[1])
marker_path = Path(sys.argv[2])
raw = lock_path.read_bytes()
lock = json.loads(raw)
marker = {
    "schema": 1,
    "product": lock["product"],
    "platform": lock["platform"],
    "runtime_flavor": lock["runtime"]["flavor"],
    "blender_version": lock["runtime"]["blender_version"],
    "lock_sha256": hashlib.sha256(raw).hexdigest(),
    "artifacts": {item["id"]: item["sha256"] for item in lock["artifacts"]},
    "python_distributions": {
        "rhino3dm": "8.35.0",
        "cadquery-ocp-novtk": "8.0.1.0.0",
        "cadquery-ocp-proxy": "8.0.1.0.0",
    },
}
marker["sdk_source"] = sys.argv[3]
if sys.argv[3] == "snapshot":
    sdk = json.loads(Path(sys.argv[4]).read_text())
    marker["artifacts"]["rhino3dm"] = sdk["wheel_sha256"]
    marker["sdk_module_sha256"] = sdk["module_sha256"]
    marker["sdk_receipt_sha256"] = sdk["receipt_sha256"]
else:
    marker["sdk_module_sha256"] = lock["sdk_module_sha256"]
temporary = marker_path.with_suffix(marker_path.suffix + ".tmp")
temporary.write_text(json.dumps(marker, indent=2, sort_keys=True) + "\n", encoding="utf-8")
temporary.replace(marker_path)
PY

echo "Narwhal 3D development-only official runtime is ready: $RUNTIME_DIR"
echo "Next: scripts/setup_dev_native.sh builds the native components needed to launch and test."

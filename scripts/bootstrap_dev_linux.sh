#!/usr/bin/env bash
# Fetch the SHA-256-locked release tooling (appimagetool and its type2 runtime) into the
# artifact cache. There is no Blender runtime, Python interpreter or wheel to install: the
# application is the native host, and the exact kernel is the patched OCCT that
# scripts/setup_dev_native.sh builds from source (scripts/build_patched_occt.sh).
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
LOCK_FILE="$ROOT_DIR/packaging/linux-x86_64.lock.json"
FETCHER="$ROOT_DIR/scripts/source_tools.sh"
CACHE_DIR="${XDG_CACHE_HOME:-$HOME/.cache}/narwhal3d/artifacts"
OFFLINE=0
SELF_CHECK=0

usage() {
  cat <<'EOF'
Usage: scripts/bootstrap_dev_linux.sh [OPTIONS]

Fetch the locked Linux x86_64 release tooling (appimagetool 1.9.1 and the
AppImage type2 runtime) into the artifact cache and verify their SHA-256.
Next, scripts/setup_dev_native.sh builds the native components and the
patched OCCT kernel.

Options:
  --cache-dir PATH    Artifact cache (default: XDG cache outside repository)
  --offline           Refuse network access; require a complete verified cache
  --self-check        Validate local lock/bootstrap configuration without downloads
  -h, --help          Show this help
EOF
}

while (($#)); do
  case "$1" in
    --cache-dir)
      [[ $# -ge 2 ]] || { echo "missing value for --cache-dir" >&2; exit 2; }
      CACHE_DIR="$2"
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

mkdir -p "$CACHE_DIR"
fetch_args=(fetch-locked --lock "$LOCK_FILE" --cache-dir "$CACHE_DIR" appimagetool appimage-runtime)
if ((OFFLINE)); then
  fetch_args+=(--offline)
fi
"$FETCHER" "${fetch_args[@]}"

echo "Narwhal 3D locked release tooling is ready in $CACHE_DIR"
echo "Next: scripts/setup_dev_native.sh builds the native components and the patched OCCT kernel."

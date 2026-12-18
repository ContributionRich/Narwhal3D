#!/usr/bin/env bash
# Primary launcher for Narwhal 3D.
#
# Starts the native welcome supervisor, which is the startup entry: it admits the
# required native cores, resolves a document argument (`./narwhal3d.sh model.3dm`, the
# desktop entry's `%f`) and starts the bundled runtime with our bootstrap.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# Converter tools are optional at launch, but an app-local bundle must win over
# host tools. Normal launch deliberately does not download or bootstrap it.
runtime_platform="$(uname -s 2>/dev/null || printf unknown)"
runtime_arch="$(uname -m 2>/dev/null || printf unknown)"
case "$runtime_platform" in
  Linux*) runtime_platform=linux ;;
  MINGW*|MSYS*|CYGWIN*) runtime_platform=windows ;;
  *) runtime_platform="$(printf '%s' "$runtime_platform" | tr '[:upper:]' '[:lower:]')" ;;
esac
case "$runtime_arch" in
  amd64|x86-64) runtime_arch=x86_64 ;;
  aarch64|armv8*) runtime_arch=arm64 ;;
esac
WELCOME="${ROOT}/artifacts/welcome/${runtime_platform}-${runtime_arch}/narwhal-welcome"
[ -x "$WELCOME" ] || WELCOME="${ROOT}/runtime/${runtime_platform}-${runtime_arch}/bin/narwhal-welcome"
if [[ -x "$WELCOME" ]]; then
  # The welcome entry does the whole launch (native/welcome launch.rs): the
  # BrepWriterMissing refusal, the NARWHAL3D_LAUNCHER_TEST=native-paths report, the
  # libraries, runtime and launch environment, desktop integration (--install,
  # --uninstall, refresh; not inside an AppImage), the runtime check, the native
  # preflight with its startup-error.log, and finally it becomes the supervising
  # welcome window. There is no direct runtime start (docs/NATIVE_STARTUP.md).
  exec "$WELCOME" --launch --root "$ROOT" --platform "$runtime_platform" \
    --arch "$runtime_arch" --entry "$WELCOME" -- "$@"
fi
echo "[narwhal3d] native startup entry not found at $WELCOME; build it with scripts/setup_dev_native.sh. No modeling window was opened." >&2
exit 2

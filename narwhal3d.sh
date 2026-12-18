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
BOOTSTRAP="${ROOT}/launch/bootstrap.py"
if [[ -x "$WELCOME" ]]; then
  # The welcome entry decides everything before the preflight (native/welcome launch.rs):
  # the BrepWriterMissing refusal, the NARWHAL3D_LAUNCHER_TEST=native-paths report, the
  # libraries, runtime and launch environment, desktop integration (--install,
  # --uninstall, refresh; not inside an AppImage) and the runtime check. Its script
  # (assignments, or exit 0 when finished) arrives on descriptor 3; stdout stays ours.
  exec 4>&1
  launch_script="$("$WELCOME" --launch --root "$ROOT" --platform "$runtime_platform" \
    --arch "$runtime_arch" -- "$@" 3>&1 1>&4)" || exit $?
  exec 4>&-
  eval "$launch_script"
else
  # Without the entry nothing can start; the preflight below still names what is
  # missing, with the runtime's own interpreter and no launch environment.
  if [[ "${NARWHAL3D_LAUNCHER_TEST:-}" == native-paths ]]; then
    echo "[narwhal3d] native startup entry not found at $WELCOME; it resolves the native paths." >&2
    exit 2
  fi
  if [[ "${1:-}" == --install || "${1:-}" == --uninstall ]]; then
    if [[ "$runtime_platform" != linux ]]; then
      echo "[narwhal3d] desktop integration is not implemented for $runtime_platform source builds"
      exit 0
    elif [[ "${NARWHAL3D_APPIMAGE:-0}" == 1 ]]; then
      echo "[narwhal3d] AppImage desktop integration is managed by the desktop environment"
      exit 0
    fi
    echo "[narwhal3d] native startup entry not found at $WELCOME; it installs the desktop entry." >&2
    exit 2
  fi
  BLENDER="${ROOT}/tools/blender-patched/blender"
  [ -x "$BLENDER" ] || BLENDER="${ROOT}/tools/blender-5.2.2-linux-x64/blender"
  if [[ ! -x "$BLENDER" ]]; then
    echo "[narwhal3d] error: application runtime not found at $BLENDER" >&2
    exit 1
  fi
fi

# Native-only owners must match before the modeling runtime starts. AppImages let
# the welcome supervisor show preparation/recovery while it runs the same preflight;
# source and direct launches check here before starting either graphical executable.
if [[ "$runtime_platform" == linux ]]; then
  native_python="$(dirname "$BLENDER")/5.2/python/bin/python3.13"
  if [[ "${NARWHAL3D_APPIMAGE:-0}" == 1 && -x "$WELCOME" ]]; then
    export NARWHAL3D_WELCOME_PREFLIGHT="$native_python"
  elif [[ ! -x "$native_python" ]] || ! "$native_python" -I -B "$ROOT/launch/check_native.py"; then
    # No host dialog program: stderr, plus a log a desktop launch can be read from.
    startup_log="${NARWHAL3D_DATA_DIR:-$HOME/.local/share/narwhal3d}/startup-error.log"
    startup_error='Narwhal 3D cannot start because required native components are missing or incompatible. Rebuild or reinstall matching components. No modeling window was opened.'
    echo "[narwhal3d] required native startup check failed; graphical runtime not launched" >&2
    echo "[narwhal3d] $startup_error" >&2
    if mkdir -p "${startup_log%/*}" 2>/dev/null \
        && printf '%(%Y-%m-%dT%H:%M:%S%z)T %s\n' -1 "$startup_error" >>"$startup_log" 2>/dev/null; then
      echo "[narwhal3d] written to $startup_log" >&2
    fi
    exit 2
  fi
fi

# The native welcome window is the startup entry. It starts the runtime behind itself,
# hands over the resolved document and remains as the supervising process after its
# visible surface fades. There is no direct runtime start: it would skip native admission
# and launch-file resolution (docs/NATIVE_STARTUP.md).
if [[ -x "$WELCOME" ]]; then
  exec "$WELCOME" --runtime "$BLENDER" --bootstrap "$BOOTSTRAP" -- "$@"
fi
echo "[narwhal3d] native startup entry not found at $WELCOME; build it with scripts/setup_dev_native.sh. No modeling window was opened." >&2
exit 2

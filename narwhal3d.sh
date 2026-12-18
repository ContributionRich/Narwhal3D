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
# The welcome entry resolves the native libraries (adjacent, runtime, target-triple
# build, then release build; a missing one keeps any inherited value), the application
# runtime (patched, else stock) and the launch environment: a replacing library path
# (packaged lib/cxx, lib, then the runtime's OCCT libraries), the bundled C++ folder,
# and the runtime bin/ on PATH with its document core. Applied here so the native
# preflight below and the runtime see the same environment.
WELCOME="${ROOT}/artifacts/welcome/${runtime_platform}-${runtime_arch}/narwhal-welcome"
[ -x "$WELCOME" ] || WELCOME="${ROOT}/runtime/${runtime_platform}-${runtime_arch}/bin/narwhal-welcome"
if [ -x "$WELCOME" ]; then
  # It also exports the development exact-save helper and, for a launch, refuses with
  # BrepWriterMissing (exit 2) when no helper is available.
  require_brep_writer=--require-brep-writer
  [[ "${1:-}" != --install && "${1:-}" != --uninstall ]] || require_brep_writer=
  native_paths="$("$WELCOME" --native-paths --root "$ROOT" --platform "$runtime_platform" \
    --arch "$runtime_arch" --launch-env $require_brep_writer)" || exit 2
  while IFS='=' read -r native_name native_path; do
    case "$native_name" in
      NARWHAL_PURE_CORE|NARWHAL_SELECTION_CORE|NARWHAL_CDR_CORE|NARWHAL_GEOMETRY_CORE|NARWHAL_PLATFORM_CORE) ;;
      NARWHAL3D_BREP_WRITER) ;;
      BLENDER|OCCT_LIBRARY_DIR)
        printf -v "$native_name" '%s' "$native_path"
        continue
        ;;
      LD_LIBRARY_PATH|NARWHAL3D_BUNDLED_CXX_DIR|PATH|NARWHAL_DOCUMENT_CORE)
        printf -v "$native_name" '%s' "$native_path"
        export "$native_name"
        continue
        ;;
      *) continue ;;
    esac
    if [ -n "$native_path" ]; then
      printf -v "$native_name" '%s' "$native_path"
      export "$native_name"
    fi
  done <<<"$native_paths"
fi

if [[ "${NARWHAL3D_LAUNCHER_TEST:-}" == native-paths ]]; then
  if [[ ! -x "$WELCOME" ]]; then
    echo "[narwhal3d] native startup entry not found at $WELCOME; it resolves the native paths." >&2
    exit 2
  fi
  printf 'NARWHAL_PURE_CORE=%s\n' "${NARWHAL_PURE_CORE:-}"
  printf 'NARWHAL_SELECTION_CORE=%s\n' "${NARWHAL_SELECTION_CORE:-}"
  printf 'NARWHAL_CDR_CORE=%s\n' "${NARWHAL_CDR_CORE:-}"
  printf 'NARWHAL_GEOMETRY_CORE=%s\n' "${NARWHAL_GEOMETRY_CORE:-}"
  printf 'NARWHAL_PLATFORM_CORE=%s\n' "${NARWHAL_PLATFORM_CORE:-}"
  printf 'NARWHAL3D_BREP_WRITER=%s\n' "${NARWHAL3D_BREP_WRITER:-}"
  # The geometry core resolves its OCCT dependencies through this path (exact recipe replay).
  if [[ -n "${OCCT_LIBRARY_DIR:-}" && -d "$OCCT_LIBRARY_DIR" ]]; then
    printf 'LD_LIBRARY_PATH=%s\n' "$OCCT_LIBRARY_DIR"
  else
    printf 'LD_LIBRARY_PATH=\n'
  fi
  exit 0
fi
BOOTSTRAP="${ROOT}/launch/bootstrap.py"
# A mounted AppImage is temporary, so it must not install a desktop entry that points
# inside its mount. Desktop environments may integrate the AppImage itself.
if [[ "$runtime_platform" == linux ]]; then
  if [[ "${NARWHAL3D_APPIMAGE:-0}" != 1 ]]; then
    # --install: (re)write the desktop entry and exit. Otherwise, auto-install on
    # first run so the app appears in the launcher without extra steps.
    # The welcome entry writes the desktop entry, file types and thumbnailer, and
    # reinstalls when a template changed since the entry was written.
    desktop_action=refresh
    case "${1:-}" in
      --install) desktop_action=install ;;
      --uninstall) desktop_action=uninstall ;;
    esac
    if [[ -x "$WELCOME" ]]; then
      "$WELCOME" --desktop "$desktop_action" --root "$ROOT" --platform "$runtime_platform" \
        --arch "$runtime_arch" || true
    elif [[ "$desktop_action" != refresh ]]; then
      echo "[narwhal3d] native startup entry not found at $WELCOME; it installs the desktop entry." >&2
      exit 2
    fi
    [[ "$desktop_action" == refresh ]] || exit 0
  elif [[ "${1:-}" == --install || "${1:-}" == --uninstall ]]; then
    echo "[narwhal3d] AppImage desktop integration is managed by the desktop environment"
    exit 0
  fi
elif [[ "${1:-}" == --install || "${1:-}" == --uninstall ]]; then
  echo "[narwhal3d] desktop integration is not implemented for $runtime_platform source builds"
  exit 0
fi

if [[ ! -x "$WELCOME" ]]; then
  # Without the entry nothing can start; the preflight below still names what is
  # missing, with the runtime's own interpreter and no launch environment.
  BLENDER="${ROOT}/tools/blender-patched/blender"
  [ -x "$BLENDER" ] || BLENDER="${ROOT}/tools/blender-5.2.2-linux-x64/blender"
fi
if [[ ! -x "$BLENDER" ]]; then
  echo "[narwhal3d] error: application runtime not found at $BLENDER" >&2
  exit 1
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

# The patched runtime withholds its first presented frame until the complete Narwhal
# layout signals readiness. Stock fallback runtimes ignore these environment values.
export NARWHAL3D_DEFER_FIRST_PRESENT=1
export NARWHAL3D_STATUSBAR_HEIGHT=37
unset NARWHAL3D_UI_READY || true
unset NARWHAL3D_PRESENT_WATCHDOG || true

# The native welcome window is the startup entry. It starts the runtime behind itself,
# hands over the resolved document and remains as the supervising process after its
# visible surface fades. There is no direct runtime start: it would skip native admission
# and launch-file resolution (docs/NATIVE_STARTUP.md).
if [[ -x "$WELCOME" ]]; then
  exec "$WELCOME" --runtime "$BLENDER" --bootstrap "$BOOTSTRAP" -- "$@"
fi
echo "[narwhal3d] native startup entry not found at $WELCOME; build it with scripts/setup_dev_native.sh. No modeling window was opened." >&2
exit 2

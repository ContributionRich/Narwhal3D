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
case "${runtime_platform}-${runtime_arch}" in
  linux-x86_64) native_target=x86_64-unknown-linux-gnu ;;
  linux-arm64) native_target=aarch64-unknown-linux-gnu ;;
  windows-x86_64) native_target=x86_64-pc-windows-msvc ;;
  *) native_target= ;;
esac

# Prefer the patched application runtime when it is available, then the stock bundle.
BLENDER="${ROOT}/tools/blender-patched/blender"
[ -x "$BLENDER" ] || BLENDER="${ROOT}/tools/blender-5.2.2-linux-x64/blender"

LOCAL_RUNTIME_BIN="$ROOT/runtime/${runtime_platform}-${runtime_arch}/bin"
case "$runtime_platform" in
  linux)
    native_prefix=lib
    native_suffix=.so
    document_core_name=narwhal-document-core
    if [ "$BLENDER" = "${ROOT}/tools/blender-patched/blender" ]; then
      OCCT_LIBRARY_DIR="${ROOT}/tools/blender-patched/5.2/python/lib/python3.13/site-packages/cadquery_ocp_novtk.libs"
    else
      OCCT_LIBRARY_DIR="${ROOT}/tools/blender-5.2.2-linux-x64/5.2/python/lib/python3.13/site-packages/cadquery_ocp_novtk.libs"
    fi
    # Packaged C/C++ runtime libraries (zlib, expat, ... and, in lib/cxx, libstdc++ and
    # libgcc_s): a release never takes them from the host. The welcome supervisor drops
    # lib/cxx for the runtime when the host's libstdc++ is newer (drivers may need it).
    # Must match linux_release::release_library_path.
    BUNDLED_LIBRARY_DIR="${ROOT}/lib"
    BUNDLED_CXX_DIR="${ROOT}/lib/cxx"
    if [ -d "$OCCT_LIBRARY_DIR" ]; then
      # Deliberately replace, rather than append, inherited host lookup paths.
      LD_LIBRARY_PATH="$OCCT_LIBRARY_DIR"
      [ ! -d "$BUNDLED_LIBRARY_DIR" ] || LD_LIBRARY_PATH="$BUNDLED_LIBRARY_DIR:$LD_LIBRARY_PATH"
      if [ -d "$BUNDLED_CXX_DIR" ]; then
        LD_LIBRARY_PATH="$BUNDLED_CXX_DIR:$LD_LIBRARY_PATH"
        export NARWHAL3D_BUNDLED_CXX_DIR="$BUNDLED_CXX_DIR"
      fi
      export LD_LIBRARY_PATH
    fi
    ;;
  windows)
    native_prefix=
    native_suffix=.dll
    document_core_name=narwhal-document-core.exe
    ;;
  *)
    native_prefix=lib
    native_suffix=.so
    document_core_name=narwhal-document-core
    ;;
esac

set_native_library() {
  local variable="$1" filename="$2" crate="$3" candidate
  candidate="$ROOT/narwhal3d/native/$filename"
  [ -f "$candidate" ] || candidate="$LOCAL_RUNTIME_BIN/$filename"
  if [[ ! -f "$candidate" && -n "$native_target" ]]; then
    candidate="$ROOT/native/$crate/target/$native_target/release/$filename"
  fi
  [ -f "$candidate" ] || candidate="$ROOT/native/$crate/target/release/$filename"
  if [ -f "$candidate" ]; then
    printf -v "$variable" '%s' "$candidate"
    export "$variable"
  fi
}

if [ -d "$LOCAL_RUNTIME_BIN" ]; then
  PATH="$LOCAL_RUNTIME_BIN${PATH:+:$PATH}"
  export PATH
  [ ! -x "$LOCAL_RUNTIME_BIN/$document_core_name" ] || \
    export NARWHAL_DOCUMENT_CORE="$LOCAL_RUNTIME_BIN/$document_core_name"
fi
set_native_library NARWHAL_PURE_CORE "${native_prefix}narwhal_pure_core${native_suffix}" pure_core
set_native_library NARWHAL_SELECTION_CORE "${native_prefix}narwhal_selection_core${native_suffix}" selection_core
set_native_library NARWHAL_CDR_CORE "${native_prefix}narwhal_cdr_core${native_suffix}" cdr_core
set_native_library NARWHAL_GEOMETRY_CORE "${native_prefix}narwhal_geometry_core${native_suffix}" geometry_core
set_native_library NARWHAL_PLATFORM_CORE "${native_prefix}narwhal_platform_core${native_suffix}" platform_core
# A source checkout uses the exact-save helper built by scripts/setup_dev_native.sh; packages ship
# their own in narwhal3d/kernel/bin, which onbrep.py finds without this variable.
dev_brep_writer="$ROOT/artifacts/brep-writer/${runtime_platform}-${runtime_arch}/brep_writer-${runtime_platform}-${runtime_arch}"
if [[ -z "${NARWHAL3D_BREP_WRITER:-}" && -x "$dev_brep_writer" ]]; then
  export NARWHAL3D_BREP_WRITER="$dev_brep_writer"
fi
# MANDATORY in a source checkout (packages ship kernel/bin/brep_writer-*). Without it every
# exact solid becomes a triangulated proxy (MEASURED ~800x larger). Explicit opt-out:
# NARWHAL3D_ALLOW_NO_BREP_WRITER=1. --install/--uninstall only write desktop integration and
# never save geometry, so they do not need the helper.
shipped_brep_writer="$ROOT/narwhal3d/kernel/bin/brep_writer-${runtime_platform}-${runtime_arch}"
if [[ "${1:-}" != --install && "${1:-}" != --uninstall \
      && -z "${NARWHAL3D_ALLOW_NO_BREP_WRITER:-}" && ! -x "${NARWHAL3D_BREP_WRITER:-}" \
      && ! -x "$shipped_brep_writer" && ! -x "$shipped_brep_writer.exe" ]]; then
  echo "error: BrepWriterMissing: the exact-save helper (brep_writer ONBREP 1) is not available;" \
       "run scripts/setup_dev_native.sh, or set NARWHAL3D_ALLOW_NO_BREP_WRITER=1 to run degraded on purpose" >&2
  exit 2
fi

if [[ "${NARWHAL3D_LAUNCHER_TEST:-}" == native-paths ]]; then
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
WELCOME="${ROOT}/artifacts/welcome/${runtime_platform}-${runtime_arch}/narwhal-welcome"
[ -x "$WELCOME" ] || WELCOME="${ROOT}/runtime/${runtime_platform}-${runtime_arch}/bin/narwhal-welcome"
# The template is named `.desktop.in`, not `.desktop`, deliberately: it contains
# __ROOT__ placeholders and is not itself an installable desktop entry.
DESKTOP_TEMPLATE="${ROOT}/launch/narwhal3d.desktop.in"
APP_DIR="${HOME}/.local/share/applications"
DESKTOP_FILE="${APP_DIR}/narwhal3d.desktop"

MIME_XML="${ROOT}/launch/narwhal3d-3dm.xml"
PROJECT_MIME_XML="${ROOT}/launch/narwhal3d-project.xml"
MIME_DIR="${HOME}/.local/share/mime"
# File-manager previews (freedesktop thumbnailer spec): the document core's `thumbnail`
# command reads the preview image stored in .narwhal and .3dm files.
THUMBNAILER_TEMPLATE="${ROOT}/launch/narwhal3d.thumbnailer.in"
THUMBNAILER_FILE="${XDG_DATA_HOME:-${HOME}/.local/share}/thumbnailers/narwhal3d.thumbnailer"
THREE_DM_TYPE=


register_project() {
  command -v xdg-mime >/dev/null 2>&1 || return 0
  if [[ -f "$PROJECT_MIME_XML" ]] && command -v update-mime-database >/dev/null 2>&1; then
    mkdir -p "${MIME_DIR}/packages" && cp "$PROJECT_MIME_XML" "${MIME_DIR}/packages/" \
      && update-mime-database "$MIME_DIR" >/dev/null 2>&1 || true
  fi
  xdg-mime default narwhal3d.desktop application/x-narwhal3d-project >/dev/null 2>&1 || true
  echo "[narwhal3d] .narwhal projects open with Narwhal 3D"
}


register_3dm() {
  # Make a double-clicked .3dm open in this app. Stock shared-mime-info may have
  # no type for .3dm, while a desktop environment may already provide one.
  command -v xdg-mime >/dev/null 2>&1 || return 0
  local probe_dir probe type
  probe_dir="$(mktemp -d)" || return 0
  probe="${probe_dir}/probe.3dm"
  printf '3D Geometry File Format         ' > "$probe"
  type="$(xdg-mime query filetype "$probe" 2>/dev/null || true)"
  if [[ -z "$type" || "$type" == application/octet-stream || "$type" == text/plain ]]; then
    if [[ -f "$MIME_XML" ]] && command -v update-mime-database >/dev/null 2>&1; then
      mkdir -p "${MIME_DIR}/packages" && cp "$MIME_XML" "${MIME_DIR}/packages/" \
        && update-mime-database "$MIME_DIR" >/dev/null 2>&1 || true
      type="$(xdg-mime query filetype "$probe" 2>/dev/null || true)"
    fi
  fi
  rm -rf "$probe_dir"
  [[ -n "$type" && "$type" != application/octet-stream ]] || return 0
  THREE_DM_TYPE="$type"
  if ! grep -q "^MimeType=.*${type};" "$DESKTOP_FILE"; then
    sed -i "s|^MimeType=|MimeType=${type};|" "$DESKTOP_FILE"
  fi
  xdg-mime default narwhal3d.desktop "$type" >/dev/null 2>&1 || true
  echo "[narwhal3d] .3dm files ($type) open with Narwhal 3D"
}

install_thumbnailer() {
  # Only a document core that reports file previews may be named; otherwise remove any
  # entry an earlier install wrote, so the file manager never runs an incapable core.
  local core="" candidate capabilities types
  for candidate in "${NARWHAL_DOCUMENT_CORE:-}" "$LOCAL_RUNTIME_BIN/$document_core_name" \
      "$ROOT/artifacts/document-core/${runtime_platform}-${runtime_arch}/$document_core_name" \
      "$ROOT/native/document_core/target/release/$document_core_name"; do
    [[ -n "$candidate" && -x "$candidate" ]] || continue
    capabilities="$("$candidate" --capabilities 2>/dev/null || true)"
    if [[ $'\n'"$capabilities"$'\n' == *$'\nfile-preview-v1\n'* ]]; then
      core="$candidate"
      break
    fi
  done
  if [[ -z "$core" || ! -f "$THUMBNAILER_TEMPLATE" ]]; then
    rm -f "$THUMBNAILER_FILE"
    echo "[narwhal3d] no document core with file previews; file-manager thumbnails not installed"
    return 0
  fi
  types="application/x-narwhal3d-project;application/x-3dm;"
  if [[ -n "$THREE_DM_TYPE" && "$types" != *"${THREE_DM_TYPE};"* ]]; then
    types="${types}${THREE_DM_TYPE};"
  fi
  mkdir -p "$(dirname "$THUMBNAILER_FILE")" || return 0
  sed -e "s|__DOCUMENT_CORE__|${core}|g" -e "s|__MIME_TYPES__|${types}|" \
    "$THUMBNAILER_TEMPLATE" > "$THUMBNAILER_FILE"
  echo "[narwhal3d] file-manager thumbnails: $THUMBNAILER_FILE"
}

uninstall_desktop() {
  # Remove exactly what install_desktop writes for this user.
  rm -f "$DESKTOP_FILE" "$THUMBNAILER_FILE" \
    "${MIME_DIR}/packages/$(basename "$PROJECT_MIME_XML")" "${MIME_DIR}/packages/$(basename "$MIME_XML")"
  if command -v update-mime-database >/dev/null 2>&1 && [[ -d "$MIME_DIR" ]]; then
    update-mime-database "$MIME_DIR" >/dev/null 2>&1 || true
  fi
  if command -v update-desktop-database >/dev/null 2>&1 && [[ -d "$APP_DIR" ]]; then
    update-desktop-database "$APP_DIR" >/dev/null 2>&1 || true
  fi
  echo "[narwhal3d] removed the desktop entry, file types and thumbnailer"
}

install_desktop() {
  # Write a per-user desktop entry pointing at this checkout. Idempotent; never fatal.
  local template="$DESKTOP_TEMPLATE"
  if [[ ! -f "$template" ]]; then
    echo "[narwhal3d] no desktop template at $template; skipping install" >&2
    return 0
  fi
  mkdir -p "$APP_DIR" || { echo "[narwhal3d] cannot create $APP_DIR" >&2; return 0; }
  sed "s|__ROOT__|${ROOT}|g" "$template" > "$DESKTOP_FILE"
  register_project || true
  register_3dm || true
  install_thumbnailer || true
  if command -v desktop-file-validate >/dev/null 2>&1; then
    desktop-file-validate "$DESKTOP_FILE" || true
  fi
  if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database "$APP_DIR" >/dev/null 2>&1 || true
  fi
  echo "[narwhal3d] installed $DESKTOP_FILE"
}


# A mounted AppImage is temporary, so it must not install a desktop entry that points
# inside its mount. Desktop environments may integrate the AppImage itself.
if [[ "$runtime_platform" == linux ]]; then
  if [[ "${NARWHAL3D_APPIMAGE:-0}" != 1 ]]; then
    # --install: (re)write the desktop entry and exit. Otherwise, auto-install on
    # first run so the app appears in the launcher without extra steps.
    case "${1:-}" in
      --install)
        install_desktop
        exit 0
        ;;
      --uninstall)
        uninstall_desktop
        exit 0
        ;;
    esac
    # Reinstall when a template changed since the entry was written.
    if [[ ! -f "$DESKTOP_FILE" || "$DESKTOP_TEMPLATE" -nt "$DESKTOP_FILE" \
          || "$THUMBNAILER_TEMPLATE" -nt "$DESKTOP_FILE" ]]; then
      install_desktop
    fi
  elif [[ "${1:-}" == --install || "${1:-}" == --uninstall ]]; then
    echo "[narwhal3d] AppImage desktop integration is managed by the desktop environment"
    exit 0
  fi
elif [[ "${1:-}" == --install || "${1:-}" == --uninstall ]]; then
  echo "[narwhal3d] desktop integration is not implemented for $runtime_platform source builds"
  exit 0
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

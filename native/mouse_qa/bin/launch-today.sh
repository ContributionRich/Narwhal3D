#!/bin/bash
# Today's Blender-hosted app from the read-only copy $TODAY_SRC, on its own hidden display with a
# private D-Bus and an isolated HOME. Runs the runtime with the environment the native welcome
# hands it (as captured from a real welcome launch), so stderr reaches the log.
source "$(dirname "$0")/env.sh"
S=$TODAY_SRC; H=$QA_STATE/home-today; N=$S/narwhal3d/native
export DISPLAY=$("$QA_BIN/qa-display.sh" today); unset WAYLAND_DISPLAY
mkdir -p "$H"; export HOME=$H XDG_CONFIG_HOME=$H/.config XDG_DATA_HOME=$H/.local/share XDG_CACHE_HOME=$H/.cache
export NARWHAL3D_SETTINGS_FILE=$H/preferences.json NARWHAL3D_DEFER_FIRST_PRESENT=1 NARWHAL3D_STARTUP_PROTOCOL=1 \
  NARWHAL3D_STATUSBAR_HEIGHT=37 NARWHAL3D_WELCOME_UNITS=Millimeters,Centimeters,Meters,Inches,Feet \
  NARWHAL3D_BREP_WRITER=$S/artifacts/brep-writer/linux-x86_64/brep_writer-linux-x86_64 \
  NARWHAL_DOCUMENT_CORE=$S/runtime/linux-x86_64/bin/narwhal-document-core \
  NARWHAL_CDR_CORE=$N/libnarwhal_cdr_core.so NARWHAL_GEOMETRY_CORE=$N/libnarwhal_geometry_core.so \
  NARWHAL_PLATFORM_CORE=$N/libnarwhal_platform_core.so NARWHAL_PURE_CORE=$N/libnarwhal_pure_core.so \
  NARWHAL_SELECTION_CORE=$N/libnarwhal_selection_core.so NARWHAL_UI_CORE_LIBRARY=$N/libnarwhal_ui_core.so \
  LD_LIBRARY_PATH=$S/tools/blender-patched/5.2/python/lib/python3.13/site-packages/cadquery_ocp_novtk.libs
exec dbus-run-session -- nice -n 10 "$S/tools/blender-patched/blender" --factory-startup --python "$S/launch/bootstrap.py" --python "$QA_BIN/today_console_hook.py" -- "$@"

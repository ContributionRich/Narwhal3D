#!/bin/bash
# The native host on its own hidden display, private D-Bus, isolated HOME. Args pass through.
source "$(dirname "$0")/env.sh"; source "$NATIVE_ENV"
H=$QA_STATE/home-native
export DISPLAY=$("$QA_BIN/qa-display.sh" native); unset WAYLAND_DISPLAY
mkdir -p "$H"; export HOME=$H XDG_CONFIG_HOME=$H/.config XDG_DATA_HOME=$H/.local/share XDG_CACHE_HOME=$H/.cache
export LD_LIBRARY_PATH=$NW_LD NARWHAL_QA_CONSOLE_LOG=1
exec dbus-run-session -- nice -n 10 "$NATIVE_BIN" "$@"

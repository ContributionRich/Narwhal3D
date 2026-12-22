#!/bin/bash
# Print the X DISPLAY of a private, invisible QA screen (starting it if needed). Usage: qa-display.sh [name]
#
# One headless KWin (`--virtual`, never shown on the desktop) hosts a ROOTFUL Xwayland per name.
# Rootful matters, MEASURED 2026-12-21: under rootless Xwayland every XTEST event is routed through
# KWin's EIS and was silently dropped (pointer never moved), while rootful Xwayland processes XTEST
# itself; it also lets GetImage read the root and has no window manager resizing the app.
N=${1:-uiqa}
Q=${QA_STATE:-$HOME/.cache/nw-uiqa}/qa-kwin; mkdir -p "$Q/config"
W=${QA_W:-1920}; H=${QA_H:-1200}
# unit and socket names are per state dir, so parallel workers with their own QA_STATE never collide
K=$(printf %s "$Q" | md5sum | cut -c1-8)
f=$Q/display-$N
if [ -s "$f" ] && DISPLAY=$(cat "$f") timeout 3 xrandr >/dev/null 2>&1; then cat "$f"; exit 0; fi
rm -f "$f"
if [ ! -S "$XDG_RUNTIME_DIR/nw-qa-$K-compositor" ]; then
  systemctl --user stop nw-qa-$K-compositor.scope 2>/dev/null
  XDG_CONFIG_HOME=$Q/config setsid -f systemd-run --user --scope --slice=nw-cap.slice -q --unit=nw-qa-$K-compositor \
    kwin_wayland --virtual --socket nw-qa-$K-compositor --width $((W + 64)) --height $((H + 64)) >"$Q/kwin.log" 2>&1 </dev/null
  for i in $(seq 50); do [ -S "$XDG_RUNTIME_DIR/nw-qa-$K-compositor" ] && break; sleep 0.2; done
fi
systemctl --user stop nw-qa-$K-x-$N.scope 2>/dev/null
rm -f "$f.tmp"
WAYLAND_DISPLAY=nw-qa-$K-compositor setsid -f systemd-run --user --scope --slice=nw-cap.slice -q --unit=nw-qa-$K-x-$N \
  bash -c 'exec Xwayland -geometry '"${W}x${H}"' -nolisten tcp -displayfd 3 3>"$0"' "$f.tmp" >"$Q/xwayland-$N.log" 2>&1 </dev/null
for i in $(seq 50); do [ -s "$f.tmp" ] && break; sleep 0.2; done
[ -s "$f.tmp" ] || { echo "qa display $N failed" >&2; exit 1; }
echo ":$(head -1 "$f.tmp")" > "$f"; rm -f "$f.tmp"
for i in $(seq 25); do DISPLAY=$(cat "$f") timeout 3 xrandr >/dev/null 2>&1 && break; sleep 0.2; done
cat "$f"

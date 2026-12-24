#!/bin/bash
# Run scenario files against BOTH apps and pair the results.
#   parity.sh [--keep] OUTROOT SCENARIO.qa...
# Each scenario: fresh restart of both apps (unless --keep), the same steps on each app's own
# hidden display (in parallel), then for every `snap NAME`: OUTROOT/<area>/<scenario>/NAME.pair.png
# (today | native | diff, half size), the full-size shots, per-step app-log deltas, timings, and a
# row in OUTROOT/INDEX.md. <area> is the scenario's directory name.
source "$(dirname "$0")/env.sh"
keep=0; [ "$1" = --keep ] && { keep=1; shift; }
OUT=$1; shift
mkdir -p "$OUT"; IDX=$OUT/INDEX.md
[ -f "$IDX" ] || printf '# Native vs today parity index\n\n| area | scenario | step | today settle | native settle | diff px | pair |\n|---|---|---|---|---|---|---|\n' > "$IDX"
for SC in "$@"; do
  area=$(basename "$(dirname "$SC")"); name=$(basename "$SC" .qa); D=$OUT/$area/$name
  mkdir -p "$D/today" "$D/native"
  [ $keep = 1 ] || "$QA_BIN/start-both.sh" || { echo "| $area | $name | START FAILED | | | | |" >> "$IDX"; continue; }
  for app in today native; do
    { printf 'window Narwhal\nanchors %s\nout %s\napplog %s\n' "$QA_ROOT/anchors/$app.txt" "$D/$app" "$QA_STATE/logs/$app.log"
      cat "$SC"; } > "$D/$app/script.qa"
    ( export DISPLAY=$("$QA_BIN/qa-display.sh" $app)
      timeout 600 "$MOUSE_QA" "$D/$app/script.qa" > "$D/$app/run.txt" 2>&1; echo "EXIT $?" >> "$D/$app/run.txt"
      # crash / freeze witness after the run
      pid=$(for p in $(pgrep -x narwhal-host) $(pgrep -x blender); do tr '\0' '\n' < /proc/$p/environ 2>/dev/null | grep -qx "HOME=$QA_STATE/home-$app" && echo $p; done | head -1)
      echo "APP pid=${pid:-GONE} state=$( [ -n "$pid" ] && awk '{print $3}' /proc/$pid/stat)" >> "$D/$app/run.txt" ) &
  done
  wait
  for t in "$D"/today/*.png; do
    [ -e "$t" ] || continue; s=$(basename "$t" .png); n=$D/native/$s.png
    [ -f "$n" ] || { echo "| $area | $name | $s | | MISSING | | |" >> "$IDX"; continue; }
    px=$(magick compare -metric AE -fuzz 6% -highlight-color red -lowlight-color "rgba(0,0,0,0)" -compose src "$t" "$n" "$D/$s.diff.png" 2>&1 >/dev/null | cut -d' ' -f1)
    magick "$t" "$n" "$D/$s.diff.png" +append -resize 50% "$D/$s.pair.png"
    st=$(grep "RESULT snap $s " "$D/today/run.txt" | sed 's/.*settle=\([^ ]*\).*/\1/')
    sn=$(grep "RESULT snap $s " "$D/native/run.txt" | sed 's/.*settle=\([^ ]*\).*/\1/')
    echo "| $area | $name | $s | $st | $sn | $px | $D/$s.pair.png |" >> "$IDX"
  done
  # console transcripts (opt-in echo in both apps), in step order, and their diff
  for app in today native; do
    : > "$D/console.$app.txt"
    for l in $(ls "$D/$app"/*.log 2>/dev/null | sort); do
      # "[console-replace]": Enter accepted a completion; the line replaces the raw echo.
      awk -v p="$(basename "$l" .log): " '/^\[console\] /{sub(/^\[console\] /,""); a[++n]=$0}
        /^\[console-replace\] /{sub(/^\[console-replace\] /,""); if(n) a[n]=$0; else a[++n]=$0}
        END{for(i=1;i<=n;i++) print p a[i]}' "$l" >> "$D/console.$app.txt"
    done
  done
  diff "$D/console.today.txt" "$D/console.native.txt" > "$D/console.diff" && rm -f "$D/console.diff"
  for app in today native; do grep -E "^(mouse-qa|EXIT [^0]|APP pid=GONE)" "$D/$app/run.txt" | sed "s/^/| $area | $name | $app: /;s/$/ | | | | |/" >> "$IDX"; done
done

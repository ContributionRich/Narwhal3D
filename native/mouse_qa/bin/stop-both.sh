#!/bin/bash
# Stop only the app instances this harness started (matched by their isolated HOME / source path).
source "$(dirname "$0")/env.sh"
for p in $(pgrep -x narwhal-host) $(pgrep -x blender); do
  if tr '\0' '\n' < /proc/$p/environ 2>/dev/null | grep -qx "HOME=$QA_STATE/home-\(today\|native\)"; then kill $p; fi
done
sleep 2

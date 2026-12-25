#!/usr/bin/env bash
# Primary launcher for Narwhal 3D.
#
# Starts the native welcome supervisor, which is the startup entry: it admits the
# required native cores, resolves a document argument (`./narwhal3d.sh model.3dm`, the
# desktop entry's `%f`) and starts the native host (narwhal-host). The Blender-based
# host has been removed; NARWHAL3D_HOST=blender is refused by name.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# The welcome entry: a development build staged under artifacts/welcome/<platform>-<arch>/,
# else the packaged one in runtime/<platform>-<arch>/bin/: the first that runs on this
# machine (cross-built entries for other machines cannot answer --probe here).
WELCOME=
for candidate in "$ROOT"/artifacts/welcome/*/narwhal-welcome "$ROOT"/runtime/*/bin/narwhal-welcome; do
  if [[ -x "$candidate" ]] && "$candidate" --probe >/dev/null 2>&1; then
    WELCOME="$candidate"
    break
  fi
done
if [[ -x "$WELCOME" ]]; then
  # The welcome entry does the whole launch (native/welcome launch.rs): the
  # BrepWriterMissing refusal, the NARWHAL3D_LAUNCHER_TEST=native-paths report, the
  # libraries, runtime and launch environment, desktop integration (--install,
  # --uninstall, refresh; not inside an AppImage), and finally it becomes the supervising
  # welcome window. There is no direct runtime start (docs/NATIVE_STARTUP.md).
  exec "$WELCOME" --launch --root "$ROOT" --entry "$WELCOME" -- "$@"
fi
echo "[narwhal3d] native startup entry (narwhal-welcome) not found in $ROOT/artifacts/welcome or $ROOT/runtime; build it with scripts/setup_dev_native.sh. No modeling window was opened." >&2
exit 2

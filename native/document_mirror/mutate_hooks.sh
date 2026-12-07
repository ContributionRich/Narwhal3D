#!/usr/bin/env bash
# Hook mutation qualification: each model.py mirror hook is dropped in a COPY of the
# source tree (outside the project) and the headless host exit test must go RED.
#
#   native/document_mirror/mutate_hooks.sh --blender BLENDER [--adapter LIB --fault-adapter LIB] [--work DIR]
#                                          [--rhino3dm SITE --observer-dir DIR]
#
# --fault-adapter is the adapter built with `--fault compensation` (registry invalidation).
# --rhino3dm runs every host test under that installer-made SDK prefix (first on PYTHONPATH,
# Blender --python-use-system-env); --observer-dir is the observer pair qualified against it,
# copied instead of this checkout's staged pair. A mutant then counts RED only if the test
# first proved it ran under that SDK with its selection marker honoured.
#
# Requires NARWHAL_DOCUMENT_MIRROR (qualified library) and the host's native-core env.
set -euo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$HERE/../.." && pwd)"
BLENDER=""; ADAPTER=""; FAULT_ADAPTER=""; RHINO3DM=""; OBSERVER_DIR=""
WORK="${NARWHAL_MIRROR_WORK:-/var/tmp/nw-document-mirror}/hook-mutants"
while [[ $# -gt 0 ]]; do
    case "$1" in
        --blender) BLENDER="$2"; shift 2 ;;
        --adapter) ADAPTER="$2"; shift 2 ;;
        --fault-adapter) FAULT_ADAPTER="$2"; shift 2 ;;
        --work) WORK="$2"; shift 2 ;;
        --rhino3dm) RHINO3DM="$2"; shift 2 ;;
        --observer-dir) OBSERVER_DIR="$2"; shift 2 ;;
        *) echo "unknown option: $1" >&2; exit 2 ;;
    esac
done
[[ -n "$BLENDER" && -n "${NARWHAL_DOCUMENT_MIRROR:-}" ]] || { echo "--blender and NARWHAL_DOCUMENT_MIRROR are required" >&2; exit 2; }
[[ -z "$RHINO3DM" && -z "$OBSERVER_DIR" ]] || [[ -d "$RHINO3DM/rhino3dm" && -f "$OBSERVER_DIR/build.json" ]] \
    || { echo "--rhino3dm SITE and --observer-dir DIR (a qualified pair) go together" >&2; exit 2; }
case "$(realpath -m "$WORK")/" in "$ROOT"/*) echo "work must be outside the project" >&2; exit 1 ;; esac
rm -rf "$WORK"; mkdir -p "$WORK/root"
# Sources only: no git metadata, build targets or tool trees; the observer pair is copied.
rsync -a --exclude .git --exclude 'target/' --exclude '/tools' --exclude '/vendor' --exclude '/More_Data' \
    --exclude '/artifacts' --exclude __pycache__ "$ROOT/" "$WORK/root/"
mkdir -p "$WORK/root/artifacts"
if [[ -n "$OBSERVER_DIR" ]]; then
    mkdir -p "$WORK/root/artifacts/document-observer"
    cp -r "$OBSERVER_DIR" "$WORK/root/artifacts/document-observer/linux-x86_64"
else
    cp -r "$ROOT/artifacts/document-observer" "$WORK/root/artifacts/"
fi
# The staged automation product (group records use its workflow library), when present.
[[ ! -d "$ROOT/artifacts/automation" ]] || cp -r "$ROOT/artifacts/automation" "$WORK/root/artifacts/"
SDK_ENV=(); SDK_FLAGS=()
if [[ -n "$RHINO3DM" ]]; then
    SDK_ENV=(PYTHONPATH="$RHINO3DM${PYTHONPATH:+:$PYTHONPATH}" PYTHONNOUSERSITE=1 NARWHAL_MIRROR_TEST_SDK="$RHINO3DM")
    SDK_FLAGS=(--python-use-system-env)
fi
MODEL="$WORK/root/narwhal3d/model.py"
cp "$MODEL" "$WORK/model.py.orig"
COMMANDS="$WORK/root/narwhal3d/commands.py"
cp "$COMMANDS" "$WORK/commands.py.orig"
REGISTRY="$WORK/root/narwhal3d/document_object_registry.py"
cp "$REGISTRY" "$WORK/registry.py.orig"

mutant() {   # mutant NAME MODE(python|adapter|compensation) ANCHOR [REPLACEMENT]
    local name="$1" mode="$2" anchor="$3" replacement="${4:-pass  # hook mutant}"
    cp "$WORK/model.py.orig" "$MODEL"; cp "$WORK/commands.py.orig" "$COMMANDS"; cp "$WORK/registry.py.orig" "$REGISTRY"
    local target="$MODEL"
    grep -qF -- "$anchor" "$MODEL" || target="$COMMANDS"
    grep -qF -- "$anchor" "$target" || target="$REGISTRY"
    [[ "$(grep -cF -- "$anchor" "$target")" == 1 ]] || { echo "nonunique/missing anchor in $name: $anchor" >&2; exit 1; }
    OLD="$anchor" NEW="$replacement" perl -0pi -e 's/\Q$ENV{OLD}\E/$ENV{NEW}/' "$target"
    local env=(NARWHAL_MIRROR_TEST_ROOT="$WORK/root" "${SDK_ENV[@]}")
    [[ "$mode" == adapter ]] && env+=(NARWHAL_DOCUMENT_ADAPTER="$ADAPTER")
    [[ "$mode" == compensation ]] && env+=(NARWHAL_DOCUMENT_ADAPTER="$FAULT_ADAPTER" NARWHAL_MIRROR_HOST_FAULT=compensation)
    set +e
    env "${env[@]}" timeout 600 nice -n 19 "$BLENDER" -b --factory-startup "${SDK_FLAGS[@]}" --python-exit-code 1 \
        --python "$WORK/root/spike/test_native_document_mirror_host.py" > "$WORK/$name.log" 2>&1
    local code=$?
    set -e
    local provenance=1
    if [[ -n "$RHINO3DM" ]]; then
        grep -q "^ok   the snapshot SDK prefix supplied rhino3dm" "$WORK/$name.log" \
            && grep -q "^ok   the snapshot SDK selection marker is honoured" "$WORK/$name.log" || provenance=0
    fi
    if [[ $code == 1 && $provenance == 1 ]] && grep -q "^FAIL " "$WORK/$name.log" && ! grep -q "^FAIL unexpected exception" "$WORK/$name.log"; then
        echo "HOOK MUTANT $name: RED ($(grep -m1 '^FAIL ' "$WORK/$name.log" | cut -c1-160))"
    else
        echo "HOOK MUTANT $name SURVIVED or crashed (exit $code); see $WORK/$name.log" >&2; exit 1
    fi
}

mutant drop-new python 'self._mirror_event("new")'
mutant registry-keeps-no-witness python "return bool(os.environ.get('NARWHAL_DOCUMENT_MIRROR'))" 'return False'
mutant drop-record-end python 'self.model._mirror_event("record_end")    # stage-1 mirror; no-op unless opted in'
mutant drop-snapshot python 'self._mirror_event("snapshot")'
mutant drop-restore python 'self._mirror_event("restore")'
mutant drop-normalize-order python 'self._mirror_event("normalize_order")'
mutant drop-replaced-file python 'self._mirror_event("replaced")'
mutant drop-replaced-backing python 'self._mirror_event("backing_replaced")'
mutant drop-saved python 'self._mirror_event("saved")'
if [[ -n "$ADAPTER" ]]; then
    mutant drop-native-edit adapter 'm._mirror_event("native_edit")'
fi
if [[ -n "$FAULT_ADAPTER" ]]; then
    mutant drop-rebuild compensation 'self._mirror_event("rebuild")'
    # the measured bug: an unknown-extent native edit (a failed compensation) returned early
    mutant unknown-extent-returns-early compensation '_JOURNAL["all"] += 1                   # unknown extent: consumers (and the mirror) walk' '_JOURNAL["all"] += 1; return'
fi
cp "$WORK/model.py.orig" "$MODEL"; cp "$WORK/commands.py.orig" "$COMMANDS"; cp "$WORK/registry.py.orig" "$REGISTRY"
echo "ALL HOOK MUTANTS RED"

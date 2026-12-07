#!/usr/bin/env bash
# Compiled mutation qualification of the rhino3dm document-snapshot patch.
#
#   rhino3dm_patches/mutate.sh --tree-out DIR --mirror LIB --python PY --document-core CLI
#
# DIR is a patched build kept by `build_rhino3dm.sh --keep-build --out DIR`. Each mutant
# edits bnd_narwhal_snapshot.cpp IN THAT SCRATCH TREE (exact, unique anchors; the patch file
# is never edited), rebuilds incrementally, and must turn ONE named mirror parity test
# assertion-RED with the mutated host first on sys.path. The file is then restored, the
# module rebuilt, and it must be byte-identical to the original build (reproducibility) and
# the whole parity suite GREEN. Finally the STOCK host (no entry point) must be refused by
# name without touching the live document (test_parity.py runs that case in a child).
set -euo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$HERE/.." && pwd)"
OUT="" MIRROR="" PY="" CORE=""
while [[ $# -gt 0 ]]; do
    case "$1" in
        --tree-out) OUT="$2"; shift 2 ;;
        --mirror) MIRROR="$2"; shift 2 ;;
        --python) PY="$2"; shift 2 ;;
        --document-core) CORE="$2"; shift 2 ;;
        *) echo "unknown option: $1" >&2; exit 2 ;;
    esac
done
[[ -n "$OUT" && -n "$MIRROR" && -n "$PY" && -n "$CORE" ]] || { echo "--tree-out, --mirror, --python and --document-core are required" >&2; exit 2; }
SRC="$OUT/tree/src/bindings/bnd_narwhal_snapshot.cpp"
SO="$OUT/site/rhino3dm/_rhino3dm.cpython-313-x86_64-linux-gnu.so"
[[ -f "$SRC" && -f "$SO" ]] || { echo "no kept patched build under $OUT (build_rhino3dm.sh --keep-build)" >&2; exit 1; }
ORIGINAL="$(sha256sum "$SO" | cut -d' ' -f1)"
LOGS="$OUT/mutants"; rm -rf "$LOGS"; mkdir -p "$LOGS"
cp "$SRC" "$LOGS/pristine.cpp"
restore() { cp "$LOGS/pristine.cpp" "$SRC"; }
trap restore EXIT
KILLED=()

parity() {   # parity LOG [CASE]: run test_parity.py with the scratch module first on sys.path
    local log="$1"; shift
    set +e
    PYTHONPATH="$OUT/site${PYTHONPATH:+:$PYTHONPATH}" TMPDIR=/var/tmp timeout 600 "$PY" -B \
        "$ROOT/native/document_mirror/test_parity.py" --library "$MIRROR" --document-core "$CORE" "$@" > "$log" 2>&1
    local code=$?
    set -e
    return $code
}

mutant() {   # mutant NAME CASE OLD NEW
    local name="$1" case="$2" old="$3" new="$4"
    restore
    [[ "$(grep -cF -- "$old" "$SRC")" == 1 ]] || { echo "nonunique/missing anchor in $name: $old" >&2; exit 1; }
    OLD="$old" NEW="$new" perl -0pi -e 's/\Q$ENV{OLD}\E/$ENV{NEW}/' "$SRC"
    "$HERE/build_rhino3dm.sh" --rebuild --out "$OUT" > "$LOGS/$name.build" 2>&1 \
        || { echo "build failed, not a kill: $name" >&2; tail -20 "$LOGS/$name.build" >&2; exit 1; }
    local code=0
    parity "$LOGS/$name.log" --case "$case" || code=$?
    if [[ $code == 1 ]] && grep -q "^FAIL:" "$LOGS/$name.log" && grep -q AssertionError "$LOGS/$name.log" \
            && ! grep -q "^ERROR:" "$LOGS/$name.log"; then
        echo "MUTANT $name -> $case: assertion RED ($(grep -m1 -E '^AssertionError' "$LOGS/$name.log" | cut -c1-160))"
        KILLED+=("$name")
    else
        echo "MUTANT $name SURVIVED $case or crashed (exit $code); see $LOGS/$name.log" >&2; exit 1
    fi
}

# The entry point takes the SAVE path first (what File3dm.Encode does): it stamps a
# never-saved document's revision history and appends RDK user data.
mutant entry-calls-write test_only_declared_live_change \
    'if (const int rc = build(*bound->m_model, out)) return rc;' \
    '{ ON_Write3dmBufferArchive save(0, 0, 80, ON::Version()); const_cast<ONX_Model&>(*bound->m_model).Write(save, 80, nullptr); }
    if (const int rc = build(*bound->m_model, out)) return rc;'
# The entry point drops a table of document state.
mutant entry-drops-document-strings test_snapshot_is_complete_against_rhino3dm_encode \
    'if (const ON_DocumentUserStringList* list = model.*get(StringsTag())) {' \
    'if (const ON_DocumentUserStringList* list = nullptr) {'
mutant entry-drops-rdk-xml test_snapshot_is_complete_against_rhino3dm_encode \
    'if (render.*get(RenderPrivateTag())) {' 'if (false) {'
mutant entry-drops-settings-content test_snapshot_is_complete_against_rhino3dm_encode \
    'if (rc == 0) rc = b.add_archive(2, model.m_settings);' \
    'if (rc == 0) rc = b.add_archive(2, ON_3dmSettings::Default);'

restore
"$HERE/build_rhino3dm.sh" --rebuild --out "$OUT" > "$LOGS/restored.build" 2>&1
RESTORED="$(sha256sum "$SO" | cut -d' ' -f1)"
[[ "$RESTORED" == "$ORIGINAL" ]] || { echo "restored module differs from the original build ($RESTORED != $ORIGINAL)" >&2; exit 1; }
echo "restored module byte-identical to the original build ($ORIGINAL)"
parity "$LOGS/restored.log" || { echo "restored parity suite FAILED; see $LOGS/restored.log" >&2; exit 1; }
tail -1 "$LOGS/restored.log"
echo "ALL ${#KILLED[@]} RHINO3DM PATCH MUTANTS RED, restored GREEN"

#!/usr/bin/env bash
# Compiled mutation qualification for _narwhal_document_adapter.
#
#   native/document_adapter/mutate.sh --core LIB [--python PY]
#
# Each mutant is a copy of adapter.cpp with exact, unique anchors replaced (the
# production file is never edited), built under /var/tmp/nw-document-adapter/mutants/,
# and run against ONE named test that must go assertion-RED (exit 1, "FAIL:",
# AssertionError, no "ERROR:"). A build failure is NOT a kill. The unmodified source
# is then rebuilt and the whole suite must be GREEN.
set -euo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$HERE/../.." && pwd)"
PY="$ROOT/tools/blender-patched/5.2/python/bin/python3.13"
CORE=""
WORK=/var/tmp/nw-document-adapter/mutants
while [[ $# -gt 0 ]]; do
    case "$1" in
        --core) CORE="$2"; shift 2 ;;
        --python) PY="$2"; shift 2 ;;
        --work) WORK="$2"; shift 2 ;;
        *) echo "unknown option: $1" >&2; exit 2 ;;
    esac
done
[[ -n "$CORE" ]] || { echo "--core is required" >&2; exit 2; }
rm -rf "$WORK"; mkdir -p "$WORK"
SOURCE_HASH="$(sha256sum "$HERE/adapter.cpp" | cut -d' ' -f1)"

mutant() {   # mutant NAME TEST OLD NEW [OLD NEW]...
    local name="$1" case="$2"; shift 2
    local dir="$WORK/$name"; mkdir -p "$dir"
    cp "$HERE/adapter.cpp" "$dir/adapter.cpp"
    while [[ $# -gt 0 ]]; do
        local old="$1" new="$2"; shift 2
        [[ "$(grep -cF -- "$old" "$dir/adapter.cpp")" == 1 ]] || { echo "nonunique anchor in $name: $old" >&2; exit 1; }
        OLD="$old" NEW="$new" perl -0pi -e 's/\Q$ENV{OLD}\E/$ENV{NEW}/' "$dir/adapter.cpp"
    done
    "$HERE/build.sh" --source "$dir/adapter.cpp" --out "$dir" > "$dir/build.out" 2>&1 \
        || { echo "build failed, not a kill: $name" >&2; cat "$dir/build.out" >&2; exit 1; }
    set +e
    timeout 120 "$PY" -B "$HERE/test_adapter.py" --library "$dir/_narwhal_document_adapter.so" \
        --core "$CORE" --case "$case" > "$dir/test.log" 2>&1
    local code=$?
    set -e
    if [[ $code == 1 ]] && grep -q "^FAIL:" "$dir/test.log" && grep -q AssertionError "$dir/test.log" \
            && ! grep -q "^ERROR:" "$dir/test.log"; then
        echo "MUTANT $name -> $case: assertion RED ($(grep -m1 -E '^AssertionError' "$dir/test.log"))"
    else
        echo "MUTANT $name SURVIVED or crashed (exit $code); see $dir/test.log" >&2; exit 1
    fi
}

mutant skip-claim test_duplicate_apply_refused_without_insertion \
    'const int32_t claimed = a.claim(session, &claim);' \
    'const int32_t claimed = NC_OK; claim.effect_kind = NC_EFFECT_CREATE_POINT; claim.effect_revision = info.revision;'
mutant skip-compensation test_verification_failure_compensates \
    'if (compensate()) {' 'if (true) {'
mutant publish-unverified test_verification_failure_compensates \
    'if (attributes->m_layer_index != layer) throw' 'if (false) throw'
mutant admit-python test_python_function_originals_refused \
    'if (PyFunction_Check(value) || PyObject_HasAttrString(value, "__code__"))' 'if (false)' \
    'if (!is_pybind_builtin(target))' 'if (false)'
mutant load-second-copy test_refuses_when_core_not_loaded \
    'dlopen(core_path, RTLD_NOW | RTLD_NOLOAD)' 'dlopen(core_path, RTLD_NOW)'
# DELETE_OBJECTS (#234 slice 2)
mutant delete-skip-claim test_stale_and_repeated_delivery_refused_without_change \
    'const int32_t claim_status = a.claim(session, &claim);' \
    'const int32_t claim_status = NC_OK; claim.effect_kind = NC_EFFECT_DELETE_OBJECTS; claim.effect_revision = info.revision;'
mutant delete-skip-disagreement test_registry_document_disagreement_refused_before_any_deletion \
    'if (!live.count(id)) return refuse(' 'if (false) return refuse('
mutant delete-no-dedupe test_duplicate_names_delete_once \
    'if (!id.empty() && seen.insert(id).second)' 'if (!id.empty() && (seen.insert(id), true))'
mutant delete-wrong-count test_exact_delete \
    'std::to_string(ids.size()));' 'std::to_string(names().size()));'
mutant delete-empty-publishes test_missing_names_apply_zero_without_sdk_calls \
    'if (ids.empty()) {' 'if (false) {'
# HIDE/LOCK/SHOW/UNLOCK (#234 slice 3)
mutant mode-skip-claim test_stale_claim_and_wrong_effect_refused_without_change \
    'const int32_t mode_claim = a.claim(session, &claim);' \
    'const int32_t mode_claim = NC_OK; claim.effect_kind = NC_EFFECT_HIDE_OBJECTS; claim.effect_revision = info.revision;'
mutant mode-case-sensitive test_hide_by_name_matches_every_object_case_insensitively \
    'const std::string key = lower(o.name);' 'const std::string key = o.name;'
mutant mode-unlock-touches-hidden test_lock_then_unlock_all_locked \
    'const int from = kind == NC_EFFECT_SHOW_HIDDEN ? 1 : 2;' 'const int from = kind == NC_EFFECT_SHOW_HIDDEN ? 1 : 0;'
mutant mode-unjournalled test_hide_by_name_matches_every_object_case_insensitively \
    'if (!written.empty()) {' 'if (false) {'
mutant mode-wrong-kind-admitted test_stale_claim_and_wrong_effect_refused_without_change \
    'if (kind < NC_EFFECT_HIDE_OBJECTS || kind > NC_EFFECT_UNLOCK_LOCKED ||' 'if (false ||'
# TRANSLATE_OBJECTS (#234 transform slice)
mutant translate-skip-claim test_stale_and_wrong_effect_refused_without_change \
    'const int32_t move_claim = a.claim(session, &claim);' \
    'const int32_t move_claim = NC_OK; claim.effect_kind = NC_EFFECT_TRANSLATE_OBJECTS; claim.effect_revision = info.revision;'
mutant translate-moves-tagged test_tagged_geometry_is_not_native_and_nothing_changes \
    'if (tagged != 0)' 'if (false)'
mutant translate-wrong-vector test_exact_translation_of_untagged_geometry \
    'call(a.translation, {dx, dy, dz}' 'call(a.translation, {dx, dz, dy}' \
    'if (!near(n.m_min[k], b.m_min[k] + d[k]) || !near(n.m_max[k], b.m_max[k] + d[k]))' 'if (false)'
mutant translate-unjournalled test_exact_translation_of_untagged_geometry \
    '+ ",\"ids\":[" + moves + "],\"moved\":false}");' '+ ",\"ids\":[],\"moved\":false}");'

restored="$WORK/restored"; mkdir -p "$restored"
"$HERE/build.sh" --out "$restored" > "$restored/build.out" 2>&1
timeout 300 "$PY" -B "$HERE/test_adapter.py" --library "$restored/_narwhal_document_adapter.so" \
    --core "$CORE" > "$restored/test.log" 2>&1 || { echo "restored build is not GREEN" >&2; cat "$restored/test.log" >&2; exit 1; }
grep -qE "^OK( \(skipped=[0-9]+\))?$" "$restored/test.log" || { echo "restored suite did not report OK" >&2; exit 1; }
[[ "$(sha256sum "$HERE/adapter.cpp" | cut -d' ' -f1)" == "$SOURCE_HASH" ]] || { echo "production source changed during mutation" >&2; exit 1; }
echo "RESTORED GREEN $(grep -E '^Ran ' "$restored/test.log")"

#!/usr/bin/env bash
# Compiled mutation qualification for _narwhal_document_adapter.
#
#   native/document_adapter/mutate.sh --core LIB [--python PY] [--work DIR] [--reuse-builds DIR]
#
# Each mutant is a copy of adapter.cpp with exact, unique anchors replaced (the
# production file is never edited), built under /var/tmp/nw-document-adapter/mutants/,
# and run against ONE named test that must go assertion-RED (exit 1, "FAIL:",
# AssertionError, no "ERROR:"). A build failure is NOT a kill. The unmodified source
# is then rebuilt and the whole suite must be GREEN.
#
# --reuse-builds DIR (Linux): a second campaign over the same compiled mutants, e.g. the
# same assertions under another rhino3dm SDK. Each mutant's library is taken from DIR, a
# completed campaign's --work, only when its mutated adapter.cpp is byte-identical to the
# one generated here and every build input (build.sh, its pinned headers, PIC archives,
# CPython headers, compiler) hashes the same; any difference refuses the whole run. Builds
# are SDK-independent: build.sh never reads PYTHONPATH or the installed rhino3dm.
#
# Windows: run from Git Bash with --python <runtime python.exe> --work <dir>; builds go
# through build.ps1, whose inputs come from its NARWHAL_* environment variables.
set -euo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$HERE/../.." && pwd)"
PY="$ROOT/tools/blender-patched/5.2/python/bin/python3.13"
CORE=""
WORK=/var/tmp/nw-document-adapter/mutants
REUSE=""
while [[ $# -gt 0 ]]; do
    case "$1" in
        --core) CORE="$2"; shift 2 ;;
        --python) PY="$2"; shift 2 ;;
        --work) WORK="$2"; shift 2 ;;
        --reuse-builds) REUSE="$2"; shift 2 ;;
        *) echo "unknown option: $1" >&2; exit 2 ;;
    esac
done
[[ -n "$CORE" ]] || { echo "--core is required" >&2; exit 2; }
rm -rf "$WORK"; mkdir -p "$WORK"
case "$(uname -s)" in MINGW*|MSYS*) WINDOWS=1; LIBRARY=_narwhal_document_adapter.pyd ;;
                      *) WINDOWS=""; LIBRARY=_narwhal_document_adapter.so ;; esac
native() { if [[ -n "$WINDOWS" ]]; then cygpath -w "$1"; else printf '%s' "$1"; fi; }
build() {   # build SOURCE OUT
    if [[ -n "$WINDOWS" ]]; then
        powershell.exe -NoProfile -ExecutionPolicy Bypass -File "$(native "$HERE/build.ps1")" \
            -Source "$(native "$1")" -Out "$(native "$2")"
    else
        "$HERE/build.sh" --source "$1" --out "$2"
    fi
}
SOURCE_HASH="$(sha256sum "$HERE/adapter.cpp" | cut -d' ' -f1)"
# Everything build.sh compiles against, except the adapter source itself.
build_inputs() {
    local work="${NARWHAL_OBSERVER_WORK:-/var/tmp/nw-document-observer}"
    local pyinc="${NARWHAL_PYTHON_INCLUDE:-$ROOT/tools/cpython-3.13-include/python3.13}"
    [[ -f "$pyinc/Python.h" ]] || pyinc="$ROOT/tools/blender-src/lib/linux_x64/python/include/python3.13"
    {
        sha256sum "$HERE/build.sh" "$work/rhino3dm-8.35.0.tar.gz" \
            "$work/on-observe-pic/libopennurbsStatic.a" "$work/on-observe-pic/android_uuid/libandroid_uuid.a" \
            "$work/on-observe-pic/freetype263/libopennurbs_public_freetype.a" "$work/on-observe-pic/zlib/libzlib.a"
        find "$pyinc" "$ROOT/native/command_core/include" "$work/rhino3dm-8.35.0/src/bindings" \
            "$work/rhino3dm-8.35.0/src/lib/pybind11/include" -type f -print0 | sort -z | xargs -0 sha256sum
        g++ --version
    } | sha256sum | cut -d' ' -f1
}
INPUTS=""
[[ -n "$WINDOWS" ]] || INPUTS="$(build_inputs)"
if [[ -n "$REUSE" ]]; then
    [[ -z "$WINDOWS" ]] || { echo "--reuse-builds is Linux-only" >&2; exit 2; }
    [[ "$(realpath -m "$REUSE")" != "$(realpath -m "$WORK")" ]] || { echo "--reuse-builds must differ from --work" >&2; exit 2; }
    [[ -f "$REUSE/inputs.sha256" && -f "$REUSE/restored/adapter.cpp" ]] \
        || { echo "--reuse-builds $REUSE is not a completed campaign" >&2; exit 1; }
    [[ "$(cat "$REUSE/inputs.sha256")" == "$INPUTS" ]] \
        || { echo "build inputs changed since $REUSE; refusing to reuse its builds" >&2; exit 1; }
fi
# build or reuse: build_or_reuse NAME SOURCE OUT
build_or_reuse() {
    local name="$1" source="$2" out="$3"
    if [[ -z "$REUSE" ]]; then
        build "$source" "$out"
    elif cmp -s "$REUSE/$name/adapter.cpp" "$source" && [[ -f "$REUSE/$name/$LIBRARY" ]]; then
        cp "$REUSE/$name/$LIBRARY" "$out/$LIBRARY"
        echo "REUSED $REUSE/$name/$LIBRARY $(sha256sum "$out/$LIBRARY" | cut -d' ' -f1)"
    else
        echo "no identical compiled mutant $name in $REUSE" >&2; return 1
    fi
}

mutant() {   # mutant NAME TEST OLD NEW [OLD NEW]...
    local name="$1" case="$2"; shift 2
    local dir="$WORK/$name"; mkdir -p "$dir"
    cp "$HERE/adapter.cpp" "$dir/adapter.cpp"
    while [[ $# -gt 0 ]]; do
        local old="$1" new="$2"; shift 2
        [[ "$(grep -cF -- "$old" "$dir/adapter.cpp")" == 1 ]] || { echo "nonunique anchor in $name: $old" >&2; exit 1; }
        OLD="$old" NEW="$new" perl -0pi -e 's/\Q$ENV{OLD}\E/$ENV{NEW}/' "$dir/adapter.cpp"
    done
    build_or_reuse "$name" "$dir/adapter.cpp" "$dir" > "$dir/build.out" 2>&1 \
        || { echo "build failed, not a kill: $name" >&2; cat "$dir/build.out" >&2; exit 1; }
    set +e
    timeout 120 "$PY" -B "$(native "$HERE/test_adapter.py")" --library "$(native "$dir/$LIBRARY")" \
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

mutant index-drops-master-key test_index_carries_master_keys \
    'const auto key = master_key(*component->Geometry(nullptr));' 'const std::string key;'
mutant skip-claim test_duplicate_and_stale_deliveries_change_nothing \
    'const int32_t claimed = a.claim(session, &claim);' \
    'const int32_t claimed = NC_OK; claim.effect_kind = NC_EFFECT_CREATE_POINT; claim.effect_revision = info.revision;'
mutant skip-compensation test_verification_failure_compensates \
    'if (compensate()) {' 'if (true) {'
mutant publish-unverified test_verification_failure_compensates \
    'if (attributes->m_layer_index != layer) throw' 'if (false) throw'
mutant admit-python test_python_function_originals_refused \
    'if (PyFunction_Check(value) || PyObject_HasAttrString(value, "__code__"))' 'if (false)' \
    'if (!is_pybind_builtin(target))' 'if (false)'
if [[ -n "$WINDOWS" ]]; then
    mutant load-second-copy test_refuses_when_core_not_loaded \
        'if (!GetModuleHandleExW(0, wide.c_str(), &module)) return nullptr;' \
        'module = LoadLibraryW(wide.c_str()); if (!module) return nullptr;'
else
    mutant load-second-copy test_refuses_when_core_not_loaded \
        'dlopen(utf8_path, RTLD_NOW | RTLD_NOLOAD)' 'dlopen(utf8_path, RTLD_NOW)'
fi
# DELETE_OBJECTS (#234 slice 2)
mutant delete-skip-claim test_duplicate_and_stale_deliveries_change_nothing \
    'const int32_t claim_status = a.claim(session, &claim);' \
    'const int32_t claim_status = NC_OK; claim.effect_kind = NC_EFFECT_DELETE_OBJECTS; claim.effect_revision = info.revision;'
mutant delete-skip-disagreement test_registry_document_disagreement_refused_before_any_deletion \
    'if (!live.count(id)) return refuse(' 'if (false) return refuse('
mutant delete-no-dedupe test_duplicate_names_delete_once \
    'if (!id.empty() && seen.insert(id).second)' 'if (!id.empty() && (seen.insert(id), true))'
mutant delete-wrong-count test_exact_delete \
    'std::to_string(ids.size()));' 'std::to_string(names().size()));'
mutant delete-empty-publishes test_missing_names_change_nothing_without_sdk_calls \
    'if (ids.empty()) {' 'if (false) {'
# HIDE/LOCK/SHOW/UNLOCK (#234 slice 3)
mutant mode-skip-claim test_duplicate_and_stale_deliveries_change_nothing \
    'const int32_t mode_claim = a.claim(session, &claim);' \
    'const int32_t mode_claim = NC_OK; claim.effect_kind = NC_EFFECT_HIDE_OBJECTS; claim.effect_revision = info.revision;'
mutant mode-case-sensitive test_hide_by_name_matches_every_object_case_insensitively \
    'const std::string key = lower(o.name);' 'const std::string key = o.name;'
mutant mode-unlock-touches-hidden test_lock_then_unlock_all_locked \
    'const int from = kind == NC_EFFECT_SHOW_HIDDEN ? 1 : 2;' 'const int from = kind == NC_EFFECT_SHOW_HIDDEN ? 1 : 0;'
mutant mode-unjournalled test_hide_by_name_matches_every_object_case_insensitively \
    'if (!written.empty()) {' 'if (false) {'
mutant mode-wrong-kind-admitted test_wrong_effect_refused_without_change \
    'if (kind < NC_EFFECT_HIDE_OBJECTS || kind > NC_EFFECT_UNLOCK_LOCKED ||' 'if (false ||'
# TRANSLATE_OBJECTS (#234 transform slice)
mutant translate-skip-claim test_duplicate_and_stale_deliveries_change_nothing \
    'const int32_t move_claim = a.claim(session, &claim);' \
    'const int32_t move_claim = NC_OK; claim.effect_kind = NC_EFFECT_TRANSLATE_OBJECTS; claim.effect_revision = info.revision;'
mutant translate-moves-tagged test_python_owned_geometry_is_not_native_and_nothing_changes \
    'if (tagged != 0)' 'if (false)'
mutant translate-wrong-vector test_exact_translation_of_untagged_geometry \
    'call(a.translation, {dx, dy, dz}' 'call(a.translation, {dx, dz, dy}' \
    'if (!near(n.m_min[k], b.m_min[k] + d[k]) || !near(n.m_max[k], b.m_max[k] + d[k]))' 'if (false)'
mutant translate-unjournalled test_exact_translation_of_untagged_geometry \
    '+ ",\"ids\":[" + moves + "],\"moved\":false}");' '+ ",\"ids\":[],\"moved\":false}");'
# CREATE_LINE (#219)
mutant line-skip-claim test_duplicate_and_stale_deliveries_change_nothing \
    'const int32_t claimed = a.claim(session, &claim);' \
    'const int32_t claimed = NC_OK; claim.effect_kind = NC_EFFECT_CREATE_LINE; claim.effect_revision = info.revision;'
mutant line-kind-unchecked test_wrong_effect_refused_without_change \
    'if (claim.effect_kind != want || claim.effect_revision != info.revision' 'if (claim.effect_revision != info.revision'
mutant line-unverified-ends test_exact_create \
    'PyTuple_Pack(4, point, x, y, z)' 'PyTuple_Pack(4, point, x, z, y)' \
    'if (std::memcmp(from, ends[0], sizeof(from)) != 0 || std::memcmp(to, ends[1], sizeof(to)) != 0)' 'if (false)'
mutant line-admit-foreign-point-type test_python_function_originals_refused \
    'if (std::strcmp(reinterpret_cast<PyTypeObject*>(adapter->point3d_type)->tp_name, "rhino3dm._rhino3dm.Point3d") != 0)' 'if (false)'
# COPY_OBJECTS (#224)
mutant copy-skip-claim test_duplicate_and_stale_deliveries_change_nothing \
    'const int32_t copy_claim = a.claim(session, &claim);' \
    'const int32_t copy_claim = NC_OK; claim.effect_kind = NC_EFFECT_COPY_OBJECTS; claim.effect_revision = info.revision;'
mutant copy-copies-tagged test_python_owned_geometry_is_not_native_and_nothing_changes \
    'if (tagged > 0)' 'if (false)'
mutant copy-copies-grouped test_python_owned_geometry_is_not_native_and_nothing_changes \
    'if (attributes->GroupCount() != 0)' 'if (false)'
mutant copy-copies-any-type test_python_owned_geometry_is_not_native_and_nothing_changes \
    'if (!dynamic_cast<const ON_Point*>(geometry) && !dynamic_cast<const ON_Curve*>(geometry))' 'if (false)'
mutant copy-wrong-vector test_exact_copies \
    'call(a.translation, {vx, vy, vz}' 'call(a.translation, {vx, vz, vy}' \
    'if (!near(box.m_min[i], t.box.m_min[i] + v[i]) || !near(box.m_max[i], t.box.m_max[i] + v[i]))' 'if (false)'
mutant copy-misnamed test_exact_copies \
    'const std::string label = base + std::to_string(first + labels.size());' \
    'const std::string label = base + std::to_string(first);'
mutant copy-empty-publishes test_missing_names_change_nothing_without_sdk_calls \
    'if (targets.size() == 0) {' 'if (false) {'
# TRANSFORM_OBJECTS / COPY_TRANSFORMED (#225-#227)
mutant transform-skip-claim test_duplicate_and_stale_deliveries_change_nothing \
    'const int32_t transform_claim = a.claim(session, &claim);' \
    'const int32_t transform_claim = NC_OK; claim.effect_kind = NC_EFFECT_TRANSFORM_OBJECTS; claim.effect_revision = info.revision;'
mutant transform-any-host-matrix test_host_transform_must_be_the_sessions \
    'same = same && std::memcmp(&m.m_xform[r][c], &columns[c][r], sizeof(double)) == 0;' 'same = same;'
mutant transform-moves-tagged test_python_owned_geometry_is_not_native_and_nothing_changes \
    'if (strings != 0)' 'if (false)'
mutant transform-moves-grouped test_python_owned_geometry_is_not_native_and_nothing_changes \
    'if (attributes->GroupCount() > 0)' 'if (false)'
mutant transform-moves-any-type test_python_owned_geometry_is_not_native_and_nothing_changes \
    'if (dynamic_cast<const ON_Point*>(geometry) == nullptr && dynamic_cast<const ON_Curve*>(geometry) == nullptr)' 'if (false)'
mutant transform-not-applied test_exact_affine_transforms \
    'transform(t.geometry);  // the declared change, in place' ';  // not applied'
mutant transform-unverified test_exact_affine_transforms \
    'transform(t.geometry);  // the declared change, in place' ';  // not applied' \
    'if (after[i].second != (it == want.end() ? before[i].second : *it->second))' 'if (false)'
mutant transform-unjournalled test_exact_affine_transforms \
    '+ ",\"ids\":[" + journal + "],\"moved\":false}");' '+ ",\"ids\":[],\"moved\":false}");'
mutant mirror-kind-unchecked test_wrong_effect_refused_without_change \
    '(host ? NC_EFFECT_COPY_TRANSFORMED : NC_EFFECT_COPY_OBJECTS)' '(claim.effect_kind)'
# CREATE_CIRCLE (#220)
mutant circle-wrong-radius test_exact_create \
    'PyRef radius(PyFloat_FromDouble(disc[3][0]));' 'PyRef radius(PyFloat_FromDouble(disc[3][0] * 1.5));'
mutant circle-unverified-plane test_exact_circle_in_the_active_cplane \
    'PyRef target(plane(disc[0], disc[1], disc[2]));' 'PyRef target(plane(disc[0], disc[2], disc[1]));' \
    'throw std::runtime_error("new circle differs from the exact circle at the claimed centre, radius and plane");' \
    'if (false) throw std::runtime_error("new circle differs from the exact circle at the claimed centre, radius and plane");'
mutant circle-unplaced test_exact_create \
    'PyRef xform(circle_call(c.plane_to_plane, {world.p, target.p}, "Transform.PlaneToPlane failed"));' \
    'PyRef xform(circle_call(c.plane_to_plane, {world.p, world.p}, "Transform.PlaneToPlane failed"));' \
    'throw std::runtime_error("new circle differs from the exact circle at the claimed centre, radius and plane");' \
    'if (false) throw std::runtime_error("new circle differs from the exact circle at the claimed centre, radius and plane");'
mutant circle-reference-radius test_exact_create \
    'shape.radius = disc[3][0];' 'shape.radius = disc[3][0] * 1.5;'
mutant circle-points-unread test_exact_create \
    '|| (circle() && !read_circle())' '|| false'
mutant circle-admit-foreign-type test_python_function_originals_refused \
    'if (std::strcmp(reinterpret_cast<PyTypeObject*>(type)->tp_name, tp_name) != 0) {' 'if (false) {'

restored="$WORK/restored"; mkdir -p "$restored"
cp "$HERE/adapter.cpp" "$restored/adapter.cpp"  # the record a reusing campaign compares
build_or_reuse restored "$HERE/adapter.cpp" "$restored" > "$restored/build.out" 2>&1 \
    || { echo "restored build failed" >&2; cat "$restored/build.out" >&2; exit 1; }
timeout 300 "$PY" -B "$(native "$HERE/test_adapter.py")" --library "$(native "$restored/$LIBRARY")" \
    --core "$CORE" > "$restored/test.log" 2>&1 || { echo "restored build is not GREEN" >&2; cat "$restored/test.log" >&2; exit 1; }
grep -qE "^OK( \(skipped=[0-9]+\))?$" "$restored/test.log" || { echo "restored suite did not report OK" >&2; exit 1; }
[[ "$(sha256sum "$HERE/adapter.cpp" | cut -d' ' -f1)" == "$SOURCE_HASH" ]] || { echo "production source changed during mutation" >&2; exit 1; }
if [[ -z "$WINDOWS" ]]; then
    [[ "$(build_inputs)" == "$INPUTS" ]] || { echo "build inputs changed during the campaign" >&2; exit 1; }
    printf '%s\n' "$INPUTS" > "$WORK/inputs.sha256"
fi
echo "RESTORED GREEN $(grep -E '^Ran ' "$restored/test.log")"

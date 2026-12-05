#!/usr/bin/env bash
# Compiled mutation qualification for the stage-1 document mirror.
#
#   native/document_mirror/mutate.sh --python PY --document-core CLI [--observer LIB] [--work DIR]
#
# A host case named parity:<test> runs test_parity.py (stage-3 native write/read parity).
#
# Each mutant is a COPY of mirror.cpp or of the Rust crate with exact, unique anchors
# replaced (production files are never edited). C++ mutants are built and run against
# ONE named host test that must go assertion-RED (exit 1, "FAIL:", AssertionError, no
# "ERROR:"). Rust mutants must fail `cargo test` with a test failure (not a build error)
# and, where named, a host test too. A build failure is NOT a kill. The unmodified
# sources are then rebuilt and every suite must be GREEN.
set -euo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PY=""
OBSERVER=""
WORK="${NARWHAL_MIRROR_WORK:-/var/tmp/nw-document-mirror}/mutants"
while [[ $# -gt 0 ]]; do
    case "$1" in
        --python) PY="$2"; shift 2 ;;
        --observer) OBSERVER="$2"; shift 2 ;;
        --document-core) DOCUMENT_CORE="$2"; shift 2 ;;
        --work) WORK="$2"; shift 2 ;;
        *) echo "unknown option: $1" >&2; exit 2 ;;
    esac
done
[[ -n "$PY" ]] || { echo "--python (pinned rhino3dm 8.35.0 CPython 3.13) is required" >&2; exit 2; }
rm -rf "$WORK"; mkdir -p "$WORK"
SHARED_TARGET="$WORK/rust-target"
OBS=(); [[ -n "$OBSERVER" ]] && OBS=(--observer "$OBSERVER")
[[ -n "${DOCUMENT_CORE:-}" ]] || { echo "--document-core (narwhal-document-core CLI) is required" >&2; exit 2; }
KILLED=()

patch_file() {   # patch_file FILE NAME OLD NEW [OLD NEW]...
    local file="$1" name="$2"; shift 2
    while [[ $# -gt 0 ]]; do
        local old="$1" new="$2"; shift 2
        [[ "$(grep -cF -- "$old" "$file")" == 1 ]] || { echo "nonunique/missing anchor in $name: $old" >&2; exit 1; }
        OLD="$old" NEW="$new" perl -0pi -e 's/\Q$ENV{OLD}\E/$ENV{NEW}/' "$file"
    done
}

host_red() {   # host_red NAME DIR CASE
    local name="$1" dir="$2" case="$3"
    local script=(test_mirror.py "${OBS[@]}")
    if [[ "$case" == parity:* ]]; then case="${case#parity:}"; script=(test_parity.py --document-core "$DOCUMENT_CORE"); fi
    set +e
    TMPDIR=/var/tmp timeout 120 "$PY" -B "$HERE/${script[0]}" --library "$dir/_narwhal_document_mirror.so" "${script[@]:1}" \
        --case "$case" > "$dir/test-$case.log" 2>&1
    local code=$?
    set -e
    if [[ $code == 1 ]] && grep -q "^FAIL:" "$dir/test-$case.log" && grep -q AssertionError "$dir/test-$case.log" \
            && ! grep -q "^ERROR:" "$dir/test-$case.log"; then
        echo "MUTANT $name -> $case: assertion RED ($(grep -m1 -E '^AssertionError' "$dir/test-$case.log"))"
        KILLED+=("$name")
    else
        echo "MUTANT $name SURVIVED $case or crashed (exit $code); see $dir/test-$case.log" >&2; exit 1
    fi
}

cpp_mutant() {   # cpp_mutant NAME CASE OLD NEW [OLD NEW]...
    local name="$1" case="$2"; shift 2
    local dir="$WORK/$name"; mkdir -p "$dir"
    cp "$HERE/mirror.cpp" "$dir/mirror.cpp"
    patch_file "$dir/mirror.cpp" "$name" "$@"
    "$HERE/build.sh" --source "$dir/mirror.cpp" --out "$dir" --rust-target "$SHARED_TARGET" > "$dir/build.out" 2>&1 \
        || { echo "build failed, not a kill: $name" >&2; cat "$dir/build.out" >&2; exit 1; }
    host_red "$name" "$dir" "$case"
}

rust_mutant() {   # rust_mutant NAME HOSTCASE|- OLD NEW [OLD NEW]...
    local name="$1" case="$2"; shift 2
    local dir="$WORK/$name"; mkdir -p "$dir"
    cp -r "$HERE/Cargo.toml" "$HERE/Cargo.lock" "$HERE/rust-toolchain.toml" "$HERE/src" "$dir/"
    patch_file "$dir/src/lib.rs" "$name" "$@"
    set +e
    CARGO_TARGET_DIR="$dir/rust-target" nice -n 19 cargo test --offline -j "${CARGO_BUILD_JOBS:-2}" \
        --manifest-path "$dir/Cargo.toml" > "$dir/cargo-test.log" 2>&1
    local code=$?
    set -e
    if [[ $code != 0 ]] && grep -q "^test result: FAILED" "$dir/cargo-test.log"; then
        echo "MUTANT $name -> cargo test: RED ($(grep -m1 -E '^test .* FAILED$' "$dir/cargo-test.log"))"
        [[ "$case" != "-" ]] || KILLED+=("$name")
    else
        echo "MUTANT $name SURVIVED cargo test or failed to build (exit $code); see $dir/cargo-test.log" >&2; exit 1
    fi
    if [[ "$case" != "-" ]]; then
        "$HERE/build.sh" --crate "$dir" --out "$dir" --rust-target "$dir/rust-target" > "$dir/build.out" 2>&1 \
            || { echo "build failed, not a kill: $name" >&2; cat "$dir/build.out" >&2; exit 1; }
        host_red "$name" "$dir" "$case"
    fi
}

cpp_mutant skip-attribute-user-strings test_mismatch_reports_name_the_field \
    'user_strings(strings, *row.geometry, 0); user_strings(strings, a, 1);' \
    'user_strings(strings, *row.geometry, 0);'
cpp_mutant transfer-drops-userdata test_build_equals_live \
    'if (rc != 1 || !owned) throw std::runtime_error("mirror archive read failed");' \
    'if (rc != 1 || !owned) throw std::runtime_error("mirror archive read failed"); owned->PurgeUserData();'
cpp_mutant skip-in-place-update test_publication_edit_sequence \
    'if (!g->CopyFrom(geometry.get()))' 'if (false)' \
    '*a = *attributes;' '(void)attributes;'
cpp_mutant keep-stale-mirror test_missed_publication_rebuilds \
    'const bool rebuilt = !report.empty();' 'const bool rebuilt = false;'
cpp_mutant record-omits-geometry test_mirror_is_independent_copy \
    'field(out, 7, serialize(*row.geometry, true));' 'field(out, 7, Bytes());'
cpp_mutant record-omits-layers test_layer_change_rebuilds \
    'for (const auto* layer : layer_list) {' 'for (const auto* layer : std::vector<const ON_Layer*>()) {'
cpp_mutant keep-rebuild-failure-mirror test_unmirrorable_document_drops_the_mirror \
    'm.model.reset();  // drop BEFORE rebuilding: a failed rebuild leaves no mirror' '// mutant: keep the stale mirror'
if [[ -n "$OBSERVER" ]]; then
    cpp_mutant no-canonicalization test_observer_witness_parity \
        'std::fill(out.begin() + f.first, out.begin() + f.first + f.second, 0);' '(void)f;'
fi
rust_mutant digest-skips-geometry test_mirror_is_independent_copy \
    'hasher.update(field);' 'if *tag != TAG_GEOMETRY { hasher.update(field); }'
rust_mutant plan-skips-readd-remove test_undo_and_compensation_readd_in_one_publication \
    'if !live_set.contains(id) || appended.contains(id) {' 'if !live_set.contains(id) {'
rust_mutant compare-ignores-order - \
    'if a != b {' 'if false {'
rust_mutant plan-ignores-changed test_publication_edit_sequence \
    'ops.push((Op::Update, *id));' '/* mutant: no in-place update */'

# ---------------------------------------------------- stage 3: native write/read parity
cpp_mutant writer-drops-user-strings parity:test_native_write_then_rhino3dm_read \
    'if (!m.model->Write(path, 8, &log))' \
    '{ ONX_ModelComponentIterator it(*m.model, ON_ModelComponent::Type::ModelGeometry);
          for (auto ref = it.FirstComponentReference(); !ref.IsEmpty(); ref = it.NextComponentReference())
              if (auto* c = ON_ModelGeometryComponent::Cast(ref.ModelComponent())) if (auto* g = c->ExclusiveGeometry()) g->PurgeUserData(); }
        if (!m.model->Write(path, 8, &log))'
cpp_mutant reader-skips-layers parity:test_rhino3dm_write_then_native_read \
    'if (!model->Read(path, &log))' \
    'if (!model->Read(path, ~static_cast<unsigned int>(ON_3dmArchiveTableType::layer_table), 0, &log))'
cpp_mutant writer-ignores-uncarried parity:test_groups_are_refused_by_name \
    'if (!m.uncarried.empty()) {' 'if (false) {'
cpp_mutant build-drops-settings parity:test_native_write_then_rhino3dm_read \
    'mirror->m_settings = doc.m_settings;' '(void)0;'
cpp_mutant keep-read-from-path parity:test_rhino3dm_write_then_native_read \
    'properties.m_3dmArchiveFullPathName = ON_wString::EmptyString;' '(void)properties;'
cpp_mutant document-state-without-layers parity:test_rhino3dm_write_then_native_read \
    '| static_cast<unsigned int>(ON_3dmArchiveTableType::layer_table)' ''
rust_mutant uncarried-carries-everything parity:test_groups_are_refused_by_name \
    'if count > 0 && !CARRIED.contains(&name) {' 'if false {'

# ------------------------------- carried DimStyle / plug-in data; incremental publication
cpp_mutant build-skips-dimstyles parity:test_native_write_then_rhino3dm_read \
    'for (const auto* live_style : dimstyles(live)) {' 'for (const auto* live_style : std::vector<const ON_DimStyle*>()) {'
cpp_mutant build-skips-plugin-data parity:test_native_write_then_rhino3dm_read \
    'mirror->m_userdata_table.Append(new ONX_Model_UserData(*live.m_userdata_table[i]));' '(void)i;'
cpp_mutant dimstyle-id-digested parity:test_public_historical_fixtures \
    'field(out, 10, serialize_without_id(*style));' 'field(out, 10, serialize(*style, true));'
cpp_mutant rdk-data-digested parity:test_public_historical_fixtures \
    'entry->m_uuid == rdk ?' 'false ?'
cpp_mutant constant-fingerprint test_document_state_checked_when_its_fingerprint_changes \
    'return py::cast<std::string>(py::repr(parts));' 'return std::string("constant");'
rust_mutant witness-skips-geometry test_incremental_check_and_the_witness \
    '[(1, row.0, "name"), (6, row.1, "geometry"), (7, row.2, "attributes")]' '[(1, row.0, "name"), (7, row.2, "attributes")]'

cpp_mutant mirror-mutates-live parity:test_only_declared_live_change \
    '(void)live_model(file);                 // the same type admission as every live read' \
    '(void)live_model(file); py::reinterpret_borrow<py::object>(file).attr("Settings").attr("ModelUrl") = "mutated";'

echo "rebuilding unmodified sources"
( cd "$HERE" && CARGO_TARGET_DIR="$WORK/clean-target" nice -n 19 cargo test --offline -j "${CARGO_BUILD_JOBS:-2}" ) > "$WORK/clean-cargo.log" 2>&1 \
    || { echo "clean cargo test FAILED; see $WORK/clean-cargo.log" >&2; exit 1; }
grep -E "^test result:" "$WORK/clean-cargo.log" | head -1
"$HERE/build.sh" --out "$WORK/clean" --rust-target "$SHARED_TARGET" > "$WORK/clean-build.out" 2>&1
"$PY" -B "$HERE/test_mirror.py" --library "$WORK/clean/_narwhal_document_mirror.so" "${OBS[@]}" > "$WORK/clean-host.log" 2>&1 \
    || { echo "clean host suite FAILED; see $WORK/clean-host.log" >&2; exit 1; }
tail -1 "$WORK/clean-host.log"
TMPDIR=/var/tmp "$PY" -B "$HERE/test_parity.py" --library "$WORK/clean/_narwhal_document_mirror.so" \
    --document-core "$DOCUMENT_CORE" > "$WORK/clean-parity.log" 2>&1 \
    || { echo "clean parity suite FAILED; see $WORK/clean-parity.log" >&2; exit 1; }
tail -1 "$WORK/clean-parity.log"
# Qualification receipt beside the clean library: narwhal3d/native_document_mirror.py admits
# ONLY this library, these sources, the pinned rhino3dm host and this Python cache tag.
LIB="$WORK/clean/_narwhal_document_mirror.so"
HOST="$("$PY" -c 'import rhino3dm._rhino3dm as h; print(h.__file__)')"
TAG="$("$PY" -c 'import sys; print(sys.implementation.cache_tag)')"
mutants="$(printf '"%s": "RED", ' "${KILLED[@]}")"
src() { sha256sum "$HERE/$1" | cut -d' ' -f1; }
cat > "$WORK/clean/build.json" <<JSON
{"format": "narwhal-document-mirror-receipt-1", "platform": "linux-x86_64",
 "library_sha256": "$(sha256sum "$LIB" | cut -d' ' -f1)",
 "host_sha256": "$(sha256sum "$HOST" | cut -d' ' -f1)", "cache_tag": "$TAG",
 "source_sha256": {"mirror.cpp": "$(src mirror.cpp)", "src/lib.rs": "$(src src/lib.rs)",
                   "Cargo.toml": "$(src Cargo.toml)", "Cargo.lock": "$(src Cargo.lock)"},
 "checks": {"cargo": "GREEN", "host": "GREEN", "parity": "GREEN", "mutants": {${mutants%, }}}}
JSON
echo "RECEIPT $WORK/clean/build.json (${#KILLED[@]} mutants RED)"
echo "ALL MUTANTS RED, restored GREEN"

#!/usr/bin/env bash
# Compiled mutation qualification for the stage-1 document mirror.
#
#   native/document_mirror/mutate.sh --python PY --document-core CLI --rhino3dm SITE [--observer LIB] [--work DIR]
#
# SITE holds the Narwhal-patched rhino3dm package (rhino3dm_patches/build_rhino3dm.sh); it is
# put first on PYTHONPATH for every host test, so the snapshot entry point is the host's own.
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
# Focused registration for PREBUILT C++ component fixture libraries only (built from
# test_reference_transfer.cpp and copy-patched mutants of it). No build.sh, Cargo,
# systemd scopes or shared locks on this path. Runs the unchanged control first, then
# requires an ordinary unittest AssertionError/exit 1 from every NAME=LIBRARY mutant,
# then reruns the unchanged control. PYTHONPATH selects the rhino3dm runtime explicitly;
# this does not qualify it.
#   mutate.sh --focused CASE PY CONTROL NEW_LOG_DIR NAME=LIBRARY [NAME=LIBRARY]...
if [[ "${1:-}" == --focused ]]; then
    shift
    if [[ $# -lt 5 ]]; then
        echo "usage: mutate.sh --focused CASE PY CONTROL NEW_LOG_DIR NAME=LIBRARY [NAME=LIBRARY]..." >&2
        exit 2
    fi
    CASE="$1"; PY="$2"; CONTROL="$3"; LOG="$4"; shift 4
    [[ ! -e "$LOG" ]] || { echo "focused log directory must be new" >&2; exit 2; }
    mkdir -p "$LOG"
    HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
    focused_case() {
        TMPDIR=/var/tmp timeout 20s nice -n 19 taskset -c 0 "$PY" -B "$HERE/test_parity.py" \
            --library "$1" --case "$CASE"
    }
    focused_case "$CONTROL" > "$LOG/control-before.log" 2>&1 \
        || { cat "$LOG/control-before.log"; echo "control RED: no mutation qualification" >&2; exit 1; }
    for item in "$@"; do
        NAME="${item%%=*}"; LIB="${item#*=}"
        [[ "$NAME" != "$item" && -n "$NAME" && "$NAME" != control-* ]] || { echo "bad mutant $item" >&2; exit 2; }
        set +e
        focused_case "$LIB" > "$LOG/$NAME.log" 2>&1
        CODE=$?
        set -e
        if [[ "$CODE" != 1 ]] || ! grep -q "^FAIL:" "$LOG/$NAME.log" \
                || ! grep -q AssertionError "$LOG/$NAME.log" || grep -q "^ERROR:" "$LOG/$NAME.log"; then
            echo "$NAME did not produce an ordinary assertion RED" >&2; exit 1
        fi
        echo "MUTANT $NAME -> $CASE: assertion RED ($(grep -m1 -E '^AssertionError' "$LOG/$NAME.log"))"
    done
    focused_case "$CONTROL" > "$LOG/control-restored.log" 2>&1 || { echo "restored control RED" >&2; exit 1; }
    echo "$CASE: control GREEN / $# mutants assertion RED / restored GREEN"
    echo "NOT current-policy, product or full-campaign qualification"
    exit 0
fi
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
        --rhino3dm) RHINO3DM="$2"; shift 2 ;;
        *) echo "unknown option: $1" >&2; exit 2 ;;
    esac
done
[[ -n "$PY" ]] || { echo "--python (pinned rhino3dm 8.35.0 CPython 3.13) is required" >&2; exit 2; }
rm -rf "$WORK"; mkdir -p "$WORK"
[[ -n "${RHINO3DM:-}" && -d "$RHINO3DM/rhino3dm" ]] || { echo "--rhino3dm SITE (the Narwhal-patched rhino3dm) is required" >&2; exit 2; }
export PYTHONPATH="$RHINO3DM${PYTHONPATH:+:$PYTHONPATH}"
"$PY" -c 'import ctypes, os, rhino3dm._rhino3dm as h; ctypes.CDLL(h.__file__, mode=os.RTLD_NOW | os.RTLD_NOLOAD).narwhal_rhino3dm_document_snapshot_v1' \
    || { echo "the rhino3dm on PYTHONPATH exports no snapshot entry point" >&2; exit 2; }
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
    cp "$HERE/mirror.cpp" "$HERE/owned_mirror_facade.cpp" "$dir/"
    cp -r "$HERE/include" "$dir/"
    local target="$dir/mirror.cpp"
    grep -qF -- "$1" "$target" || target="$dir/owned_mirror_facade.cpp"
    patch_file "$target" "$name" "$@"
    "$HERE/build.sh" --source "$dir/mirror.cpp" --out "$dir" --rust-target "$SHARED_TARGET" > "$dir/build.out" 2>&1 \
        || { echo "build failed, not a kill: $name" >&2; cat "$dir/build.out" >&2; exit 1; }
    host_red "$name" "$dir" "$case"
}

ref_mutant() {   # ref_mutant NAME CASE OLD NEW [OLD NEW]...: mirror.cpp under the native component fixtures
    local name="$1" case="$2"; shift 2
    local dir="$WORK/$name"; mkdir -p "$dir"
    cp "$HERE/mirror.cpp" "$HERE/owned_mirror_facade.cpp" "$HERE/test_reference_transfer.cpp" "$dir/"   # the fixture includes "mirror.cpp"
    cp -r "$HERE/include" "$dir/"
    local target="$dir/mirror.cpp"
    grep -qF -- "$1" "$target" || target="$dir/owned_mirror_facade.cpp"
    patch_file "$target" "$name" "$@"
    "$HERE/build.sh" --source "$dir/test_reference_transfer.cpp" --out "$dir" --rust-target "$SHARED_TARGET" > "$dir/build.out" 2>&1 \
        || { echo "build failed, not a kill: $name" >&2; cat "$dir/build.out" >&2; exit 1; }
    host_red "$name" "$dir" "$case"
}

rust_mutant() {   # rust_mutant NAME HOSTCASE|- OLD NEW [OLD NEW]...
    local name="$1" case="$2"; shift 2
    local dir="$WORK/$name"; mkdir -p "$dir"
    cp -r "$HERE/Cargo.toml" "$HERE/Cargo.lock" "$HERE/rust-toolchain.toml" "$HERE/src" "$HERE/tests" "$HERE/include" "$dir/"
    local target="$dir/src/lib.rs"
    grep -qF -- "$1" "$target" || target="$dir/src/snapshot.rs"
    grep -qF -- "$1" "$target" || target="$dir/src/owned_mirror_facade.rs"
    grep -qF -- "$1" "$target" || target="$dir/src/group_archive.rs"
    patch_file "$target" "$name" "$@"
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
    'field(out, 7, serialize(*row.geometry, true, &model, true));' 'field(out, 7, Bytes());'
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
    'ok = write_model.Write(file, 8, &log);' \
    '{ ONX_ModelComponentIterator it(write_model, ON_ModelComponent::Type::ModelGeometry);
          for (auto ref = it.FirstComponentReference(); !ref.IsEmpty(); ref = it.NextComponentReference())
              if (auto* c = ON_ModelGeometryComponent::Cast(ref.ModelComponent())) if (auto* g = c->ExclusiveGeometry()) g->PurgeUserData(); }
                ok = write_model.Write(file, 8, &log);'
cpp_mutant reader-skips-layers parity:test_rhino3dm_write_then_native_read \
    'if (!model->Read(source.c_str(), &log))' \
    'if (!model->Read(source.c_str(), ~static_cast<unsigned int>(ON_3dmArchiveTableType::layer_table), 0, &log))'
# Every inventory table is now carried (render lights too), so the writer's
# refusal is driven through the native fixture with a mirror naming uncarried tables.
# Render lights: object rows of the RenderLight table, carried like model geometry.
cpp_mutant rows-skip-lights parity:test_render_lights_are_carried_exactly \
    'for (const auto type : {ON_ModelComponent::Type::ModelGeometry, ON_ModelComponent::Type::RenderLight}) {' \
    'for (const auto type : {ON_ModelComponent::Type::ModelGeometry}) {'
rust_mutant render-light-uncarried parity:test_render_lights_are_carried_exactly \
    '    "RenderLight",' '' 'pub const CARRIED: [&str; 18] = [' 'pub const CARRIED: [&str; 17] = ['
ref_mutant writer-ignores-uncarried parity:test_uncarried_write_refusal \
    'if (!m.uncarried.empty()) {' 'if (false) {'
cpp_mutant build-drops-settings parity:test_native_write_then_rhino3dm_read \
    'mirror->m_settings = doc.m_settings;' '(void)0;'
cpp_mutant keep-read-from-path parity:test_rhino3dm_write_then_native_read \
    'properties.m_3dmArchiveFullPathName = ON_wString::EmptyString;' '(void)properties;'
rust_mutant uncarried-carries-everything - \
    'if count > 0 && !CARRIED.contains(&name) {' 'if false {'

# ------------------------------- carried DimStyle / plug-in data; incremental publication
cpp_mutant build-skips-dimstyles parity:test_native_write_then_rhino3dm_read \
    'for (const auto* live_style : dimstyles(live)) {' 'for (const auto* live_style : std::vector<const ON_DimStyle*>()) {'
cpp_mutant build-skips-plugin-data parity:test_native_write_then_rhino3dm_read \
    'mirror->m_userdata_table.Append(new ONX_Model_UserData(*live.m_userdata_table[i]));' '(void)i;'
cpp_mutant build-skips-components parity:test_groups_are_carried_exactly \
    'for (const auto* live_component : components(live, table.type)) {' \
    'for (const auto* live_component : std::vector<const ON_ModelComponent*>()) {'
# Index gaps (deleted table entries) are reproduced by an added-and-removed placeholder.
# File references (material textures) are written for the save's path, not the scratch folder.
cpp_mutant archive-path-ignored parity:test_file_references_are_written_for_the_save_path \
    'const std::string written_for(archive_path ? archive_path : path);' 'const std::string written_for(path);'
cpp_mutant index-gaps-not-reserved parity:test_index_gaps_are_carried_exactly \
    'while (mirror.ComponentIndexLimit(type) < limit) {' 'while (false) {'
cpp_mutant index-gap-placeholder-kept parity:test_index_gaps_are_carried_exactly \
    'if (mirror.RemoveModelComponent(type, id).IsEmpty() || mirror.ComponentIndexLimit(type) != before + 1)' \
    'if (mirror.ComponentIndexLimit(type) != before + 1)'
cpp_mutant table-gaps-not-reserved parity:test_index_gaps_are_carried_exactly \
    '            reserve_index_gaps(*mirror, table.type, static_cast<unsigned>(live_component->Index()), table.name);' ''
cpp_mutant line-pattern-gaps-not-reserved parity:test_index_gaps_are_carried_exactly \
    '            reserve_index_gaps(*mirror, table.type, static_cast<unsigned>(live_component->Index()), table.name);' \
    '            if (table.type != ON_ModelComponent::Type::LinePattern) reserve_index_gaps(*mirror, table.type, static_cast<unsigned>(live_component->Index()), table.name);'
cpp_mutant dimstyle-gaps-not-reserved parity:test_index_gaps_are_carried_exactly \
    '        reserve_index_gaps(*mirror, ON_ModelComponent::Type::DimStyle, static_cast<unsigned>(live_style->Index()), "dimension style");' ''
cpp_mutant layer-gaps-not-reserved test_layer_deletion_rebuilds_with_the_gap \
    'reserve_index_gaps(*mirror, ON_ModelComponent::Type::Layer, static_cast<unsigned>(live_layer->Index()), "layer");' ''
cpp_mutant record-omits-components parity:test_materials_and_linetypes_are_carried_exactly \
    'for (const auto* component : components(model, table.type)) {' \
    'for (const auto* component : std::vector<const ON_ModelComponent*>()) {'
rust_mutant component-tables-uncarried parity:test_groups_are_carried_exactly \
    '    "Group",' '    "NotGroup",'
# Embedded files (record kind 6): identity, exact name, bytes and compressed length.
cpp_mutant build-drops-embedded-files parity:test_embedded_files_are_carried_exactly \
    '    {"EmbeddedFile", ON_ModelComponent::Type::EmbeddedFile, 14},' ''
cpp_mutant embedded-name-cleaned parity:test_embedded_files_are_carried_exactly \
    'file->SetFilename(name);                            // exact, not cleaned' '(void)name;'
cpp_mutant embedded-one-archive-family parity:test_embedded_files_are_carried_exactly \
    'for (const int version : {archive_3dm_version, 5}) {' 'for (const int version : {archive_3dm_version}) {'
cpp_mutant embedded-loaded-length parity:test_embedded_files_are_carried_exactly \
    'if (compressed == 0) {' 'if (false) {'
cpp_mutant embedded-drops-identity parity:test_embedded_files_are_carried_exactly \
    'if (!file->SetId(source.Id()))' 'if (false && !file->SetId(source.Id()))'
cpp_mutant embedded-id-recorded parity:test_embedded_files_are_carried_exactly \
    'if (table.type != ON_ModelComponent::Type::EmbeddedFile && !ON_UuidIsNil(component.Id()))' 'if (!ON_UuidIsNil(component.Id()))'
cpp_mutant object-archive-capped parity:test_large_embedded_file_is_carried_exactly \
    'if (position > max_stream || count > max_stream - position) return 0;' 'if (position > max_object || count > max_object - position) return 0;'
cpp_mutant large-field-carried-whole parity:test_large_embedded_file_is_carried_exactly \
    'if (value.size() <= max_object) return blob' 'if (true) return blob'
cpp_mutant large-field-undigested parity:test_large_embedded_file_is_carried_exactly \
    '    nwm_sha256(value.data(), value.size(), digest.data() + sizeof large_field_tag);' ''
rust_mutant embedded-file-uncarried parity:test_embedded_files_are_carried_exactly \
    '    "EmbeddedFile",' '' 'pub const CARRIED: [&str; 18] = [' 'pub const CARRIED: [&str; 17] = ['
# Render content (record kind 6): the host's XML text read twice, identity of content and children.
cpp_mutant build-drops-render-content parity:test_render_content_is_carried_exactly \
    '    {"RenderContent", ON_ModelComponent::Type::RenderContent, 13},' ''
cpp_mutant render-content-one-read parity:test_render_content_is_carried_exactly \
    'if (!rc->SetXML(reversed->XML(true)))' 'if (!rc->SetXML(source.XML(true)))'
ref_mutant render-content-drops-identity parity:test_render_content_transfer \
    'copy_identity(source, *rc);' '(void)source;'
ref_mutant render-content-drops-child-identity parity:test_render_content_transfer \
    'for (; a && b; a = from.GetNextChild(), b = to.GetNextChild()) copy_identity(*a, *b);' 'a = nullptr; b = nullptr;'
ref_mutant content-record-omits-children parity:test_render_content_transfer \
    '    content_children(out, rc);' '    (void)0;'
rust_mutant render-content-uncarried parity:test_render_content_is_carried_exactly \
    '    "RenderContent",' '' 'pub const CARRIED: [&str; 18] = [' 'pub const CARRIED: [&str; 17] = ['
# Unknown plug-in userdata on a model component (block definition): our runtime's clone,
# kept in the source's userdata order with its version provenance.
ref_mutant component-goo-refused parity:test_idef_userdata_transfer \
    '    return materialize<ON_ModelComponent>(live, nullptr, true);' '    return materialize<ON_ModelComponent>(live, nullptr, false);'
ref_mutant component-goo-record-refused parity:test_idef_userdata_transfer \
    'return serialize(component, true, nullptr, true);' 'return serialize(component, true, nullptr, false);'
ref_mutant userdata-order-not-restored parity:test_idef_userdata_transfer \
    '    restore_userdata_order(live, *owned);' '    (void)0;'
ref_mutant component-goo-version-not-restored parity:test_idef_userdata_transfer \
    'goo->m_3dm_version = original->m_3dm_version;' '(void)original;'
# Unknown plug-in userdata on every other goo-bearing slot (geometry, attributes, layers,
# dimension styles, annotations, inside an annotation's override style): carried in records,
# build, incremental and witness publications, with provenance and order restored.
ref_mutant geometry-goo-record-refused parity:test_slot_userdata_transfer \
    'field(out, 7, serialize(*row.geometry, true, &model, true));' 'field(out, 7, serialize(*row.geometry, true, &model, false));'
ref_mutant attributes-goo-record-refused parity:test_slot_userdata_transfer \
    'field(out, 8, serialize(a, true, nullptr, true));' 'field(out, 8, serialize(a, true, nullptr, false));'
ref_mutant object-goo-build-refused parity:test_slot_userdata_transfer \
    'auto geometry = materialize<ON_Geometry>(*row.geometry, source, true);' 'auto geometry = materialize<ON_Geometry>(*row.geometry, source, false);'
ref_mutant layer-goo-build-refused parity:test_slot_userdata_transfer \
    'auto layer = materialize<ON_Layer>(*live_layer, nullptr, true);' 'auto layer = materialize<ON_Layer>(*live_layer, nullptr, false);'
ref_mutant dimstyle-goo-record-refused parity:test_slot_userdata_transfer \
    'return write_copy(component, std::move(copy), true, true);' 'return write_copy(component, std::move(copy), true, false);'
ref_mutant annotation-goo-refused parity:test_slot_userdata_transfer \
    'carry_userdata(source, *copy, true);' 'carry_userdata(source, *copy, false);'
ref_mutant annotation-goo-version-not-restored parity:test_slot_userdata_transfer \
    'restore_goo(source, *copy);' '(void)0;'
ref_mutant override-goo-version-not-restored parity:test_slot_userdata_transfer \
    'restore_goo(*from, *to);' '(void)0;'
ref_mutant override-userdata-order-not-restored parity:test_slot_userdata_transfer \
    'restore_userdata_order(*from, *to);' '(void)0;'
ref_mutant in-place-userdata-assigned parity:test_slot_userdata_transfer \
    'g->PurgeUserData();' '' 'g->MoveUserData(*geometry);' ''
ref_mutant in-place-nested-userdata-not-restored parity:test_slot_userdata_transfer \
    'restore_goo(*row.geometry, *g);' '(void)0;'
ref_mutant witness-refuses-goo parity:test_slot_userdata_transfer \
    'const auto g = serialize(*row.geometry, true, &source_model(obj), true),' 'const auto g = serialize(*row.geometry, true, &source_model(obj), false),'
# Unknown plug-in userdata NESTED in every container openNURBS archives through WriteObject:
# provenance and order restored per container; settings goo restored from the live objects.
ref_mutant nested-brep-curves-not-restored parity:test_unknown_userdata_provenance_transfer \
    'for (int i = 0; i < to.Count(); ++i) restore_nested(from[i], to[i]);' '(void)to;'
ref_mutant nested-order-not-restored parity:test_nested_userdata_transfer \
    'restore_userdata_order(*from, *copy);' '(void)0;'
ref_mutant nested-extrusion-profile-not-restored parity:test_nested_userdata_transfer \
    'restore_nested(extrusion->m_profile, copy->m_profile);' '(void)0;'
ref_mutant nested-extrusion-mesh-not-restored parity:test_nested_userdata_transfer \
    'restore_nested(extrusion->m_mesh_cache.Mesh(id), copy->m_mesh_cache.Mesh(id));' '(void)id;'
ref_mutant nested-brep-face-mesh-not-restored parity:test_nested_userdata_transfer \
    'restore_nested(brep->m_F[i].Mesh(type), copy->m_F[i].Mesh(type));' '(void)type;'
ref_mutant nested-hatch-loop-not-restored parity:test_nested_userdata_transfer \
    'restore_nested(hatch->Loop(i)->Curve(), copy->Loop(i)->Curve());' '(void)0;'
ref_mutant nested-curve-on-surface-not-restored parity:test_nested_userdata_transfer \
    'restore_nested(cos->m_s, copy->m_s);' '(void)0;'
ref_mutant nested-texture-not-restored parity:test_nested_userdata_transfer \
    'restore_nested(&material->m_textures[i], &copy->m_textures[i]);' '(void)i;'
ref_mutant nested-mapping-primitive-not-restored parity:test_nested_userdata_transfer \
    'restore_nested(mapping->CustomMappingPrimitive(), copy->CustomMappingPrimitive());' '(void)0;'
ref_mutant snapshot-settings-goo-not-restored parity:test_nested_userdata_transfer \
    '    restore_settings(live.m_settings, doc->m_settings);' '    (void)live;'
ref_mutant settings-copy-order-not-restored parity:test_nested_userdata_transfer \
    '    restore_settings(doc.m_settings, mirror->m_settings);' '    (void)0;'
ref_mutant settings-views-not-restored parity:test_nested_userdata_transfer \
    'for (int i = 0; i < b->Count(); ++i) restore_nested(&(*a)[i].m_vp, &(*b)[i].m_vp);' '(void)0;'
# Userdata on embedded files and render content (and any descendant content): no writer
# persists it (measured by the fixtures), so it refuses by name.
ref_mutant embedded-userdata-dropped parity:test_embedded_file_transfer \
    'if (source.FirstUserData()) throw std::runtime_error("embedded file userdata is not mirrored");' ''
ref_mutant content-userdata-dropped parity:test_render_content_transfer \
    'if (rc->FirstUserData() || child_has_userdata(*rc))' 'if (child_has_userdata(*rc))'
ref_mutant content-child-userdata-dropped parity:test_render_content_transfer \
    'if (child->FirstUserData() || child_has_userdata(*child)) return true;' 'if (child_has_userdata(*child)) return true;'
ref_mutant content-grandchild-userdata-dropped parity:test_render_content_transfer \
    'if (child->FirstUserData() || child_has_userdata(*child)) return true;' 'if (child->FirstUserData()) return true;'
# A SubD record leaves out exactly the runtime GeometryContentSerialNumber its archive holds.
ref_mutant subd-serial-compared parity:test_subd_serial_number_is_not_compared \
    '    if (subd) canonicalize_subd_serial(out, raw);' ''
# The RDK document XML read twice, so the mirror holds (and writes) the host's attribute order.
ref_mutant rdk-xml-one-read parity:test_rdk_attribute_order \
    'static_cast<const wchar_t*>(text), false, true))' 'xml.data(), false, true))'
# Tables rhino3dm cannot create (hatch pattern, image, texture mapping, history record) cross
# from a file our runtime writes; each mutant drops one field of one copied component, or the
# registry-safe image cast, and the native save must stop equalling rhino3dm's own.
ref_mutant image-cast-through-component parity:test_native_tables_are_carried_exactly \
    'if (table.type == ON_ModelComponent::Type::Image) return materialize<ON_Bitmap>(live, nullptr, true);' ''
ref_mutant hatch-pattern-line-dropped parity:test_native_tables_are_carried_exactly \
    'return materialize<ON_ModelComponent>(live, nullptr, true);' \
    '{ auto c = materialize<ON_ModelComponent>(live, nullptr, true); if (auto* x = dynamic_cast<ON_HatchPattern*>(c.get())) { x->SetHatchLines(1, x->HatchLines().Array()); } return c; }'
ref_mutant texture-mapping-transform-dropped parity:test_native_tables_are_carried_exactly \
    'return materialize<ON_ModelComponent>(live, nullptr, true);' \
    '{ auto c = materialize<ON_ModelComponent>(live, nullptr, true); if (auto* x = dynamic_cast<ON_TextureMapping*>(c.get())) { x->m_Pxyz = ON_Xform::IdentityTransformation; } return c; }'
ref_mutant history-descendant-dropped parity:test_native_tables_are_carried_exactly \
    'return materialize<ON_ModelComponent>(live, nullptr, true);' \
    '{ auto c = materialize<ON_ModelComponent>(live, nullptr, true); if (auto* x = dynamic_cast<ON_HistoryRecord*>(c.get())) { x->m_descendants.Empty(); } return c; }'
# The RDK document XML (render settings ON_3dmSettings::Write omits) in the document record.
cpp_mutant rdk-xml-not-digested parity:test_render_settings_reach_the_digest \
    'field(out, 15, rdk_document_xml(doc));' 'field(out, 15, Bytes());'
rust_mutant digest-skips-rdk-xml - \
    'hasher.update(field);' 'if *tag != TAG_RDK_XML { hasher.update(field); }'
# Native write/read/digests run GIL-free under the mirror's lock (writes exclusive).
cpp_mutant native-calls-hold-the-gil parity:test_native_calls_release_the_gil \
    'try { work(); } catch (...) { error = std::current_exception(); }' \
    'Py_BLOCK_THREADS try { work(); } catch (...) { error = std::current_exception(); } Py_UNBLOCK_THREADS'
cpp_mutant write-without-the-mirror-lock parity:test_concurrent_native_calls_are_exact_and_serialized \
    'std::unique_lock<std::shared_mutex> lock(m.lock);' '(void)m.lock;'
cpp_mutant dimstyle-id-digested parity:test_public_historical_fixtures \
    'field(out, 10, serialize_without_id(*style));' 'field(out, 10, serialize(*style, true));'
cpp_mutant rdk-data-digested parity:test_rdk_entry_is_derived_state \
    'entry->m_uuid == rdk ?' 'false ?'
cpp_mutant constant-fingerprint test_document_state_checked_when_its_fingerprint_changes \
    'return py::cast<std::string>(py::repr(parts));' 'return std::string("constant");'
rust_mutant witness-skips-geometry test_incremental_check_and_the_witness \
    '[(1, row.0, "name"), (6, row.1, "geometry"), (7, row.2, "attributes")]' '[(1, row.0, "name"), (7, row.2, "attributes")]'

cpp_mutant mirror-mutates-live parity:test_only_declared_live_change \
    'return host_snapshot(file, live_model(file));' \
    'py::reinterpret_borrow<py::object>(file).attr("Settings").attr("ModelUrl") = "mutated"; return host_snapshot(file, live_model(file));'

# ---------------- host snapshot through the patched rhino3dm entry point (never its mutating Encode)
cpp_mutant snapshot-calls-encode parity:test_only_declared_live_change \
    'return host_snapshot(file, live_model(file));' \
    'py::reinterpret_borrow<py::object>(file).attr("Encode")(); return host_snapshot(file, live_model(file));'
cpp_mutant snapshot-drops-settings parity:test_snapshot_is_complete_against_rhino3dm_encode \
    'case 2: read_value(doc->m_settings, section); break;' 'case 2: break;'
cpp_mutant snapshot-drops-properties parity:test_snapshot_is_complete_against_rhino3dm_encode \
    'case 1: read_value(doc->m_properties, section); break;' 'case 1: break;'
cpp_mutant snapshot-drops-document-strings parity:test_snapshot_is_complete_against_rhino3dm_encode \
    'if (!doc->SetDocumentUserString(strings.m_e[i].m_key, strings.m_e[i].m_string_value))' 'if (false)'
cpp_mutant snapshot-drops-rdk-xml parity:test_snapshot_is_complete_against_rhino3dm_encode \
    'case 4: {' 'case 4: break; {'
# A stock rhino3dm (no entry point) must be refused by name, never served by Encode.
cpp_mutant stock-host-falls-back-to-encode parity:test_stock_host_is_refused_by_name \
    'const SnapshotEntry entry = snapshot_entry(live.m_settings.m_RenderSettings);' \
    'SnapshotEntry entry = nullptr;
    try { entry = snapshot_entry(live.m_settings.m_RenderSettings); }
    catch (const std::exception&) { py::reinterpret_borrow<py::object>(file).attr("Encode")(); return std::make_unique<ONX_Model>(); }'
rust_mutant snapshot-admits-missing-settings - \
    'for required in [TAG_PROPERTIES, TAG_SETTINGS] {' 'for required in [TAG_PROPERTIES] {'
rust_mutant snapshot-admits-trailing-bytes - \
    'if at != bytes.len() {' 'if false {'
rust_mutant facade-drops-generation-check - \
    'let generation_matches = entry.generation == decoded.generation;' \
    'let generation_matches = true;'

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
# Real SDK copy-boundary fixtures exercise retained references and explicit refusals.
"$HERE/build.sh" --source "$HERE/test_reference_transfer.cpp" --out "$WORK/reference" \
    --rust-target "$SHARED_TARGET" > "$WORK/reference-build.log" 2>&1
"$PY" -B -c 'import ctypes,sys; lib=ctypes.PyDLL(sys.argv[1]); names=("nwm_test_reference_transfer","nwm_test_attribute_transfer","nwm_test_annotation_transfer","nwm_test_brep_read_repair_boundary","nwm_test_embedded_file_refusals","nwm_test_render_content_same_runtime"); results=[(name,getattr(lib,name)()) for name in names]; assert all(code==0 for _,code in results), results; print(results)' \
    "$WORK/reference/_narwhal_document_mirror.so" > "$WORK/reference-tests.log" 2>&1
# Cross-runtime component fixture: a live rhino3dm File3dm against the reference library.
TMPDIR=/var/tmp "$PY" -B "$HERE/test_parity.py" --library "$WORK/reference/_narwhal_document_mirror.so" \
    --case test_unknown_userdata_provenance_transfer > "$WORK/reference-goo.log" 2>&1 \
    || { echo "unknown userdata provenance fixture FAILED; see $WORK/reference-goo.log" >&2; exit 1; }
TMPDIR=/var/tmp "$PY" -B "$HERE/test_parity.py" --library "$WORK/reference/_narwhal_document_mirror.so" \
    --case test_embedded_file_transfer > "$WORK/reference-embedded.log" 2>&1 \
    || { echo "embedded file transfer fixture FAILED; see $WORK/reference-embedded.log" >&2; exit 1; }
for case in test_render_content_transfer test_uncarried_write_refusal test_idef_userdata_transfer \
        test_slot_userdata_transfer test_nested_userdata_transfer test_rdk_attribute_order \
        test_native_tables_are_carried_exactly test_subd_serial_number_is_not_compared \
        test_save_job_writes_a_document_rhino3dm_resaves_differently; do
    TMPDIR=/var/tmp "$PY" -B "$HERE/test_parity.py" --library "$WORK/reference/_narwhal_document_mirror.so" \
        --case "$case" > "$WORK/reference-$case.log" 2>&1 \
        || { echo "$case fixture FAILED; see $WORK/reference-$case.log" >&2; exit 1; }
done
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
 "source_sha256": {"mirror.cpp": "$(src mirror.cpp)", "src/lib.rs": "$(src src/lib.rs)", "src/snapshot.rs": "$(src src/snapshot.rs)",
                   "Cargo.toml": "$(src Cargo.toml)", "Cargo.lock": "$(src Cargo.lock)"},
 "checks": {"cargo": "GREEN", "host": "GREEN", "parity": "GREEN", "mutants": {${mutants%, }}}}
JSON
echo "RECEIPT $WORK/clean/build.json (${#KILLED[@]} mutants RED)"
echo "ALL MUTANTS RED, restored GREEN"

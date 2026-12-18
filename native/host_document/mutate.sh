#!/usr/bin/env bash
# Mutation check for native/host_document: each mutant must turn the suite RED.
# Needs NARWHAL_OPENNURBS_TREE / NARWHAL_OPENNURBS_BUILD (as run_tests.sh sets them).
set -u
cd "$(dirname "$0")"
export NARWHAL_HOSTDOC_REQUIRE_OPENNURBS=1 NARWHAL_HOSTDOC_REQUIRE_GEOMETRY_CORE=1
: "${NARWHAL_GEOMETRY_CORE_DIR:?set to the geometry_core release directory}"
fail=0
# geometry_core is linked as a shared library: a mutant there needs its release rebuilt
# (NARWHAL_GEOMETRY_CORE_DIR must be that build's release directory).
rebuild_core() {
    case $1 in ../geometry_core/*) (cd ../geometry_core && CARGO_TARGET_DIR="$(dirname "$NARWHAL_GEOMETRY_CORE_DIR")" \
        cargo +1.95.0 build --release --offline -q >/dev/null 2>&1) ;; esac
}
mutant() {  # name file perl-substitution
    local name=$1 file=$2 expr=$3
    cp "$file" "$file.orig"
    perl -0pi -e "$expr" "$file"
    if cmp -s "$file" "$file.orig"; then
        echo "MUTANT NOT APPLIED: $name"; fail=1
    elif ! rebuild_core "$file" || cargo +1.95.0 test --offline -q >/dev/null 2>&1; then
        echo "SURVIVED: $name"; fail=1
    else
        echo "RED: $name"
    fi
    mv "$file.orig" "$file"
    touch "$file"   # the restored copy is older than the mutant build: force a rebuild
    rebuild_core "$file" || { echo "geometry_core failed to rebuild after restore"; exit 2; }
}
mutant keeps-deleted-objects cpp/hostdoc.cpp 's/ON_ModelComponentReference ref = fresh\.RemoveModelComponent\(ON_ModelComponent::Type::ModelGeometry, id\);/ON_ModelComponentReference ref = kept.count(id) ? fresh.RemoveModelComponent(ON_ModelComponent::Type::ModelGeometry, id) : ON_ModelComponentReference();/'
mutant ignores-layer-edits cpp/hostdoc.cpp 's/take_layer\(in, \*l\);\n                continue;/{ ON_Layer scratch; take_layer(in, scratch); }\n                continue;/'
mutant drops-attribute-edits src/codec.rs 's/\(Payload::Source, _\) => 2,/(Payload::Source, _) => 0,/'
mutant drop-does-not-cancel src/history.rs 's/if !self\.finished \{\n            self\.rollback\(\);/if !self.finished {\n            self.finished = true;/'
mutant cancel-keeps-changes src/history.rs 's/pub fn cancel\(mut self\) \{\n        self\.rollback\(\);/pub fn cancel(mut self) {\n        self.finished = true;/'
mutant empty-commit-records src/history.rs 's/if changes\.is_empty\(\) \{\n            return false;\n        \}//'
mutant commit-keeps-redo src/history.rs 's/self\.undo\.push\(record\);\n        self\.redo\.clear\(\);/self.undo.push(record);/'
mutant undo-keeps-selection src/history.rs 's/doc\.selection\.remove\(id\);/let _ = id;/'
mutant undo-loses-order src/history.rs 's/doc\.order\.insert\(\(\*at\)\.min\(doc\.order\.len\(\)\), \*id\);/doc.order.push(*id);/'
mutant no-sha-check src/narwhal.rs 's/if hex_sha\(&sha\) != digest \{/if false {/'
mutant no-digest-binding src/lib.rs 's/if object\.geometry\.user_string\(MASTER_DIGEST_KEY\) != Some\(digest\.as_str\(\)\) \{/if false {/'
mutant copy-keeps-key src/lib.rs 's/if copy\.master\.is_some\(\) \{/if false {/'
mutant no-honesty-check src/narwhal.rs 's/if declared == Some\(ANALYTIC_MASTER\) \{/if false {/'
mutant master-left-behind src/lib.rs 's/out\.master = Some\(moved\);/let _ = moved;/'
mutant stale-master-key src/lib.rs 's/bytes = ffi::set_user_string\(&bytes, MASTER_KEY, Some\(&key\)\)\?\.into\(\);/let _ = &key;/'
mutant recipe-left-behind src/lib.rs 's/bytes = ffi::set_user_string\(&bytes, RECIPE_KEY, Some\(&composed\)\)\?\.into\(\);/let _ = composed;/'
mutant compose-wrong-order src/recipe.rs 's/let after = mat_mul\(matrix, &before\);/let after = mat_mul(\&before, matrix);/'
mutant ref-never-embedded src/lib.rs 's/if narwhal && own\.as_deref\(\) == Some\(sha\.as_str\(\)\) \{/if true {/'
mutant schema-always-1 src/narwhal.rs 's/if refs_kept > 0 \{ 2 \} else \{ 1 \}/1/'
mutant no-default-contract src/narwhal.rs 's/self\.contract\.clone\(\)\.unwrap_or_else\(default_contract\)/self.contract.clone().ok_or_else(|| Error::new("no contract"))?/'
mutant edited-appended cpp/hostdoc.cpp 's/        for \(auto& a : adds\) \{\n            ON_ModelComponentReference ref;/        std::stable_partition(adds.begin(), adds.end(), [](const Add\& a) { return a.kept; });\n        for (auto\& a : adds) {\n            ON_ModelComponentReference ref;/'
mutant core-transform-drops-translation ../geometry_core/cpp/document_master.inc 's/trsf\.SetValues\(m\[0\], m\[1\], m\[2\], m\[3\], m\[4\], m\[5\], m\[6\], m\[7\], m\[8\], m\[9\], m\[10\], m\[11\]\)/trsf.SetValues(m[0], m[1], m[2], 0.0, m[4], m[5], m[6], 0.0, m[8], m[9], m[10], 0.0)/'
mutant core-summary-miscounts-faces ../geometry_core/cpp/document_master.inc 's/output\[3 \+ index\] \+= 1\.0;/output[3 + index] += 2.0;/'
mutant core-open-called-airtight ../geometry_core/cpp/document_master.inc 's/output\[2\] = schema1_airtight\(shape\) \? 1\.0 : 0\.0;/output[2] = 1.0;/'
mutant display-drops-inner-loops cpp/display.inc 's/o\.u32\(static_cast<uint32_t>\(face\.m_li\.Count\(\)\)\);\n        for \(int li = 0; li < face\.m_li\.Count\(\); \+\+li\) \{/o.u32(face.m_li.Count() ? 1u : 0u);\n        for (int li = 0; li < (face.m_li.Count() ? 1 : 0); ++li) {/'
mutant display-quad-one-triangle cpp/display.inc 's/if \(f\.IsQuad\(\)\) \{ tris/if (false) { tris/'
mutant display-extrusion-unsupported cpp/display.inc 's/\} else if \(g\.HasBrepForm\(\)\) \{/} else if (false) {/'
mutant display-weight-dropped cpp/display.inc 's/o\.f64\(nc\.m_dim > 2 \? cv\.z : 0\.0\); o\.f64\(cv\.w\);/o.f64(nc.m_dim > 2 ? cv.z : 0.0); o.f64(1.0);/'
mutant planar-face-no-kink-split cpp/display.inc 's/    while \(curve\.GetNextDiscontinuity/    while (false \&\& curve.GetNextDiscontinuity/'
mutant planar-face-ignores-holes cpp/display.inc 's/for \(uint32_t i = 1; i < count; \+\+i\) \{\n            if \(!loops/for (uint32_t i = count; i < count; ++i) {\n            if (!loops/'
mutant proxy-not-made-nurbs cpp/hostdoc.cpp 's/if \(x\.IsSimilarity\(\) == 0\) g = exact_nurbs_form\(std::move\(g\)\);//'
mutant proxy-brep-surfaces-kept cpp/hostdoc.cpp 's/if \(!s \|\| ON_NurbsSurface::Cast\(s\)\) continue;/continue;/'
mutant host-singular-allowed ../geometry_core/src/document_master.rs 's/if det\.abs\(\) < 1e-15 \{/if false {/'
mutant layer-delete-with-objects src/history.rs 's/if held > 0 \{/if false {/'
mutant layer-delete-with-children src/history.rs 's/if self\.doc\.layers\.iter\(\)\.any\(\|l\| l\.parent == id\) \{/if false {/'
mutant layer-delete-current src/history.rs 's/if self\.doc\.current_layer == id \{/if false {/'
mutant layer-delete-last src/history.rs 's/if self\.doc\.layers\.len\(\) == 1 \{/if false {/'
mutant layer-not-removed-from-file cpp/hostdoc.cpp 's/for \(const ON_UUID& id : deleted_layers\)\n            if \(fresh\.RemoveModelComponent/for (const ON_UUID\& id : deleted_layers)\n            if (false \&\& fresh.RemoveModelComponent/'
mutant preview-not-embedded-3dm src/lib.rs 's/        self\.embed_preview\(path\);\n//'
mutant preview-not-embedded-narwhal src/narwhal.rs 's/        self\.embed_preview\(&scratch\.0\.join\(&member\)\);\n//'
mutant preview-tile-ignored src/lib.rs 's/let image = if p\.tile \{/let image = if false {/'
mutant preview-error-swallowed src/lib.rs 's/self\.preview_error = Some\(format!\("preview image omitted: \{e\}"\)\);/let _ = e;/'
mutant nhf-drops-holes cpp/hostdoc.cpp 's/o\.u32\(static_cast<uint32_t>\(f\.m_li\.Count\(\)\)\);\n        for \(int lk = 0; lk < f\.m_li\.Count\(\); \+\+lk\) \{/o.u32(1u);\n        for (int lk = 0; lk < 1; ++lk) {/'
mutant nhf-ignores-reversed cpp/hostdoc.cpp 's/o\.u8\(f\.m_bRev \? 1 : 0\);\n        \/\/ exact affine/o.u8(0);\n        \/\/ exact affine/'
mutant nhf-angle-map-identity cpp/hostdoc.cpp 's/us = rev->m_angle\.Length\(\) \/ rev->m_t\.Length\(\);/us = 1.0;/'
mutant nhf-no-swap cpp/hostdoc.cpp 's/swap = rev->m_bTransposed;/swap = false;/'
mutant core-face-never-reversed ../geometry_core/cpp/document_master.inc 's/if \(reversed\) face\.Reverse\(\);//'
mutant core-axis-misread ../geometry_core/cpp/document_master.inc 's/gp_Vec d\(dx, dy, dz\);/gp_Vec d(dz, dy, dx);/'
mutant orient-never-flips src/lib.rs 's/brep_signed_volume\(&bytes\)\? < 0\.0/brep_signed_volume(\&bytes)? < -1e300/'
mutant orient-flips-outward src/lib.rs 's/brep_signed_volume\(&bytes\)\? < 0\.0/brep_signed_volume(\&bytes)? > 0.0/'
mutant trimmed-not-routed-to-occt src/lib.rs 's/if !untrimmed\.message\(\)\.contains\("trimmed face"\) \{/if true {/'
mutant proxy-not-tagged-analytic src/lib.rs 's/        bytes = ffi::set_user_string\(&bytes, REPRESENTATION_KEY, Some\(ANALYTIC_MASTER\)\)\?\.into\(\);\n//'
mutant proxy-reversed-faces-not-flipped ../geometry_core/cpp/document_master.inc 's/if \(flipped\) std::swap\(a, c\);//'
mutant proxy-trimmed-triangles cpp/display.inc 's/b\(ON_BrepFromMesh\(mesh\.Topology\(\), false\)\)/b(ON_BrepFromMesh(mesh.Topology(), true))/'
mutant exact-form-never-tried src/lib.rs 's/let attempt = if exact \{/let attempt = if false {/'
mutant exact-form-mislabelled src/lib.rs 's/DOCUMENT_FORM_KEY, Some\("exact"\)/DOCUMENT_FORM_KEY, Some("triangulated")/'
mutant description-face-orientation-dropped ../geometry_core/cpp/document_master.inc 's/const int rev = face\.Orientation\(\) == TopAbs_REVERSED \? 1 : 0;/const int rev = 0;/'
mutant description-pcurve-not-reversed ../geometry_core/cpp/document_master.inc 's/if \(reversed\) b2->Reverse\(\);//'
mutant description-low-precision ../geometry_core/cpp/document_master.inc 's/"%\.17g"/"%.6g"/'
mutant exact-form-unvalidated cpp/exact_form.cpp 's/if \(!brep\.IsValid\(&validation_log\)\) \{/if (false) {/'
mutant exact-form-reason-differs cpp/exact_form.cpp 's/the brep is NOT valid:\\n/the brep is not valid:\\n/'
mutant group-add-not-saved cpp/hostdoc.cpp 's/if \(fresh\.AddModelComponent\(g, false\)\.IsEmpty\(\)\) throw std::runtime_error\("openNURBS refused a new group"\);//'
mutant group-rename-not-saved cpp/hostdoc.cpp 's/g->SetName\(name\);\n                continue;/continue;/'
mutant group-delete-not-saved cpp/hostdoc.cpp 's/if \(!planned_groups\.count\(c->Id\(\)\)\) deleted_groups/if (false) deleted_groups/'
mutant membership-not-saved cpp/hostdoc.cpp 's/        a\.AddToGroup\(g->Index\(\)\);\n    \}/    }/'
mutant material-source-not-saved cpp/hostdoc.cpp 's/a\.SetMaterialSource\(ON::ObjectMaterialSource\(in\.u8\(\)\)\);/in.u8();/'
mutant material-not-saved cpp/hostdoc.cpp 's/a\.m_material_index = m->Index\(\);/(void)m;/'
mutant mode-overwritten-by-visibility cpp/hostdoc.cpp 's/a\.SetVisible\(in\.u8\(\) != 0\);\n    a\.SetMode\(mode\);/a.SetMode(mode);\n    a.SetVisible(in.u8() != 0);/'
mutant instance-xform-transposed cpp/hostdoc.cpp 's/o\.f64\(iref->m_xform\.m_xform\[i\]\[j\]\)/o.f64(iref->m_xform.m_xform[j][i])/'
mutant leader-as-text cpp/display.inc 's/kind = A_LEADER;/kind = A_TEXT;/'
mutant dimension-no-measurement cpp/display.inc 's/measurement = lin->Measurement\(\);//'
mutant dot-text-dropped cpp/display.inc 's/ON_wString\(dot->PrimaryText\(\)\)/ON_wString()/'
mutant annotation-plane-origin-dropped cpp/display.inc 's/\{plane\.origin, /{ON_3dPoint::Origin, /'
mutant clearing-flag-clears-other-mode src/lib.rs 's/\} else if self\.mode == flag \{/} else {/'
mutant visible-not-mirrored src/lib.rs 's/self\.visible = self\.mode != MODE_HIDDEN;//'
mutant block-member-mode-editable src/lib.rs 's/if self\.mode == MODE_BLOCK_MEMBER \{\n            return Err/if false {\n            return Err/'
mutant by-parent-colour-ignored src/lib.rs 's/SOURCE_PARENT if parent\.is_some\(\) => self\.object_color\(parent\.unwrap\(\), None\)\?,//'
mutant by-parent-material-ignored src/lib.rs 's/SOURCE_PARENT if parent\.is_some\(\) => return self\.object_material\(parent\.unwrap\(\), None\),//'
mutant nesting-not-composed src/lib.rs 's/let xform = recipe::mat_mul\(outer, &placement\.xform\);/let xform = { let _ = outer; placement.xform };/'
mutant nested-colour-by-immediate-parent src/lib.rs 's/self\.object_color\(\*member, Some\(top\)\)/self.object_color(*member, Some(id))/'
mutant explode-keeps-member-mode src/history.rs 's/piece\.attributes\.mode = crate::MODE_NORMAL;//'
mutant explode-by-parent-colour-kept src/history.rs 's/piece\.attributes\.color_source = instance\.attributes\.color_source;//'
mutant explode-material-not-taken src/history.rs 's/piece\.attributes\.material = instance\.attributes\.material;//'
mutant explode-keeps-instance src/history.rs 's/        self\.delete_object\(id\)\?;\n        Ok\(made\)/        Ok(made)/'
mutant group-delete-while-held src/history.rs 's/if held > 0 \{/if held > 99 {/'
mutant unknown-group-accepted src/history.rs 's/find\(\|g\| self\.doc\.group\(\*\*g\)\.is_none\(\)\)/find(|_| false)/'
mutant unknown-material-accepted src/history.rs 's/if m != Id::NIL && !self\.doc\.materials/if false \&\& !self.doc.materials/'
mutant unknown-definition-inserted src/lib.rs 's/if self\.block\(definition\)\.is_none\(\) \{\n            return Err\(Error::new\("no such block definition"\)\);/if false {\n            return Err(Error::new("no such block definition"));/'
mutant tables-undo-not-reverted src/history.rs 's/doc\.set_tables\(if forward \{ after \} else \{ before \}\)/doc.set_tables(after)/'
mutant tolerance-converted src/history.rs 's/t\.units = units;\n/t.units = units;\n            t.tolerance *= factor;\n/'
mutant yes-does-not-scale src/history.rs 's/if factor != 1\.0 \{/if false {/'
mutant no-scales-anyway src/history.rs 's/let factor = if scale \{/let factor = if true {/'
mutant instance-translation-not-scaled src/history.rs 's/x\[k\] \*= f;/x[k] *= 1.0;/'
mutant instance-linear-scaled src/history.rs 's/for k in \[3, 7, 11\] \{/for k in [0, 3, 5, 7, 10, 11] {/'
mutant tolerance-zero-accepted src/history.rs 's/if !\(tolerance > 0\.0 && tolerance\.is_finite\(\)\)/if !(tolerance >= 0.0 \&\& tolerance.is_finite())/'
mutant text-not-removed src/history.rs 's/            list\.remove\(i\);\n//'
mutant names-not-unique src/history.rs 's/if !seen\.insert\(n\) \{/if false {/'
mutant cplane-axes-unchecked src/history.rs 's/< 1e-24 \|\|/< 0.0 ||/'
mutant view-frustum-unchecked src/history.rs 's/if !\(l < r && b < t/if !(b < t/'
mutant view-ids-not-unique src/history.rs 's/if !ids\.insert\(v\.id\) \|\| v\.id == Id::NIL/if v.id == Id::NIL/'
mutant unit-none-scales cpp/hostdoc.cpp 's/if \(a == ON::LengthUnitSystem::None \|\| b == ON::LengthUnitSystem::None \|\|/if (/'
mutant document-text-not-saved cpp/hostdoc.cpp 's/if \(!fresh\.SetDocumentUserString\(k, v\)\)/if (false)/'
mutant document-text-old-kept cpp/hostdoc.cpp 's/fresh\.SetDocumentUserString\(old\[i\]\.m_key, nullptr\);/;/'
mutant cplanes-not-saved cpp/hostdoc.cpp 's/fresh\.m_settings\.m_named_cplanes = planes;/(void)planes;/'
mutant cplane-grid-not-taken cpp/hostdoc.cpp 's/c\.m_grid_line_count = in\.i32\(\);/in.i32();/'
mutant views-not-saved cpp/hostdoc.cpp 's/fresh\.m_settings\.m_named_views = views;/(void)views;/'
mutant view-source-ignored cpp/hostdoc.cpp 's/v = source\[from\];/(void)source;/'
mutant view-location-not-taken cpp/hostdoc.cpp 's/SetCameraLocation\(loc\)/SetCameraLocation(v.m_vp.CameraLocation())/'
mutant material-rename-not-saved cpp/hostdoc.cpp 's/mat->SetName\(name\);\n                mat->SetDiffuse/mat->SetDiffuse/'
mutant material-colour-not-saved cpp/hostdoc.cpp 's/mat->SetDiffuse\(color\);\n                continue;/continue;/'
mutant material-add-not-saved cpp/hostdoc.cpp 's/if \(fresh\.AddModelComponent\(mat, false\)\.IsEmpty\(\)\) throw std::runtime_error\("openNURBS refused a new material"\);//'
mutant stand-in-transformed-not-rebuilt src/lib.rs 's/ffi::transform\(&self\.geometry_archive\(id\)\?, m\)\.ok\(\)\n            \} else \{\n                None\n            \};/Some(ffi::transform(&self.geometry_archive(id)?, m)?)\n            } else {\n                Some(ffi::transform(&self.geometry_archive(id)?, m)?)\n            };/'
mutant rebuilt-form-drops-user-strings src/lib.rs 's/if k != DOCUMENT_FORM_KEY \{\n                            form = /if false {\n                            form = /'
mutant material-delete-not-saved cpp/hostdoc.cpp 's/if \(!planned_materials\.count\(c->Id\(\)\)\) deleted_materials/if (false) deleted_materials/'
mutant layer-material-not-saved cpp/hostdoc.cpp 's/l->SetRenderMaterialIndex\(index\);/(void)index;/'
mutant layer-material-not-cleared cpp/hostdoc.cpp 's/if \(mid != ON_nil_uuid\) \{\n                    const ON_ModelComponent\* m/if (true) {\n                    if (mid == ON_nil_uuid) continue;\n                    const ON_ModelComponent* m/'
mutant layer-material-plan-skipped src/codec.rs 's/if doc\.layer_materials == doc\.base\.layer_materials \{/if true {/'
mutant material-delete-in-use-allowed src/history.rs 's/if users\.is_empty\(\) && layers\.is_empty\(\) \{/if true {/'
mutant replacement-objects-not-reassigned src/history.rs 's/object\.attributes\.material = to;/let _ = to;/'
mutant replacement-layers-not-reassigned src/history.rs 's/t\.layer_materials\.insert\(l, to\);/let _ = l;/'
mutant replacement-self-accepted src/history.rs 's/if r == id \|\| !self/if !self/'
mutant layer-material-unknown-accepted src/history.rs 's/if id != Id::NIL && !self\.doc\.materials\.iter\(\)\.any\(\|m\| m\.id == id\) \{\n            return Err\(Error::new\("no such material"\)\);/if false {\n            return Err(Error::new("no such material"));/'
mutant layer-materials-undo-lost src/lib.rs 's/        self\.layer_materials = t\.layer_materials\.clone\(\);\n//'
exit $fail

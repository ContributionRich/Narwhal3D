// Synthetic public native fixture, compiled with build.sh --source this-file.
// Includes the actual transfer implementation, not a second implementation.
// Call nwm_test_reference_transfer through PyDLL; nonzero is a failed source line,
// not an abort/crash. No private data and no owner-runtime installation required.
#include "mirror.cpp"
#include <unistd.h>

extern "C" __attribute__((visibility("default"))) int nwm_test_reference_transfer() {
    ON::Begin();
    ONX_Model live;
    for (int i = 0; i < 3; ++i) {
        auto material = std::make_unique<ON_Material>();
        material->SetId();
        ON_wString name; name.Format(L"Public material %d", i);
        material->SetName(name);
        material->SetIndex(i);
        if (live.AddManagedModelComponent(material.get(), false).IsEmpty()) return __LINE__;
        material.release();
    }
    auto layer = std::make_unique<ON_Layer>();
    layer->SetId(ON_UuidFromString("10000000-0000-0000-0000-000000000001"));
    layer->SetName(L"Public exact layer");
    layer->SetIndex(0);
    layer->SetRenderMaterialIndex(2);
    layer->SetUserString(L"Public layer key", L"Exact Unicode payload \u03c0");
    if (live.AddManagedModelComponent(layer.get(), false).IsEmpty()) return __LINE__;
    layer.release();
    const auto source = layers(live).at(0);
    if (source->RenderMaterialIndex() != 2) return __LINE__;
    auto imported = materialize<ON_Layer>(*source);
    if (imported->RenderMaterialIndex() != 2) return __LINE__;
    if (serialize(*source, true) != serialize(*imported, true)) return __LINE__;
    auto mirror = build_model(live, live);
    const auto target = layers(*mirror).at(0);
    if (target->Id() != source->Id() || target->Index() != source->Index()) return __LINE__;
    if (target->RenderMaterialIndex() != 2) return __LINE__;
    if (serialize(*source, true) != serialize(*target, true)) return __LINE__;
    // The material table the layer references is CARRIED (record kind 6): every material
    // keeps its id, index, name and exact archive. A native write is still gated
    // separately by the uncarried-table refusal; this document holds no uncarried table.
    const auto live_materials = components(live, ON_ModelComponent::Type::RenderMaterial);
    const auto mirror_materials = components(*mirror, ON_ModelComponent::Type::RenderMaterial);
    if (live_materials.size() != 3 || mirror_materials.size() != live_materials.size()) return __LINE__;
    if (mirror->ActiveComponentCount(ON_ModelComponent::Type::RenderMaterial) != 3) return __LINE__;
    for (size_t i = 0; i < live_materials.size(); ++i) {
        const auto* a = live_materials[i];
        const auto* b = mirror_materials[i];
        if (a->Id() != b->Id() || a->Index() != b->Index() || a->Index() != static_cast<int>(i)) return __LINE__;
        if (!ON_wString::EqualOrdinal(a->Name(), b->Name(), false)) return __LINE__;
        if (serialize(*a, true) != serialize(*b, true)) return __LINE__;
    }
    if (!uncarried_of(live).empty()) return __LINE__;
    ON_3dmObjectAttributes attributes;
    attributes.m_uuid = ON_UuidFromString("10000000-0000-0000-0000-000000000002");
    attributes.m_material_index = 2;
    attributes.SetMaterialSource(ON::material_from_object);
    attributes.AddToGroup(4);
    attributes.AddToGroup(9);
    attributes.SetUserString(L"Public attributes key", L"Exact payload");
    auto copied = materialize<ON_3dmObjectAttributes>(attributes);
    if (serialize(attributes, true) != serialize(*copied, true)) return __LINE__;
    return 0;
}

// Test-only actual-host diagnostic: check EVERY layer even when a later object
// prevents full convergence. The caller supplies only disposable document copies.
extern "C" __attribute__((visibility("default"))) int nwm_test_layer_parity(PyObject* file) {
    try {
        const auto& live = live_model(file);
        auto doc = document_state(file);
        auto model = build_model(live, *doc);
        const auto a = layers(live), b = layers(*model);
        if (a.size() != b.size()) return __LINE__;
        for (size_t i = 0; i < a.size(); ++i) {
            if (a[i]->Id() != b[i]->Id() || a[i]->Index() != b[i]->Index()) return __LINE__;
            if (a[i]->RenderMaterialIndex() != b[i]->RenderMaterialIndex()) return __LINE__;
            if (serialize(*a[i], true) != serialize(*b[i], true)) return __LINE__;
        }
        return 0;
    } catch (...) { return -1; }
}

extern "C" __attribute__((visibility("default"))) int nwm_test_attribute_transfer() {
    ON::Begin();
    ONX_Model model;
    for (int i = 0; i < 3; ++i) {
        auto layer = std::make_unique<ON_Layer>();
        layer->SetId();
        ON_wString name; name.Format(L"Public attribute layer %d", i);
        layer->SetName(name);
        if (model.AddManagedModelComponent(layer.get(), false).IsEmpty()) return __LINE__;
        layer.release();
    }
    std::vector<std::unique_ptr<ON_Geometry>> geometries;
    auto mesh = std::make_unique<ON_Mesh>();
    mesh->SetVertex(0, ON_3dPoint(0, 0, 0));
    mesh->SetVertex(1, ON_3dPoint(1, 0, 0));
    mesh->SetVertex(2, ON_3dPoint(0, 1, 0));
    mesh->SetTriangle(0, 0, 1, 2);
    geometries.push_back(std::move(mesh));
    const ON_3dPoint corners[] = {ON_3dPoint(0,0,0), ON_3dPoint(1,0,0), ON_3dPoint(1,2,0), ON_3dPoint(0,2,0),
                                  ON_3dPoint(0,0,3), ON_3dPoint(1,0,3), ON_3dPoint(1,2,3), ON_3dPoint(0,2,3)};
    geometries.emplace_back(ON_BrepBox(corners));
    auto instance = std::make_unique<ON_InstanceRef>();
    instance->m_instance_definition_uuid = ON_UuidFromString("20000000-0000-0000-0000-000000000001");
    instance->m_xform = ON_Xform::TranslationTransformation(3, 5, 7);
    geometries.push_back(std::move(instance));
    for (size_t i = 0; i < geometries.size(); ++i) {
        if (!geometries[i]) return __LINE__;
        geometries[i]->SetUserString(L"Narwhal3D:Recipe", L"{\"public_exact_witness\":true}");
        ON_3dmObjectAttributes attributes;
        attributes.m_uuid = ON_CreateId();
        attributes.m_name = L"Public exact object \u03c0";
        attributes.m_layer_index = 2;
        attributes.m_material_index = 7;
        attributes.SetMaterialSource(ON::material_from_object);
        attributes.m_linetype_index = 3;
        attributes.SetLinetypeSource(ON::linetype_from_object);
        attributes.AddToGroup(9);
        attributes.AddToGroup(4);
        attributes.SetUserString(L"Public attributes key", L"retain exact \u03c0");
        const auto expected_attributes = serialize(attributes, true);
        const auto expected_geometry = serialize(*geometries[i], true);
        const Row source{nullptr, geometries[i].get(), &attributes};
        append_object(model, source);
        const auto target = rows(model).at(i);
        if (target.component->Id() != attributes.m_uuid) return __LINE__;
        if (target.attributes->m_uuid != attributes.m_uuid) return __LINE__;
        if (target.attributes->m_layer_index != 2 || target.attributes->m_material_index != 7) return __LINE__;
        if (target.attributes->m_linetype_index != 3) return __LINE__;
        if (target.attributes->GroupCount() != 2 || target.attributes->GroupList()[0] != 9
            || target.attributes->GroupList()[1] != 4) return __LINE__;
        if (serialize(*target.attributes, true) != expected_attributes) return __LINE__;
        if (serialize(*target.geometry, true) != expected_geometry) return __LINE__;
        if (serialize(attributes, true) != expected_attributes) return __LINE__;
        if (serialize(*geometries[i], true) != expected_geometry) return __LINE__;
        // A duplicate is refused, not renamed; the rejected copy must clean up safely.
        bool refused = false;
        try { append_object(model, source); } catch (const std::runtime_error&) { refused = true; }
        if (!refused || rows(model).size() != i + 1) return __LINE__;
        if (serialize(*rows(model).at(i).attributes, true) != expected_attributes) return __LINE__;
    }
    // References are not ownership of the absent tables.
    for (const auto type : {ON_ModelComponent::Type::RenderMaterial, ON_ModelComponent::Type::Group,
                            ON_ModelComponent::Type::LinePattern, ON_ModelComponent::Type::InstanceDefinition})
        if (model.ActiveComponentCount(type) != 0) return __LINE__;
    return 0;
}

// Test-only diagnostic, independent of geometry convergence: retain every object's
// exact attribute archive and identity even when an annotation fails elsewhere.
extern "C" __attribute__((visibility("default"))) int nwm_test_attribute_parity(PyObject* file) {
    try {
        const auto& live = live_model(file);
        auto doc = document_state(file);
        auto model = build_model(live, *doc);
        const auto a = rows(live), b = rows(*model);
        if (a.size() != b.size()) return __LINE__;
        for (size_t i = 0; i < a.size(); ++i) {
            if (a[i].attributes->m_uuid != b[i].attributes->m_uuid) return __LINE__;
            if (a[i].component->Id() != b[i].component->Id()) return __LINE__;
            if (serialize(*a[i].attributes, true) != serialize(*b[i].attributes, true)) return __LINE__;
        }
        return 0;
    } catch (...) { return -1; }
}

extern "C" __attribute__((visibility("default"))) PyObject* nwm_test_geometry_diagnostics(PyObject* file) {
    return guard([&]() -> PyObject* {
        py::list out;
        for (const auto& row : rows(live_model(file))) {
            const auto& context = live_model(file);
            const auto source = serialize(*row.geometry, true, &context);
            auto copy = materialize<ON_Geometry>(*row.geometry, &context);
            const auto transferred = serialize(*copy, true, &context);
            if (source == transferred) continue;
            py::dict d;
            d["source"] = py::bytes(reinterpret_cast<const char*>(source.data()), source.size());
            d["transferred"] = py::bytes(reinterpret_cast<const char*>(transferred.data()), transferred.size());
            if (const auto* annotation = dynamic_cast<const ON_Annotation*>(row.geometry)) {
                d["kind"] = "annotation";
                const auto id = id_bytes(annotation->DimensionStyleId());
                d["source_style"] = std::string(id.begin(), id.end());
                auto* target = ON_Annotation::Cast(copy.get());
                const auto tid = id_bytes(target->DimensionStyleId());
                d["target_style"] = std::string(tid.begin(), tid.end());
                target->SetDimensionStyleIdForExperts(annotation->DimensionStyleId(), true);
                d["style_restore_exact"] = serialize(*target, true, &context) == source;
            } else if (const auto* brep = dynamic_cast<const ON_Brep*>(row.geometry)) {
                d["kind"] = "brep";
                auto* target = ON_Brep::Cast(copy.get());
                // Read-only protected-member access through legal member pointers;
                // no cast of a base object to a derived instance or cache edits.
                struct Inspector : ON_Brep {
                    static auto bounds() { return &Inspector::m_bbox; }
                    static auto solid() { return &Inspector::m_is_solid; }
                };
                const auto box = [](const ON_BoundingBox& b) { return py::make_tuple(b.m_min.x,b.m_min.y,b.m_min.z,b.m_max.x,b.m_max.y,b.m_max.z); };
                d["brep_boxes"] = py::make_tuple(box(brep->*Inspector::bounds()),box(target->*Inspector::bounds()));
                d["solid_flags"] = py::make_tuple(brep->*Inspector::solid(),target->*Inspector::solid());
                d["topology"] = py::make_tuple(brep->m_F.Count(),brep->m_E.Count(),brep->m_V.Count(),brep->m_T.Count());
                d["topology_counts_equal"] = brep->m_F.Count()==target->m_F.Count() && brep->m_E.Count()==target->m_E.Count()
                    && brep->m_V.Count()==target->m_V.Count() && brep->m_T.Count()==target->m_T.Count() && brep->m_L.Count()==target->m_L.Count();
                py::dict arrays;
                arrays["curves2"] = archive_value(brep->m_C2,true)==archive_value(target->m_C2,true);
                arrays["curves3"] = archive_value(brep->m_C3,true)==archive_value(target->m_C3,true);
                arrays["surfaces"] = archive_value(brep->m_S,true)==archive_value(target->m_S,true);
                arrays["vertices"] = archive_value(brep->m_V,true)==archive_value(target->m_V,true);
                arrays["edges"] = archive_value(brep->m_E,true)==archive_value(target->m_E,true);
                arrays["trims"] = archive_value(brep->m_T,true)==archive_value(target->m_T,true);
                arrays["loops"] = archive_value(brep->m_L,true)==archive_value(target->m_L,true);
                arrays["faces"] = archive_value(brep->m_F,true)==archive_value(target->m_F,true);
                d["exact_component_arrays_equal"] = arrays;
                py::list surface_deltas;
                for(int i=0;i<brep->m_S.Count();++i) {
                    bool unknown=false;
                    for(const auto* u=brep->m_S[i]->FirstUserData();u;u=u->Next()) unknown=unknown||u->IsUnknownUserData();
                    for(const auto* u=target->m_S[i]->FirstUserData();u;u=u->Next()) unknown=unknown||u->IsUnknownUserData();
                    if(unknown) {
                        py::dict detail; detail["class"]=brep->m_S[i]->ClassId()->ClassName();
                        detail["unsupported"]="nested surface unknown userdata; direct exact serializer refuses";
                        py::list source_data,target_data;
                        for(const auto* u=brep->m_S[i]->FirstUserData();u;u=u->Next())
                            source_data.append(py::make_tuple(u->ClassId()->ClassName(),u->IsUnknownUserData(),u->m_userdata_copycount));
                        for(const auto* u=target->m_S[i]->FirstUserData();u;u=u->Next())
                            target_data.append(py::make_tuple(u->ClassId()->ClassName(),u->IsUnknownUserData(),u->m_userdata_copycount));
                        detail["source_userdata"]=source_data; detail["target_userdata"]=target_data;
                        surface_deltas.append(detail); continue;
                    }
                    const auto x=serialize(*brep->m_S[i],true), y=serialize(*target->m_S[i],true);
                    if(x==y) continue;
                    py::dict detail;
                    detail["class"] = brep->m_S[i]->ClassId()->ClassName();
                    detail["source"] = py::bytes(reinterpret_cast<const char*>(x.data()),x.size());
                    detail["transferred"] = py::bytes(reinterpret_cast<const char*>(y.data()),y.size());
                    surface_deltas.append(detail);
                }
                d["surface_deltas"] = surface_deltas;
                bool eval = brep->m_S.Count() == target->m_S.Count();
                for(int i=0;eval && i<brep->m_S.Count();++i) {
                    const auto* s=brep->m_S[i]; const auto* t=target->m_S[i];
                    for(double u : {0.0,0.37,1.0}) for(double v : {0.0,0.61,1.0}) {
                        const auto p=s->PointAt(s->Domain(0).ParameterAt(u),s->Domain(1).ParameterAt(v));
                        const auto q=t->PointAt(t->Domain(0).ParameterAt(u),t->Domain(1).ParameterAt(v));
                        if(p != q) eval=false;
                    }
                }
                d["surface_evaluations_equal"] = eval;
            } else d["kind"] = "other";
            out.append(d);
        }
        return out.release().ptr();
    });
}

extern "C" __attribute__((visibility("default"))) int nwm_test_annotation_transfer() {
    try {
    ON::Begin();
    ON_DimStyle style(ON_DimStyle::Default);
    style.SetId(ON_UuidFromString("30000000-0000-0000-0000-000000000001"));
    style.SetName(L"Public annotation style");
    style.SetTextHeight(2.5);
    ON_Text text;
    if (!text.Create(L"Public exact \u03c0 {\\b bold} text", &style, ON_Plane::World_xy)) return __LINE__;
    text.SetUserString(L"Public annotation key", L"preserve exact rich text and overrides");
    const auto before = serialize(text, true);
    auto copy = materialize<ON_Text>(text);
    if (copy->DimensionStyleId() != style.Id()) return __LINE__;
    if (serialize(*copy, true) != before) return __LINE__;
    if (serialize(text, true) != before) return __LINE__;
    if (copy->HasDimensionStyleOverrides()) return __LINE__;
    style.SetArrowSize(1.0);
    style.SetLeaderArrowSize(1.0);
    ONX_Model live;
    auto parent = std::make_unique<ON_DimStyle>(style);
    if (!parent->SetIndex(0)) return __LINE__;
    if (live.AddModelComponentForExperts(parent.get(), true, false, false).IsEmpty()) return __LINE__;
    parent.release();
    text.SetTextHeight(&style, 3.75);
    text.SetArrowSize(&style, 0.5);
    text.SetLeaderArrowSize(&style, 0.75);
    if (!text.HasDimensionStyleOverrides()) return __LINE__;
    const auto source_before = serialize(text, true, &live);
    if (serialize(text, true, &live) != source_before) return __LINE__;
    const auto raw_before = serialize(text, false, &live);
    if (serialize(text, false, &live) != raw_before) return __LINE__;
    const auto parent_before = serialize(*dimstyles(live).at(0), true);
    const auto settings_before = archive_value(live.m_settings, true);
    const auto properties_before = archive_value(live.m_properties, true);
    // Literal semantic assertions are independent of both archive writers. Never
    // call DimensionStyle(parent) on the live annotation: it mutates its cache.
    const auto exact = [&](const ON_Annotation& a) {
        return a.HasDimensionStyleOverrides() && a.DimensionStyleId() == style.Id()
            && a.FieldIsOverridden(ON_DimStyle::field::TextHeight)
            && a.FieldIsOverridden(ON_DimStyle::field::Arrowsize)
            && a.FieldIsOverridden(ON_DimStyle::field::LeaderArrowsize)
            && a.TextHeight(&style) == 3.75 && a.ArrowSize(&style) == 0.5
            && a.LeaderArrowSize(&style) == 0.75;
    };
    if (!exact(text)) return __LINE__;
    auto overridden = materialize<ON_Text>(text, &live);
    if (!exact(*overridden)) return __LINE__;
    if (serialize(*overridden, true, &live) != source_before) return __LINE__;
    ON_3dmObjectAttributes attributes;
    attributes.m_uuid = ON_UuidFromString("30000000-0000-0000-0000-000000000010");
    const Row first{nullptr, &text, &attributes};
    append_object(live, first, &live);
    attributes.m_uuid = ON_UuidFromString("30000000-0000-0000-0000-000000000011");
    const Row second{nullptr, &text, &attributes};
    append_object(live, second, &live);
    auto mirrored = build_model(live, live);
    if (dimstyles(*mirrored).size() != 1 || rows(*mirrored).size() != 2) return __LINE__;
    if (dimstyles(*mirrored).at(0)->Id() != style.Id()) return __LINE__;
    for (size_t i = 0; i < 2; ++i) {
        const auto target = rows(*mirrored).at(i);
        const auto source_row = rows(live).at(i);
        const auto* a = ON_Annotation::Cast(target.geometry);
        if (!a || !exact(*a)) return __LINE__;
        if (target.attributes->m_uuid != source_row.attributes->m_uuid) return __LINE__;
        if (serialize(*a, true, mirrored.get()) != source_before) return __LINE__;
    }
    if (serialize(text, true, &live) != source_before || !exact(text)) return __LINE__;
    if (serialize(*dimstyles(live).at(0), true) != parent_before) return __LINE__;
    if (serialize(*dimstyles(*mirrored).at(0), true) != parent_before) return __LINE__;
    if (archive_value(live.m_settings, true) != settings_before
        || archive_value(mirrored->m_settings, true) != settings_before) return __LINE__;
    if (archive_value(live.m_properties, true) != properties_before) return __LINE__;
    ONX_Model absent;
    bool refused = false;
    try { auto unsupported = materialize<ON_Text>(text, &absent); }
    catch (const std::runtime_error& e) {
        refused = std::string(e.what()).find("parent dimstyle is missing") != std::string::npos;
    }
    if (!refused || serialize(text, true, &live) != source_before) return __LINE__;
    return 0;
    } catch (const std::exception& e) { std::fprintf(stderr, "annotation transfer: %s\n", e.what()); return -1; }
      catch (...) { return -2; } // ctypes caller reports assertion failure, never unwinds.
}

// Known unsupported SDK V8 read repair: detect it without waiving any bytes.
extern "C" __attribute__((visibility("default"))) int nwm_test_brep_read_repair_boundary() {
    ON::Begin();
    struct CachedBoxBrep : ON_Brep {
        void enlarge_cache() { m_bbox = ON_BoundingBox(ON_3dPoint(-10,-20,-30), ON_3dPoint(10,20,30)); }
    } source;
    const ON_3dPoint corners[] = {ON_3dPoint(0,0,0),ON_3dPoint(1,0,0),ON_3dPoint(1,2,0),ON_3dPoint(0,2,0),
        ON_3dPoint(0,0,3),ON_3dPoint(1,0,3),ON_3dPoint(1,2,3),ON_3dPoint(0,2,3)};
    if (!ON_BrepBox(corners, &source)) return __LINE__;
    source.enlarge_cache();
    source.SetUserString(L"Public Brep key", L"must not disappear");
    const auto before = serialize(source, true);
    auto copy = materialize<ON_Brep>(source);
    if (serialize(*copy, true) == before) return __LINE__; // must remain a detectable refusal
    if (source.m_F.Count()!=copy->m_F.Count() || source.m_E.Count()!=copy->m_E.Count()
        || source.m_V.Count()!=copy->m_V.Count() || source.m_T.Count()!=copy->m_T.Count()) return __LINE__;
    for(int i=0;i<source.m_S.Count();++i) for(double u : {0.0,0.37,1.0}) for(double v : {0.0,0.61,1.0}) {
        const auto* s=source.m_S[i];const auto* t=copy->m_S[i];
        if(s->PointAt(s->Domain(0).ParameterAt(u),s->Domain(1).ParameterAt(v))
            !=t->PointAt(t->Domain(0).ParameterAt(u),t->Domain(1).ParameterAt(v))) return __LINE__;
    }
    if (serialize(source, true) != before) return __LINE__;
    return 0;
}

// Plug-in userdata NEITHER runtime knows (goo): an opaque payload of a class id no
// runtime registers, recorded as written by a version-70 archive.
ON_UserData* probe_goo() {
    auto* goo = new ON_UnknownUserData();
    goo->m_unknownclass_uuid = ON_UuidFromString("40000000-0000-0000-0000-0000000000a0");
    goo->m_userdata_uuid = ON_UuidFromString("40000000-0000-0000-0000-0000000000a2");
    goo->m_application_uuid = ON_UuidFromString("40000000-0000-0000-0000-0000000000a1");
    goo->m_userdata_copycount = 1;
    goo->m_3dm_version = 70;
    goo->m_3dm_opennurbs_version_number = ON::Version();
    const unsigned char payload[] = {'N','W','M','1',0,0,0,0,0,0,0x0a,0x40};
    goo->m_sizeof_buffer = sizeof payload;
    goo->m_buffer = onmalloc(sizeof payload);
    std::memcpy(goo->m_buffer, payload, sizeof payload);
    return goo;
}

// Two Breps in a version-70 file: goo nested on a surface and a 3d curve of the first,
// and at the top level of the second.
extern "C" __attribute__((visibility("default"))) int nwm_test_unknown_userdata_write(const char* path) {
    ON::Begin();
    const ON_3dPoint corners[] = {ON_3dPoint(0,0,0),ON_3dPoint(1,0,0),ON_3dPoint(1,2,0),ON_3dPoint(0,2,0),
        ON_3dPoint(0,0,3),ON_3dPoint(1,0,3),ON_3dPoint(1,2,3),ON_3dPoint(0,2,3)};
    ONX_Model model;
    for (int which = 0; which < 2; ++which) {
        auto* brep = ON_BrepBox(corners);
        if (!brep) return __LINE__;
        if (which == 0) {
            if (!brep->m_S[0]->AttachUserData(probe_goo())) return __LINE__;
            if (!brep->m_C3[0]->AttachUserData(probe_goo())) return __LINE__;
        } else if (!brep->AttachUserData(probe_goo())) return __LINE__;
        auto* attributes = new ON_3dmObjectAttributes();
        attributes->m_uuid = ON_UuidFromString(which ? "40000000-0000-0000-0000-000000000002" : "40000000-0000-0000-0000-000000000001");
        if (model.AddManagedModelGeometryComponent(brep, attributes).IsEmpty()) return __LINE__;
    }
    return model.Write(path, 70) ? 0 : __LINE__;
}

// The live document is a rhino3dm File3dm (the OTHER openNURBS runtime). ON_UnknownUserData
// m_3dm_version selects how the opaque payload is decoded later (ON_UnknownUserData::Convert
// and a class-aware reader both use it), so the mirror must retain it exactly.
extern "C" __attribute__((visibility("default"))) int nwm_test_unknown_userdata_transfer(PyObject* file) {
    try {
    const auto& live = live_model(file);
    const auto all = rows(live);
    if (all.size() != 2) return __LINE__;
    const auto version_of = [](const ON_Object& owner) {
        int version = -1, count = 0;
        for (const auto* u = owner.FirstUserData(); u; u = u->Next())
            if (const auto* goo = dynamic_cast<const ON_UnknownUserData*>(u)) { version = goo->m_3dm_version; ++count; }
        return count == 1 ? version : -count;
    };
    const auto* nested = dynamic_cast<const ON_Brep*>(all[0].geometry);
    const auto* top = dynamic_cast<const ON_Brep*>(all[1].geometry);
    if (!nested || !top) return __LINE__;
    // The fixture reaches the state under test: foreign goo recorded as version 70.
    if (version_of(*nested->m_S[0]) != 70 || version_of(*nested->m_C3[0]) != 70 || version_of(*top) != 70) return __LINE__;
    const auto before = serialize(*nested, true);
    auto copy = materialize<ON_Brep>(*nested);
    for (const ON_Object* owner : {static_cast<const ON_Object*>(copy->m_S[0]), static_cast<const ON_Object*>(copy->m_C3[0])}) {
        const auto* goo = owner->FirstUserData();
        if (!goo || goo->Next() || !goo->IsUnknownUserData()) return __LINE__;
        if (ON_UnknownUserData::Cast(goo)->m_3dm_version != 70) return __LINE__;
        if (ON_UnknownUserData::Cast(goo)->m_unknownclass_uuid != ON_UuidFromString("40000000-0000-0000-0000-0000000000a0")) return __LINE__;
    }
    if (serialize(*copy, true) != before) return __LINE__;
    if (serialize(*nested, true) != before || version_of(*nested->m_S[0]) != 70) return __LINE__;
    // Top-level goo of a live object: our writer skips the other runtime's goo, so the
    // mirror carries our runtime's clone (goo_carried, every goo-bearing slot). Where goo is
    // not carried (embedded files) it still refuses by name, never transferring an object
    // with its plug-in data silently missing.
    const auto top_before = serialize(*top, true, nullptr, true);
    auto carried = materialize<ON_Brep>(*top, nullptr, true);
    const auto* goo = carried->FirstUserData();
    if (!goo || goo->Next() || !ON_UnknownUserData::Cast(goo)) return __LINE__;
    if (ON_UnknownUserData::Cast(goo)->m_3dm_version != 70) return __LINE__;
    if (serialize(*carried, true, nullptr, true) != top_before || version_of(*top) != 70) return __LINE__;
    bool refused = false;
    try { auto dropped = materialize<ON_Brep>(*top); }
    catch (const std::runtime_error& e) { refused = std::string(e.what()) == "unknown native userdata is not mirrored yet"; }
    if (!refused || version_of(*top) != 70) return __LINE__;
    return 0;
    } catch (const std::exception& e) { std::fprintf(stderr, "unknown userdata transfer: %s\n", e.what()); return -1; }
      catch (...) { return -2; }
}

// ------------------------------------------------------------------ embedded files
// The public payload every embedded-file fixture uses: 300 bytes, sha256 9b854f0a...f300f2.
Bytes public_payload() {
    Bytes out(300);
    for (size_t i = 0; i < out.size(); ++i) out[i] = static_cast<unsigned char>((i * 37 + 11) % 256);
    return out;
}

Bytes embedded_bytes(const ON_EmbeddedFile& file) {
    ON_Buffer buffer;
    if (!file.SaveToBuffer(buffer) || !buffer.SeekFromStart(0)) return Bytes();
    Bytes out(static_cast<size_t>(buffer.Size()));
    if (buffer.Read(out.size(), out.data()) != out.size()) return Bytes();
    return out;
}

// The live document is a rhino3dm File3dm (the OTHER runtime) holding two embedded files,
// both of the public payload: index 0 READ from a saved file (non-zero compressed length,
// name cleaned by the reader) and index 1 ADDED after the read (loaded: compressed length
// zero, name exactly as set, not cleaned).
extern "C" __attribute__((visibility("default"))) int nwm_test_embedded_file_transfer(PyObject* file) {
    try {
    const auto& live = live_model(file);
    const auto sources = components(live, ON_ModelComponent::Type::EmbeddedFile);
    if (sources.size() != 2) return __LINE__;
    const wchar_t* const names[] = {L"/public/first.bin", L"C:/public/second.bin"};
    const wchar_t* const names_in_model[] = {L"EmbeddedFile 01", L"EmbeddedFile 02"};   // MEASURED
    const size_t compressed[] = {298, 0};          // MEASURED: the version-8 save, 4-byte sizes
    std::vector<Bytes> before;
    for (const auto* source : sources) before.push_back(component_archive(kComponentTables[10], *source));
    if (std::strcmp(kComponentTables[10].name, "EmbeddedFile") != 0) return __LINE__;
    const auto doc = document_state(file);
    const auto live_records = records(live, doc.get());
    auto mirror = build_model(live, *doc);
    if (!compare(live, *doc, *mirror).empty()) return __LINE__;
    const auto targets = components(*mirror, ON_ModelComponent::Type::EmbeddedFile);
    if (targets.size() != 2 || mirror->ActiveComponentCount(ON_ModelComponent::Type::EmbeddedFile) != 2) return __LINE__;
    for (size_t i = 0; i < 2; ++i) {
        const auto* target = ON_EmbeddedFile::Cast(targets[i]);    // our runtime's class
        if (!target) return __LINE__;
        if (target->Id() != sources[i]->Id() || ON_UuidIsNil(target->Id())) return __LINE__;
        if (target->Index() != static_cast<int>(i) || sources[i]->Index() != static_cast<int>(i)) return __LINE__;
        if (!target->NameIsSet() || !ON_wString::EqualOrdinal(target->NameAsPointer(), names_in_model[i], false)
            || !ON_wString::EqualOrdinal(sources[i]->NameAsPointer(), names_in_model[i], false)) return __LINE__;
        if (target->Filename() != names[i]) return __LINE__;
        if (target->Length() != 300 || target->CompressedLength() != compressed[i]) return __LINE__;
        if (dynamic_cast<const ON_EmbeddedFile*>(sources[i])->CompressedLength() != compressed[i]) return __LINE__;
        if (embedded_bytes(*target) != public_payload()) return __LINE__;
        if (component_archive(kComponentTables[10], *target) != before[i]) return __LINE__;
        // the source is unchanged by the transfer
        if (component_archive(kComponentTables[10], *sources[i]) != before[i]) return __LINE__;
    }
    if (records(live, doc.get()) != live_records) return __LINE__;
    if (!uncarried_of(live).empty()) return __LINE__;
    return 0;
    } catch (const std::exception& e) { std::fprintf(stderr, "embedded file transfer: %s\n", e.what()); return -1; }
      catch (...) { return -2; }
}

std::string text_of(const ON_wString& s);
// A model saved by our runtime's own writer (version 8) and read back by its own reader.
std::unique_ptr<ONX_Model> saved_and_read(const ONX_Model& model) {
    char path[] = "/var/tmp/nwm-saved-XXXXXX";
    const int fd = mkstemp(path);
    if (fd < 0) return nullptr;
    close(fd);
    ON_wString log_text;
    ON_TextLog log(log_text);
    auto back = std::make_unique<ONX_Model>();
    const bool ok = model.Write(path, 8, &log) && back->Read(path, &log);
    std::remove(path);
    if (!ok) std::fprintf(stderr, "saved_and_read: %s\n", text_of(log_text).c_str());
    return ok ? std::move(back) : nullptr;
}

// Same-runtime refusals: what the mirror cannot reproduce exactly refuses by name.
extern "C" __attribute__((visibility("default"))) int nwm_test_embedded_file_refusals() {
    try {
    ON::Begin();
    const auto refusal = [](ON_EmbeddedFile* file) -> std::string {
        ONX_Model live;
        file->SetIndex(0);
        file->SetId(ON_UuidFromString("50000000-0000-0000-0000-000000000001"));
        file->SetName(L"EmbeddedFile 01");
        if (live.AddModelComponentForExperts(file, true, false, false).IsEmpty()) return "not added";
        try { auto mirror = build_model(live, live); } catch (const std::runtime_error& e) { return e.what(); }
        return "carried";
    };
    // A compressed length the transfer cannot reproduce (it is not written by any writer).
    struct ForeignLength : ON_EmbeddedFile { size_t CompressedLength() const override { return 7; } };
    auto* foreign = new ForeignLength;
    const auto payload = public_payload();
    ON_Buffer loaded;
    loaded.Write(payload.size(), payload.data());
    if (!loaded.SeekFromStart(0) || !foreign->LoadFromBuffer(loaded)) return __LINE__;
    foreign->SetFilename(L"C:/public/foreign.bin");
    if (refusal(foreign) != "embedded file compressed length is not reproducible exactly (source 7; archive families give 302, 298)")
        return __LINE__;
    // A file in error state cannot be written by ON_EmbeddedFile::Write.
    auto* broken = new ON_EmbeddedFile;
    ON_Buffer unread;
    unread.Write(payload.size(), payload.data());               // position left at the end
    if (broken->LoadFromBuffer(unread) || !broken->Error()) return __LINE__;
    if (refusal(broken) != "an embedded file in error state is not mirrored") return __LINE__;
    // Userdata on an embedded file. MEASURED: no writer persists it -- every writer regenerates
    // the files from ON_EmbeddedFile::Write (name and bytes) -- so a save and read loses it;
    // the mirror could not carry it and refuses it by name.
    const auto noted = [&payload](ON_EmbeddedFile* file) {
        ON_Buffer bytes;
        bytes.Write(payload.size(), payload.data());
        if (!bytes.SeekFromStart(0) || !file->LoadFromBuffer(bytes)) return false;
        file->SetFilename(L"C:/public/noted.bin");
        return file->SetUserString(L"Public key", L"not written by any writer");
    };
    {
        ONX_Model model;
        auto* file = new ON_EmbeddedFile;
        if (!noted(file) || !file->SetId(ON_UuidFromString("50000000-0000-0000-0000-000000000002"))) return __LINE__;
        file->SetName(L"EmbeddedFile 02");
        file->SetIndex(0);
        if (model.AddModelComponentForExperts(file, true, false, false).IsEmpty()) return __LINE__;
        const auto back = saved_and_read(model);
        if (!back) return __LINE__;
        const auto files = components(*back, ON_ModelComponent::Type::EmbeddedFile);
        if (files.size() != 1 || files[0]->FirstUserData()) return __LINE__;
    }
    auto* userdata = new ON_EmbeddedFile;
    if (!noted(userdata)) return __LINE__;
    if (refusal(userdata) != "embedded file userdata is not mirrored") return __LINE__;
    return 0;
    } catch (const std::exception& e) { std::fprintf(stderr, "embedded file refusals: %s\n", e.what()); return -1; }
      catch (...) { return -2; }
}

// ------------------------------------------------------------------ render content
std::string text_of(const ON_wString& s) { const auto b = utf8(s); return std::string(b.begin(), b.end()); }
std::string upper_id(const ON_UUID& id) {
    const auto b = id_bytes(id);
    std::string out(b.begin(), b.end());
    for (auto& c : out) c = static_cast<char>(std::toupper(static_cast<unsigned char>(c)));
    return out;
}

// The live document is a rhino3dm File3dm (the OTHER runtime), read from a saved file:
// index 0 a material "Public red" holding a texture child "Public texture" in slot
// "bitmap-texture" and a double parameter (amount 100/3), index 1 an environment
// "Public sky"; index 2 a texture added after the read (never saved).
extern "C" __attribute__((visibility("default"))) int nwm_test_render_content_transfer(PyObject* file) {
    try {
    const auto& live = live_model(file);
    const auto& table = kComponentTables[11];
    if (std::strcmp(table.name, "RenderContent") != 0) return __LINE__;
    const auto sources = components(live, ON_ModelComponent::Type::RenderContent);
    if (sources.size() != 3) return __LINE__;
    std::vector<Bytes> before;
    std::vector<std::string> xml_before;
    for (const auto* source : sources) {
        before.push_back(component_archive(table, *source));
        xml_before.push_back(text_of(dynamic_cast<const ON_RenderContent*>(source)->XML(true)));
    }
    const auto doc = document_state(file);
    const auto live_records = records(live, doc.get());
    auto mirror = build_model(live, *doc);
    if (!compare(live, *doc, *mirror).empty()) return __LINE__;
    const auto targets = components(*mirror, ON_ModelComponent::Type::RenderContent);
    if (targets.size() != 3 || mirror->ActiveComponentCount(ON_ModelComponent::Type::RenderContent) != 3) return __LINE__;
    const auto* red = ON_RenderMaterial::Cast(targets[0]);       // our runtime's classes
    const auto* sky = ON_RenderEnvironment::Cast(targets[1]);
    const auto* added = ON_RenderTexture::Cast(targets[2]);
    if (!red || !sky || !added) return __LINE__;
    for (size_t i = 0; i < 3; ++i) {
        if (targets[i]->Id() != sources[i]->Id() || targets[i]->Index() != static_cast<int>(i)
            || sources[i]->Index() != static_cast<int>(i)) return __LINE__;
        if (component_archive(table, *targets[i]) != before[i]) return __LINE__;
        if (text_of(ON_RenderContent::Cast(targets[i])->XML(true)) != xml_before[i]) return __LINE__;
    }
    if (ON_UuidIsNil(red->Id()) || ON_UuidIsNil(sky->Id()) || ON_UuidIsNil(added->Id())) return __LINE__;
    // MEASURED: the added texture holds an id and a set, empty name (rhino3dm's binding
    // reports neither: it reads the never-written XML instance id and name).
    if (text_of(red->Name()) != "Public red" || text_of(sky->Name()) != "Public sky") return __LINE__;
    if (!added->NameIsSet() || !text_of(added->Name()).empty()) return __LINE__;
    // The exact text, attribute order included (MEASURED from the live document).
    if (xml_before[1] != "<environment plug-in-id=\"16592D58-4A2F-401D-BF5E-3B87741C1B1B\" render-engine-id=\""
                         "99999999-9999-9999-9999-999999999999\" instance-name=\"Public sky\" instance-id=\"" +
                         upper_id(sky->Id()) + "\"/>\r\n") return __LINE__;
    if (xml_before[0].find("<parameter name=\"bitmap-texture-double-amount\" type=\"double\">0.333333333333333</parameter>")
        == std::string::npos) return __LINE__;
    if (text_of(red->GetParameter(L"diffuse").AsString()) != "0.25,0.5,0.75,1") return __LINE__;
    if (red->GetParameter(L"bitmap-texture-double-amount").AsDouble() != 0.333333333333333) return __LINE__;
    if (red->ChildSlotAmount(L"bitmap-texture") != 0.333333333333333 * 100.0) return __LINE__;
    // MEASURED boundary: openNURBS persists numbers as %.15g text (ConvertDoubleToString).
    // The never-saved texture holds 1/3 in memory at full precision; the mirror holds it at
    // the precision every writer saves, as rhino3dm's own save and re-read hold it
    // (test_render_content_is_carried_exactly).
    const auto* live_added = dynamic_cast<const ON_RenderTexture*>(sources[2]);
    if (live_added->ChildSlotAmount(L"bump") != 100.0 / 3.0) return __LINE__;
    if (added->ChildSlotAmount(L"bump") != 0.333333333333333 * 100.0) return __LINE__;
    const auto* child = red->FindChild(L"bitmap-texture");
    if (!ON_RenderTexture::Cast(child) || text_of(child->Name()) != "Public texture") return __LINE__;
    if (text_of(child->ChildSlotName()) != "bitmap-texture") return __LINE__;
    if (text_of(child->GetParameter(L"filename").AsString()) != "C:/public/tex.png") return __LINE__;
    if (text_of(added->GetParameter(L"filename").AsString()) != "C:/public/added.png") return __LINE__;
    // the source is unchanged by the transfer
    for (size_t i = 0; i < 3; ++i) {
        if (component_archive(table, *sources[i]) != before[i]) return __LINE__;
        if (text_of(dynamic_cast<const ON_RenderContent*>(sources[i])->XML(true)) != xml_before[i]) return __LINE__;
    }
    if (records(live, doc.get()) != live_records) return __LINE__;
    if (!uncarried_of(live).empty()) return __LINE__;
    return 0;
    } catch (const std::exception& e) { std::fprintf(stderr, "render content transfer: %s\n", e.what()); return -1; }
      catch (...) { return -2; }
}

// Same runtime: component identity that differs from the XML (content and child) is kept,
// and what cannot be carried refuses by name.
extern "C" __attribute__((visibility("default"))) int nwm_test_render_content_same_runtime() {
    try {
    ON::Begin();
    const auto& table = kComponentTables[11];
    ONX_Model live;
    auto material = std::make_unique<ON_RenderMaterial>();
    if (!material->SetXML(L"<material instance-name=\"Stale name\" instance-id=\"60000000-0000-0000-0000-000000000009\">"
                          L"<texture instance-name=\"Stale child\" child-slot-name=\"bitmap-texture\"/></material>"))
        return __LINE__;
    if (!material->SetId(ON_UuidFromString("60000000-0000-0000-0000-000000000001"))) return __LINE__;
    if (!material->SetName(L"Component name")) return __LINE__;
    auto* child = material->FindChild(L"bitmap-texture");
    if (!child || !child->SetName(L"Renamed child")) return __LINE__;
    if (!child->SetId(ON_UuidFromString("60000000-0000-0000-0000-000000000002"))) return __LINE__;
    material->SetIndex(0);
    if (live.AddModelComponentForExperts(material.get(), true, false, false).IsEmpty()) return __LINE__;
    material.release();
    const auto source = components(live, ON_ModelComponent::Type::RenderContent).at(0);
    const auto archive = component_archive(table, *source);
    auto mirror = build_model(live, live);
    const auto* copy = ON_RenderMaterial::Cast(components(*mirror, ON_ModelComponent::Type::RenderContent).at(0));
    if (!copy || component_archive(table, *copy) != archive) return __LINE__;
    if (copy->Id() != ON_UuidFromString("60000000-0000-0000-0000-000000000001")) return __LINE__;
    if (text_of(copy->Name()) != "Component name") return __LINE__;
    const auto* copied_child = copy->FindChild(L"bitmap-texture");
    if (!copied_child || text_of(copied_child->Name()) != "Renamed child") return __LINE__;
    if (copied_child->Id() != ON_UuidFromString("60000000-0000-0000-0000-000000000002")) return __LINE__;
    if (text_of(copy->XML(true)).find("instance-name=\"Stale child\"") == std::string::npos) return __LINE__;
    // The record holds child identity: a differently named child is a different record.
    ON_RenderMaterial other;
    other = *ON_RenderMaterial::Cast(source);
    if (!other.SetId(source->Id()) || !other.SetName(L"Component name")) return __LINE__;
    if (component_archive(table, other) == archive) return __LINE__;   // child identity came from XML
    const auto refusal = [](ON_RenderContent* rc) -> std::string {
        ONX_Model model;
        rc->SetIndex(0);
        if (model.AddModelComponentForExperts(rc, true, false, false).IsEmpty()) return "not added";
        try { auto m = build_model(model, model); } catch (const std::runtime_error& e) { return e.what(); }
        return "carried";
    };
    struct OtherKind : ON_RenderContent {
        OtherKind() : ON_RenderContent(L"material") {}
        ON_RenderContent* NewRenderContent() const override { return new OtherKind; }
    };
    if (refusal(new OtherKind) != "unsupported render content kind") return __LINE__;
    auto* noted = new ON_RenderTexture;
    noted->SetUserString(L"Public key", L"not written by any writer");
    if (refusal(noted) != "render content userdata is not mirrored") return __LINE__;
    // Userdata on a CHILD content. MEASURED: no writer persists userdata on a content or a
    // child (only the XML is written), so a save and read loses both; refused by name.
    // depth 1: the child holds userdata; depth 2: only the child's own child (a grandchild).
    const auto parent = [](int depth) -> ON_RenderMaterial* {
        auto* material = new ON_RenderMaterial;
        if (!material->SetXML(L"<material instance-name=\"Noted\"><texture instance-name=\"Noted child\" "
                              L"child-slot-name=\"bitmap-texture\"><texture instance-name=\"Noted grandchild\" "
                              L"child-slot-name=\"inner-texture\"/></texture></material>")) return nullptr;
        auto* child = material->FindChild(L"bitmap-texture");
        auto* grandchild = child ? child->FindChild(L"inner-texture") : nullptr;
        if (!grandchild || !(depth == 1 ? child : grandchild)->SetUserString(L"Public key", L"not written by any writer"))
            return nullptr;
        if (!material->SetUserString(L"Public key", L"not written by any writer")) return nullptr;
        return material;
    };
    {
        ONX_Model model;
        auto* material = parent(1);
        if (!material || !material->SetId(ON_UuidFromString("60000000-0000-0000-0000-000000000003"))) return __LINE__;
        material->SetIndex(0);
        if (model.AddModelComponentForExperts(material, true, false, false).IsEmpty()) return __LINE__;
        const auto back = saved_and_read(model);
        if (!back) return __LINE__;
        const auto contents = components(*back, ON_ModelComponent::Type::RenderContent);
        if (contents.size() != 1) return __LINE__;
        const auto* read = ON_RenderMaterial::Cast(contents[0]);
        const auto* read_child = read ? read->FindChild(L"bitmap-texture") : nullptr;
        if (!read_child || read->FirstUserData() || read_child->FirstUserData()) return __LINE__;
    }
    for (const int depth : {1, 2}) {
        auto* child_noted = parent(depth);
        if (!child_noted) return __LINE__;
        child_noted->PurgeUserData();              // the parent holds none: only a descendant does
        if (refusal(child_noted) != "render content userdata is not mirrored") return __LINE__;
    }
    return 0;
    } catch (const std::exception& e) { std::fprintf(stderr, "render content same runtime: %s\n", e.what()); return -1; }
      catch (...) { return -2; }
}

// A native write of a mirror that does not carry a table refuses by name and leaves no file.
// No live document holds such a table any more (every inventory table is carried, and
// render lights refuse at build), so the refusal is driven through the module's own entry.
extern "C" __attribute__((visibility("default"))) int nwm_test_uncarried_write_refusal(const char* path) {
    ON::Begin();
    auto m = std::make_unique<Mirror>();
    m->model = std::make_unique<ONX_Model>();
    m->uncarried = {"FutureTable", "RenderLight"};
    PyObject* capsule = PyCapsule_New(m.get(), capsule_name, capsule_release);
    if (!capsule) return __LINE__;
    m.release();
    PyObject* args = Py_BuildValue("(Os)", capsule, path);
    Py_DECREF(capsule);
    if (!args) return __LINE__;
    PyObject* result = write(nullptr, args);
    // Fetch first: releasing the capsule (args holds the last reference) clears the error.
    PyObject* raised = PyErr_GetRaisedException();
    Py_DECREF(args);
    if (result) { Py_DECREF(result); Py_XDECREF(raised); return __LINE__; }
    if (!raised || !PyErr_GivenExceptionMatches(raised, PyExc_RuntimeError)) { Py_XDECREF(raised); return __LINE__; }
    PyObject* text = PyObject_Str(raised);
    const std::string message = text ? PyUnicode_AsUTF8(text) : "";
    Py_XDECREF(text); Py_DECREF(raised);
    if (message != "native write refused: the mirror does not carry FutureTable, RenderLight") return __LINE__;
    if (FILE* f = std::fopen(path, "rb")) { std::fclose(f); return __LINE__; }
    return 0;
}

// ------------------------------------------------- unknown plug-in userdata on a block definition
// A version-70 file whose block definition "Public block" holds a user string and, after it,
// plug-in userdata no runtime knows (probe_goo: version 70, 12-byte payload).
extern "C" __attribute__((visibility("default"))) int nwm_test_idef_goo_write(const char* path) {
    ON::Begin();
    ONX_Model model;
    auto idef = std::make_unique<ON_InstanceDefinition>();
    idef->SetId(ON_UuidFromString("70000000-0000-0000-0000-000000000001"));
    idef->SetName(L"Public block");
    if (!idef->SetUserString(L"Public block key", L"kept in order")) return __LINE__;
    if (!idef->AttachUserData(probe_goo())) return __LINE__;
    if (model.AddManagedModelComponent(idef.get(), false).IsEmpty()) return __LINE__;
    idef.release();
    return model.Write(path, 70) ? 0 : __LINE__;
}

const unsigned char goo_payload[] = {'N','W','M','1',0,0,0,0,0,0,0x0a,0x40};

// Exactly one goo item on `owner`, with probe_goo's identity and payload: its m_3dm_version.
int goo_version(const ON_Object& owner) {
    int version = -1, count = 0;
    for (const auto* u = owner.FirstUserData(); u; u = u->Next()) {
        const auto* goo = dynamic_cast<const ON_UnknownUserData*>(u);
        if (!goo) continue;
        ++count;
        if (goo->m_unknownclass_uuid != ON_UuidFromString("40000000-0000-0000-0000-0000000000a0")
            || goo->m_userdata_uuid != ON_UuidFromString("40000000-0000-0000-0000-0000000000a2")
            || goo->m_application_uuid != ON_UuidFromString("40000000-0000-0000-0000-0000000000a1")
            || goo->m_sizeof_buffer != static_cast<int>(sizeof goo_payload)
            || std::memcmp(goo->m_buffer, goo_payload, sizeof goo_payload) != 0) return -100;
        version = goo->m_3dm_version;
    }
    return count == 1 ? version : -count;
}

// Userdata order on an object: 'S' user strings, 'G' goo, '?' other.
std::string userdata_order(const ON_Object& owner) {
    std::string out;
    for (const auto* u = owner.FirstUserData(); u; u = u->Next())
        out += dynamic_cast<const ON_UnknownUserData*>(u) ? 'G' : dynamic_cast<const ON_UserStringList*>(u) ? 'S' : '?';
    return out;
}

// The live document is a rhino3dm File3dm (the OTHER runtime) read from that file; the
// mirror's native save goes to `native`.
extern "C" __attribute__((visibility("default"))) int nwm_test_idef_goo_transfer(PyObject* file, const char* native) {
    try {
    const auto& live = live_model(file);
    const auto& table = kComponentTables[5];
    if (std::strcmp(table.name, "InstanceDefinition") != 0) return __LINE__;
    const auto sources = components(live, ON_ModelComponent::Type::InstanceDefinition);
    if (sources.size() != 1) return __LINE__;
    const auto* source = dynamic_cast<const ON_InstanceDefinition*>(sources[0]);
    // The fixture reaches the state under test: foreign goo recorded as version 70.
    if (!source || goo_version(*source) != 70 || userdata_order(*source) != "SG") return __LINE__;
    const auto before = component_archive(table, *source);
    const auto doc = document_state(file);
    const auto live_records = records(live, doc.get());
    auto mirror = build_model(live, *doc);
    if (!compare(live, *doc, *mirror).empty()) return __LINE__;
    const auto targets = components(*mirror, ON_ModelComponent::Type::InstanceDefinition);
    if (targets.size() != 1) return __LINE__;
    const auto* target = ON_InstanceDefinition::Cast(targets[0]);   // our runtime's class
    if (!target || target->Id() != ON_UuidFromString("70000000-0000-0000-0000-000000000001")) return __LINE__;
    if (target->Index() != 0 || text_of(target->Name()) != "Public block") return __LINE__;
    ON_wString kept;
    if (!target->GetUserString(L"Public block key", kept) || text_of(kept) != "kept in order") return __LINE__;
    if (goo_version(*target) != 70 || userdata_order(*target) != "SG") return __LINE__;
    if (!ON_UnknownUserData::Cast(target->FirstUserData()->Next())) return __LINE__;   // our runtime's goo
    if (component_archive(table, *target) != before) return __LINE__;
    // the source is unchanged by the transfer
    if (component_archive(table, *source) != before || goo_version(*source) != 70) return __LINE__;
    if (records(live, doc.get()) != live_records) return __LINE__;
    if (!uncarried_of(live).empty()) return __LINE__;
    ON_wString log_text;
    ON_TextLog log(log_text);
    if (!mirror->Write(native, 8, &log)) return __LINE__;
    return 0;
    } catch (const std::exception& e) { std::fprintf(stderr, "idef goo transfer: %s\n", e.what()); return -1; }
      catch (...) { return -2; }
}

// Our runtime reads the mirror's native save and rhino3dm's own save of the live document:
// the same block definition, userdata order and goo provenance, record for record.
extern "C" __attribute__((visibility("default"))) int nwm_test_idef_goo_files(const char* native, const char* encoded) {
    try {
    ONX_Model a, b;
    if (!a.Read(native) || !b.Read(encoded)) return __LINE__;
    for (const ONX_Model* model : {&a, &b}) {
        const auto idefs = components(*model, ON_ModelComponent::Type::InstanceDefinition);
        if (idefs.size() != 1) return __LINE__;
        const auto* idef = ON_InstanceDefinition::Cast(idefs[0]);
        // MEASURED: a read reverses the userdata order and stamps goo with the reading
        // archive's version, identically for both saves.
        if (!idef || goo_version(*idef) != 80 || userdata_order(*idef) != "GS") return __LINE__;
    }
    if (records(a) != records(b)) return __LINE__;
    // Both version-80 saves keep the goo's provenance in its userdata header
    // (WriteObjectUserData: class id, item id, copy count, xform, application id, goo flag,
    // then file_format_ver): exactly one goo header in each file, recording version 70.
    for (const char* path : {native, encoded}) {
        Bytes bytes;
        if (FILE* f = std::fopen(path, "rb")) {
            unsigned char chunk[65536];
            for (size_t n; (n = std::fread(chunk, 1, sizeof chunk, f)) > 0;) bytes.insert(bytes.end(), chunk, chunk + n);
            std::fclose(f);
        }
        const ON_UUID cls = ON_UuidFromString("40000000-0000-0000-0000-0000000000a0");
        std::vector<int> versions;
        for (size_t at = 0; at + 16 + 185 <= bytes.size(); ++at) {
            if (std::memcmp(bytes.data() + at, &cls, 16) != 0) continue;
            int32_t version = 0;
            std::memcpy(&version, bytes.data() + at + 16 + 16 + 4 + 128 + 16 + 1, 4);
            versions.push_back(version);
        }
        if (versions != std::vector<int>{70}) return __LINE__;
    }
    return 0;
    } catch (const std::exception& e) { std::fprintf(stderr, "idef goo files: %s\n", e.what()); return -1; }
      catch (...) { return -2; }
}

// ------------------------------- unknown plug-in userdata on every other goo-bearing slot
// Slots: 0 object geometry (top level), 1 object attributes, 2 layer, 3 dimension style,
// 4 annotation without overrides (top level), 5 annotation with overrides (top level),
// 6 inside an annotation's override dimension style (nested; written by the annotation's own
// runtime through Internal_Write3dmDimStyleOverrides -> WriteObject).
constexpr int goo_slots = 7;
ON_UUID slot_id(int n) {
    char text[37] = {};
    std::snprintf(text, sizeof text, "71000000-0000-0000-0000-%012x", static_cast<unsigned>(n));
    return ON_UuidFromString(text);
}

// A version-70 file holding goo (probe_goo) on `slot`, or on every slot when slot < 0. The
// curve, its attributes and the layer hold a user string first, then the goo.
extern "C" __attribute__((visibility("default"))) int nwm_test_slot_goo_write(const char* path, int slot) {
    ON::Begin();
    const auto has = [slot](int s) { return slot < 0 || slot == s; };
    ONX_Model model;
    auto layer = std::make_unique<ON_Layer>();
    if (!layer->SetId(slot_id(1)) || !layer->SetName(L"Goo layer")) return __LINE__;
    if (!layer->SetUserString(L"Goo layer key", L"kept in order")) return __LINE__;
    if (has(2) && !layer->AttachUserData(probe_goo())) return __LINE__;
    if (model.AddManagedModelComponent(layer.get(), false).IsEmpty()) return __LINE__;
    layer.release();
    auto style = std::make_unique<ON_DimStyle>(ON_DimStyle::Default);
    if (!style->ClearIndex() || !style->SetId(slot_id(2)) || !style->SetName(L"Goo style")) return __LINE__;
    style->SetTextHeight(2.5);
    // Annotations are made before the style holds goo, so no override copy inherits it.
    auto plain = std::make_unique<ON_Text>(), overridden = std::make_unique<ON_Text>(), nested = std::make_unique<ON_Text>();
    if (!plain->Create(L"Goo plain text", style.get(), ON_Plane::World_xy)) return __LINE__;
    if (!overridden->Create(L"Goo overridden text", style.get(), ON_Plane::World_xy)) return __LINE__;
    overridden->SetTextHeight(style.get(), 3.75);
    if (!overridden->HasDimensionStyleOverrides()) return __LINE__;
    if (!nested->Create(L"Goo nested text", style.get(), ON_Plane::World_xy)) return __LINE__;
    nested->SetTextHeight(style.get(), 4.5);
    if (!nested->HasDimensionStyleOverrides() || !override_style(*nested)) return __LINE__;
    if (!override_style(*nested)->SetUserString(L"Goo override key", L"kept in order")) return __LINE__;
    if (!override_style(*nested)->AttachUserData(probe_goo())) return __LINE__;
    if (has(3) && !style->AttachUserData(probe_goo())) return __LINE__;
    if (model.AddManagedModelComponent(style.get(), false).IsEmpty()) return __LINE__;
    style.release();
    auto* curve = new ON_LineCurve(ON_3dPoint(0, 0, 0), ON_3dPoint(1, 2, 3));
    if (!curve->SetUserString(L"Goo curve key", L"kept in order")) return __LINE__;
    if (has(0) && !curve->AttachUserData(probe_goo())) return __LINE__;
    auto* attributes = new ON_3dmObjectAttributes();
    attributes->m_uuid = slot_id(10);
    attributes->m_name = L"Goo curve";
    attributes->m_layer_index = 0;
    if (!attributes->SetUserString(L"Goo attributes key", L"kept in order")) return __LINE__;
    if (has(1) && !attributes->AttachUserData(probe_goo())) return __LINE__;
    if (model.AddManagedModelGeometryComponent(curve, attributes).IsEmpty()) return __LINE__;
    const std::pair<std::unique_ptr<ON_Text>*, int> texts[] = {{&plain, 4}, {&overridden, 5}, {&nested, 6}};
    for (const auto& [text, at] : texts) {
        if (at == 6 && !has(6)) continue;
        if (at != 6 && has(at) && !(*text)->AttachUserData(probe_goo())) return __LINE__;
        auto* text_attributes = new ON_3dmObjectAttributes();
        text_attributes->m_uuid = slot_id(10 + at);
        text_attributes->m_layer_index = 0;
        if (model.AddManagedModelGeometryComponent(text->release(), text_attributes).IsEmpty()) return __LINE__;
    }
    return model.Write(path, 70) ? 0 : __LINE__;
}

// The owners of every slot in a model (nullptr where the model has none), by identity.
std::vector<const ON_Object*> slot_owners(const ONX_Model& model) {
    std::vector<const ON_Object*> out(goo_slots, nullptr);
    for (const auto* layer : layers(model)) if (layer->Id() == slot_id(1)) out[2] = layer;
    for (const auto* style : dimstyles(model)) if (style->Id() == slot_id(2)) out[3] = style;
    for (const auto& row : rows(model)) {
        const ON_UUID id = row.attributes->m_uuid;
        if (id == slot_id(10)) { out[0] = row.geometry; out[1] = row.attributes; }
        if (id == slot_id(14)) out[4] = row.geometry;
        if (id == slot_id(15)) out[5] = row.geometry;
        if (id == slot_id(16)) {
            const auto* text = dynamic_cast<const ON_Annotation*>(row.geometry);
            out[6] = text ? override_style(*text) : nullptr;
        }
    }
    return out;
}

// The live document is a rhino3dm File3dm (the OTHER runtime) read from that file; the
// mirror's native save goes to `native`. Every carried slot keeps its goo exactly: our
// runtime's ON_UnknownUserData, the source's identity, payload, version 70 and order.
extern "C" __attribute__((visibility("default"))) int nwm_test_slot_goo_transfer(PyObject* file, const char* native, int slot) {
    try {
    const auto& live = live_model(file);
    const auto has = [slot](int s) { return slot < 0 || slot == s; };
    const auto sources = slot_owners(live);
    // The fixture reaches the state under test: foreign goo recorded as version 70 exactly
    // where requested, and on no other slot.
    for (int s = 0; s < goo_slots; ++s) {
        if (s == 6 && !has(6)) { if (sources[6]) return __LINE__; continue; }
        if (!sources[s]) return __LINE__;
        if (has(s) && goo_version(*sources[s]) != 70) return __LINE__;
        if (!has(s) && goo_version(*sources[s]) != 0) return __LINE__;
    }
    for (int s : {0, 1, 2}) if (userdata_order(*sources[s]) != (has(s) ? "SG" : "S")) return __LINE__;
    if (has(6) && userdata_order(*sources[6]) != "SG") return __LINE__;
    const auto doc = document_state(file);
    const auto live_records = records(live, doc.get());
    std::unique_ptr<ONX_Model> mirror;
    try { mirror = build_model(live, *doc); }
    catch (const std::exception& e) { std::fprintf(stderr, "slot goo build refused: %s\n", e.what()); return __LINE__; }
    const std::string report = compare(live, *doc, *mirror);
    if (!report.empty()) { std::fprintf(stderr, "slot goo compare: %s\n", report.c_str()); return __LINE__; }
    const auto targets = slot_owners(*mirror);
    for (int s = 0; s < goo_slots; ++s) {
        if (!has(s)) continue;
        if (!targets[s] || goo_version(*targets[s]) != 70) return __LINE__;
        const ON_UserData* goo = nullptr;
        for (auto* u = targets[s]->FirstUserData(); u; u = u->Next()) if (dynamic_cast<const ON_UnknownUserData*>(u)) goo = u;
        if (!ON_UnknownUserData::Cast(goo)) return __LINE__;   // our runtime's goo, written by our writer
    }
    for (int s : {0, 1, 2}) if (userdata_order(*targets[s]) != (has(s) ? "SG" : "S")) return __LINE__;
    if (has(6) && userdata_order(*targets[6]) != "SG") return __LINE__;
    ON_wString kept;
    if (!targets[0]->GetUserString(L"Goo curve key", kept) || text_of(kept) != "kept in order") return __LINE__;
    if (!targets[1]->GetUserString(L"Goo attributes key", kept) || text_of(kept) != "kept in order") return __LINE__;
    if (!targets[2]->GetUserString(L"Goo layer key", kept) || text_of(kept) != "kept in order") return __LINE__;
    if (has(6) && (!targets[6]->GetUserString(L"Goo override key", kept) || text_of(kept) != "kept in order")) return __LINE__;
    // the source is unchanged by the transfer
    if (records(live, doc.get()) != live_records) return __LINE__;
    for (int s = 0; s < goo_slots; ++s) if (has(s) && goo_version(*slot_owners(live)[s]) != 70) return __LINE__;
    if (!uncarried_of(live).empty()) return __LINE__;
    ON_wString log_text;
    ON_TextLog log(log_text);
    if (!mirror->Write(native, 8, &log)) return __LINE__;
    return 0;
    } catch (const std::exception& e) { std::fprintf(stderr, "slot goo transfer: %s\n", e.what()); return -1; }
      catch (...) { return -2; }
}

// The goo headers a .3dm file holds for probe_goo's class: the file_format_ver each records
// (WriteObjectUserData: class id, item id, copy count, xform, application id, goo flag, then
// file_format_ver).
std::vector<int> goo_header_versions(const char* path) {
    Bytes bytes;
    if (FILE* f = std::fopen(path, "rb")) {
        unsigned char chunk[65536];
        for (size_t n; (n = std::fread(chunk, 1, sizeof chunk, f)) > 0;) bytes.insert(bytes.end(), chunk, chunk + n);
        std::fclose(f);
    }
    const ON_UUID cls = ON_UuidFromString("40000000-0000-0000-0000-0000000000a0");
    std::vector<int> versions;
    for (size_t at = 0; at + 16 + 185 <= bytes.size(); ++at) {
        if (std::memcmp(bytes.data() + at, &cls, 16) != 0) continue;
        int32_t version = 0;
        std::memcpy(&version, bytes.data() + at + 16 + 16 + 4 + 128 + 16 + 1, 4);
        versions.push_back(version);
    }
    return versions;
}

// Our runtime reads the mirror's native save and rhino3dm's own save of the live document:
// record for record equal, and each file holds one goo header per goo-bearing slot (the
// nested override style's goo included), every one recording version 70.
extern "C" __attribute__((visibility("default"))) int nwm_test_slot_goo_files(const char* native, const char* encoded, int slot) {
    try {
    ONX_Model a, b;
    if (!a.Read(native) || !b.Read(encoded)) return __LINE__;
    const auto has = [slot](int s) { return slot < 0 || slot == s; };
    for (const ONX_Model* model : {&a, &b}) {
        const auto owners = slot_owners(*model);
        // MEASURED: a read stamps goo with the reading archive's version, alike for both saves.
        for (int s = 0; s < goo_slots; ++s) if (has(s) && (!owners[s] || goo_version(*owners[s]) != 80)) return __LINE__;
    }
    if (records(a) != records(b)) return __LINE__;
    const std::vector<int> expected(slot < 0 ? goo_slots : 1, 70);
    if (goo_header_versions(native) != expected || goo_header_versions(encoded) != expected) return __LINE__;
    return 0;
    } catch (const std::exception& e) { std::fprintf(stderr, "slot goo files: %s\n", e.what()); return -1; }
      catch (...) { return -2; }
}

// --------------------------- unknown plug-in userdata NESTED in every container openNURBS archives
// Each container is an ON_Object its holder's Write archives through WriteObject (so with its
// own userdata), here holding a user string, then goo (probe_goo, version 70):
//   0 extrusion profile, 1 extrusion cached render mesh, 2 Brep face render mesh,
//   3 hatch loop curve, 4 curve-on-surface 2d curve and surface, 5 material texture,
//   6 texture mapping custom primitive, 7 render settings, 8 named and current view viewports;
//   9 history record geometry value: NOT reachable (ON_GeometryValue is defined only in
//     opennurbs_object_history.cpp), so it must REFUSE, never cross with its version changed.
constexpr int nested_containers = 10;
ON_UUID nested_id(int n) {
    char text[37] = {};
    std::snprintf(text, sizeof text, "72000000-0000-0000-0000-%012x", static_cast<unsigned>(n));
    return ON_UuidFromString(text);
}

ON_Mesh* nested_mesh() {
    auto* mesh = new ON_Mesh(1, 3, false, false);
    mesh->SetVertex(0, ON_3dPoint(0, 0, 0));
    mesh->SetVertex(1, ON_3dPoint(1, 0, 0));
    mesh->SetVertex(2, ON_3dPoint(0, 1, 0));
    mesh->SetTriangle(0, 0, 1, 2);
    return mesh;
}

bool hold_goo(ON_Object& owner) {
    return owner.SetUserString(L"Nested key", L"kept in order") && owner.AttachUserData(probe_goo());
}

// A version-70 file holding goo in `container`, or in every reachable container when container < 0.
extern "C" __attribute__((visibility("default"))) int nwm_test_nested_goo_write(const char* path, int container) {
    ON::Begin();
    const auto has = [container](int c) { return (container < 0 && c < nested_containers - 1) || container == c; };
    ONX_Model model;
    auto layer = std::make_unique<ON_Layer>();
    if (!layer->SetId(nested_id(1)) || !layer->SetName(L"Nested layer")) return __LINE__;
    if (model.AddManagedModelComponent(layer.get(), false).IsEmpty()) return __LINE__;
    layer.release();
    const auto add = [&model](ON_Geometry* geometry, int id) {
        auto* attributes = new ON_3dmObjectAttributes();
        attributes->m_uuid = nested_id(id);
        attributes->m_layer_index = 0;
        return !model.AddManagedModelGeometryComponent(geometry, attributes).IsEmpty();
    };
    const ON_Cylinder cylinder(ON_Circle(ON_Plane::World_xy, 2.0), 5.0);
    if (has(0) || has(1)) {
        auto* extrusion = ON_Extrusion::Cylinder(cylinder, true, true);
        if (!extrusion || !extrusion->m_profile) return __LINE__;
        if (has(0) && !hold_goo(*extrusion->m_profile)) return __LINE__;
        if (has(1)) {
            auto* mesh = nested_mesh();
            if (!hold_goo(*mesh) || !extrusion->SetMesh(ON::render_mesh, mesh)) return __LINE__;
        }
        if (!add(extrusion, 10)) return __LINE__;
    }
    if (has(2)) {
        const ON_3dPoint corners[] = {ON_3dPoint(0,0,0),ON_3dPoint(1,0,0),ON_3dPoint(1,2,0),ON_3dPoint(0,2,0),
            ON_3dPoint(0,0,3),ON_3dPoint(1,0,3),ON_3dPoint(1,2,3),ON_3dPoint(0,2,3)};
        auto* brep = ON_BrepBox(corners);
        if (!brep) return __LINE__;
        auto* mesh = nested_mesh();
        if (!hold_goo(*mesh) || !brep->m_F[0].SetMesh(ON::render_mesh, mesh)) return __LINE__;
        if (!add(brep, 12)) return __LINE__;
    }
    if (has(3)) {
        ON_Polyline square;
        for (const auto& p : {ON_3dPoint(0,0,0), ON_3dPoint(4,0,0), ON_3dPoint(4,4,0), ON_3dPoint(0,4,0), ON_3dPoint(0,0,0)})
            square.Append(p);
        auto* boundary = new ON_PolylineCurve(square);
        if (!hold_goo(*boundary)) return __LINE__;
        auto* hatch = new ON_Hatch();
        hatch->SetPlane(ON_Plane::World_xy);
        hatch->AddLoop(new ON_HatchLoop(boundary, ON_HatchLoop::ltOuter));
        hatch->SetPatternIndex(0);
        if (!add(hatch, 13)) return __LINE__;
    }
    if (has(4)) {
        auto* surface = new ON_PlaneSurface(ON_Plane::World_xy);
        surface->SetDomain(0, 0.0, 4.0);
        surface->SetDomain(1, 0.0, 4.0);
        surface->SetExtents(0, ON_Interval(0.0, 4.0));
        surface->SetExtents(1, ON_Interval(0.0, 4.0));
        auto* uv = new ON_LineCurve(ON_2dPoint(0.5, 0.5), ON_2dPoint(3.5, 2.5));
        if (!hold_goo(*uv) || !hold_goo(*surface)) return __LINE__;
        auto* curve = new ON_CurveOnSurface(uv, nullptr, surface);
        if (!add(curve, 14)) return __LINE__;
    }
    if (has(5)) {
        auto material = std::make_unique<ON_Material>();
        if (!material->SetId(nested_id(2)) || !material->SetName(L"Nested material")) return __LINE__;
        ON_Texture texture;
        texture.m_image_file_reference.SetFullPath(L"/public/nested.png", false);
        if (material->AddTexture(texture) < 0 || material->m_textures.Count() != 1) return __LINE__;
        if (!hold_goo(material->m_textures[0])) return __LINE__;
        if (model.AddManagedModelComponent(material.get(), false).IsEmpty()) return __LINE__;
        material.release();
    }
    if (has(6)) {
        auto mapping = std::make_unique<ON_TextureMapping>();
        if (!mapping->SetId(nested_id(3)) || !mapping->SetName(L"Nested mapping")) return __LINE__;
        mapping->m_type = ON_TextureMapping::TYPE::mesh_mapping_primitive;
        auto* primitive = nested_mesh();
        if (!hold_goo(*primitive)) return __LINE__;
        mapping->SetCustomMappingPrimitive(primitive);
        if (model.AddManagedModelComponent(mapping.get(), false).IsEmpty()) return __LINE__;
        mapping.release();
    }
    if (has(7) && !hold_goo(model.m_settings.m_RenderSettings)) return __LINE__;
    if (has(8)) {
        ON_3dmView& named = model.m_settings.m_named_views.AppendNew();
        named.m_name = L"Nested named view";
        ON_3dmView& current = model.m_settings.m_views.AppendNew();
        current.m_name = L"Nested view";
        if (!hold_goo(named.m_vp) || !hold_goo(current.m_vp)) return __LINE__;
    }
    if (has(9)) {
        auto* line = new ON_LineCurve(ON_3dPoint(0, 0, 0), ON_3dPoint(0, 0, 7));
        if (!add(line, 19)) return __LINE__;
        auto history = std::make_unique<ON_HistoryRecord>();
        if (!history->SetId(nested_id(4))) return __LINE__;
        history->m_antecedents.AddUuid(nested_id(19));
        auto* value = new ON_LineCurve(ON_3dPoint(0, 0, 0), ON_3dPoint(0, 0, 7));
        if (!hold_goo(*value) || !history->SetGeometryValue(1, value)) return __LINE__;
        if (model.AddManagedModelComponent(history.get(), false).IsEmpty()) return __LINE__;
        history.release();
    }
    return model.Write(path, 70) ? 0 : __LINE__;
}

// The nested owners of `container` in a model, by identity (none where the model has none).
std::vector<const ON_Object*> nested_owners(const ONX_Model& model, int container) {
    std::vector<const ON_Object*> out;
    const auto geometry = [&model](int id) -> const ON_Geometry* {
        for (const auto& row : rows(model)) if (row.attributes->m_uuid == nested_id(id)) return row.geometry;
        return nullptr;
    };
    const auto component = [&model](ON_ModelComponent::Type type, int id) -> const ON_ModelComponent* {
        for (const auto* c : components(model, type)) if (c->Id() == nested_id(id)) return c;
        return nullptr;
    };
    switch (container) {
        case 0: if (const auto* e = dynamic_cast<const ON_Extrusion*>(geometry(10))) out.push_back(e->m_profile); break;
        case 1: if (const auto* e = dynamic_cast<const ON_Extrusion*>(geometry(10)))
                    out.push_back(e->m_mesh_cache.Mesh(ON_MeshCache::RenderMeshId)); break;
        case 2: if (const auto* b = dynamic_cast<const ON_Brep*>(geometry(12)); b && b->m_F.Count() > 0)
                    out.push_back(b->m_F[0].Mesh(ON::render_mesh)); break;
        case 3: if (const auto* h = dynamic_cast<const ON_Hatch*>(geometry(13)); h && h->LoopCount() == 1)
                    out.push_back(h->Loop(0)->Curve()); break;
        case 4: if (const auto* c = dynamic_cast<const ON_CurveOnSurface*>(geometry(14))) { out.push_back(c->m_c2); out.push_back(c->m_s); } break;
        case 5: if (const auto* m = dynamic_cast<const ON_Material*>(component(ON_ModelComponent::Type::RenderMaterial, 2));
                    m && m->m_textures.Count() == 1) out.push_back(&m->m_textures[0]); break;
        case 6: if (const auto* t = dynamic_cast<const ON_TextureMapping*>(component(ON_ModelComponent::Type::TextureMapping, 3)))
                    out.push_back(t->CustomMappingPrimitive()); break;
        case 7: out.push_back(&model.m_settings.m_RenderSettings); break;
        case 8: if (model.m_settings.m_named_views.Count() == 1 && model.m_settings.m_views.Count() == 1) {
                    out.push_back(&model.m_settings.m_named_views[0].m_vp); out.push_back(&model.m_settings.m_views[0].m_vp); } break;
        default: break;
    }
    return out;
}

// The live document is a rhino3dm File3dm (the OTHER runtime) read from that file; the
// mirror's native save goes to `native`. Every reachable container keeps its goo exactly:
// our runtime's ON_UnknownUserData, the source's identity, payload, version 70 and order.
extern "C" __attribute__((visibility("default"))) int nwm_test_nested_goo_transfer(PyObject* file, const char* native, int container) {
    try {
    const auto& live = live_model(file);
    const auto has = [container](int c) { return (container < 0 && c < nested_containers - 1) || container == c; };
    // The fixture reaches the state under test: foreign goo recorded as version 70, after a
    // user string (the read reversed the written order), in every requested container. A mesh
    // also holds openNURBS' own userdata ('?'), which the order check keeps in place.
    for (int c = 0; c < nested_containers - 1; ++c) {
        if (!has(c)) continue;
        const auto owners = nested_owners(live, c);
        if (owners.empty()) { std::fprintf(stderr, "nested goo: container %d missing in the live document\n", c); return __LINE__; }
        for (const auto* owner : owners)
            if (!owner || goo_version(*owner) != 70 || userdata_order(*owner).rfind("SG", 0) != 0) {
                std::fprintf(stderr, "nested goo: container %d source %d %s\n", c, owner ? goo_version(*owner) : -9,
                             owner ? userdata_order(*owner).c_str() : "none");
                return __LINE__;
            }
    }
    const auto doc = document_state(file);
    const auto live_records = records(live, doc.get());
    std::unique_ptr<ONX_Model> mirror;
    try { mirror = build_model(live, *doc); }
    catch (const std::exception& e) { std::fprintf(stderr, "nested goo build refused: %s\n", e.what()); return __LINE__; }
    const std::string report = compare(live, *doc, *mirror);
    if (has(9)) {
        // Unreachable: the exact archive comparison refuses the history record's archive.
        if (report != "component 72000000-0000-0000-0000-000000000004 field archive differs") {
            std::fprintf(stderr, "nested goo: history record not refused: '%s'\n", report.c_str());
            return __LINE__;
        }
        return container == 9 ? 0 : __LINE__;
    }
    if (!report.empty()) { std::fprintf(stderr, "nested goo compare: %s\n", report.c_str()); return __LINE__; }
    for (int c = 0; c < nested_containers - 1; ++c) {
        if (!has(c)) continue;
        const auto owners = nested_owners(*mirror, c);
        const auto sources = nested_owners(live, c);
        if (owners.empty() || owners.size() != sources.size()) return __LINE__;
        for (size_t k = 0; k < owners.size(); ++k) {
            const auto* owner = owners[k];
            if (!owner || goo_version(*owner) != 70 || userdata_order(*owner) != userdata_order(*sources[k])) {
                std::fprintf(stderr, "nested goo: container %d copy %d %s\n", c, owner ? goo_version(*owner) : -9,
                             owner ? userdata_order(*owner).c_str() : "none");
                return __LINE__;
            }
            const ON_UserData* goo = nullptr;
            for (auto* u = owner->FirstUserData(); u; u = u->Next()) if (dynamic_cast<const ON_UnknownUserData*>(u)) goo = u;
            if (!ON_UnknownUserData::Cast(goo)) return __LINE__;   // our runtime's goo, written by our writer
            ON_wString kept;
            if (!owner->GetUserString(L"Nested key", kept) || text_of(kept) != "kept in order") return __LINE__;
        }
    }
    // the source is unchanged by the transfer
    if (records(live, doc.get()) != live_records) return __LINE__;
    for (int c = 0; c < nested_containers - 1; ++c)
        if (has(c)) for (const auto* owner : nested_owners(live, c)) if (goo_version(*owner) != 70) return __LINE__;
    ON_wString log_text;
    ON_TextLog log(log_text);
    if (!mirror->Write(native, 8, &log)) return __LINE__;
    return 0;
    } catch (const std::exception& e) { std::fprintf(stderr, "nested goo transfer: %s\n", e.what()); return -1; }
      catch (...) { return -2; }
}

// Our runtime reads the mirror's native save and rhino3dm's own save of the live document:
// record for record equal, and each file holds one goo header per nested owner, every one
// recording version 70.
extern "C" __attribute__((visibility("default"))) int nwm_test_nested_goo_files(const char* native, const char* encoded, int container) {
    try {
    ONX_Model a, b;
    if (!a.Read(native) || !b.Read(encoded)) return __LINE__;
    size_t owners = 0;
    for (int c = 0; c < nested_containers - 1; ++c) {
        if (container >= 0 && container != c) continue;
        for (const ONX_Model* model : {&a, &b}) {
            const auto found = nested_owners(*model, c);
            if (found.empty()) return __LINE__;
            // MEASURED: a read stamps goo with the reading archive's version, alike for both saves.
            for (const auto* owner : found) if (!owner || goo_version(*owner) != 80) return __LINE__;
            if (model == &a) owners += found.size();
        }
    }
    if (records(a) != records(b)) return __LINE__;
    const std::vector<int> expected(owners, 70);
    if (goo_header_versions(native) != expected || goo_header_versions(encoded) != expected) {
        std::fprintf(stderr, "nested goo headers: native %zu encoded %zu expected %zu\n", goo_header_versions(native).size(),
                     goo_header_versions(encoded).size(), owners);
        for (int v : goo_header_versions(native)) std::fprintf(stderr, " native %d", v);
        for (int v : goo_header_versions(encoded)) std::fprintf(stderr, " encoded %d", v);
        std::fprintf(stderr, "\n");
        return __LINE__;
    }
    return 0;
    } catch (const std::exception& e) { std::fprintf(stderr, "nested goo files: %s\n", e.what()); return -1; }
      catch (...) { return -2; }
}

// ------------------------------------------------ SubD runtime serial number
// A version-8 file holding one SubD box. MEASURED: a SubD archive holds the runtime
// GeometryContentSerialNumber, so every read of this file records different SubD bytes
// unless the comparison leaves that counter out.
extern "C" __attribute__((visibility("default"))) int nwm_test_subd_write(const char* path, int height) {
    ON::Begin();
    ONX_Model model;
    const ON_3dPoint corners[8] = {ON_3dPoint(0, 0, 0), ON_3dPoint(4, 0, 0), ON_3dPoint(4, 3, 0), ON_3dPoint(0, 3, 0),
                                   ON_3dPoint(0, 0, height), ON_3dPoint(4, 0, height), ON_3dPoint(4, 3, height), ON_3dPoint(0, 3, height)};
    ON_SubD* subd = ON_SubD::CreateSubDBox(corners, ON_SubDEdgeTag::Smooth, 2, 2, 1, nullptr);
    if (!subd) return __LINE__;
    ON_3dmObjectAttributes* attributes = new ON_3dmObjectAttributes();
    attributes->m_uuid = ON_UuidFromString("50000000-0000-0000-0000-000000000001");   // only the shape differs
    if (model.AddManagedModelGeometryComponent(subd, attributes).IsEmpty()) return __LINE__;
    return model.Write(path, 8) ? 0 : __LINE__;
}

// ------------------------------------------------ RDK document XML attribute order
// A version-8 file whose RDK document XML holds a node with three attributes outside the
// content sections (which every writer regenerates from the components). MEASURED: one read
// reverses a node's attributes, so the live document (rhino3dm's read) holds them reversed
// and rhino3dm's own save writes them so; the mirror's native save must write the same text.
const wchar_t* const rdk_public_node = L"narwhal-public-order";
std::string rdk_public_order(const ONX_Model& model);
extern "C" __attribute__((visibility("default"))) int nwm_test_rdk_order_write(const char* path) {
    ON::Begin();
    ONX_Model model;
    ON_XMLNode& doc = ON_GetRdkDocNode(model.m_settings.m_RenderSettings);
    auto* node = doc.AttachChildNode(new ON_XMLNode(rdk_public_node));
    for (const auto& [name, value] : {std::pair{L"alpha", L"1"}, std::pair{L"beta", L"2"}, std::pair{L"gamma", L"3"}})
        node->AttachProperty(new ON_XMLProperty(name, value));
    if (rdk_public_order(model) != "cba") return __LINE__;   // AttachProperty prepends
    return model.Write(path, 8) ? 0 : __LINE__;
}

// The order of the public node's attributes in a model's RDK document XML, as text.
std::string rdk_public_order(const ONX_Model& model) {
    const std::string text = text_of(ON_GetRdkDocNode(model.m_settings.m_RenderSettings).String());
    const auto at = text.find("<narwhal-public-order ");
    if (at == std::string::npos) return "missing";
    const auto a = text.find("alpha=", at), b = text.find("beta=", at), c = text.find("gamma=", at);
    if (a == std::string::npos || b == std::string::npos || c == std::string::npos) return "incomplete";
    return a < b && b < c ? "abc" : c < b && b < a ? "cba" : "mixed";
}

// The live document is a rhino3dm File3dm read from that file. The mirror converges and its
// native save goes to `native`.
extern "C" __attribute__((visibility("default"))) int nwm_test_rdk_order_transfer(PyObject* file, const char* native) {
    try {
    const auto& live = live_model(file);
    // The fixture reaches the state under test: the file holds the attributes "cba", so the
    // live node (one read) holds them "abc", the order rhino3dm's own save writes.
    if (rdk_public_order(live) != "abc") { std::fprintf(stderr, "rdk order: live %s\n", rdk_public_order(live).c_str()); return __LINE__; }
    const auto doc = document_state(file);
    if (rdk_public_order(*doc) != "abc") { std::fprintf(stderr, "rdk order: snapshot %s\n", rdk_public_order(*doc).c_str()); return __LINE__; }
    auto mirror = build_model(live, *doc);
    if (!compare(live, *doc, *mirror).empty()) return __LINE__;
    if (rdk_public_order(*mirror) != "abc") return __LINE__;
    ON_wString log_text;
    ON_TextLog log(log_text);
    return mirror->Write(native, 8, &log) ? 0 : __LINE__;
    } catch (const std::exception& e) { std::fprintf(stderr, "rdk order transfer: %s\n", e.what()); return -1; }
      catch (...) { return -2; }
}

// Our runtime reads the mirror's native save and rhino3dm's own save: the same RDK document
// XML, the public node read back from both as one read of "abc" gives, and every record equal.
extern "C" __attribute__((visibility("default"))) int nwm_test_rdk_order_files(const char* native, const char* encoded) {
    try {
    ONX_Model a, b;
    if (!a.Read(native) || !b.Read(encoded)) return __LINE__;
    if (rdk_public_order(a) != "cba" || rdk_public_order(b) != "cba") {
        std::fprintf(stderr, "rdk order: native %s encoded %s\n", rdk_public_order(a).c_str(), rdk_public_order(b).c_str());
        return __LINE__;
    }
    if (rdk_document_xml(a) != rdk_document_xml(b)) return __LINE__;
    return records(a) == records(b) ? 0 : __LINE__;
    } catch (const std::exception& e) { std::fprintf(stderr, "rdk order files: %s\n", e.what()); return -1; }
      catch (...) { return -2; }
}

// ------------------------------------------------ tables rhino3dm cannot create
// rhino3dm 8.35 has no Add for hatch patterns, texture mappings, history records, text styles or
// section styles, so our runtime writes a version-8 file holding one of each (and an image), with
// a hatch that uses the pattern and a history record whose antecedent is a real object. rhino3dm
// reads it (the live document is in the other runtime); the mirror must carry each component as
// its exact archive, and its native save must equal rhino3dm's own save record for record.
// MEASURED (ONX_Model::Write, opennurbs_extensions.cpp): no writer emits a TextStyle or
// SectionStyle table, so neither survives a save; the live document read from the file holds
// none, and the write keeps them only to prove that boundary stays true.
ON_UUID tables_id(int n) {
    char text[37];
    std::snprintf(text, sizeof text, "7ab1e500-0000-0000-0000-%012d", n);
    return ON_UuidFromString(text);
}
const ComponentTable& table_named(const char* name) {
    for (const auto& table : kComponentTables) if (std::strcmp(table.name, name) == 0) return table;
    throw std::runtime_error("no component table");
}
const char* const carried_tables[] = {"HatchPattern", "Image", "TextureMapping", "HistoryRecord"};

extern "C" __attribute__((visibility("default"))) int nwm_test_tables_write(const char* path) {
    ON::Begin();
    ONX_Model model;
    auto layer = std::make_unique<ON_Layer>();
    if (!layer->SetId(tables_id(1)) || !layer->SetName(L"Tables layer")) return __LINE__;
    if (model.AddManagedModelComponent(layer.get(), false).IsEmpty()) return __LINE__;
    layer.release();

    auto pattern = std::make_unique<ON_HatchPattern>();
    if (!pattern->SetId(tables_id(2)) || !pattern->SetName(L"Public crosshatch")) return __LINE__;
    pattern->SetFillType(ON_HatchPattern::HatchFillType::Lines);
    pattern->SetDescription(L"two dashed families");
    ON_SimpleArray<double> dashes;
    dashes.Append(0.75);
    dashes.Append(-0.25);
    if (pattern->AddHatchLine(ON_HatchLine(ON_PI / 6, ON_2dPoint(0.1, 0.2), ON_2dVector(0.3, 0.4), dashes)) < 0
        || pattern->AddHatchLine(ON_HatchLine(2 * ON_PI / 3)) < 0) return __LINE__;
    if (model.AddManagedModelComponent(pattern.get(), false).IsEmpty()) return __LINE__;
    pattern.release();

    // MEASURED: ON_Bitmap is a virtual class (ReadObject cannot make one, so the record is
    // skipped) and ON_WindowsBitmap writes no id or path (the reader then refuses it); the
    // embedded bitmap writes path, bytes, id and name, so it is the image a real file holds.
    auto image = std::make_unique<ON_EmbeddedBitmap>();
    image->Create(64);
    auto* bits = static_cast<unsigned char*>(const_cast<void*>(image->m_buffer));
    if (!bits) return __LINE__;
    for (int i = 0; i < 64; ++i) bits[i] = static_cast<unsigned char>(i * 7);
    image->m_buffer_crc32 = ON_CRC32(0, 64, bits);
    if (!image->SetId(tables_id(3)) || !image->SetName(L"Public image")) return __LINE__;
    image->SetFileFullPath(L"/public/image.png", false);
    if (model.AddManagedModelComponent(image.get(), false).IsEmpty()) return __LINE__;
    image.release();

    auto mapping = std::make_unique<ON_TextureMapping>();
    if (!mapping->SetId(tables_id(4)) || !mapping->SetName(L"Public planar mapping")) return __LINE__;
    if (!mapping->SetPlaneMapping(ON_Plane(ON_3dPoint(1, 2, 3), ON_3dVector(0, 0, 1)), ON_Interval(0, 2),
                                  ON_Interval(-1, 3), ON_Interval(0, 0.5))) return __LINE__;
    if (model.AddManagedModelComponent(mapping.get(), false).IsEmpty()) return __LINE__;
    mapping.release();

    auto text_style = std::make_unique<ON_TextStyle>();
    if (!text_style->SetId(tables_id(5)) || !text_style->SetName(L"Public text style")) return __LINE__;
    if (model.AddManagedModelComponent(text_style.get(), false).IsEmpty()) return __LINE__;
    text_style.release();
    auto section = std::make_unique<ON_SectionStyle>();
    if (!section->SetId(tables_id(6)) || !section->SetName(L"Public section style")) return __LINE__;
    section->SetHatchIndex(0);
    if (model.AddManagedModelComponent(section.get(), false).IsEmpty()) return __LINE__;
    section.release();

    const auto add = [&model](ON_Geometry* geometry, int id) {
        auto* attributes = new ON_3dmObjectAttributes();
        attributes->m_uuid = tables_id(id);
        attributes->m_layer_index = 0;
        return !model.AddManagedModelGeometryComponent(geometry, attributes).IsEmpty();
    };
    ON_PolylineCurve square;
    ON_3dPointArray corners;
    for (const auto& p : {ON_3dPoint(0,0,0), ON_3dPoint(4,0,0), ON_3dPoint(4,4,0), ON_3dPoint(0,4,0), ON_3dPoint(0,0,0)})
        corners.Append(p);
    square = ON_PolylineCurve(corners);
    ON_SimpleArray<const ON_Curve*> loops;
    loops.Append(&square);
    auto* hatch = new ON_Hatch();
    if (!hatch->Create(ON_Plane::World_xy, loops, 0, 0.25, 1.5)) return __LINE__;
    if (!add(hatch, 10)) return __LINE__;
    if (!add(new ON_LineCurve(ON_3dPoint(0, 0, 0), ON_3dPoint(0, 0, 7)), 11)) return __LINE__;

    auto history = std::make_unique<ON_HistoryRecord>();
    if (!history->SetId(tables_id(7))) return __LINE__;
    history->m_antecedents.AddUuid(tables_id(11));
    history->m_descendants.AddUuid(tables_id(10));
    if (!history->SetDoubleValue(1, 2.5) || !history->SetIntValue(2, 7)
        || !history->SetPointValue(3, ON_3dPoint(1, 2, 3))) return __LINE__;
    if (model.AddManagedModelComponent(history.get(), false).IsEmpty()) return __LINE__;
    history.release();
    return model.Write(path, 8) ? 0 : __LINE__;
}

// The live document is a rhino3dm File3dm read from that file. Each carried table holds one
// component, the mirror converges, carries each as the same exact archive, and saves to `native`.
extern "C" __attribute__((visibility("default"))) int nwm_test_tables_transfer(PyObject* file, const char* native) {
    try {
    const auto& live = live_model(file);
    for (const char* name : {"TextStyle", "SectionStyle"})          // MEASURED: no writer persists them
        if (!components(live, table_named(name).type).empty()) return __LINE__;
    std::vector<std::vector<Bytes>> before;
    for (const char* name : carried_tables) {
        const auto sources = components(live, table_named(name).type);
        if (sources.size() != 1) { std::fprintf(stderr, "tables: live %s count %zu\n", name, sources.size()); return __LINE__; }
        before.push_back({component_archive(table_named(name), *sources[0])});
    }
    const auto doc = document_state(file);
    const auto live_records = records(live, doc.get());
    auto mirror = build_model(live, *doc);
    if (!compare(live, *doc, *mirror).empty()) return __LINE__;
    for (size_t i = 0; i < std::size(carried_tables); ++i) {
        const auto& table = table_named(carried_tables[i]);
        const auto sources = components(live, table.type), targets = components(*mirror, table.type);
        if (targets.size() != 1) { std::fprintf(stderr, "tables: mirror %s count %zu\n", table.name, targets.size()); return __LINE__; }
        if (targets[0]->Id() != sources[0]->Id() || targets[0]->Index() != sources[0]->Index()) return __LINE__;
        if (component_archive(table, *targets[0]) != before[i][0]) { std::fprintf(stderr, "tables: %s archive differs\n", table.name); return __LINE__; }
    }
    const auto* pattern = dynamic_cast<const ON_HatchPattern*>(components(*mirror, ON_ModelComponent::Type::HatchPattern)[0]);
    if (!pattern || pattern->HatchLineCount() != 2 || pattern->Description() != L"two dashed families") return __LINE__;
    if (records(live, doc.get()) != live_records) return __LINE__;
    if (!uncarried_of(live).empty()) return __LINE__;
    ON_wString log_text;
    ON_TextLog log(log_text);
    return mirror->Write(native, 8, &log) ? 0 : __LINE__;
    } catch (const std::exception& e) { std::fprintf(stderr, "tables transfer: %s\n", e.what()); return -1; }
      catch (...) { return -2; }
}

// Our runtime reads the mirror's native save and rhino3dm's own save: every carried table holds
// its one component, archives equal, and every record equal.
extern "C" __attribute__((visibility("default"))) int nwm_test_tables_files(const char* native, const char* encoded) {
    try {
    ONX_Model a, b;
    if (!a.Read(native) || !b.Read(encoded)) return __LINE__;
    for (const char* name : carried_tables) {
        const auto& table = table_named(name);
        const auto x = components(a, table.type), y = components(b, table.type);
        if (x.size() != 1 || y.size() != 1) { std::fprintf(stderr, "tables files: %s %zu/%zu\n", name, x.size(), y.size()); return __LINE__; }
        if (component_archive(table, *x[0]) != component_archive(table, *y[0])) { std::fprintf(stderr, "tables files: %s differs\n", name); return __LINE__; }
    }
    return records(a) == records(b) ? 0 : __LINE__;
    } catch (const std::exception& e) { std::fprintf(stderr, "tables files: %s\n", e.what()); return -1; }
      catch (...) { return -2; }
}

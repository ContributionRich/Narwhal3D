// SPDX-License-Identifier: GPL-3.0-or-later
// Test fixtures of annotation bundles (#669) and a reader of their results that shares no
// code with annotation_bundle.inc: it goes through ONX_Model and openNURBS' own accessors.

static ON_UUID nhd_bundle_id(uint8_t kind, uint8_t tag) {
    ON_UUID id = ON_nil_uuid; id.Data1 = 0x669; id.Data4[6] = kind; id.Data4[7] = tag; return id;
}

// Styles are D 1, E 2 (kind 0xD0); annotations A 1, B 2, C 3 (kind 0xA0), a point is 4.
// which: 0  the source: A and B in D (text height 2), A overridden to 7 with k=v on the
//           override and note=on A on A itself; C, a dimension of 10, in E (height 3)
//        1  a model with D: A says "old" with note=of the model and no override, on
//           layer "Target", B as above,
//           C measures 8
//        2  a model without D: A is in E
//        3  as 1, but D has height 2.5
//        4  as 2, and a style of another id is called "Standard D"
//        5  as 1, but A is a leader
//        6  the source, with A in the built-in default style, overridden
extern "C" int nhd_testing_write_bundle_fixture(const char* path, int which, char** error) {
    return guard(error, [&] {
        ONX_Model model;
        model.m_settings.m_ModelUnitsAndTolerances.m_unit_system.SetUnitSystem(ON::LengthUnitSystem::Millimeters);
        model.AddDefaultLayer(L"Default", ON_Color::Black);
        const int target_layer = model.AddLayer(L"Target", ON_Color(200, 0, 0));
        const bool source = which == 0 || which == 6, has_d = which != 2 && which != 4;
        auto style = [&](uint8_t tag, const wchar_t* name, double height) {
            ON_DimStyle s(ON_DimStyle::Default);
            s.SetId(nhd_bundle_id(0xD0, tag)); s.SetName(name); s.SetUnitSystem(ON::LengthUnitSystem::Millimeters);
            s.SetTextHeight(height); s.SetSuffix(L" pcs");
            s.SetUserString(L"style", name);
            if (model.AddModelComponent(s, false).IsEmpty()) throw std::runtime_error("style");
            return s;
        };
        const ON_DimStyle e = style(2, L"Standard E", 3.0);
        ON_DimStyle d(e);
        if (has_d) d = style(1, L"Standard D", which == 3 ? 2.5 : 2.0);
        if (which == 4) style(9, L"standard d", 2.0);
        if (which == 6) d = ON_DimStyle::Default;
        auto add = [&](ON_Geometry* g, uint8_t tag, int layer) {
            auto* a = new ON_3dmObjectAttributes();
            a->m_uuid = nhd_bundle_id(0xA0, tag); a->m_layer_index = layer;
            a->m_name.Format(L"object %d", tag);
            if (model.AddManagedModelGeometryComponent(g, a, false).IsEmpty()) throw std::runtime_error("object");
        };
        auto text = [&](const wchar_t* words, const ON_DimStyle& in) {
            auto* t = new ON_Text();
            if (!t->Create(words, &in, ON_Plane::World_xy)) throw std::runtime_error("text");
            return t;
        };
        if (which == 5) {
            auto* l = new ON_Leader();
            const ON_3dPoint p[2] = {ON_3dPoint(0, 0, 0), ON_3dPoint(5, 5, 0)};
            if (!l->Create(L"old", &d, 2, p, ON_Plane::World_xy, false, 0.0)) throw std::runtime_error("leader");
            add(l, 1, target_layer);
        } else if (source) {
            ON_Text* a = text(L"alpha", d);
            a->SetTextHeight(&d, 7.0);
            const ON_DimStyle* o = bundle::override_of(*a);
            if (!o) throw std::runtime_error("override");
            const_cast<ON_DimStyle*>(o)->SetUserString(L"k", L"v");
            a->SetUserString(L"note", L"on A");
            add(a, 1, 0);
        } else {
            ON_Text* a = text(L"old", d);
            a->SetUserString(L"note", L"of the model");
            add(a, 1, target_layer);
        }
        add(text(L"beta", d), 2, 0);
        auto* c = new ON_DimLinear();
        if (!c->Create(ON::AnnotationType::Aligned, e.Id(), ON_Plane::World_xy, ON_3dVector::XAxis, ON_3dPoint(0, 0, 0), ON_3dPoint(source ? 10 : 8, 0, 0), ON_3dPoint(5, 4, 0), 0.0))
            throw std::runtime_error("dimension");
        add(c, 3, 0);
        add(new ON_Point(1, 2, 3), 4, target_layer);
        ON_wString words; ON_TextLog log(words);
        if (!model.Write(ON_wString(path), archive_3dm_version, &log)) throw std::runtime_error("write: " + log_string(words));
    });
}

// Every annotation and point of a file in words, one line each, then every dimension style.
extern "C" uint8_t* nhd_testing_bundle_in_words(const char* path, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        ONX_Model m;
        if (!m.Read(ON_wString(path), nullptr)) throw std::runtime_error("read");
        ON_String out;
        auto line = [&](const ON_wString& s) { out += ON_String(s); out += "\n"; };
        auto string_of = [](const ON_Object& o, const wchar_t* key) { ON_wString v; return o.GetUserString(key, v) ? v : ON_wString(L"-"); };
        ONX_ModelComponentIterator objects(m, ON_ModelComponent::Type::ModelGeometry);
        for (const ON_ModelComponent* c = objects.FirstComponent(); c; c = objects.NextComponent()) {
            const auto* g = ON_ModelGeometryComponent::Cast(c);
            const ON_Layer* layer = ON_Layer::Cast(m.LayerFromIndex(g->Attributes(nullptr)->m_layer_index).ModelComponent());
            ON_wString t;
            t.Format(L"%ls on %ls: ", static_cast<const wchar_t*>(g->Attributes(nullptr)->m_name), layer ? static_cast<const wchar_t*>(layer->Name()) : L"?");
            if (const auto* a = ON_Annotation::Cast(g->Geometry(nullptr))) {
                const ON_DimStyle* parent = ON_DimStyle::Cast(m.ComponentFromId(ON_ModelComponent::Type::DimStyle, a->DimensionStyleId()).ModelComponent());
                const ON_DimStyle& s = a->DimensionStyle(parent ? *parent : ON_DimStyle::Default);
                ON_wString more;
                more.Format(L"'%ls' style %x/%d height %.6g overridden %d k %ls note %ls", static_cast<const wchar_t*>(a->PlainText()),
                            a->DimensionStyleId().Data4[6], a->DimensionStyleId().Data4[7], s.TextHeight(),
                            a->HasDimensionStyleOverrides() ? 1 : 0, static_cast<const wchar_t*>(string_of(s, L"k")),
                            static_cast<const wchar_t*>(string_of(*a, L"note")));
                t += more;
                if (const auto* d = ON_Dimension::Cast(a)) { more.Format(L" measures %.6g", d->Measurement()); t += more; }
            } else {
                t += L"geometry";
            }
            line(t);
        }
        ONX_ModelComponentIterator styles(m, ON_ModelComponent::Type::DimStyle);
        for (const ON_ModelComponent* c = styles.FirstComponent(); c; c = styles.NextComponent()) {
            const ON_DimStyle* s = ON_DimStyle::Cast(c);
            ON_wString t;
            t.Format(L"style %x/%d '%ls' height %.6g suffix '%ls' tag %ls", s->Id().Data4[6], s->Id().Data4[7], static_cast<const wchar_t*>(s->Name()),
                     s->TextHeight(), static_cast<const wchar_t*>(s->Suffix()), static_cast<const wchar_t*>(string_of(*s, L"style")));
            line(t);
        }
        const auto* p = reinterpret_cast<const uint8_t*>(static_cast<const char*>(out));
        r = give(Bytes(p, p + out.Length()), size);
    });
    return r;
}

// One object archive with every checksum made right for the bytes as they are, so that a
// test can change a stored value without also damaging the record.
extern "C" uint8_t* nhd_testing_fix_checksums(const uint8_t* archive, size_t n, size_t* size, char** error) {
    struct Fixer : ON_Read3dmBufferArchive {
        Bytes& bytes;
        explicit Fixer(Bytes& b) : ON_Read3dmBufferArchive(b.size(), b.data(), false, archive_3dm_version, ON::Version()), bytes(b) {
            SetReferencedComponentIndexMapping(false);
        }
        size_t Internal_ReadOverride(size_t count, void* data) override {
            const size_t at = static_cast<size_t>(CurrentPosition());
            ON_3DM_BIG_CHUNK c;
            const bool sum = count == 4 && GetCurrentChunk(c) > 0 && c.m_bLongChunk && c.m_do_crc32
                && at + 4 == c.m_start_offset + static_cast<ON__UINT64>(c.m_big_value);
            const size_t got = ON_Read3dmBufferArchive::Internal_ReadOverride(count, data);
            if (sum && got == 4) { std::memcpy(data, &c.m_crc32, 4); std::memcpy(bytes.data() + at, &c.m_crc32, 4); }
            return got;
        }
    };
    uint8_t* r = nullptr;
    guard(error, [&] {
        Bytes bytes(archive, archive + n);
        {
            Fixer reader(bytes);
            ON_Object* raw = nullptr;
            reader.ReadObject(&raw);
            delete raw;
        }
        r = give(bytes, size);
    });
    return r;
}

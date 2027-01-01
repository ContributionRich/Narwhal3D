// SPDX-License-Identifier: GPL-3.0-or-later
// Test fixture of Purge <type> (#67): used and unused entries of every table, the unused
// ones listed first so that removing them moves the indices the used ones are named by.
extern "C" int nhd_write_purge_fixture(const char* path, char** error) {
    return guard(error, [&] {
        ONX_Model model;
        model.m_settings.m_ModelUnitsAndTolerances.m_unit_system.SetUnitSystem(ON::LengthUnitSystem::Millimeters);
        model.m_settings.m_ModelUnitsAndTolerances.m_absolute_tolerance = 0.001;
        auto tagged = [](uint8_t kind, uint8_t tag) { ON_UUID id = ON_nil_uuid; if (kind) id.Data4[6] = kind; id.Data4[7] = tag; return id; };
        const int base = model.AddDefaultLayer(L"Default", ON_Color(0, 128, 0));
        model.m_settings.SetCurrentLayerId(ON_Layer::Cast(model.LayerFromIndex(base).ModelComponent())->Id());
        auto pattern = [&](uint8_t tag, const wchar_t* name) {
            ON_HatchPattern p; p.SetId(tagged(0xAD, tag)); p.SetName(name);
            p.SetFillType(ON_HatchPattern::HatchFillType::Lines);
            p.AddHatchLine(ON_HatchLine(0.1 * tag, ON_2dPoint::Origin, ON_2dVector(0.0, 1.0), ON_SimpleArray<double>()));
            return ON_HatchPattern::Cast(model.AddModelComponent(p, false).ModelComponent())->Index();
        };
        pattern(1, L"Unused");
        const int used_pattern = pattern(2, L"Used"), block_pattern = pattern(3, L"InBlock");
        const int object_section = pattern(4, L"ObjectSection"), layer_section = pattern(5, L"LayerSection");
        pattern(6, L"Current");
        model.m_settings.SetCurrentHatchPatternId(tagged(0xAD, 6));
        pattern(7, L"Unused too");
        ON_SectionStyle on_layer; on_layer.SetHatchIndex(layer_section);
        ON_ModelComponentReference layer = model.LayerFromIndex(base);
        const_cast<ON_Layer*>(ON_Layer::Cast(layer.ModelComponent()))->SetCustomSectionStyle(on_layer);
        auto style = [&](uint8_t tag, const wchar_t* name) {
            ON_DimStyle s(ON_DimStyle::Default); s.SetId(tagged(0xAC, tag)); s.SetName(name); s.SetTextHeight(tag);
            return *ON_DimStyle::Cast(model.AddModelComponent(s, false).ModelComponent());
        };
        style(1, L"Unused");
        const ON_DimStyle used = style(2, L"Used"), in_block = style(3, L"InBlock");
        style(4, L"Current");
        const ON_DimStyle overridden = style(5, L"Overridden");
        style(6, L"Mark");
        style(7, L"Unused too");
        model.m_settings.SetCurrentDimensionStyleId(tagged(0xAC, 4));
        auto group = [&](uint8_t tag, const wchar_t* name) {
            ON_Group g; g.SetId(tagged(0xBB, tag)); g.SetName(name);
            return ON_Group::Cast(model.AddModelComponent(g, false).ModelComponent())->Index();
        };
        group(1, L"Empty");
        const int hidden = group(2, L"Hidden"), block_group = group(3, L"InBlock");
        group(4, L"Empty too");
        ON_Material bumped; bumped.SetId(tagged(0xCC, 1)); bumped.SetName(L"Bumped");
        bumped.AddTexture(L"used.png", ON_Texture::TYPE::bitmap_texture);
        bumped.AddTexture(L"C:\\maps\\bump.jpg", ON_Texture::TYPE::bump_texture);
        const int material = ON_Material::Cast(model.AddModelComponent(bumped, false).ModelComponent())->Index();
        ON_RenderTexture content; content.SetId(tagged(0xEF, 1)); content.SetName(L"Sky");
        content.SetFilename(L"/maps/content & sky.png");
        if (model.AddModelComponent(content, true).IsEmpty()) throw std::runtime_error("render content");
        model.m_settings.m_RenderSettings.m_background_bitmap_filename = L"backdrop.PNG";
        for (const wchar_t* name : {L"unused.png", L"used.png", L"bump.jpg", L"content & sky.png", L"backdrop.png",
                                    L"notes.txt", L"unused too.JPG"}) {
            ON_Buffer buf; const ON_String text(name);
            buf.Write(text.Length(), static_cast<const char*>(text)); buf.SeekFromStart(0);
            ON_EmbeddedFile f;
            if (!f.LoadFromBuffer(buf)) throw std::runtime_error("embedded file");
            f.SetFilename(name);
            if (model.AddModelComponent(f, true).IsEmpty()) throw std::runtime_error("embedded file");
        }
        auto add = [&](ON_Geometry* g, uint8_t tag, const std::function<void(ON_3dmObjectAttributes&)>& set) {
            ON_3dmObjectAttributes a;
            a.m_uuid = tagged(0, tag); a.m_layer_index = base;
            set(a);
            model.AddModelGeometryComponent(g, &a);
            delete g;
        };
        auto plain = [](ON_3dmObjectAttributes&) {};
        auto hatch = [&](int index, double x) {
            ON_Hatch* h = new ON_Hatch();
            ON_Polyline square;
            for (const ON_2dPoint p : {ON_2dPoint(0, 0), ON_2dPoint(2, 0), ON_2dPoint(2, 2), ON_2dPoint(0, 2), ON_2dPoint(0, 0)})
                square.Append(ON_3dPoint(p));
            ON_PolylineCurve* loop = new ON_PolylineCurve(square);
            loop->ChangeDimension(2);
            h->SetPlane(ON_Plane(ON_3dPoint(x, 0, 0), ON_3dVector::ZAxis));
            h->AddLoop(new ON_HatchLoop(loop, ON_HatchLoop::ltOuter));
            h->SetPatternIndex(index);
            return h;
        };
        auto text = [&](const ON_DimStyle& s, double y) {
            ON_Text* t = new ON_Text();
            if (!t->Create(L"Hello", &s, ON_Plane(ON_3dPoint(0, y, 0), ON_3dVector::ZAxis))) throw std::runtime_error("text");
            return t;
        };
        add(hatch(used_pattern, 0), 1, plain);
        add(text(used, 5), 2, plain);
        ON_Text* own_height = text(overridden, 10);
        own_height->SetTextHeight(&overridden, 9.0);
        add(own_height, 3, plain);
        ON_Centermark* mark = new ON_Centermark();
        if (!mark->Create(tagged(0xAC, 6), ON_Plane::World_xy, ON_3dPoint(20, 0, 0), 3.0)) throw std::runtime_error("centre mark");
        add(mark, 7, plain);
        add(new ON_Point(ON_3dPoint(1, 0, 0)), 4, [&](ON_3dmObjectAttributes& a) { a.AddToGroup(hidden); a.SetMode(ON::hidden_object); });
        add(new ON_Point(ON_3dPoint(2, 0, 0)), 5, [&](ON_3dmObjectAttributes& a) {
            a.SetMaterialSource(ON::material_from_object); a.m_material_index = material;
            ON_SectionStyle on_object; on_object.SetHatchIndex(object_section);
            a.SetCustomSectionStyle(on_object);
        });
        auto member = [&](ON_3dmObjectAttributes& a) { a.SetMode(ON::idef_object); a.AddToGroup(block_group); };
        add(hatch(block_pattern, 4), 0x10, member);
        add(text(in_block, 15), 0x11, member);
        ON_InstanceDefinition d; d.SetId(tagged(0xDD, 1)); d.SetName(L"Note");
        ON_SimpleArray<ON_UUID> ids; ids.Append(tagged(0, 0x10)); ids.Append(tagged(0, 0x11));
        d.SetInstanceGeometryIdList(ids);
        model.AddModelComponent(d, false);
        ON_InstanceRef* r = new ON_InstanceRef(); r->m_instance_definition_uuid = tagged(0xDD, 1);
        r->m_xform = ON_Xform::TranslationTransformation(50, 0, 0);
        add(r, 6, plain);
        ON_wString log_text; ON_TextLog log(log_text);
        if (!model.Write(path, 8, &log)) throw std::runtime_error("fixture write failed: " + log_string(log_text));
    });
}

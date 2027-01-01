// SPDX-License-Identifier: GPL-3.0-or-later
// Annotation and hatch objects: build, edit and describe (included by hostdoc.cpp).
//
// An annotation names its dimension style by id and carries NO style overrides (an
// overridden annotation is refused by archive_of). The parent style handed to openNURBS
// is the document's style as host_document knows it: openNURBS' default style with the
// document style's id, text height and arrow size (the settings host_document edits).

static ON_DimStyle nhd_parent_style(const uint8_t* id16, double text_height, double arrow_size) {
    // 0: openNURBS' default size (the document's current style is the built-in default)
    if (!(text_height >= 0.0) || !(arrow_size >= 0.0)) throw std::runtime_error("a dimension style needs positive sizes");
    ON_DimStyle s(ON_DimStyle::Default);
    ON_UUID id; std::memcpy(&id, id16, 16);
    s.SetId(id);
    if (text_height > 0.0) s.SetTextHeight(text_height);
    if (arrow_size > 0.0) s.SetArrowSize(arrow_size);
    return s;
}

static ON_Plane nhd_plane(const double* p9) {
    const ON_Plane plane(ON_3dPoint(p9[0], p9[1], p9[2]), ON_3dVector(p9[3], p9[4], p9[5]), ON_3dVector(p9[6], p9[7], p9[8]));
    if (!plane.IsValid()) throw std::runtime_error("the annotation plane is not valid");
    return plane;
}

static ON_wString nhd_text(const char* utf8, size_t n) {
    return ON_wString(ON_String(utf8, static_cast<int>(n)));
}

// openNURBS reads annotation text as RTF (MEASURED: "{a}" came back as "a"), so the
// host's plain text has RTF's three special characters escaped.
static ON_wString nhd_plain(const char* utf8, size_t n) {
    const ON_wString t = nhd_text(utf8, n);
    ON_wString out;
    for (int i = 0; i < t.Length(); ++i) {
        const wchar_t c = t[i];
        if (c == L'\\' || c == L'{' || c == L'}') out += L'\\';
        out += c;
    }
    return out;
}

// The dimension style `a` belongs to: the opened file's, else openNURBS' default (what the
// host's own annotations have) under the annotation's style id.
static ON_DimStyle nhd_style_of(const ONX_Model& m, const ON_Annotation& a) {
    const ON_UUID id = a.DimensionStyleId();
    const ON_ModelComponentReference ref = m.ComponentFromId(ON_ModelComponent::Type::DimStyle, id);
    if (const ON_DimStyle* s = ON_DimStyle::Cast(ref.ModelComponent())) return *s;
    ON_DimStyle s(ON_DimStyle::Default);
    s.SetId(id);
    return s;
}

static uint8_t* nhd_give_annotation(const ON_Annotation& a, size_t* size) {
    return give(archive_of(a), size);
}

// height > 0 and not the style's: the annotation's own text height (a style override).
static void nhd_height(ON_Annotation& a, const ON_DimStyle& style, double height) {
    if (!(height >= 0.0) || !std::isfinite(height)) throw std::runtime_error("a text height must be positive");
    if (height > 0.0 && height != style.TextHeight()) a.SetTextHeight(&style, height);
}

// The hatch pattern index of `id`: openNURBS' Solid (a system pattern, index -1) or a
// pattern of the opened file.
static int nhd_pattern_index(const ONX_Model& m, const uint8_t* id16) {
    ON_UUID id; std::memcpy(&id, id16, 16);
    if (id == ON_HatchPattern::Solid.Id()) return ON_HatchPattern::Solid.Index();
    const ON_ModelComponent* c = m.ComponentFromId(ON_ModelComponent::Type::HatchPattern, id).ModelComponent();
    if (!c) throw std::runtime_error("no such hatch pattern");
    return c->Index();
}

static ON_UUID nhd_pattern_id(const ONX_Model& m, int index) {
    if (index == ON_HatchPattern::Solid.Index()) return ON_HatchPattern::Solid.Id();
    const ON_ModelComponent* c = m.ComponentFromIndex(ON_ModelComponent::Type::HatchPattern, index).ModelComponent();
    return c ? c->Id() : ON_nil_uuid;
}

extern "C" {

uint8_t* nhd_build_text(const uint8_t* style16, double text_height, double arrow_size, const double* plane9,
                        const char* text, size_t n, double height, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        const ON_DimStyle style = nhd_parent_style(style16, text_height, arrow_size);
        const ON_wString t = nhd_plain(text, n);
        if (t.IsEmpty()) throw std::runtime_error("a text needs some text");
        ON_Text a;
        if (!a.Create(static_cast<const wchar_t*>(t), &style, nhd_plane(plane9)))
            throw std::runtime_error("openNURBS refused the text");
        nhd_height(a, style, height);
        r = nhd_give_annotation(a, size);
    });
    return r;
}

uint8_t* nhd_build_text_dot_v1(const double* point, const char* text, size_t n, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        ON_TextDot dot;
        dot.SetCenterPoint(ON_3dPoint(point[0], point[1], point[2]));
        dot.SetPrimaryText(nhd_plain(text, n));
        if (!dot.IsValid()) throw std::runtime_error("invalid text dot");
        r = give(archive_of(dot), size);
    });
    return r;
}

uint8_t* nhd_build_leader(const uint8_t* style16, double text_height, double arrow_size, const double* plane9,
                          const double* points, uint32_t count, const char* text, size_t n, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        if (count < 2) throw std::runtime_error("a leader needs at least two points");
        const ON_DimStyle style = nhd_parent_style(style16, text_height, arrow_size);
        std::vector<ON_3dPoint> p;
        for (uint32_t i = 0; i < count; ++i) p.emplace_back(points[3 * i], points[3 * i + 1], points[3 * i + 2]);
        const ON_wString t = nhd_plain(text, n);
        ON_Leader a;
        if (!a.Create(static_cast<const wchar_t*>(t), &style, static_cast<int>(count), p.data(), nhd_plane(plane9), false, 0.0))
            throw std::runtime_error("openNURBS refused the leader");
        r = nhd_give_annotation(a, size);
    });
    return r;
}

// kind: 0 linear (along the plane's x axis), 1 aligned, 2 radius, 3 diameter, 4 angular,
// 5 ordinate measuring along the plane's x axis, 6 ordinate along its y axis.
// p (4 points): linear/aligned: ext0, ext1, dimension line point; radial: center, point on
// the circle, dimension line point; angular: center, point on ray 1, point on ray 2, arc point.
uint8_t* nhd_build_dimension(const uint8_t* style16, double text_height, double arrow_size, const double* plane9,
                             uint32_t kind, const double* p12, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        const ON_DimStyle style = nhd_parent_style(style16, text_height, arrow_size);
        const ON_Plane plane = nhd_plane(plane9);
        ON_3dPoint p[4];
        for (int i = 0; i < 4; ++i) p[i] = ON_3dPoint(p12[3 * i], p12[3 * i + 1], p12[3 * i + 2]);
        switch (kind) {
        case 0: case 1: {
            ON_DimLinear d;
            const bool ok = kind == 0
                ? d.Create(ON::AnnotationType::Rotated, style.Id(), plane, plane.xaxis, p[0], p[1], p[2], 0.0)
                : p[0].DistanceTo(p[1]) > ON_ZERO_TOLERANCE &&
                      ON_DimLinear::CreateAligned(p[0], p[1], p[2], plane.zaxis, style.Id(), &d) != nullptr;
            if (!ok) throw std::runtime_error("openNURBS refused the linear dimension");
            r = nhd_give_annotation(d, size);
            break;
        }
        case 2: case 3: {
            ON_DimRadial d;
            if (p[0].DistanceTo(p[1]) <= ON_ZERO_TOLERANCE ||
                !d.Create(kind == 2 ? ON::AnnotationType::Radius : ON::AnnotationType::Diameter, style.Id(), plane, p[0], p[1], p[2]))
                throw std::runtime_error("openNURBS refused the radial dimension");
            r = nhd_give_annotation(d, size);
            break;
        }
        case 4: {
            ON_DimAngular d;
            if (!d.Create(style.Id(), plane, plane.xaxis, p[0], p[1], p[2], p[3]))
                throw std::runtime_error("openNURBS refused the angular dimension");
            r = nhd_give_annotation(d, size);
            break;
        }
        case 5: case 6: {
            // Ordinate (#1429): p = base point, defining point, leader point, (kink offset 1, 2, -).
            // MEASURED (openNURBS source): Create ignores its direction argument, so the
            // direction is set afterwards (else it is implied by the leader).
            ON_DimOrdinate d;
            const ON_DimOrdinate::MeasuredDirection dir =
                kind == 5 ? ON_DimOrdinate::MeasuredDirection::Xaxis : ON_DimOrdinate::MeasuredDirection::Yaxis;
            if (!std::isfinite(p[3].x) || !std::isfinite(p[3].y) ||
                !d.Create(style.Id(), plane, dir, p[0], p[1], p[2], p[3].x, p[3].y))
                throw std::runtime_error("openNURBS refused the ordinate dimension");
            d.SetMeasuredDirection(dir);
            r = nhd_give_annotation(d, size);
            break;
        }
        default: throw std::runtime_error("unknown dimension kind");
        }
    });
    return r;
}

// Replace the text of a text or leader; the parent style is the annotation's own.
uint8_t* nhd_edit_text(const uint8_t* bytes, size_t nb, double text_height, double arrow_size, const char* text, size_t n,
                       size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        auto o = object_from(Bytes(bytes, bytes + nb));
        ON_Annotation* a = ON_Annotation::Cast(o.get());
        if (ON_Dimension* d = ON_Dimension::Cast(a)) {
            // A dimension's text: "<>" stands for the measurement; RTF-escaped like a text's
            // (MEASURED: "{x} <>" displayed as "x 12.00").
            const ON_wString t = nhd_plain(text, n);
            d->SetUserText(static_cast<const wchar_t*>(t));
            r = nhd_give_annotation(*d, size);
            return;
        }
        if (!a || !(ON_Text::Cast(a) || ON_Leader::Cast(a))) throw std::runtime_error("only a text, leader or dimension has editable text");
        const ON_UUID sid = a->DimensionStyleId();
        const ON_DimStyle style = nhd_parent_style(reinterpret_cast<const uint8_t*>(&sid), text_height, arrow_size);
        const ON_wString t = nhd_plain(text, n);
        if (ON_Text::Cast(a) && t.IsEmpty()) throw std::runtime_error("a text needs some text");
        if (!a->ReplaceTextString(static_cast<const wchar_t*>(t), &style)) throw std::runtime_error("openNURBS refused the text");
        r = nhd_give_annotation(*a, size);
    });
    return r;
}

// MatchAnnotation (#1862): the annotation takes the dimension style `style16` (the
// document's style as host_document knows it: its text height and arrow size) and its
// own text height becomes `height` (0: none, the style's). Positions, text and every
// other property stay. A text dot or hatch is no annotation and is refused.
uint8_t* nhd_match_annotation(const uint8_t* bytes, size_t nb, const uint8_t* style16, double text_height,
                              double arrow_size, double height, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        auto o = object_from(Bytes(bytes, bytes + nb));
        ON_Annotation* a = ON_Annotation::Cast(o.get());
        if (!a) throw std::runtime_error("not an annotation");
        const ON_DimStyle style = nhd_parent_style(style16, text_height, arrow_size);
        a->ClearOverrideDimensionStyle();
        a->SetDimensionStyleId(style.Id());
        nhd_height(*a, style, height);
        r = nhd_give_annotation(*a, size);
    });
    return r;
}

// A dimension's text position (DimRecenterText): mode 0 puts the text back at its
// default point (SetUseDefaultTextPoint), mode 1 moves it to the plane point (x, y) as a
// dragged text is. Nothing else of the dimension changes.
uint8_t* nhd_dim_text_point(const uint8_t* bytes, size_t nb, uint32_t mode, double x, double y, size_t* size,
                            char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        auto o = object_from(Bytes(bytes, bytes + nb));
        ON_Dimension* d = ON_Dimension::Cast(o.get());
        if (!d) throw std::runtime_error("not a dimension");
        if (mode == 0) {
            d->SetUseDefaultTextPoint(true);
        } else if (mode == 1 && std::isfinite(x) && std::isfinite(y)) {
            d->Set2dTextPoint(ON_2dPoint(x, y));
            d->SetUseDefaultTextPoint(false);
        } else {
            throw std::runtime_error("unknown text point mode");
        }
        r = nhd_give_annotation(*d, size);
    });
    return r;
}

// A dimension's text position: u8 uses-default, then the text point (plane x, y).
uint8_t* nhd_dim_text_state(const uint8_t* bytes, size_t nb, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        auto o = object_from(Bytes(bytes, bytes + nb));
        const ON_Dimension* d = ON_Dimension::Cast(o.get());
        if (!d) throw std::runtime_error("not a dimension");
        Out out;
        const ON_2dPoint p = d->TextPoint();
        out.u8(d->UseDefaultTextPoint() ? 1 : 0); out.f64(p.x); out.f64(p.y);
        r = give(out.b, size);
    });
    return r;
}

// ScaleTextHeight (#1226): a text, leader or dimension with its own text height `height`
// (> 0; the style's height clears nothing, it is set as the annotation's own). The
// annotation plane, its points and text stay as they are.
uint8_t* nhd_set_text_height_v1(const uint8_t* bytes, size_t nb, double text_height, double arrow_size, double height,
                                size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        if (!(height > 0.0) || !std::isfinite(height)) throw std::runtime_error("a text height must be positive");
        auto o = object_from(Bytes(bytes, bytes + nb));
        ON_Annotation* a = ON_Annotation::Cast(o.get());
        if (!a) throw std::runtime_error("only a text, leader or dimension has a text height");
        const ON_UUID sid = a->DimensionStyleId();
        const ON_DimStyle style = nhd_parent_style(reinterpret_cast<const uint8_t*>(&sid), text_height, arrow_size);
        a->SetTextHeight(&style, height);
        r = nhd_give_annotation(*a, size);
    });
    return r;
}

// ScaleTextHeight (#1226): the annotation's model space scale (ON_DimStyle DimScale, as
// an override of its style) becomes `scale` (> 0). Its text height, plane, points and
// text stay; the drawn size is text height times model space scale.
uint8_t* nhd_set_model_scale_v1(const uint8_t* bytes, size_t nb, double text_height, double arrow_size, double scale,
                                size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        if (!(scale > 0.0) || !std::isfinite(scale)) throw std::runtime_error("a model space scale must be positive");
        auto o = object_from(Bytes(bytes, bytes + nb));
        ON_Annotation* a = ON_Annotation::Cast(o.get());
        if (!a) throw std::runtime_error("only a text, leader or dimension has a model space scale");
        const ON_UUID sid = a->DimensionStyleId();
        const ON_DimStyle style = nhd_parent_style(reinterpret_cast<const uint8_t*>(&sid), text_height, arrow_size);
        a->SetDimScale(&style, scale);
        r = nhd_give_annotation(*a, size);
    });
    return r;
}

// TextMask: an annotation's own text mask, as overrides of its dimension style. on 0: no
// mask, and the fill and margin stay as they are for the next time; on 1: fill 0 the view's
// background, 1 the colour rgb. A value the style has too is no override.
uint8_t* nhd_text_mask(const void* model, const uint8_t* bytes, size_t nb, uint32_t on, uint32_t fill, const uint8_t* rgb,
                       double margin, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        auto o = object_from(Bytes(bytes, bytes + nb));
        ON_Annotation* a = ON_Annotation::Cast(o.get());
        if (!a) throw std::runtime_error("only a text, leader or dimension has a text mask");
        const ON_DimStyle parent = nhd_style_of(static_cast<const Model*>(model)->model, *a);
        a->SetDrawTextMask(&parent, on != 0);
        if (on != 0) {
            if (fill > 1) throw std::runtime_error("unknown text mask fill");
            if (!(margin >= 0.0) || !std::isfinite(margin)) throw std::runtime_error("a text mask margin must be zero or more");
            a->SetMaskFillType(&parent, fill == 1 ? ON_TextMask::MaskType::MaskColor : ON_TextMask::MaskType::BackgroundColor);
            // Without a colour of its own the style's: no override that nothing shows is left.
            a->SetMaskColor(&parent, fill == 1 ? ON_Color(rgb[0], rgb[1], rgb[2]) : parent.MaskColor());
            a->SetMaskBorder(&parent, margin);
        }
        // Nothing overridden any more: no override style is left behind.
        if (!a->HasDimensionStyleOverrides()) a->ClearFieldOverride(ON_DimStyle::field::DrawMask);
        r = nhd_give_annotation(*a, size);
    });
    return r;
}

// A hatch of closed, coplanar boundary curves (outer first) kept as exact 2D curves in
// the hatch plane. plan: u32 count, then [u32 length, curve archive] each.
uint8_t* nhd_build_hatch(const void* model, const uint8_t* plan, size_t n, const uint8_t* pattern16, double rotation,
                         double scale, double tolerance, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        const ONX_Model& m = static_cast<const Model*>(model)->model;
        if (!(scale > 0.0) || !std::isfinite(rotation)) throw std::runtime_error("a hatch needs a positive scale and a finite rotation");
        In in{plan, n};
        // Plan v1: count, then the loops (the first is the outer boundary). Plan v2
        // (count 0xFFFFFFFF): count, then each loop's outer flag (u8) and archive --
        // several outer loops, each followed by its holes.
        uint32_t count = in.u32();
        const bool flagged = count == 0xFFFFFFFFu;
        if (flagged) count = in.u32();
        if (count == 0) throw std::runtime_error("a hatch needs a boundary");
        std::vector<std::unique_ptr<ON_Curve>> curves;
        std::vector<bool> outer;
        for (uint32_t i = 0; i < count; ++i) {
            outer.push_back(flagged ? in.u8() != 0 : i == 0);
            curves.push_back(typed_from<ON_Curve>(in.blob(), "a curve"));
        }
        if (!outer[0]) throw std::runtime_error("a hatch starts with an outer boundary");
        ON_Plane plane;
        if (!curves[0]->IsClosed() || !curves[0]->IsPlanar(&plane, tolerance))
            throw std::runtime_error("a hatch boundary must be a closed planar curve");
        ON_SimpleArray<const ON_Curve*> loops;
        for (const auto& c : curves) {
            if (!c->IsClosed()) throw std::runtime_error("a hatch boundary must be a closed planar curve");
            if (!c->IsInPlane(plane, tolerance)) throw std::runtime_error("the hatch boundaries are not in one plane");
            loops.Append(c.get());
        }
        // Loops are 2D curves in the hatch plane: the exact curve, moved into plane
        // coordinates (an affine change of basis: arcs and NURBS stay exact).
        ON_Xform to_plane;
        to_plane.ChangeBasis(ON_Plane::World_xy, plane);
        ON_Hatch h;
        h.SetPlane(plane);
        for (int i = 0; i < loops.Count(); ++i) {
            std::unique_ptr<ON_Curve> c2(loops[i]->DuplicateCurve());
            if (!c2 || !c2->Transform(to_plane) || !c2->ChangeDimension(2)) throw std::runtime_error("a hatch boundary cannot be moved into its plane");
            ON_HatchLoop* loop = new ON_HatchLoop(c2.release(), outer[i] ? ON_HatchLoop::ltOuter : ON_HatchLoop::ltInner);
            h.AddLoop(loop);
        }
        h.SetPatternIndex(nhd_pattern_index(m, pattern16));
        h.SetPatternRotation(rotation);
        h.SetPatternScale(scale);
        if (!h.IsValid()) throw std::runtime_error("openNURBS refused the hatch");
        r = give(archive_of(h), size);
    });
    return r;
}

uint8_t* nhd_edit_hatch(const void* model, const uint8_t* bytes, size_t nb, const uint8_t* pattern16, double rotation,
                        double scale, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        if (!(scale > 0.0) || !std::isfinite(rotation)) throw std::runtime_error("a hatch needs a positive scale and a finite rotation");
        auto h = typed_from<ON_Hatch>(Bytes(bytes, bytes + nb), "a hatch");
        h->SetPatternIndex(nhd_pattern_index(static_cast<const Model*>(model)->model, pattern16));
        h->SetPatternRotation(rotation);
        h->SetPatternScale(scale);
        r = give(archive_of(*h), size);
    });
    return r;
}

// HatchBase (#1902): the hatch with its pattern base point at world point (x, y, z),
// projected to the hatch plane (ON_Hatch::SetBasePoint). Boundaries are unchanged.
uint8_t* nhd_hatch_base_v1(const uint8_t* bytes, size_t nb, double x, double y, double z, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        if (!std::isfinite(x) || !std::isfinite(y) || !std::isfinite(z)) throw std::runtime_error("the base point is not finite");
        auto h = typed_from<ON_Hatch>(Bytes(bytes, bytes + nb), "a hatch");
        h->SetBasePoint(ON_3dPoint(x, y, z));
        r = give(archive_of(*h), size);
    });
    return r;
}

// kind u8 (1 text, 2 leader, 3 linear, 4 aligned, 5 radius, 6 diameter, 7 angular,
// 8 hatch, 9 ordinate); plain text; style id; measurement; horizontal and vertical
// alignment (u8); own text height (0: none); then for annotations: the annotation plane
// (origin, x, y), openNURBS' default text height and arrow size, and the definition
// points in world coordinates (u32 count, then x y z each):
//   linear/aligned: extension 1, extension 2, arrow 1, arrow 2, dimension line, text;
//   angular: centre, ray point 1, ray point 2, arrow 1, arrow 2, dimension line, text;
//   radius/diameter: centre, radius point, dimension line, knee;
//   ordinate: base, defining point, leader point, kink 1, kink 2;
//   leader: its points; text: none;
// then the text mask: drawn (u8), its own colour (u8, 0: the view's background), that
// colour (3 u8) and the margin.
// hatch: pattern id, rotation, scale, loop count, then per loop the curve class name,
// then u32 1 and the pattern base point (world x y z).
uint8_t* nhd_annotation_info(const void* model, const uint8_t* bytes, size_t nb, uint32_t units, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        auto o = object_from(Bytes(bytes, bytes + nb));
        Out out;
        if (const ON_Hatch* h = ON_Hatch::Cast(o.get())) {
            out.u8(8); out.str(L""); out.str(L""); out.id(ON_nil_uuid); out.f64(0.0); out.u8(0); out.u8(0); out.f64(0.0);
            out.id(nhd_pattern_id(static_cast<const Model*>(model)->model, h->PatternIndex()));
            out.f64(h->PatternRotation()); out.f64(h->PatternScale());
            out.u32(static_cast<uint32_t>(h->LoopCount()));
            for (int i = 0; i < h->LoopCount(); ++i) {
                const ON_Curve* c = h->Loop(i) ? h->Loop(i)->Curve() : nullptr;
                out.str(c ? ON_wString(c->ClassId()->ClassName()) : ON_wString(L""));
            }
            // The pattern base point (world), as the one definition point.
            const ON_3dPoint b = h->BasePoint();
            out.u32(1); out.f64(b.x); out.f64(b.y); out.f64(b.z);
            r = give(out.b, size);
            return;
        }
        const ON_Annotation* a = ON_Annotation::Cast(o.get());
        if (!a) throw std::runtime_error("not an annotation or a hatch");
        // First: asking for the style against another parent below drops equal overrides.
        const ON_DimStyle style = nhd_style_of(static_cast<const Model*>(model)->model, *a);
        const bool masked = a->DrawTextMask(&style);
        const bool mask_colored = a->MaskFillType(&style) == ON_TextMask::MaskType::MaskColor;
        const ON_Color mask_color = a->MaskColor(&style);
        const double mask_margin = a->MaskBorder(&style);
        const bool own_height = a->FieldIsOverridden(ON_DimStyle::field::TextHeight);
        uint8_t kind = 0;
        double measure = 0.0;
        switch (a->Type()) {
        case ON::AnnotationType::Text: kind = 1; break;
        case ON::AnnotationType::Leader: kind = 2; break;
        case ON::AnnotationType::Rotated: kind = 3; break;
        case ON::AnnotationType::Aligned: kind = 4; break;
        case ON::AnnotationType::Radius: kind = 5; break;
        case ON::AnnotationType::Diameter: kind = 6; break;
        case ON::AnnotationType::Angular: case ON::AnnotationType::Angular3pt: kind = 7; break;
        case ON::AnnotationType::Ordinate: kind = 9; break;
        default: throw std::runtime_error("not implemented yet: this annotation type");
        }
        if (const ON_Dimension* d = ON_Dimension::Cast(a)) measure = d->Measurement();
        ON::TextHorizontalAlignment hz; ON::TextVerticalAlignment vt;
        a->GetAlignment(hz, vt);
        const ON_Dimension* dim = ON_Dimension::Cast(a);
        ON_wString shown = a->PlainText();
        if (dim) {  // the dimension's own text, unescaped
            const ON_wString raw(dim->UserText());
            shown = ON_wString();
            for (int i = 0; i < raw.Length(); ++i) {
                if (raw[i] == L'\\' && i + 1 < raw.Length() && (raw[i + 1] == L'\\' || raw[i + 1] == L'{' || raw[i + 1] == L'}')) ++i;
                shown += raw[i];
            }
        }
        // The text as displayed (a dimension's rebuilt in its document units; the parent
        // style is openNURBS' default carrying the annotation's style id).
        if (dim) {
            ON_DimStyle parent(ON_DimStyle::Default);
            parent.SetId(a->DimensionStyleId());
            dim->UpdateDimensionText(ON::LengthUnitSystemFromUnsigned(units), &a->DimensionStyle(parent));
        }
        out.u8(kind); out.str(shown); out.str(a->PlainText()); out.id(a->DimensionStyleId()); out.f64(measure);
        out.u8(static_cast<uint8_t>(hz)); out.u8(static_cast<uint8_t>(vt));
        out.f64(own_height ? a->DimensionStyle(ON_DimStyle::Default).TextHeight() : 0.0);
        const ON_Plane& pl = a->Plane();
        for (const double v : {pl.origin.x, pl.origin.y, pl.origin.z, pl.xaxis.x, pl.xaxis.y, pl.xaxis.z, pl.yaxis.x, pl.yaxis.y, pl.yaxis.z}) out.f64(v);
        out.f64(ON_DimStyle::Default.TextHeight()); out.f64(ON_DimStyle::Default.ArrowSize());
        std::vector<ON_3dPoint> pts;
        auto ok = [](bool b) { if (!b) throw std::runtime_error("the dimension's points are not valid"); };
        if (const ON_DimLinear* d = ON_DimLinear::Cast(a)) {
            pts.resize(6); ok(d->Get3dPoints(&pts[0], &pts[1], &pts[2], &pts[3], &pts[4], &pts[5]));
        } else if (const ON_DimAngular* d = ON_DimAngular::Cast(a)) {
            pts.resize(7); ok(d->Get3dPoints(&pts[0], &pts[1], &pts[2], &pts[3], &pts[4], &pts[5], &pts[6]));
        } else if (const ON_DimRadial* d = ON_DimRadial::Cast(a)) {
            pts.resize(4); ok(d->Get3dPoints(&pts[0], &pts[1], &pts[2], &pts[3]));
        } else if (const ON_DimOrdinate* d = ON_DimOrdinate::Cast(a)) {
            pts.resize(5); ok(d->Get3dPoints(&pts[0], &pts[1], &pts[2], &pts[3], &pts[4]));
        } else if (const ON_Leader* l = ON_Leader::Cast(a)) {
            for (ON__UINT32 i = 0; i < l->PointCount(); ++i) {
                ON_3dPoint p; ok(l->Point3d(static_cast<int>(i), p)); pts.push_back(p);
            }
        }
        out.u32(static_cast<uint32_t>(pts.size()));
        for (const ON_3dPoint& p : pts) { out.f64(p.x); out.f64(p.y); out.f64(p.z); }
        // The model space scale: the annotation's own (an override), else 1 (OURS: the
        // host's styles carry no DimScale of their own).
        out.f64(a->HasDimensionStyleOverrides() ? a->DimensionStyle(ON_DimStyle::Default).DimScale() : 1.0);
        out.u8(masked ? 1 : 0); out.u8(mask_colored ? 1 : 0);
        out.u8(static_cast<uint8_t>(mask_color.Red())); out.u8(static_cast<uint8_t>(mask_color.Green()));
        out.u8(static_cast<uint8_t>(mask_color.Blue())); out.f64(mask_margin);
        r = give(out.b, size);
    });
    return r;
}

}  // extern "C"

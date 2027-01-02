// SPDX-License-Identifier: GPL-3.0-or-later
// Exact geometry for display (included by hostdoc.cpp): an object's archive decoded to its
// NURBS data -- curves, surfaces, brep faces with EVERY trim loop (outer and inner, with
// their 2-D parameter-space trims), edges, meshes and points. Nothing is tessellated here;
// the renderer samples these for display only.
namespace {

enum DisplayKind : uint32_t { D_NONE = 0, D_CURVE = 1, D_BREP = 2, D_MESH = 3, D_POINT = 4, D_POINTS = 5, D_SURFACE = 6, D_ANNOTATION = 7, D_HATCH = 8, D_CLIPPING_PLANE = 9, D_LIGHT = 10, D_DETAIL = 11 };
// Annotation kinds in a D_ANNOTATION record.
enum AnnotationKind : uint8_t { A_TEXT = 1, A_LEADER = 2, A_LINEAR_DIMENSION = 3, A_OTHER_DIMENSION = 4, A_TEXT_DOT = 5 };

bool put_nurbs_curve(Out& o, const ON_Curve* curve, bool reverse) {
    ON_NurbsCurve nc;
    if (!curve || !curve->GetNurbForm(nc) || nc.m_dim < 2 || nc.m_dim > 3) return false;
    if (reverse) nc.Reverse();
    o.u32(static_cast<uint32_t>(nc.m_dim));
    o.u32(static_cast<uint32_t>(nc.m_order));
    o.u32(static_cast<uint32_t>(nc.m_cv_count));
    o.u8(nc.m_is_rat ? 1 : 0);
    for (int i = 0; i < nc.KnotCount(); ++i) o.f64(nc.m_knot[i]);
    for (int i = 0; i < nc.m_cv_count; ++i) {
        ON_4dPoint cv;
        nc.GetCV(i, cv);   // homogeneous; w = 1 when not rational
        o.f64(cv.x); o.f64(cv.y); o.f64(nc.m_dim > 2 ? cv.z : 0.0); o.f64(cv.w);
    }
    return true;
}

bool put_nurbs_surface(Out& o, const ON_Surface* surface) {
    ON_NurbsSurface ns;
    if (!surface || !surface->GetNurbForm(ns) || ns.m_dim != 3) return false;
    o.u32(static_cast<uint32_t>(ns.m_order[0])); o.u32(static_cast<uint32_t>(ns.m_order[1]));
    o.u32(static_cast<uint32_t>(ns.m_cv_count[0])); o.u32(static_cast<uint32_t>(ns.m_cv_count[1]));
    o.u8(ns.m_is_rat ? 1 : 0);
    for (int d = 0; d < 2; ++d) for (int i = 0; i < ns.KnotCount(d); ++i) o.f64(ns.m_knot[d][i]);
    for (int i = 0; i < ns.m_cv_count[0]; ++i)
        for (int j = 0; j < ns.m_cv_count[1]; ++j) {
            ON_4dPoint cv;
            ns.GetCV(i, j, cv);
            o.f64(cv.x); o.f64(cv.y); o.f64(cv.z); o.f64(cv.w);
        }
    return true;
}

void put_display_brep(Out& o, const ON_Brep& brep) {
    o.u32(static_cast<uint32_t>(brep.m_F.Count()));
    for (int fi = 0; fi < brep.m_F.Count(); ++fi) {
        const ON_BrepFace& face = brep.m_F[fi];
        if (!put_nurbs_surface(o, face.SurfaceOf())) throw std::runtime_error("a brep face surface has no NURBS form");
        o.u8(face.IsPlanar() ? 1 : 0);
        o.u8(face.m_bRev ? 1 : 0);
        o.u32(static_cast<uint32_t>(face.m_li.Count()));
        for (int li = 0; li < face.m_li.Count(); ++li) {
            const ON_BrepLoop& loop = brep.m_L[face.m_li[li]];
            o.u8(static_cast<uint8_t>(loop.m_type));   // ON_BrepLoop::TYPE: 1 outer, 2 inner, 3 slit, 4 crvonsrf
            o.u32(static_cast<uint32_t>(loop.m_ti.Count()));
            for (int ti = 0; ti < loop.m_ti.Count(); ++ti) {
                const ON_BrepTrim& trim = brep.m_T[loop.m_ti[ti]];
                o.i32(trim.m_ei);          // -1: singular trim (a sphere pole), no 3-D edge
                o.u8(trim.m_bRev3d ? 1 : 0);
                if (!put_nurbs_curve(o, &trim, false)) throw std::runtime_error("a brep trim has no NURBS form");
            }
        }
    }
    o.u32(static_cast<uint32_t>(brep.m_E.Count()));
    for (int ei = 0; ei < brep.m_E.Count(); ++ei)
        if (!put_nurbs_curve(o, &brep.m_E[ei], false)) throw std::runtime_error("a brep edge has no NURBS form");
}

// An annotation's text and placement: plain text, plane (origin, x, y), the measured value
// of a dimension (NaN otherwise) and its defining 3-D points: a leader's points; a linear
// dimension's two definition points, arrow points, dimension-line point and text point;
// another dimension's text point; a text dot's centre.
void put_annotation(Out& o, uint8_t kind, const ON_wString& text, const ON_Plane& plane,
                    double measurement, const ON_SimpleArray<ON_3dPoint>& points) {
    o.u8(kind);
    o.str(text);
    for (const ON_3dPoint& p : {plane.origin, ON_3dPoint(plane.xaxis), ON_3dPoint(plane.yaxis)}) { o.f64(p.x); o.f64(p.y); o.f64(p.z); }
    o.f64(measurement);
    o.u32(static_cast<uint32_t>(points.Count()));
    for (int i = 0; i < points.Count(); ++i) { o.f64(points[i].x); o.f64(points[i].y); o.f64(points[i].z); }
}

// A clipping plane (ON_ClippingPlaneSurface): its plane (origin, x, y, z = normal), its
// extents along x and y, whether it is enabled and the viewport ids it clips. openNURBS
// (ON_ClippingPlaneInfo): a point is visible where the plane equation is <= 0, so the
// side the normal points to is clipped away.

void put_clipping_plane(Out& o, const ON_ClippingPlaneSurface& s) {
    const ON_Plane& pl = s.m_clipping_plane.m_plane;
    put_p3(o, pl.origin); put_p3(o, ON_3dPoint(pl.xaxis)); put_p3(o, ON_3dPoint(pl.yaxis)); put_p3(o, ON_3dPoint(pl.zaxis));
    const ON_Interval u = s.Extents(0), v = s.Extents(1);
    o.f64(u[0]); o.f64(u[1]); o.f64(v[0]); o.f64(v[1]);
    o.u8(s.m_clipping_plane.m_bEnabled ? 1 : 0);
    const ON_UuidList& ids = s.m_clipping_plane.m_viewport_ids;
    o.u32(static_cast<uint32_t>(ids.Count()));
    for (int i = 0; i < ids.Count(); ++i) o.id(ids.Array()[i]);
    // Custom depth (ON_ClippingPlane DepthEnabled / Depth): the visible thickness.
    o.u8(s.m_clipping_plane.DepthEnabled() ? 1 : 0);
    o.f64(s.m_clipping_plane.Depth());
    // Objects Clipped (ON_ClippingPlane participation lists): enabled, exclusion, the
    // object ids and the layer indices.
    const ON_ClippingPlane& c = s.m_clipping_plane;
    o.u8(c.ParticipationListsEnabled() ? 1 : 0);
    o.u8(c.ClipParticipationListsAreExclusionLists() ? 1 : 0);
    const ON_UuidList* objs = c.ObjectClipParticipationList();
    const int no = objs ? objs->Count() : 0;
    o.u32(static_cast<uint32_t>(no));
    for (int i = 0; i < no; ++i) o.id(objs->Array()[i]);
    const ON_SimpleArray<int>* lays = c.LayerClipParticipationList();
    const int nl = lays ? lays->Count() : 0;
    o.u32(static_cast<uint32_t>(nl));
    for (int i = 0; i < nl; ++i) o.i32((*lays)[i]);
}

// A light: its style (ON::light_style), on/off, location, direction, length and width
// (rectangular lights), spot angle (radians), diffuse colour, intensity and name.
void put_light(Out& o, const ON_Light& l) {
    o.u32(static_cast<uint32_t>(l.Style()));
    o.u8(l.IsEnabled() ? 1 : 0);
    put_p3(o, l.Location()); put_p3(o, ON_3dPoint(l.Direction()));
    put_p3(o, ON_3dPoint(l.Length())); put_p3(o, ON_3dPoint(l.Width()));
    o.f64(l.SpotAngleRadians());
    o.color(l.Diffuse());
    o.f64(l.Intensity());
    o.str(l.LightName());
}

// A layout's detail (#1778): its rectangle on the page (left, bottom, right, top, in the
// page's unit), the page length : model length it is locked at (0: none) and its view.
void put_detail(Out& o, const ON_DetailView& d) {
    const ON_BoundingBox b = d.m_boundary.BoundingBox();
    o.f64(b.m_min.x); o.f64(b.m_min.y); o.f64(b.m_max.x); o.f64(b.m_max.y);
    o.f64(d.m_page_per_model_ratio);
    put_view(o, d.m_view);
}

// Onto `d`: what the record does not carry is kept, and so is a border of the same size.
void take_detail(In& in, ON_DetailView* d) {
    const double l = in.f64(), b = in.f64(), r = in.f64(), t = in.f64();
    d->m_page_per_model_ratio = in.f64();
    const ON_UUID named = d->m_view.m_named_view_id;
    take_view(in, d->m_view);
    d->m_view.m_named_view_id = named;
    d->m_view.m_display_mode_id = in.id();
    d->m_view.m_view_type = ON::nested_view_type;
    const ON_BoundingBox old = d->m_boundary.BoundingBox();
    if (!old.IsValid() || old.m_min.x != l || old.m_min.y != b || old.m_max.x != r || old.m_max.y != t) {
        const double x[5] = {l, r, r, l, l}, y[5] = {b, b, t, t, b};
        d->m_boundary.Create(3, false, 2, 5);
        for (int i = 0; i < 5; ++i) { d->m_boundary.SetCV(i, ON_3dPoint(x[i], y[i], 0.0)); d->m_boundary.SetKnot(i, i); }
    }
    ON_wString why; ON_TextLog log(why);
    if (!(r > l) || !(t > b) || !d->IsValid(&log)) throw std::runtime_error("the detail is not valid: " + log_string(why));
}

}  // namespace

// A detail, clipping plane or light archive from its display record (the D_DETAIL /
// D_CLIPPING_PLANE / D_LIGHT payload, without the kind), applied onto `base` (an archive of the same class)
// when one is given so fields the record does not carry are kept.
extern "C" uint8_t* nhd_special_make(uint32_t kind, const uint8_t* base, size_t nb,
                                     const uint8_t* rec, size_t n, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        In in{rec, n};
        if (kind == D_DETAIL) {
            const auto d = nb ? typed_from<ON_DetailView>(Bytes(base, base + nb), "detail") : std::make_unique<ON_DetailView>();
            take_detail(in, d.get());
            if (in.at != n) throw std::runtime_error("detail record has trailing bytes");
            r = give(archive_of(*d), size);
        } else if (kind == D_CLIPPING_PLANE) {
            std::unique_ptr<ON_ClippingPlaneSurface> s = nb
                ? typed_from<ON_ClippingPlaneSurface>(Bytes(base, base + nb), "clipping plane")
                : std::make_unique<ON_ClippingPlaneSurface>();
            const ON_3dPoint origin = take_p3(in);
            const ON_3dVector x(take_p3(in)), y(take_p3(in));
            take_p3(in);  // the normal: x cross y
            ON_Plane pl(origin, x, y);
            if (!pl.IsValid()) throw std::runtime_error("the clipping plane is not a valid plane");
            const double u0 = in.f64(), u1 = in.f64(), v0 = in.f64(), v1 = in.f64();
            if (!(u1 > u0) || !(v1 > v0)) throw std::runtime_error("the clipping plane has no size");
            s->m_plane = pl;
            s->SetExtents(0, ON_Interval(u0, u1), true);
            s->SetExtents(1, ON_Interval(v0, v1), true);
            s->SetDomain(0, u0, u1); s->SetDomain(1, v0, v1);
            s->m_clipping_plane.m_plane = pl;
            s->m_clipping_plane.m_bEnabled = in.u8() != 0;
            s->m_clipping_plane.m_viewport_ids.Empty();
            const uint32_t k = in.u32();
            for (uint32_t i = 0; i < k; ++i) s->m_clipping_plane.m_viewport_ids.AddUuid(in.id(), true);
            s->m_clipping_plane.SetDepthEnabled(in.u8() != 0);
            s->m_clipping_plane.SetDepth(in.f64());
            const bool lists_on = in.u8() != 0, exclusion = in.u8() != 0;
            ON_SimpleArray<ON_UUID> objs;
            for (uint32_t i = 0, no = in.u32(); i < no; ++i) objs.Append(in.id());
            ON_SimpleArray<int> lays;
            for (uint32_t i = 0, nl = in.u32(); i < nl; ++i) lays.Append(in.i32());
            s->m_clipping_plane.SetParticipationLists(&objs, &lays, exclusion);
            s->m_clipping_plane.SetParticipationListsEnabled(lists_on);
            if (in.at != n) throw std::runtime_error("clipping plane record has trailing bytes");
            if (!s->IsValid()) throw std::runtime_error("the clipping plane is not valid");
            r = give(archive_of(*s), size);
        } else if (kind == D_LIGHT) {
            std::unique_ptr<ON_Light> l = nb ? typed_from<ON_Light>(Bytes(base, base + nb), "light")
                                             : std::make_unique<ON_Light>();
            const uint32_t style = in.u32();
            if (style != ON::world_directional_light && style != ON::world_point_light
                && style != ON::world_spot_light && style != ON::world_rectangular_light
                && style != ON::world_linear_light)
                throw std::runtime_error("not implemented yet: a light of this style");
            l->SetStyle(ON::LightStyle(style));
            l->Enable(in.u8() != 0);
            l->SetLocation(take_p3(in));
            l->SetDirection(ON_3dVector(take_p3(in)));
            l->SetLength(ON_3dVector(take_p3(in)));
            l->SetWidth(ON_3dVector(take_p3(in)));
            l->SetSpotAngleRadians(in.f64());
            l->SetDiffuse(in.color());
            l->SetIntensity(in.f64());
            l->SetLightName(static_cast<const wchar_t*>(in.str()));
            if (in.at != n) throw std::runtime_error("light record has trailing bytes");
            if (!l->IsValid()) throw std::runtime_error("the light is not valid");
            r = give(archive_of(*l), size);
        } else {
            throw std::runtime_error("unknown special object kind");
        }
    });
    return r;
}

namespace {

Bytes display_of(const ON_Geometry& g) {
    Out o;
    o.bytes("NHG1", 4);
    if (const ON_DetailView* d = ON_DetailView::Cast(&g)) {
        o.u32(D_DETAIL);
        put_detail(o, *d);
    } else if (const ON_ClippingPlaneSurface* cp = ON_ClippingPlaneSurface::Cast(&g)) {
        o.u32(D_CLIPPING_PLANE);
        put_clipping_plane(o, *cp);
    } else if (const ON_Light* light = ON_Light::Cast(&g)) {
        o.u32(D_LIGHT);
        put_light(o, *light);
    } else if (const ON_Curve* c = ON_Curve::Cast(&g)) {
        o.u32(D_CURVE);
        if (!put_nurbs_curve(o, c, false)) throw std::runtime_error("the curve has no NURBS form");
    } else if (const ON_Brep* b = ON_Brep::Cast(&g)) {
        o.u32(D_BREP);
        put_display_brep(o, *b);
    } else if (const ON_Mesh* m = ON_Mesh::Cast(&g)) {
        o.u32(D_MESH);
        o.u32(static_cast<uint32_t>(m->m_V.Count()));
        for (int i = 0; i < m->m_V.Count(); ++i) { const ON_3dPoint p = m->Vertex(i); o.f64(p.x); o.f64(p.y); o.f64(p.z); }
        Out tris; uint32_t n = 0;
        for (int i = 0; i < m->m_F.Count(); ++i) {
            const ON_MeshFace& f = m->m_F[i];
            tris.u32(f.vi[0]); tris.u32(f.vi[1]); tris.u32(f.vi[2]); ++n;
            if (f.IsQuad()) { tris.u32(f.vi[0]); tris.u32(f.vi[2]); tris.u32(f.vi[3]); ++n; }
        }
        o.u32(n); o.bytes(tris.b.data(), tris.b.size());
    } else if (const ON_Point* p = ON_Point::Cast(&g)) {
        o.u32(D_POINT); o.f64(p->point.x); o.f64(p->point.y); o.f64(p->point.z);
    } else if (const ON_PointCloud* pc = ON_PointCloud::Cast(&g)) {
        o.u32(D_POINTS); o.u32(static_cast<uint32_t>(pc->m_P.Count()));
        for (int i = 0; i < pc->m_P.Count(); ++i) { o.f64(pc->m_P[i].x); o.f64(pc->m_P[i].y); o.f64(pc->m_P[i].z); }
    } else if (const ON_Surface* s = ON_Surface::Cast(&g); s && !ON_Extrusion::Cast(&g)) {
        o.u32(D_SURFACE);
        if (!put_nurbs_surface(o, s)) throw std::runtime_error("the surface has no NURBS form");
    } else if (const ON_TextDot* dot = ON_TextDot::Cast(&g)) {
        o.u32(D_ANNOTATION);
        ON_Plane plane = ON_Plane::World_xy; plane.SetOrigin(dot->CenterPoint());
        ON_SimpleArray<ON_3dPoint> pts; pts.Append(dot->CenterPoint());
        put_annotation(o, A_TEXT_DOT, ON_wString(dot->PrimaryText()), plane, ON_DBL_QNAN, pts);
    } else if (const ON_Annotation* an = ON_Annotation::Cast(&g)) {
        o.u32(D_ANNOTATION);
        ON_SimpleArray<ON_3dPoint> pts;
        double measurement = ON_DBL_QNAN;
        uint8_t kind = A_TEXT;
        if (const ON_Leader* leader = ON_Leader::Cast(an)) {
            kind = A_LEADER;
            for (int i = 0; i < static_cast<int>(leader->PointCount()); ++i) {
                ON_3dPoint p; if (!leader->Point3d(i, p)) throw std::runtime_error("the leader point cannot be read");
                pts.Append(p);
            }
        } else if (const ON_DimLinear* lin = ON_DimLinear::Cast(an)) {
            kind = A_LINEAR_DIMENSION;
            ON_3dPoint p[6];
            if (!lin->Get3dPoints(&p[0], &p[1], &p[2], &p[3], &p[4], &p[5])) throw std::runtime_error("the dimension points cannot be read");
            pts.Append(6, p);
            measurement = lin->Measurement();
        } else if (const ON_Dimension* dim = ON_Dimension::Cast(an)) {
            kind = A_OTHER_DIMENSION;
            pts.Append(an->Plane().PointAt(dim->TextPoint().x, dim->TextPoint().y));
            measurement = dim->Measurement();
        } else if (!ON_Text::Cast(an)) {
            throw std::runtime_error("unknown annotation class " + std::string(ON_String(ON_wString(g.ClassId()->ClassName())).Array()));
        }
        put_annotation(o, kind, an->PlainText(), an->Plane(), measurement, pts);
    } else if (const ON_Hatch* h = ON_Hatch::Cast(&g)) {
        // Its plane and every boundary loop (outer flag + exact 3-D NURBS curve); the
        // fill is triangulated by the renderer for display only.
        o.u32(D_HATCH);
        const ON_Plane& pl = h->Plane();
        for (const ON_3dVector& v : {ON_3dVector(pl.origin), pl.xaxis, pl.yaxis}) { o.f64(v.x); o.f64(v.y); o.f64(v.z); }
        o.u32(static_cast<uint32_t>(h->LoopCount()));
        for (int i = 0; i < h->LoopCount(); ++i) {
            std::unique_ptr<ON_Curve> c(h->LoopCurve3d(i));
            o.u8(h->Loop(i) && h->Loop(i)->Type() == ON_HatchLoop::ltOuter ? 1 : 0);
            if (!put_nurbs_curve(o, c.get(), false)) throw std::runtime_error("a hatch loop has no NURBS form");
        }
    } else if (g.HasBrepForm()) {
        // Extrusions, SubD and other brep-capable objects: their exact brep form.
        std::unique_ptr<ON_Brep> form(g.BrepForm(nullptr));
        if (!form) throw std::runtime_error("the object has no brep form");
        o.u32(D_BREP);
        put_display_brep(o, *form);
    } else {
        o.u32(D_NONE);
        o.str(ON_wString(g.ClassId()->ClassName()));
    }
    return o.b;
}

}  // namespace

extern "C" uint8_t* nhd_display(const uint8_t* bytes, size_t n, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        auto g = typed_from<ON_Geometry>(Bytes(bytes, bytes + n), "geometry");
        r = give(display_of(*g), size);
    });
    return r;
}

// A polycurve's leaf segments (nested polycurves flattened), in order, each as
// [f64 t0][f64 t1][u32 degree]: its interval of the polycurve's parameter and the degree
// of its own NURBS form (a line or polyline segment is degree 1). Read for display only:
// which control-polygon spans lie on the curve. Not a polycurve: an error.
void put_leaves(Out& o, uint32_t& count, const ON_PolyCurve& pc, double a, double b) {
    const ON_Interval whole = pc.Domain();
    for (int i = 0; i < pc.Count(); ++i) {
        const ON_Interval d = pc.SegmentDomain(i);
        const double t0 = a + (b - a) * whole.NormalizedParameterAt(d[0]);
        const double t1 = a + (b - a) * whole.NormalizedParameterAt(d[1]);
        const ON_Curve* c = pc.SegmentCurve(i);
        if (!c) throw std::runtime_error("a polycurve segment is missing");
        if (const ON_PolyCurve* sub = ON_PolyCurve::Cast(c)) {
            put_leaves(o, count, *sub, t0, t1);
            continue;
        }
        o.f64(t0); o.f64(t1); o.u32(static_cast<uint32_t>(c->Degree()));
        ++count;
    }
}

extern "C" uint8_t* nhd_polycurve_leaves(const uint8_t* bytes, size_t n, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        auto g = typed_from<ON_Geometry>(Bytes(bytes, bytes + n), "geometry");
        const ON_PolyCurve* pc = ON_PolyCurve::Cast(g.get());
        if (!pc) throw std::runtime_error("not a polycurve");
        Out body;
        uint32_t count = 0;
        put_leaves(body, count, *pc, pc->Domain()[0], pc->Domain()[1]);
        Out o;
        o.u32(count);
        o.b.insert(o.b.end(), body.b.begin(), body.b.end());
        r = give(o.b, size);
    });
    return r;
}

// Builders: a point, a box brep, a brep of one untrimmed surface, and a planar face
// bounded by closed curves (the first the outer boundary, the rest holes).
extern "C" uint8_t* nhd_build_point(const double* xyz, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] { ON_Point p(ON_3dPoint(xyz[0], xyz[1], xyz[2])); r = give(archive_of(p), size); });
    return r;
}

// A point cloud (ON_PointCloud) of n points, with optional per-point colours (r, g, b
// bytes; ON_Color alpha 0 = opaque) and normals. Every value is kept exactly.
extern "C" uint8_t* nhd_build_point_cloud(const double* xyz, size_t n, const uint8_t* rgb,
                                          const double* normals, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        if (n == 0) throw std::runtime_error("a point cloud needs at least one point");
        ON_PointCloud pc;
        pc.m_P.Reserve(static_cast<int>(n));
        for (size_t i = 0; i < n; ++i) pc.m_P.Append(ON_3dPoint(xyz[3 * i], xyz[3 * i + 1], xyz[3 * i + 2]));
        if (rgb) for (size_t i = 0; i < n; ++i) pc.m_C.Append(ON_Color(rgb[3 * i], rgb[3 * i + 1], rgb[3 * i + 2]));
        if (normals) for (size_t i = 0; i < n; ++i) pc.m_N.Append(ON_3dVector(normals[3 * i], normals[3 * i + 1], normals[3 * i + 2]));
        pc.InvalidateBoundingBox();
        r = give(archive_of(pc), size);
    });
    return r;
}

// A point cloud's contents: u32 n, u8 has colours, u8 has normals, n points (3 f64),
// then n colours (r, g, b u8) and n normals (3 f64) when present.
extern "C" uint8_t* nhd_point_cloud_parts(const uint8_t* bytes, size_t n, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        auto pc = typed_from<ON_PointCloud>(Bytes(bytes, bytes + n), "a point cloud");
        const int count = pc->m_P.Count();
        const bool c = pc->m_C.Count() == count && count > 0, nn = pc->m_N.Count() == count && count > 0;
        Out o;
        o.u32(static_cast<uint32_t>(count)); o.u8(c ? 1 : 0); o.u8(nn ? 1 : 0);
        for (int i = 0; i < count; ++i) { o.f64(pc->m_P[i].x); o.f64(pc->m_P[i].y); o.f64(pc->m_P[i].z); }
        if (c) for (int i = 0; i < count; ++i) { o.u8(pc->m_C[i].Red()); o.u8(pc->m_C[i].Green()); o.u8(pc->m_C[i].Blue()); }
        if (nn) for (int i = 0; i < count; ++i) { o.f64(pc->m_N[i].x); o.f64(pc->m_N[i].y); o.f64(pc->m_N[i].z); }
        r = give(o.b, size);
    });
    return r;
}

// A mesh's vertices as point cloud parts (the nhd_point_cloud_parts layout): every
// vertex exactly (double precision when the mesh has it), with its vertex colours and
// vertex normals when the mesh stores one per vertex (PointCloud from a mesh).
extern "C" uint8_t* nhd_mesh_point_parts(const uint8_t* bytes, size_t n, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        auto m = typed_from<ON_Mesh>(Bytes(bytes, bytes + n), "a mesh");
        const int count = m->VertexCount();
        const bool c = m->m_C.Count() == count && count > 0, nn = m->HasVertexNormals();
        Out o;
        o.u32(static_cast<uint32_t>(count)); o.u8(c ? 1 : 0); o.u8(nn ? 1 : 0);
        for (int i = 0; i < count; ++i) { const ON_3dPoint p = m->Vertex(i); o.f64(p.x); o.f64(p.y); o.f64(p.z); }
        if (c) for (int i = 0; i < count; ++i) { o.u8(m->m_C[i].Red()); o.u8(m->m_C[i].Green()); o.u8(m->m_C[i].Blue()); }
        if (nn) for (int i = 0; i < count; ++i) { const ON_3dVector v(m->m_N[i]); o.f64(v.x); o.f64(v.y); o.f64(v.z); }
        r = give(o.b, size);
    });
    return r;
}

extern "C" uint8_t* nhd_build_box(const double* corners24, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        ON_3dPoint c[8];
        for (int i = 0; i < 8; ++i) c[i] = ON_3dPoint(corners24[3 * i], corners24[3 * i + 1], corners24[3 * i + 2]);
        std::unique_ptr<ON_Brep> b(ON_BrepBox(c));
        if (!b || !b->IsValid()) throw std::runtime_error("the box corners do not make a valid box");
        r = give(archive_of(*b), size);
    });
    return r;
}

extern "C" uint8_t* nhd_build_surface_brep(const uint8_t* bytes, size_t n, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        auto s = typed_from<ON_Surface>(Bytes(bytes, bytes + n), "a surface");
        std::unique_ptr<ON_Brep> b(ON_Brep::New());
        ON_Surface* raw = s.release();
        if (!b->Create(raw)) { delete raw; throw std::runtime_error("the surface does not make a brep"); }
        if (!b->IsValid()) throw std::runtime_error("the surface does not make a valid brep");
        r = give(archive_of(*b), size);
    });
    return r;
}

// A closed boundary split at its kinks (G1 discontinuities), as the reference application makes one edge per
// smooth segment: a rectangle is 4 edges, a circle 1. The pieces are exact sub-curves.
void kink_segments(const ON_Curve& curve, ON_SimpleArray<ON_Curve*>& out) {
    const ON_Interval d = curve.Domain();
    std::vector<double> cuts;
    double t0 = d[0], t;
    while (curve.GetNextDiscontinuity(ON::continuity::G1_locus_continuous, t0, d[1], &t)) {
        if (t <= t0 || t >= d[1]) break;
        cuts.push_back(t);
        t0 = t;
    }
    ON_Curve* rest = curve.DuplicateCurve();
    for (double c : cuts) {
        ON_Curve* left = nullptr; ON_Curve* right = nullptr;
        if (!rest->Split(c, left, right)) { delete left; delete right; continue; }
        delete rest;
        out.Append(left);
        rest = right;
    }
    out.Append(rest);
}

// `curves`: u32 count, then [u32 length, archive] per closed planar curve.
extern "C" uint8_t* nhd_build_planar_face(const uint8_t* curves, size_t n, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        In in{curves, n};
        const uint32_t count = in.u32();
        if (count == 0) throw std::runtime_error("a planar face needs a boundary");
        std::vector<std::unique_ptr<ON_Curve>> loops;
        for (uint32_t i = 0; i < count; ++i) loops.push_back(typed_from<ON_Curve>(in.blob(), "a curve"));
        if (in.at != n) throw std::runtime_error("trailing curve data");
        ON_Plane plane;
        if (!loops[0]->IsClosed() || !loops[0]->IsPlanar(&plane, 1e-9)) throw std::runtime_error("the boundary is not a closed planar curve");
        ON_SimpleArray<ON_Curve*> outer;
        kink_segments(*loops[0], outer);
        std::unique_ptr<ON_Brep> b(ON_BrepTrimmedPlane(plane, outer, true));
        for (int k = 0; k < outer.Count(); ++k) delete outer[k];
        if (!b) throw std::runtime_error("the boundary does not bound a face");
        for (uint32_t i = 1; i < count; ++i) {
            if (!loops[i]->IsClosed() || !loops[i]->IsInPlane(plane, 1e-9)) throw std::runtime_error("a hole is not a closed curve in the face's plane");
            ON_SimpleArray<ON_Curve*> hole;
            kink_segments(*loops[i], hole);
            const bool ok = b->NewPlanarFaceLoop(0, ON_BrepLoop::inner, hole, true);
            for (int k = 0; k < hole.Count(); ++k) delete hole[k];
            if (!ok) throw std::runtime_error("a hole could not be added");
        }
        if (!b->IsValid()) throw std::runtime_error("the planar face is not valid");
        r = give(archive_of(*b), size);
    });
    return r;
}

// An exact polycurve of curve segments in order (NURBS, line or arc curves, each kept as
// it is; nothing is approximated). Each segment must start where the previous one ends.
// Plan: as nhd_build_planar_face.
extern "C" uint8_t* nhd_build_poly_curve(const uint8_t* curves, size_t n, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        In in{curves, n};
        const uint32_t count = in.u32();
        if (count < 2) throw std::runtime_error("a polycurve needs at least two segments");
        ON_PolyCurve pc;
        for (uint32_t i = 0; i < count; ++i) {
            auto c = typed_from<ON_Curve>(in.blob(), "a curve");
            if (i > 0 && pc.PointAtEnd().DistanceTo(c->PointAtStart()) > 1e-9)
                throw std::runtime_error("polycurve segments do not meet end to start");
            ON_Curve* raw = c.release();
            if (!pc.Append(raw)) {
                delete raw;
                throw std::runtime_error("openNURBS refused a polycurve segment");
            }
        }
        if (in.at != n) throw std::runtime_error("trailing curve data");
        if (!pc.IsValid()) throw std::runtime_error("the polycurve is not valid");
        r = give(archive_of(pc), size);
    });
    return r;
}

// A capped extrusion along +Z by `height` of a closed outer profile in the world XY plane
// (z = 0) with closed inner profiles (holes), as its exact closed brep (ON_Extrusion's
// BrepForm: planar caps trimmed by the profiles, side faces swept from the profiles).
// Plan: as nhd_build_planar_face.
extern "C" uint8_t* nhd_build_extrusion(const uint8_t* curves, size_t n, double height, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        In in{curves, n};
        const uint32_t count = in.u32();
        if (count == 0) throw std::runtime_error("an extrusion needs a profile");
        if (!(height > 0.0) || !std::isfinite(height)) throw std::runtime_error("an extrusion needs a positive height");
        ON_Extrusion e;
        if (!e.SetPathAndUp(ON_3dPoint(0, 0, 0), ON_3dPoint(0, 0, height), ON_3dVector::YAxis))
            throw std::runtime_error("openNURBS refused the extrusion path");
        for (uint32_t i = 0; i < count; ++i) {
            auto c = typed_from<ON_Curve>(in.blob(), "a curve");
            ON_BoundingBox box = c->BoundingBox();
            if (!c->IsClosed() || std::fabs(box.m_min.z) > 1e-12 || std::fabs(box.m_max.z) > 1e-12)
                throw std::runtime_error("a profile is not a closed curve in the world XY plane");
            ON_Curve* raw = c.release();
            if (!(i == 0 ? e.SetOuterProfile(raw, true) : e.AddInnerProfile(raw))) {
                delete raw;
                throw std::runtime_error("openNURBS refused a profile");
            }
        }
        if (in.at != n) throw std::runtime_error("trailing curve data");
        std::unique_ptr<ON_Brep> b(e.BrepForm());
        if (!b || !b->IsValid() || !b->IsSolid()) throw std::runtime_error("the extrusion is not a valid closed brep");
        r = give(archive_of(*b), size);
    });
    return r;
}

// ShrinkTrimmedSrf: every face's surface that reaches past its trims cut back to just outside
// them (openNURBS: exactly at the trims where these are isocurves, else 1% of their size
// further out). Trims, edges and vertices stay. Writes [u32 faces shrunk][archive]; the
// archive is left out when nothing shrank or the object is not a brep.
extern "C" uint8_t* nhd_brep_shrink_surfaces_v1(const uint8_t* bytes, size_t n, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        auto g = typed_from<ON_Geometry>(Bytes(bytes, bytes + n), "geometry");
        ON_Brep* b = ON_Brep::Cast(g.get());
        Out o;
        uint32_t shrunk = 0;
        if (b) {
            const bool solid = b->IsSolid();
            for (int fi = 0; fi < b->m_F.Count(); ++fi) if (b->ShrinkSurface(b->m_F[fi])) ++shrunk;
            if (shrunk > 0) {
                b->Compact();
                b->DestroyMesh(ON::any_mesh);
                if (!b->IsValid() || b->IsSolid() != solid) throw std::runtime_error("its surfaces cannot be shrunk without changing it");
            }
        }
        o.u32(shrunk);
        if (shrunk > 0) { const Bytes a = archive_of(*b); o.bytes(a.data(), a.size()); }
        r = give(o.b, size);
    });
    return r;
}

// Widens [lo, hi] to the reach of coordinate `axis` of a Bezier span, never short of it and at
// most about `eps` past it: a span whose control points stay inside is done, else it is halved.
static void bezier_reach(const ON_BezierCurve& c, int axis, double eps, int depth, double& lo, double& hi) {
    double a = ON_DBL_MAX, b = -ON_DBL_MAX;
    for (int i = 0; i < c.CVCount(); ++i) {
        const double w = c.IsRational() ? c.CV(i)[c.Dimension()] : 1.0;
        if (!(w > 0.0)) throw std::runtime_error("not implemented yet: a trim with a weight that is not positive");
        const double x = c.CV(i)[axis] / w;
        a = std::min(a, x); b = std::max(b, x);
    }
    if (a >= lo && b <= hi) return;
    ON_BezierCurve l, r;
    if ((a >= lo - eps && b <= hi + eps) || depth == 0 || !c.Split(0.5, l, r)) {
        lo = std::min(lo, a); hi = std::max(hi, b);
        return;
    }
    const double m = l.PointAt(1.0)[axis];
    lo = std::min(lo, m); hi = std::max(hi, m);
    bezier_reach(l, axis, eps, depth - 1, lo, hi);
    bezier_reach(r, axis, eps, depth - 1, lo, hi);
}

// ShrinkTrimmedSrfToEdge: as nhd_brep_shrink_surfaces_v1, but every surface is cut at the
// parameter bounds of its outer trims themselves, and only in the `directions` asked for
// (1: U, 2: V). A side within 1e-9 of the domain's length of its bound stays.
extern "C" uint8_t* nhd_brep_shrink_to_edge_v1(const uint8_t* bytes, size_t n, uint32_t directions, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        auto g = typed_from<ON_Geometry>(Bytes(bytes, bytes + n), "geometry");
        ON_Brep* b = ON_Brep::Cast(g.get());
        Out o;
        uint32_t shrunk = 0;
        const bool solid = b && b->IsSolid();
        for (int fi = 0; b && fi < b->m_F.Count(); ++fi) {
            ON_BrepFace& face = b->m_F[fi];
            const ON_Surface* old = face.SurfaceOf();
            if (!old) throw std::runtime_error("a face without a surface");
            std::vector<ON_BezierCurve> spans;
            for (int k = 0; k < face.m_li.Count(); ++k) {
                const ON_BrepLoop& loop = b->m_L[face.m_li[k]];
                for (int t = 0; loop.m_type == ON_BrepLoop::outer && t < loop.m_ti.Count(); ++t) {
                    ON_NurbsCurve c;
                    if (b->m_T[loop.m_ti[t]].GetNurbForm(c) <= 0) throw std::runtime_error("not implemented yet: a trim without a NURBS form");
                    ON_BezierCurve span;
                    for (int s = 0; s <= c.CVCount() - c.Order(); ++s) if (c.ConvertSpanToBezier(s, span)) spans.push_back(span);
                }
            }
            if (spans.empty()) continue;
            std::unique_ptr<ON_Surface> cut;
            for (int dir = 0; dir < 2; ++dir) {
                if (!(directions & (1u << dir))) continue;
                const ON_Interval d = old->Domain(dir);
                double lo = ON_DBL_MAX, hi = -ON_DBL_MAX;
                for (const auto& s : spans) for (double at : {0.0, 1.0}) {
                    const double x = s.PointAt(at)[dir];
                    lo = std::min(lo, x); hi = std::max(hi, x);
                }
                for (const auto& s : spans) bezier_reach(s, dir, 1e-13 * d.Length(), 40, lo, hi);
                const double slack = 1e-9 * d.Length();
                if (lo - d[0] <= slack) lo = d[0];
                if (d[1] - hi <= slack) hi = d[1];
                if (lo == d[0] && hi == d[1]) continue;
                if (!cut) cut.reset(old->DuplicateSurface());
                if (!cut || !cut->Trim(dir, ON_Interval(lo, hi))) throw std::runtime_error("openNURBS cannot cut one of its surfaces");
            }
            if (!cut) continue;
            face.m_si = b->AddSurface(cut.release());
            face.SetProxySurface(b->m_S[face.m_si]);
            face.ClearBoundingBox();
            b->SetTrimIsoFlags(face);
            ++shrunk;
        }
        if (shrunk > 0) {
            b->Compact();
            b->DestroyMesh(ON::any_mesh);
            if (!b->IsValid() || b->IsSolid() != solid) throw std::runtime_error("its surfaces cannot be shrunk without changing it");
        }
        o.u32(shrunk);
        if (shrunk > 0) { const Bytes a = archive_of(*b); o.bytes(a.data(), a.size()); }
        r = give(o.b, size);
    });
    return r;
}

// DivideAlongCreases: a grid of surfaces that meet along whole sides as ONE brep, the shared
// sides as shared edges. `plan`: u32 count in U, in V, closed in U, in V, turned over; then
// [u32 length, archive] per surface, those along V together. The surfaces are kept as given.
extern "C" uint8_t* nhd_build_surface_grid_v1(const uint8_t* plan, size_t n, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        In in{plan, n};
        const int nu = static_cast<int>(in.u32()), nv = static_cast<int>(in.u32());
        const bool closed_u = in.u32() != 0 && nu > 1, closed_v = in.u32() != 0 && nv > 1, flip = in.u32() != 0;
        if (nu < 1 || nv < 1) throw std::runtime_error("a grid needs surfaces");
        struct Side { int edge = -1; bool rev = false; };
        // vertex (i, j); side `across` (i, j) runs along U below face (i, j), `up` along V left of it.
        std::vector<int> vertex((nu + 1) * (nv + 1), -1);
        std::vector<Side> across(nu * (nv + 1)), up((nu + 1) * nv);
        auto vat = [&](int i, int j) -> int& { return vertex[(closed_u && i == nu ? 0 : i) * (nv + 1) + (closed_v && j == nv ? 0 : j)]; };
        auto aat = [&](int i, int j) -> Side& { return across[i * (nv + 1) + (closed_v && j == nv ? 0 : j)]; };
        auto uat = [&](int i, int j) -> Side& { return up[(closed_u && i == nu ? 0 : i) * nv + j]; };
        std::unique_ptr<ON_Brep> b(ON_Brep::New());
        for (int i = 0; i < nu; ++i) for (int j = 0; j < nv; ++j) {
            auto s = typed_from<ON_Surface>(in.blob(), "a surface");
            int* corner[4] = {&vat(i, j), &vat(i + 1, j), &vat(i + 1, j + 1), &vat(i, j + 1)};
            Side* side[4] = {&aat(i, j), &uat(i + 1, j), &aat(i, j + 1), &uat(i, j)};
            int vid[4], eid[4];
            bool rev[4], known[4];
            for (int k = 0; k < 4; ++k) {
                vid[k] = *corner[k]; eid[k] = side[k]->edge;
                known[k] = eid[k] >= 0; rev[k] = known[k] && !side[k]->rev;
            }
            ON_Surface* raw = s.get();
            if (!b->NewFace(raw, vid, eid, rev)) throw std::runtime_error("the pieces do not meet along whole sides");
            s.release();
            for (int k = 0; k < 4; ++k) {
                *corner[k] = vid[k];
                if (!known[k]) { side[k]->edge = eid[k]; side[k]->rev = rev[k]; }
            }
        }
        if (in.at != n) throw std::runtime_error("trailing surface data");
        if (flip) b->Flip();
        if (!b->IsValid()) throw std::runtime_error("the pieces do not make a valid polysurface");
        r = give(archive_of(*b), size);
    });
    return r;
}

// Test support: every face's surface made longer on its four sides by `by` times its size
// (exact; a side that cannot grow stays), with the trims where they were.
extern "C" uint8_t* nhd_testing_extend_surfaces(const uint8_t* bytes, size_t n, double by, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        auto g = typed_from<ON_Geometry>(Bytes(bytes, bytes + n), "geometry");
        std::unique_ptr<ON_Brep> b(g->BrepForm(nullptr));
        if (!b) throw std::runtime_error("not a brep");
        for (int fi = 0; fi < b->m_F.Count(); ++fi) {
            ON_BrepFace& face = b->m_F[fi];
            ON_Surface* s = b->m_S[face.m_si];
            for (int dir = 0; dir < 2; ++dir) {
                const ON_Interval d = s->Domain(dir);
                s->Extend(dir, ON_Interval(d[0] - by * d.Length(), d[1] + by * d.Length()));
            }
            face.SetProxySurface(s);
        }
        b->SetTrimIsoFlags();
        b->DestroyMesh(ON::any_mesh);
        if (!b->IsValid()) throw std::runtime_error("the extended brep is not valid");
        r = give(archive_of(*b), size);
    });
    return r;
}

// Test support: a capped cylinder (radius r, height h, axis +Z) on an ON_RevSurface whose
// angle parameter runs over [t0, t1] instead of [0, 2pi] and, optionally, is transposed:
// the revolution parameterisations the OCCT import must map exactly.
extern "C" uint8_t* nhd_testing_cylinder(double radius, double height, double t0, double t1, int transposed,
                                         size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        ON_RevSurface* rev = new ON_RevSurface();
        rev->m_curve = new ON_LineCurve(ON_3dPoint(radius, 0, 0), ON_3dPoint(radius, 0, height));
        rev->m_axis = ON_Line(ON_3dPoint(0, 0, 0), ON_3dPoint(0, 0, 1));
        rev->m_angle.Set(0.0, 2.0 * ON_PI);
        rev->m_t.Set(t0, t1);
        if (transposed) rev->Transpose();
        std::unique_ptr<ON_Brep> b(ON_BrepRevSurface(rev, true, true));
        delete rev;
        if (!b || !b->IsValid() || !b->IsSolid()) throw std::runtime_error("the test cylinder is not a valid closed brep");
        r = give(archive_of(*b), size);
    });
    return r;
}

// The mesh cut into `pieces` meshes, `piece[i]` naming the one face i goes to: the archives as u32
// count and a blob each. Faces and vertices keep their order; vertices no face uses are left out.
// Normals, colours, texture data, mapping and user text go along. An n-gon goes with its faces;
// one with faces in several pieces is dropped, its faces stay.
extern "C" uint8_t* nhd_mesh_pieces_v1(const uint8_t* bytes, size_t n, const uint32_t* piece, size_t faces,
                                       uint32_t pieces, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        auto m = typed_from<ON_Mesh>(Bytes(bytes, bytes + n), "mesh");
        const int fc = m->FaceCount(), vc = m->VertexCount();
        if (faces != static_cast<size_t>(fc)) throw std::runtime_error("one piece per mesh face is needed");
        std::vector<uint32_t> owner(static_cast<size_t>(vc), ON_UNSET_UINT_INDEX);
        for (int i = 0; i < fc; ++i) {
            const ON_MeshFace& f = m->m_F[i];
            if (!f.IsValid(vc)) throw std::runtime_error("the mesh has an invalid face");
            if (piece[i] >= pieces) throw std::runtime_error("a face names a missing piece");
            for (int v : f.vi) {
                if (owner[v] != ON_UNSET_UINT_INDEX && owner[v] != piece[i])
                    throw std::runtime_error("two pieces share a vertex");
                owner[v] = piece[i];
            }
        }
        // Everything a mesh holds besides its vertices and faces.
        ON_Mesh empty(*m);
        empty.DestroyTopology();
        empty.DestroyRuntimeCache();
        empty.RemoveAllNgons();
        empty.m_V.SetCount(0); empty.m_dV.SetCount(0); empty.m_F.SetCount(0); empty.m_FN.SetCount(0);
        empty.m_N.SetCount(0); empty.m_T.SetCount(0); empty.m_S.SetCount(0); empty.m_K.SetCount(0);
        empty.m_C.SetCount(0); empty.m_H.SetCount(0); empty.m_hidden_count = 0;
        for (int i = 0; i < empty.m_TC.Count(); ++i) empty.m_TC[i].m_T.SetCount(0);
        std::vector<std::unique_ptr<ON_Mesh>> parts;
        for (uint32_t i = 0; i < pieces; ++i) parts.emplace_back(new ON_Mesh(empty));

        std::vector<int> vertex(static_cast<size_t>(vc), -1), face(static_cast<size_t>(fc), -1), used(pieces, 0);
        for (int v = 0; v < vc; ++v) if (owner[v] != ON_UNSET_UINT_INDEX) vertex[v] = used[owner[v]]++;
        // One value per vertex, or none at all.
        const auto spread = [&](const auto& from, const auto& into) {
            if (from.Count() != vc) return;
            for (int v = 0; v < vc; ++v) if (vertex[v] >= 0) into(*parts[owner[v]]).Append(from[v]);
        };
        spread(m->m_V, [](ON_Mesh& p) -> auto& { return p.m_V; });
        spread(m->m_dV, [](ON_Mesh& p) -> auto& { return p.m_dV; });
        spread(m->m_N, [](ON_Mesh& p) -> auto& { return p.m_N; });
        spread(m->m_T, [](ON_Mesh& p) -> auto& { return p.m_T; });
        spread(m->m_S, [](ON_Mesh& p) -> auto& { return p.m_S; });
        spread(m->m_K, [](ON_Mesh& p) -> auto& { return p.m_K; });
        spread(m->m_C, [](ON_Mesh& p) -> auto& { return p.m_C; });
        for (int i = 0; i < m->m_TC.Count(); ++i)
            spread(m->m_TC[i].m_T, [i](ON_Mesh& p) -> auto& { return p.m_TC[i].m_T; });
        if (m->m_H.Count() == vc) for (int v = 0; v < vc; ++v) if (vertex[v] >= 0) {
            ON_Mesh& p = *parts[owner[v]];
            p.m_H.Append(m->m_H[v]);
            if (m->m_H[v]) ++p.m_hidden_count;
        }
        for (int i = 0; i < fc; ++i) {
            ON_Mesh& p = *parts[piece[i]];
            ON_MeshFace f = m->m_F[i];
            for (int& v : f.vi) v = vertex[v];
            face[i] = p.m_F.Count();
            p.m_F.Append(f);
        }
        for (unsigned int g = 0; g < m->NgonUnsignedCount(); ++g) {
            const ON_MeshNgon* old = m->Ngon(g);
            if (!old || old->m_Fcount == 0) continue;
            std::vector<unsigned int> outline(old->m_vi, old->m_vi + old->m_Vcount);
            std::vector<unsigned int> members(old->m_fi, old->m_fi + old->m_Fcount);
            const uint32_t to = members[0] < faces ? piece[members[0]] : pieces;
            bool whole = to < pieces;
            for (unsigned int& f : members) {
                whole = whole && f < faces && piece[f] == to;
                if (whole) f = static_cast<unsigned int>(face[f]);
            }
            for (unsigned int& v : outline) {
                whole = whole && v < static_cast<unsigned int>(vc) && owner[v] == to;
                if (whole) v = static_cast<unsigned int>(vertex[v]);
            }
            if (whole && parts[to]->AddNgon(static_cast<unsigned int>(outline.size()), outline.data(),
                                            static_cast<unsigned int>(members.size()), members.data()) < 0)
                throw std::runtime_error("an n-gon of the mesh could not go to its piece");
        }
        Out o;
        o.u32(pieces);
        for (const auto& p : parts) {
            if (p->FaceCount() == 0) throw std::runtime_error("a piece has no faces");
            o.blob(archive_of(*p));
        }
        r = give(o.b, size);
    });
    return r;
}

// Test support: the mesh with the colour (i, 0, 0) and the texture coordinate (i, 2 i) at vertex i.
extern "C" uint8_t* nhd_testing_mesh_painted(const uint8_t* bytes, size_t n, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        auto m = typed_from<ON_Mesh>(Bytes(bytes, bytes + n), "mesh");
        m->m_C.SetCount(0);
        m->m_T.SetCount(0);
        for (int i = 0; i < m->VertexCount(); ++i) {
            m->m_C.Append(ON_Color(i, 0, 0));
            m->m_T.Append(ON_2fPoint(static_cast<float>(i), static_cast<float>(2 * i)));
        }
        r = give(archive_of(*m), size);
    });
    return r;
}

// Test support: the brep or mesh with a colour per face, `colors` 0xRRGGBB, one per face, or
// 0xFFFFFFFF for none (a brep's face only). A mesh's face gives its colour to its corners.
extern "C" uint8_t* nhd_testing_set_face_colors(const uint8_t* bytes, size_t n, const uint32_t* colors,
                                                uint32_t count, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        auto g = typed_from<ON_Geometry>(Bytes(bytes, bytes + n), "geometry");
        auto of = [&](uint32_t i) { return ON_Color(colors[i] >> 16 & 255, colors[i] >> 8 & 255, colors[i] & 255); };
        if (const ON_Brep* b = ON_Brep::Cast(g.get()); b && b->m_F.UnsignedCount() == count) {
            for (uint32_t i = 0; i < count; ++i)
                if (colors[i] != 0xFFFFFFFFu) b->m_F[i].SetPerFaceColor(of(i));
        } else if (ON_Mesh* m = ON_Mesh::Cast(g.get()); m && m->m_F.UnsignedCount() == count) {
            m->m_C.SetCount(0);
            for (int i = 0; i < m->VertexCount(); ++i) m->m_C.Append(ON_Color(1, 2, 3));
            for (uint32_t i = 0; i < count; ++i)
                for (int v : m->m_F[i].vi) m->m_C[v] = of(i);
        } else {
            throw std::runtime_error("not a brep or mesh of that many faces");
        }
        r = give(archive_of(*g), size);
    });
    return r;
}

// Test support: the SubD of a mesh, its first face coloured 0xFF0000 when `red`.
extern "C" uint8_t* nhd_testing_subd(const uint8_t* bytes, size_t n, int red, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        auto m = typed_from<ON_Mesh>(Bytes(bytes, bytes + n), "mesh");
        std::unique_ptr<ON_SubD> d(ON_SubD::CreateFromMesh(m.get(), nullptr, nullptr));
        if (!d) throw std::runtime_error("no SubD of that mesh");
        ON_SubDFaceIterator faces(*d);
        if (red) faces.FirstFace()->SetPerFaceColor(ON_Color(255, 0, 0));
        r = give(archive_of(*d), size);
    });
    return r;
}

// Test support: a brep's or SubD's face colours as `nhd_testing_set_face_colors` takes them, u32 each.
extern "C" uint8_t* nhd_testing_face_colors(const uint8_t* bytes, size_t n, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        auto g = typed_from<ON_Geometry>(Bytes(bytes, bytes + n), "geometry");
        Out o;
        auto put = [&](ON_Color c) {
            o.u32(c == ON_Color::UnsetColor ? 0xFFFFFFFFu
                                            : static_cast<uint32_t>(c.Red() << 16 | c.Green() << 8 | c.Blue()));
        };
        if (const ON_Brep* b = ON_Brep::Cast(g.get())) {
            for (int i = 0; i < b->m_F.Count(); ++i) put(b->m_F[i].PerFaceColor());
        } else if (const ON_SubD* d = ON_SubD::Cast(g.get())) {
            ON_SubDFaceIterator faces(*d);
            for (const ON_SubDFace* f = faces.FirstFace(); f; f = faces.NextFace()) put(f->PerFaceColor());
        } else {
            throw std::runtime_error("not a brep or SubD");
        }
        r = give(o.b, size);
    });
    return r;
}

// Test support: the red of a valid mesh's vertex colours, then its texture coordinates, each a
// counted u32 list.
extern "C" uint8_t* nhd_testing_mesh_paint(const uint8_t* bytes, size_t n, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        auto m = typed_from<ON_Mesh>(Bytes(bytes, bytes + n), "mesh");
        if (!m->IsValid()) throw std::runtime_error("the mesh is not valid");
        Out o;
        o.u32(static_cast<uint32_t>(m->m_C.Count()));
        for (int i = 0; i < m->m_C.Count(); ++i) o.u32(static_cast<uint32_t>(m->m_C[i].Red()));
        o.u32(static_cast<uint32_t>(2 * m->m_T.Count()));
        for (int i = 0; i < m->m_T.Count(); ++i) {
            o.u32(static_cast<uint32_t>(m->m_T[i].x));
            o.u32(static_cast<uint32_t>(m->m_T[i].y));
        }
        r = give(o.b, size);
    });
    return r;
}

// Test support: a mesh archive with vertex normals computed from its faces and one
// n-gon (outline `vi`, faces `fi`).
extern "C" uint8_t* nhd_testing_mesh_with_normals(const uint8_t* bytes, size_t n, const uint32_t* vi, uint32_t nv,
                                                  const uint32_t* fi, uint32_t nf, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        auto m = typed_from<ON_Mesh>(Bytes(bytes, bytes + n), "mesh");
        if (!m->ComputeFaceNormals() || !m->ComputeVertexNormals()) throw std::runtime_error("no normals");
        if (m->AddNgon(nv, vi, nf, fi) < 0) throw std::runtime_error("no n-gon");
        r = give(archive_of(*m), size);
    });
    return r;
}


// Test support: the mesh archive with these vertex normals (3 f64 each, one per vertex).
extern "C" uint8_t* nhd_testing_mesh_set_normals(const uint8_t* bytes, size_t n, const double* normals, size_t count,
                                                 size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        auto m = typed_from<ON_Mesh>(Bytes(bytes, bytes + n), "mesh");
        if (count != static_cast<size_t>(m->VertexCount())) throw std::runtime_error("one normal per vertex is needed");
        m->m_N.SetCount(0);
        for (size_t i = 0; i < count; ++i)
            m->m_N.Append(ON_3fVector(static_cast<float>(normals[3 * i]), static_cast<float>(normals[3 * i + 1]),
                                      static_cast<float>(normals[3 * i + 2])));
        r = give(archive_of(*m), size);
    });
    return r;
}
// Test support: the mesh with single-precision vertices only, as older files store it.
extern "C" uint8_t* nhd_testing_mesh_single(const uint8_t* bytes, size_t n, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        auto m = typed_from<ON_Mesh>(Bytes(bytes, bytes + n), "mesh");
        m->DestroyDoublePrecisionVertices();
        r = give(archive_of(*m), size);
    });
    return r;
}
// Test support: a mesh's stored vertex normals (u32 count, 3 f64 each) and n-gon outlines (u32
// count, a counted u32 list each).
extern "C" uint8_t* nhd_testing_mesh_normals(const uint8_t* bytes, size_t n, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        auto m = typed_from<ON_Mesh>(Bytes(bytes, bytes + n), "mesh");
        Out o;
        o.u32(static_cast<uint32_t>(m->m_N.Count()));
        for (int i = 0; i < m->m_N.Count(); ++i) { const ON_3fVector& v = m->m_N[i]; o.f64(v.x); o.f64(v.y); o.f64(v.z); }
        o.u32(static_cast<uint32_t>(m->NgonCount()));
        for (int i = 0; i < m->NgonCount(); ++i) {
            const ON_MeshNgon* g = m->Ngon(static_cast<unsigned int>(i));
            o.u32(g->m_Vcount);
            for (unsigned int k = 0; k < g->m_Vcount; ++k) o.u32(g->m_vi[k]);
        }
        r = give(o.b, size);
    });
    return r;
}

// The triangulated DISPLAY proxy brep the app writes next to an OCCT master
// (bridge._triangulated_proxy), built as rhino3dm builds it: Mesh.Vertices.Add (SINGLE
// precision vertices -- the legacy float32 rounding document_proxy allows for),
// Mesh.Faces.AddFace (triangles), Brep.CreateFromMesh(mesh, trimmedTriangles=False) =
// ON_BrepFromMesh(mesh.Topology(), false). Display only; never the geometry.
extern "C" uint8_t* nhd_build_mesh_proxy(const double* verts, uint32_t nv, const uint32_t* tris, uint32_t nt,
                                         size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        if (nv == 0 || nt == 0) throw std::runtime_error("an empty display mesh");
        ON_Mesh mesh;
        for (uint32_t i = 0; i < nv; ++i)
            mesh.SetVertex(static_cast<int>(i), ON_3fPoint(static_cast<float>(verts[3 * i]),
                static_cast<float>(verts[3 * i + 1]), static_cast<float>(verts[3 * i + 2])));
        for (uint32_t t = 0; t < nt; ++t) {
            for (int k = 0; k < 3; ++k)
                if (tris[3 * t + k] >= nv) throw std::runtime_error("a display triangle names a missing vertex");
            mesh.SetTriangle(static_cast<int>(t), static_cast<int>(tris[3 * t]), static_cast<int>(tris[3 * t + 1]),
                             static_cast<int>(tris[3 * t + 2]));
        }
        mesh.DestroyRuntimeCache();
        std::unique_ptr<ON_Brep> b(ON_BrepFromMesh(mesh.Topology(), false));
        if (!b || b->m_F.Count() == 0)
            throw std::runtime_error("ON_BrepFromMesh refused the welded display mesh");
        r = give(archive_of(*b), size);
    });
    return r;
}

// A document MESH object: double-precision vertices (ON_Mesh::m_dV)
// with the single-precision ones
// (m_V) in sync for readers that know only those, and faces with 3 or 4 indices (`faces`
// holds 4 per face; d == c marks a triangle).
extern "C" uint8_t* nhd_build_mesh(const double* verts, uint32_t nv, const uint32_t* faces, uint32_t nf,
                                   size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        if (nv == 0 || nf == 0) throw std::runtime_error("an empty mesh");
        ON_Mesh mesh;
        for (uint32_t i = 0; i < nv; ++i)
            mesh.SetVertex(static_cast<int>(i), ON_3dPoint(verts[3 * i], verts[3 * i + 1], verts[3 * i + 2]));
        for (uint32_t f = 0; f < nf; ++f) {
            const uint32_t* q = faces + 4 * f;
            for (int k = 0; k < 4; ++k)
                if (q[k] >= nv) throw std::runtime_error("a mesh face names a missing vertex");
            if (q[3] == q[2])
                mesh.SetTriangle(static_cast<int>(f), static_cast<int>(q[0]), static_cast<int>(q[1]),
                                 static_cast<int>(q[2]));
            else
                mesh.SetQuad(static_cast<int>(f), static_cast<int>(q[0]), static_cast<int>(q[1]),
                             static_cast<int>(q[2]), static_cast<int>(q[3]));
        }
        r = give(archive_of(mesh), size);
    });
    return r;
}

// The mesh with the quads named in `cuts` split: seven u32 each, the face index and the two
// triangles as corner numbers 0 to 3 of that quad. The first triangle takes the quad's place, the
// second goes to the end of the face list and into the quad's n-gon. Vertices, their normals,
// colours and texture data stay.
extern "C" uint8_t* nhd_mesh_split_quads_v1(const uint8_t* bytes, size_t n, const uint32_t* cuts, size_t count,
                                            size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        auto m = typed_from<ON_Mesh>(Bytes(bytes, bytes + n), "mesh");
        const uint32_t faces = static_cast<uint32_t>(m->FaceCount());
        std::vector<uint32_t> second(faces, ON_UNSET_UINT_INDEX);   // the new face of a split quad
        for (size_t c = 0; c < count; ++c) {
            const uint32_t* cut = cuts + 7 * c;
            if (cut[0] >= faces || !m->m_F[cut[0]].IsValid(m->VertexCount()) || !m->m_F[cut[0]].IsQuad())
                throw std::runtime_error("a face to split is not a quad");
            const ON_MeshFace quad = m->m_F[cut[0]];
            ON_MeshFace t[2];
            for (int k = 0; k < 6; ++k) {
                if (cut[1 + k] > 3) throw std::runtime_error("a quad has four corners");
                t[k / 3].vi[k % 3] = quad.vi[cut[1 + k]];
            }
            for (ON_MeshFace& f : t) f.vi[3] = f.vi[2];
            m->m_F[cut[0]] = t[0];
            second[cut[0]] = static_cast<uint32_t>(m->m_F.Count());
            m->m_F.Append(t[1]);
        }
        m->DestroyTopology();
        m->DestroyRuntimeCache();
        for (unsigned int g = 0; g < m->NgonUnsignedCount(); ++g) {
            const ON_MeshNgon* old = m->Ngon(g);
            if (!old) continue;
            const std::vector<unsigned int> outline(old->m_vi, old->m_vi + old->m_Vcount);
            std::vector<unsigned int> members(old->m_fi, old->m_fi + old->m_Fcount);
            for (size_t k = 0; k < old->m_Fcount; ++k)
                if (members[k] < faces && second[members[k]] != ON_UNSET_UINT_INDEX) members.push_back(second[members[k]]);
            if (members.size() == old->m_Fcount) continue;
            if (!m->ModifyNgon(g, static_cast<unsigned int>(outline.size()), outline.data(),
                               static_cast<unsigned int>(members.size()), members.data()))
                throw std::runtime_error("an n-gon of the mesh could not take the new faces");
        }
        r = give(archive_of(*m), size);
    });
    return r;
}

// AddNgonsToMesh / DeleteMeshNgons (#1793, #1794): the mesh with n-gon records only changed.
// mode 0: every n-gon removed. mode 1: each set of two or more connected faces that are coplanar
// within `tolerance` and not yet in an n-gon becomes one n-gon without holes. Faces, vertices,
// normals, colours and texture data stay exactly as stored.
extern "C" uint8_t* nhd_mesh_ngons_v1(const uint8_t* bytes, size_t n, uint32_t mode, double tolerance,
                                      size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        auto m = typed_from<ON_Mesh>(Bytes(bytes, bytes + n), "mesh");
        if (mode == 0) {
            m->RemoveAllNgons();
        } else if (mode == 1) {
            if (!(tolerance > 0.0) || !std::isfinite(tolerance)) throw std::runtime_error("the tolerance must be positive");
            std::vector<bool> grouped(m->FaceUnsignedCount(), false);
            const unsigned int old = m->NgonUnsignedCount();
            for (unsigned int g = 0; g < old; ++g)
                if (const ON_MeshNgon* ng = m->Ngon(g))
                    for (unsigned int k = 0; k < ng->m_Fcount; ++k)
                        if (ng->m_fi[k] < grouped.size()) grouped[ng->m_fi[k]] = true;
            m->AddPlanarNgons(nullptr, tolerance, 3, 2, false);
            // A face already in an n-gon keeps that one: a new n-gon that takes any is dropped.
            for (unsigned int g = m->NgonUnsignedCount(); g-- > old;) {
                const ON_MeshNgon* ng = m->Ngon(g);
                bool taken = false;
                for (unsigned int k = 0; ng && k < ng->m_Fcount; ++k)
                    taken = taken || (ng->m_fi[k] < grouped.size() && grouped[ng->m_fi[k]]);
                if (taken) m->RemoveNgon(g);
            }
            m->RemoveEmptyNgons();
        } else {
            throw std::runtime_error("unknown n-gon edit");
        }
        r = give(archive_of(*m), size);
    });
    return r;
}

// Test support: everything a mesh archive stores of its faces and normals: the faces (u32 count, 4
// u32 each), the vertex normals (u32 count, 3 f64 each) and the n-gons (u32 count, then a counted
// u32 list of vertices and one of faces each).
extern "C" uint8_t* nhd_testing_mesh_parts(const uint8_t* bytes, size_t n, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        auto m = typed_from<ON_Mesh>(Bytes(bytes, bytes + n), "mesh");
        if (!m->IsValid()) throw std::runtime_error("the mesh is not valid");
        Out o;
        o.u32(static_cast<uint32_t>(m->FaceCount()));
        for (int i = 0; i < m->FaceCount(); ++i) for (int k = 0; k < 4; ++k) o.u32(static_cast<uint32_t>(m->m_F[i].vi[k]));
        o.u32(static_cast<uint32_t>(m->m_N.Count()));
        for (int i = 0; i < m->m_N.Count(); ++i) { const ON_3fVector& v = m->m_N[i]; o.f64(v.x); o.f64(v.y); o.f64(v.z); }
        o.u32(m->NgonUnsignedCount());
        for (unsigned int i = 0; i < m->NgonUnsignedCount(); ++i) {
            const ON_MeshNgon* g = m->Ngon(i);
            if (!g) throw std::runtime_error("an n-gon is missing");
            o.u32(g->m_Vcount);
            for (unsigned int k = 0; k < g->m_Vcount; ++k) o.u32(g->m_vi[k]);
            o.u32(g->m_Fcount);
            for (unsigned int k = 0; k < g->m_Fcount; ++k) o.u32(g->m_fi[k]);
        }
        r = give(o.b, size);
    });
    return r;
}

// A block instance (ON_InstanceRef) of definition `id16` placed by row-major `m16`.
// A mesh object's face counts as 12 bytes: triangles, quads, n-gons (u32 LE each).
extern "C" uint8_t* nhd_mesh_face_counts(const uint8_t* bytes, size_t n, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        auto m = typed_from<ON_Mesh>(Bytes(bytes, bytes + n), "mesh");
        const uint32_t q = static_cast<uint32_t>(m->QuadCount());
        const uint32_t t = static_cast<uint32_t>(m->FaceCount()) - q;
        const uint32_t g = static_cast<uint32_t>(m->NgonCount());
        Bytes b(12);
        for (int k = 0; k < 4; ++k) {
            b[k] = static_cast<uint8_t>(t >> (8 * k));
            b[4 + k] = static_cast<uint8_t>(q >> (8 * k));
            b[8 + k] = static_cast<uint8_t>(g >> (8 * k));
        }
        r = give(b, size);
    });
    return r;
}

extern "C" uint8_t* nhd_build_instance(const uint8_t* id16, const double* m16, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        ON_InstanceRef iref;
        std::memcpy(&iref.m_instance_definition_uuid, id16, 16);
        for (int i = 0; i < 4; ++i) for (int j = 0; j < 4; ++j) iref.m_xform.m_xform[i][j] = m16[4 * i + j];
        if (!iref.IsValid()) throw std::runtime_error("the block placement is not a valid instance transform");
        r = give(archive_of(iref), size);
    });
    return r;
}

// DXF export classification of one curve, as export_commands._dxf_entities reads it
// through rhino3dm: a polycurve is exploded (recursively) into its segments; then each is
// IsLinear(ON_ZERO_TOLERANCE) and open -> 0 LINE (p0, p1); IsPolyline with > 1 point ->
// 1 POLYLINE (closed u8, count, points); IsArc(nullptr, &arc, ON_ZERO_TOLERANCE) in a
// horizontal plane (R12 CIRCLE/ARC carry no extrusion direction) -> 2 CIRCLE
// when arc.IsCircle() or 3 ARC (plane origin, plane z, radius, start, end); anything else
// -> 4 OTHER (closed u8, domain t0 t1, the segment's own archive for the Rust chordal
// approximation). Output: u32 count, then the records.
static void dxf_segments(const ON_Curve& c, std::vector<std::unique_ptr<ON_Curve>>& out) {
    if (const ON_PolyCurve* pc = ON_PolyCurve::Cast(&c)) {
        for (int i = 0; i < pc->Count(); ++i)
            if (const ON_Curve* s = pc->SegmentCurve(i)) dxf_segments(*s, out);
        return;
    }
    out.emplace_back(c.DuplicateCurve());
}

extern "C" uint8_t* nhd_curve_dxf(const uint8_t* bytes, size_t n, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        auto curve = typed_from<ON_Curve>(Bytes(bytes, bytes + n), "curve");
        std::vector<std::unique_ptr<ON_Curve>> segs;
        dxf_segments(*curve, segs);
        Out o;
        o.u32(static_cast<uint32_t>(segs.size()));
        auto pt = [&](const ON_3dPoint& p) { o.f64(p.x); o.f64(p.y); o.f64(p.z); };
        for (const auto& s : segs) {
            if (!s) throw std::runtime_error("a polycurve segment could not be copied");
            ON_SimpleArray<ON_3dPoint> pts;
            ON_Arc arc;
            if (s->IsLinear(ON_ZERO_TOLERANCE) && !s->IsClosed()) {
                o.u8(0); pt(s->PointAtStart()); pt(s->PointAtEnd());
            } else if (s->IsPolyline(&pts) > 1) {
                o.u8(1); o.u8(s->IsClosed() ? 1 : 0); o.u32(static_cast<uint32_t>(pts.Count()));
                for (int i = 0; i < pts.Count(); ++i) pt(pts[i]);
            } else if (s->IsArc(nullptr, &arc, ON_ZERO_TOLERANCE) &&
                       std::fabs(std::fabs(arc.plane.zaxis.z) - 1.0) < 1e-12) {
                o.u8(arc.IsCircle() ? 2 : 3);
                pt(arc.plane.origin); pt(ON_3dPoint(arc.plane.zaxis)); o.f64(arc.radius);
                pt(s->PointAtStart()); pt(s->PointAtEnd());
            } else {
                const ON_Interval d = s->Domain();
                o.u8(4); o.u8(s->IsClosed() ? 1 : 0); o.f64(d[0]); o.f64(d[1]);
                o.blob(archive_of(*s));
            }
        }
        r = give(o.b, size);
    });
    return r;
}

// DXF import curves, built as import_commands._dxf_from_dict builds them through rhino3dm:
// kind 0 LINE -> ON_LineCurve(p0, p1).NurbsCurve() (bridge.make_line); 1 CIRCLE ->
// ON_Circle (World XY, radius) GetNurbForm, then translated to the centre (make_circle);
// 2 ARC -> ON_Arc(start, mid, end) GetNurbForm (make_arc via NurbsCurve.CreateFromArc);
// 3 POLYLINE -> ON_PolylineCurve of the points; for SVG/PDF plans (_plan_imported) also
// 4 LINE -> ON_LineCurve and 5 CONIC (below). `v` holds the doubles in that order.
extern "C" uint8_t* nhd_build_dxf_curve(int kind, const double* v, size_t n, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        auto P = [&](size_t i) { return ON_3dPoint(v[i], v[i + 1], v[i + 2]); };
        if (kind == 0 && n == 6) {
            std::unique_ptr<ON_NurbsCurve> nc(ON_LineCurve(P(0), P(3)).NurbsCurve());
            if (!nc) throw std::runtime_error("the line has no NURBS form");
            r = give(archive_of(*nc), size);
        } else if (kind == 1 && n == 4) {
            ON_Circle c;
            c.radius = v[3];
            ON_NurbsCurve nc;
            if (!c.GetNurbForm(nc)) throw std::runtime_error("the circle has no NURBS form");
            nc.Transform(ON_Xform::TranslationTransformation(v[0], v[1], v[2]));
            r = give(archive_of(nc), size);
        } else if (kind == 2 && n == 9) {
            ON_Arc a(P(0), P(3), P(6));
            a.plane.UpdateEquation();
            if (!a.IsValid()) throw std::runtime_error("failed to build an arc from the three points");
            ON_NurbsCurve nc;
            if (!a.GetNurbForm(nc) || !nc.IsValid()) throw std::runtime_error("failed to convert the arc to a curve");
            r = give(archive_of(nc), size);
        } else if (kind == 3 && n % 3 == 0 && n >= 6) {
            ON_3dPointArray pts;
            for (size_t i = 0; i < n; i += 3) pts.Append(P(i));
            ON_PolylineCurve pc(pts);
            r = give(archive_of(pc), size);
        } else if (kind == 4 && n == 6) {
            // SVG/PDF plan "line": r3.LineCurve, kept a line curve
            ON_LineCurve lc(P(0), P(3));
            r = give(archive_of(lc), size);
        } else if (kind == 5 && n == 27) {
            // SVG/PDF plan "conic": the unit circle's NURBS form (its knots), with the nine
            // planned (x, y, w) control points set homogeneous as rhino3dm's Points[i] does
            ON_Circle c;
            c.plane.origin = ON_3dPoint(0, 0, 0);
            c.radius = 1.0;
            c.plane.UpdateEquation();
            ON_NurbsCurve nc;
            if (!c.GetNurbForm(nc) || nc.CVCount() != 9) throw std::runtime_error("the conic has no 9-point NURBS form");
            for (int i = 0; i < 9; ++i) {
                const double x = v[3 * i], y = v[3 * i + 1], w = v[3 * i + 2];
                nc.SetCV(i, ON_4dPoint(x * w, y * w, 0.0, w));
            }
            r = give(archive_of(nc), size);
        } else {
            throw std::runtime_error("invalid DXF curve request");
        }
    });
    return r;
}

// The single untrimmed surface `narwhal_surface_samples` evaluates (MEASURED
// narwhal3d/ai_modeling.py `_single_untrimmed_surface_snapshot` and native_nearest.py
// `surface_samples_v1` / `_face_is_its_surface`). Out: u8 status -- 0 ok, 1 invalid
// geometry, 2 not a single untrimmed surface, 3 the face is held transposed from its
// surface -- then (status 0) the source surface's domains (u0 u1 v0 v1) and its archive.
extern "C" uint8_t* nhd_surface_snapshot(const uint8_t* bytes, size_t n, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        auto g = typed_from<ON_Geometry>(Bytes(bytes, bytes + n), "geometry");
        Out o;
        const ON_Surface* source = nullptr;
        const ON_BrepFace* face = nullptr;
        if (!g->IsValid()) {
            o.u8(1);
        } else if (const ON_Brep* b = ON_Brep::Cast(g.get())) {
            if (b->m_F.Count() != 1 || !b->IsSurface()) o.u8(2);
            else { face = &b->m_F[0]; source = face->SurfaceOf(); if (!source) o.u8(2); }
        } else if (const ON_Surface* s = ON_Surface::Cast(g.get())) {
            source = s;   // ON_Extrusion is an ON_Surface
        } else {
            o.u8(2);
        }
        if (source && face) {
            bool same = true;
            for (int d = 0; d < 2 && same; ++d) {
                const ON_Interval a = face->Domain(d), s = source->Domain(d);
                same = a[0] == s[0] && a[1] == s[1] && face->IsClosed(d) == source->IsClosed(d);
            }
            const ON_Interval du = source->Domain(0), dv = source->Domain(1);
            const double fr[2][2] = {{0.3, 0.7}, {0.6, 0.15}};
            for (int k = 0; k < 2 && same; ++k) {
                const double u = du[0] + (du[1] - du[0]) * fr[k][0];
                const double v = dv[0] + (dv[1] - dv[0]) * fr[k][1];
                same = face->PointAt(u, v) == source->PointAt(u, v);
            }
            if (!same) { o.u8(3); source = nullptr; }
        }
        if (source) {
            o.u8(0);
            for (int d = 0; d < 2; ++d) { const ON_Interval i = source->Domain(d); o.f64(i[0]); o.f64(i[1]); }
            o.blob(archive_of(*source));
        }
        r = give(o.b, size);
    });
    return r;
}

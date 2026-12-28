// SPDX-License-Identifier: GPL-3.0-or-later
// Document reader for the native host prototype: the pinned openNURBS reads the file and
// hands Rust each object's EXACT geometry as NURBS data (curves, brep face surfaces, trim
// loop edges, edges), plus meshes and points. No tessellation or display policy lives
// here; Rust samples the NURBS for display only. Nothing is written back to the document.
#include "opennurbs.h"
#include "opennurbs_extensions.h"
#include "bounded_read.h"
#include <cstdint>
#include <cstring>
#include <vector>

namespace {

struct Out {
    std::vector<uint8_t> b;
    void bytes(const void* p, size_t n) {
        const uint8_t* c = static_cast<const uint8_t*>(p);
        b.insert(b.end(), c, c + n);
    }
    void u8(uint8_t v) { bytes(&v, 1); }
    void u32(uint32_t v) { bytes(&v, 4); }
    void f64(double v) { bytes(&v, 8); }
};

bool put_curve(Out& o, const ON_Curve* curve, bool reverse) {
    ON_NurbsCurve nc;
    if (!curve || !curve->GetNurbForm(nc) || nc.m_dim < 2) {
        return false;
    }
    if (reverse) {
        nc.Reverse();
    }
    o.u32(static_cast<uint32_t>(nc.m_order));
    o.u32(static_cast<uint32_t>(nc.m_cv_count));
    o.u8(nc.m_is_rat ? 1 : 0);
    for (int i = 0; i < nc.KnotCount(); ++i) {
        o.f64(nc.m_knot[i]);
    }
    for (int i = 0; i < nc.m_cv_count; ++i) {
        ON_4dPoint cv;
        nc.GetCV(i, cv);  // homogeneous; w = 1 when not rational
        o.f64(cv.x);
        o.f64(cv.y);
        o.f64(nc.m_dim > 2 ? cv.z : 0.0);
        o.f64(cv.w);
    }
    return true;
}

bool put_surface(Out& o, const ON_Surface* surface) {
    ON_NurbsSurface ns;
    if (!surface || !surface->GetNurbForm(ns) || ns.m_dim != 3) {
        return false;
    }
    o.u32(static_cast<uint32_t>(ns.m_order[0]));
    o.u32(static_cast<uint32_t>(ns.m_order[1]));
    o.u32(static_cast<uint32_t>(ns.m_cv_count[0]));
    o.u32(static_cast<uint32_t>(ns.m_cv_count[1]));
    o.u8(ns.m_is_rat ? 1 : 0);
    for (int d = 0; d < 2; ++d) {
        for (int i = 0; i < ns.KnotCount(d); ++i) {
            o.f64(ns.m_knot[d][i]);
        }
    }
    for (int i = 0; i < ns.m_cv_count[0]; ++i) {
        for (int j = 0; j < ns.m_cv_count[1]; ++j) {
            ON_4dPoint cv;
            ns.GetCV(i, j, cv);
            o.f64(cv.x);
            o.f64(cv.y);
            o.f64(cv.z);
            o.f64(cv.w);
        }
    }
    return true;
}

// Kind codes shared with src/document.rs.
// (POINT_KIND: <windows.h>, pulled in by opennurbs.h on Windows, defines POINT.)
enum Kind : uint32_t { CURVE = 1, BREP = 2, MESH = 3, POINT_KIND = 4 };

void put_brep(Out& o, const ON_Brep& brep) {
    // Faces: surface + every boundary loop (outer, then holes) as 3-D edges and 2-D trims.
    Out faces;
    uint32_t face_count = 0;
    for (int fi = 0; fi < brep.m_F.Count(); ++fi) {
        const ON_BrepFace& face = brep.m_F[fi];
        Out f;
        if (!put_surface(f, face.SurfaceOf())) {
            continue;
        }
        f.u8(face.IsPlanar() ? 1 : 0);
        // Every trim loop, outer first then inner (holes): the 3-D edges in loop order, and
        // the 2-D trims in the surface's (u, v) space. Slit / curve-on-surface loops are not
        // boundaries and are not sent.
        std::vector<const ON_BrepLoop*> loops;
        if (const ON_BrepLoop* outer = face.OuterLoop()) {
            loops.push_back(outer);
        }
        for (int li = 0; li < face.m_li.Count(); ++li) {
            const ON_BrepLoop& loop = brep.m_L[face.m_li[li]];
            if (loop.m_type == ON_BrepLoop::inner) {
                loops.push_back(&loop);
            }
        }
        f.u32(static_cast<uint32_t>(loops.size()));
        for (const ON_BrepLoop* loop : loops) {
            Out edges3, trims2;
            uint32_t n3 = 0, n2 = 0;
            for (int ti = 0; ti < loop->m_ti.Count(); ++ti) {
                const ON_BrepTrim& trim = brep.m_T[loop->m_ti[ti]];
                if (put_curve(trims2, &trim, false)) {
                    ++n2;
                }
                if (trim.m_ei >= 0 && put_curve(edges3, &brep.m_E[trim.m_ei], trim.m_bRev3d)) {
                    ++n3;  // singular trims (sphere pole) have no 3-D edge
                }
            }
            f.u32(n3);
            f.bytes(edges3.b.data(), edges3.b.size());
            f.u32(n2);
            f.bytes(trims2.b.data(), trims2.b.size());
        }
        faces.bytes(f.b.data(), f.b.size());
        ++face_count;
    }
    o.u32(face_count);
    o.bytes(faces.b.data(), faces.b.size());
    Out edges;
    uint32_t edge_count = 0;
    for (int ei = 0; ei < brep.m_E.Count(); ++ei) {
        if (put_curve(edges, &brep.m_E[ei], false)) {
            ++edge_count;
        }
    }
    o.u32(edge_count);
    o.bytes(edges.b.data(), edges.b.size());
}

ON_Color object_color(const ONX_Model& model, const ON_3dmObjectAttributes& attrs) {
    if (attrs.ColorSource() == ON::color_from_object) {
        return attrs.m_color;
    }
    ON_ModelComponentReference ref = model.LayerFromIndex(attrs.m_layer_index);
    const ON_Layer* layer = ON_Layer::FromModelComponentRef(ref, nullptr);
    return layer ? layer->Color() : ON_Color::Black;
}

}  // namespace

extern "C" {

// Reads `path`; on success returns a malloc'd buffer (free with nh3dm_free) and its size.
// Returns nullptr when openNURBS cannot read the file.
uint8_t* nh3dm_read(const char* path, size_t* size) {
    *size = 0;
    std::vector<unsigned char> source;
    if (!read_file_bytes(path, source)) {
        return nullptr;
    }
    ONX_Model model;
    BoundedReadArchive archive(source.size(), source.data());
    if (!model.Read(archive, 0, 0, nullptr)) {
        return nullptr;
    }
    Out body;
    uint32_t count = 0;
    ONX_ModelComponentIterator it(model, ON_ModelComponent::Type::ModelGeometry);
    for (ON_ModelComponentReference ref = it.FirstComponentReference(); !ref.IsEmpty();
         ref = it.NextComponentReference()) {
        const ON_ModelGeometryComponent* mg =
            ON_ModelGeometryComponent::Cast(ref.ModelComponent());
        if (!mg) {
            continue;
        }
        const ON_Geometry* geom = mg->Geometry(nullptr);
        const ON_3dmObjectAttributes* attrs = mg->Attributes(nullptr);
        if (!geom || !attrs || !attrs->IsVisible()) {
            continue;
        }
        Out obj;
        uint32_t kind = 0;
        if (const ON_Curve* curve = ON_Curve::Cast(geom)) {
            if (put_curve(obj, curve, false)) {
                kind = CURVE;
            }
        } else if (const ON_Brep* brep = ON_Brep::Cast(geom)) {
            put_brep(obj, *brep);
            kind = BREP;
        } else if (const ON_Extrusion* ext = ON_Extrusion::Cast(geom)) {
            ON_Brep* form = ext->BrepForm(nullptr);
            if (form) {
                put_brep(obj, *form);
                delete form;
                kind = BREP;
            }
        } else if (const ON_Mesh* mesh = ON_Mesh::Cast(geom)) {
            obj.u32(static_cast<uint32_t>(mesh->m_V.Count()));
            for (int i = 0; i < mesh->m_V.Count(); ++i) {
                ON_3dPoint p = mesh->Vertex(i);
                obj.f64(p.x);
                obj.f64(p.y);
                obj.f64(p.z);
            }
            Out tris;
            uint32_t tri_count = 0;
            for (int i = 0; i < mesh->m_F.Count(); ++i) {
                const ON_MeshFace& f = mesh->m_F[i];
                tris.u32(f.vi[0]); tris.u32(f.vi[1]); tris.u32(f.vi[2]);
                ++tri_count;
                if (f.IsQuad()) {
                    tris.u32(f.vi[0]); tris.u32(f.vi[2]); tris.u32(f.vi[3]);
                    ++tri_count;
                }
            }
            obj.u32(tri_count);
            obj.bytes(tris.b.data(), tris.b.size());
            kind = MESH;
        } else if (const ON_Point* point = ON_Point::Cast(geom)) {
            obj.f64(point->point.x);
            obj.f64(point->point.y);
            obj.f64(point->point.z);
            kind = POINT_KIND;
        }
        if (kind == 0) {
            continue;  // not displayed by the prototype yet (reported by Rust as skipped)
        }
        body.bytes(&attrs->m_uuid, 16);
        body.u32(kind);
        ON_Color c = object_color(model, *attrs);
        body.u8(static_cast<uint8_t>(c.Red()));
        body.u8(static_cast<uint8_t>(c.Green()));
        body.u8(static_cast<uint8_t>(c.Blue()));
        body.u8(255);
        body.u32(static_cast<uint32_t>(obj.b.size()));
        body.bytes(obj.b.data(), obj.b.size());
        ++count;
    }
    Out all;
    all.bytes("NH3D0002", 8);
    all.u32(count);
    all.bytes(body.b.data(), body.b.size());
    uint8_t* result = static_cast<uint8_t*>(onmalloc(all.b.size()));
    if (!result) {
        return nullptr;
    }
    std::memcpy(result, all.b.data(), all.b.size());
    *size = all.b.size();
    return result;
}

void nh3dm_free(uint8_t* buffer) { onfree(buffer); }

// Test fixture: a box, a capped cylinder, a sphere and a cubic NURBS curve with fixed ids
// (00..01, 00..02, 00..03, 00..04) and object colours. Built by openNURBS itself.
int nh3dm_write_fixture(const char* path) {
    ONX_Model model;
    model.m_properties.m_RevisionHistory.NewRevision();
    model.AddDefaultLayer(nullptr, ON_Color::Black);
    auto add = [&](ON_Object* geometry, unsigned char tag, ON_Color color) {
        ON_3dmObjectAttributes attrs;
        attrs.m_uuid = ON_nil_uuid;
        attrs.m_uuid.Data4[7] = tag;
        attrs.m_layer_index = 0;
        attrs.SetColorSource(ON::color_from_object);
        attrs.m_color = color;
        model.AddModelGeometryComponent(geometry, &attrs);
        delete geometry;
    };
    const double box[8][3] = {{0, 0, 0}, {10, 0, 0}, {10, 10, 0}, {0, 10, 0},
                             {0, 0, 10}, {10, 0, 10}, {10, 10, 10}, {0, 10, 10}};
    ON_3dPoint corners[8];
    for (int i = 0; i < 8; ++i) {
        corners[i] = ON_3dPoint(box[i][0], box[i][1], box[i][2]);
    }
    add(ON_BrepBox(corners), 1, ON_Color(200, 0, 0));
    ON_Circle base(ON_Plane(ON_3dPoint(25, 5, 0), ON_3dVector::ZAxis), 5.0);
    add(ON_BrepCylinder(ON_Cylinder(base, 10.0), true, true), 2, ON_Color(0, 160, 0));
    add(ON_BrepSphere(ON_Sphere(ON_3dPoint(45, 5, 5), 5.0)), 3, ON_Color(0, 0, 220));
    ON_NurbsCurve* curve = ON_NurbsCurve::New(3, false, 4, 6);
    const double knots[] = {0, 0, 0, 1, 2, 3, 3, 3};
    for (int i = 0; i < 8; ++i) {
        curve->m_knot[i] = knots[i];
    }
    const double pts[6][3] = {{0, -15, 0}, {10, -25, 0}, {20, -5, 0},
                              {30, -25, 0}, {40, -5, 0}, {50, -15, 0}};
    for (int i = 0; i < 6; ++i) {
        curve->SetCV(i, ON_3dPoint(pts[i][0], pts[i][1], pts[i][2]));
    }
    add(curve, 4, ON_Color(220, 120, 0));
    return model.Write(path, 0) ? 0 : 1;
}

}  // extern "C"

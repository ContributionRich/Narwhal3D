// SPDX-License-Identifier: GPL-3.0-or-later
// openNURBS glue for the native host's document model (native/host_document).
//
// Rust owns the document: objects, layers, selection and the one Undo history. This file
// only reads and writes .3dm through the pinned openNURBS 8.35 and moves single objects
// as EXACT openNURBS archives (nothing is tessellated, approximated or reconstructed).
//
// Save is "write what was read" (the qualified native save, g37-native-save-auto): the
// opened file's bytes are read again into a fresh ONX_Model, objects the host did not
// change stay exactly as read, the plan's edits are applied, and ONX_Model::Write
// (version 8) writes the result -- the same openNURBS entry the native writer uses.
#include "opennurbs.h"
#include "opennurbs_extensions.h"
#include <cstdint>
#include <cstring>
#include <map>
#include <memory>
#include <set>
#include <stdexcept>
#include <string>
#include <vector>

namespace {

constexpr int archive_3dm_version = 80;   // as the document mirror
constexpr size_t max_stream = 512u * 1024 * 1024;

using Bytes = std::vector<uint8_t>;
struct UuidLess { bool operator()(const ON_UUID& a, const ON_UUID& b) const { return ON_UuidCompare(&a, &b) < 0; } };
using UuidSet = std::set<ON_UUID, UuidLess>;

struct Out {
    Bytes b;
    void bytes(const void* p, size_t n) {
        const uint8_t* c = static_cast<const uint8_t*>(p);
        b.insert(b.end(), c, c + n);
    }
    void u8(uint8_t v) { bytes(&v, 1); }
    void u32(uint32_t v) { bytes(&v, 4); }
    void i32(int32_t v) { bytes(&v, 4); }
    void f64(double v) { bytes(&v, 8); }
    void id(const ON_UUID& u) { bytes(&u, 16); }
    void blob(const Bytes& v) { u32(static_cast<uint32_t>(v.size())); bytes(v.data(), v.size()); }
    void str(const ON_wString& s) {
        ON_String utf8(s);
        u32(static_cast<uint32_t>(utf8.Length()));
        bytes(utf8.Array(), static_cast<size_t>(utf8.Length()));
    }
    void color(const ON_Color& c) { u8(c.Red()); u8(c.Green()); u8(c.Blue()); u8(255 - c.Alpha()); }
};

struct In {
    const uint8_t* p;
    size_t n;
    size_t at = 0;
    void need(size_t k) { if (k > n - at) throw std::runtime_error("truncated host plan"); }
    uint8_t u8() { need(1); return p[at++]; }
    uint32_t u32() { need(4); uint32_t v; std::memcpy(&v, p + at, 4); at += 4; return v; }
    int32_t i32() { return static_cast<int32_t>(u32()); }
    double f64() { need(8); double v; std::memcpy(&v, p + at, 8); at += 8; return v; }
    ON_UUID id() { need(16); ON_UUID v; std::memcpy(&v, p + at, 16); at += 16; return v; }
    Bytes blob() { const uint32_t k = u32(); need(k); Bytes v(p + at, p + at + k); at += k; return v; }
    ON_wString str() {
        const uint32_t k = u32(); need(k);
        ON_String s(reinterpret_cast<const char*>(p + at), static_cast<int>(k)); at += k;
        return ON_wString(s);
    }
    ON_Color color() { const int r = u8(), g = u8(), b = u8(), a = u8(); return ON_Color(r, g, b, 255 - a); }
};

struct Model {
    Bytes source;   // the opened file (empty: a new document)
    ONX_Model model;
};

std::string log_string(const ON_wString& text) { return std::string(ON_String(text).Array()); }

uint8_t* give(const Bytes& v, size_t* size) {
    *size = v.size();
    uint8_t* r = static_cast<uint8_t*>(onmalloc(v.empty() ? 1 : v.size()));
    if (!r) throw std::bad_alloc();
    if (!v.empty()) std::memcpy(r, v.data(), v.size());
    return r;
}

void fail(char** error, const std::string& message) {
    if (!error) return;
    *error = static_cast<char*>(onmalloc(message.size() + 1));
    if (*error) std::memcpy(*error, message.c_str(), message.size() + 1);
}

template <class F> int guard(char** error, F&& f) {
    try { f(); return 0; }
    catch (const std::exception& e) { fail(error, e.what()); }
    catch (...) { fail(error, "unknown native failure"); }
    return 1;
}

// An object's complete archive: WriteObject of a private duplicate (userdata may
// DeleteAfterWrite, so the document's own object is never written).
Bytes archive_of(const ON_Object& object) {
    if (const auto* a = dynamic_cast<const ON_Annotation*>(&object))
        if (a->HasDimensionStyleOverrides())
            throw std::runtime_error("not implemented yet: an annotation with dimension style overrides cannot be carried as one object");
    std::unique_ptr<ON_Object> copy(object.Duplicate());
    if (!copy) throw std::runtime_error("object duplication failed");
    ON_Write3dmBufferArchive archive(0, max_stream, archive_3dm_version, ON::Version());
    if (!archive.WriteObject(*copy)) throw std::runtime_error("object serialization failed");
    const auto* d = static_cast<const uint8_t*>(archive.Buffer());
    return Bytes(d, d + archive.SizeOfArchive());
}

std::unique_ptr<ON_Object> object_from(const Bytes& bytes) {
    ON_Read3dmBufferArchive archive(bytes.size(), bytes.data(), false, archive_3dm_version, ON::Version());
    archive.SetReferencedComponentIndexMapping(false);   // a standalone archive has no tables
    ON_Object* raw = nullptr;
    const int rc = archive.ReadObject(&raw);
    std::unique_ptr<ON_Object> owned(raw);
    if (rc != 1 || !owned) throw std::runtime_error("object archive read failed");
    return owned;
}

template <class T> std::unique_ptr<T> typed_from(const Bytes& bytes, const char* what) {
    auto o = object_from(bytes);
    T* t = T::Cast(o.get());
    if (!t) throw std::runtime_error(std::string("archive is not ") + what);
    o.release();
    return std::unique_ptr<T>(t);
}

void put_strings(Out& o, const ON_Object& object) {
    ON_ClassArray<ON_UserString> strings;
    object.GetUserStrings(strings);
    o.u32(static_cast<uint32_t>(strings.Count()));
    for (int i = 0; i < strings.Count(); ++i) { o.str(strings[i].m_key); o.str(strings[i].m_string_value); }
}

// Attribute fields the host edits; everything else in the attributes is kept as it was.
void put_attributes(Out& o, const ON_3dmObjectAttributes& a) {
    o.i32(a.m_layer_index);
    o.str(a.m_name);
    o.u8(static_cast<uint8_t>(a.Mode()));
    o.u8(a.IsVisible() ? 1 : 0);
    o.u8(static_cast<uint8_t>(a.ColorSource()));
    o.color(a.m_color);
    put_strings(o, a);
}

void take_attributes(In& in, ON_3dmObjectAttributes& a, const ONX_Model& model) {
    const ON_UUID layer = in.id();
    const ON_Layer* l = ON_Layer::Cast(model.LayerFromId(layer).ModelComponent());
    if (!l) throw std::runtime_error("an object names a layer the document does not hold");
    a.m_layer_index = l->Index();
    a.m_name = in.str();
    a.SetMode(ON::ObjectMode(in.u8()));
    a.SetVisible(in.u8() != 0);
    a.SetColorSource(ON::ObjectColorSource(in.u8()));
    a.m_color = in.color();
    const uint32_t count = in.u32();
    // Replace the user strings with the plan's (key order kept).
    ON_ClassArray<ON_UserString> old;
    a.GetUserStrings(old);
    for (int i = 0; i < old.Count(); ++i) a.SetUserString(old[i].m_key, nullptr);
    for (uint32_t i = 0; i < count; ++i) {
        const ON_wString k = in.str(), v = in.str();
        if (!a.SetUserString(k, v)) throw std::runtime_error("attribute user string refused");
    }
}

void put_layer(Out& o, const ON_Layer& l) {
    o.id(l.Id());
    o.i32(l.Index());
    o.str(l.Name());
    o.id(l.ParentLayerId());
    o.color(l.Color());
    o.u8(l.IsVisible() ? 1 : 0);
    o.u8(l.IsLocked() ? 1 : 0);
}

void take_layer(In& in, ON_Layer& l) {
    l.SetName(in.str());
    l.SetParentLayerId(in.id());
    l.SetColor(in.color());
    l.SetVisible(in.u8() != 0);
    l.SetLocked(in.u8() != 0);
}

const ON_ModelGeometryComponent* geometry_component(const ONX_Model& m, const ON_UUID& id) {
    const ON_ModelGeometryComponent& c = m.ModelGeometryComponentFromId(id);
    return c.IsEmpty() || c.Geometry(nullptr) == nullptr ? nullptr : &c;
}

// The document as the host sees it: NHD1 | units | layers | objects.
Bytes export_model(const ONX_Model& m) {
    Out o;
    o.bytes("NHD1", 4);
    o.u32(static_cast<uint32_t>(m.m_settings.m_ModelUnitsAndTolerances.m_unit_system.UnitSystem()));
    o.f64(m.m_settings.m_ModelUnitsAndTolerances.m_absolute_tolerance);
    Out layers; uint32_t nl = 0;
    ONX_ModelComponentIterator li(m, ON_ModelComponent::Type::Layer);
    for (const ON_ModelComponent* c = li.FirstComponent(); c; c = li.NextComponent())
        if (const ON_Layer* l = ON_Layer::Cast(c)) { put_layer(layers, *l); ++nl; }
    o.u32(nl); o.bytes(layers.b.data(), layers.b.size());
    Out objects; uint32_t no = 0;
    ONX_ModelComponentIterator gi(m, ON_ModelComponent::Type::ModelGeometry);
    for (const ON_ModelComponent* c = gi.FirstComponent(); c; c = gi.NextComponent()) {
        const auto* g = ON_ModelGeometryComponent::Cast(c);
        const ON_Geometry* geom = g ? g->Geometry(nullptr) : nullptr;
        const ON_3dmObjectAttributes* a = g ? g->Attributes(nullptr) : nullptr;
        if (!geom || !a) continue;
        objects.id(a->m_uuid);
        objects.str(ON_wString(geom->ClassId()->ClassName()));
        put_attributes(objects, *a);
        put_strings(objects, *geom);
        ++no;
    }
    o.u32(no); o.bytes(objects.b.data(), objects.b.size());
    return o.b;
}

bool read_bytes(ONX_Model& model, const Bytes& bytes, std::string& why) {
    ON_Read3dmBufferArchive archive(bytes.size(), bytes.data(), false, 0, ON::Version());
    ON_wString text; ON_TextLog log(text);
    if (model.Read(archive, &log)) return true;
    why = log_string(text);
    return false;
}

// Canonical archive for comparisons only: chunk CRC words and userdata copy counters are
// bookkeeping (the document observer's rule); every payload byte remains.
class Canonical : public ON_Write3dmBufferArchive {
public:
    Canonical() : ON_Write3dmBufferArchive(0, max_stream, archive_3dm_version, ON::Version()) {}
    std::vector<std::pair<size_t, size_t>> skip;
    Bytes take() {
        const auto* d = static_cast<const uint8_t*>(Buffer());
        Bytes out(d, d + SizeOfArchive());
        for (auto& f : skip)
            if (f.first <= out.size() && f.second <= out.size() - f.first)
                std::fill(out.begin() + f.first, out.begin() + f.first + f.second, 0);
        return out;
    }
protected:
    size_t Internal_WriteOverride(size_t count, const void* data) override {
        ON_3DM_BIG_CHUNK chunk;
        const auto position = CurrentPosition();
        if (count == 8 && GetCurrentChunk(chunk) > 0 && chunk.m_bLongChunk && position + count == chunk.m_start_offset) {
            const auto crc = chunk.SizeofCRC();
            if (crc && chunk.m_end_offset >= crc) skip.emplace_back(static_cast<size_t>(chunk.m_end_offset - crc), static_cast<size_t>(crc));
            if (chunk.m_typecode == TCODE_OPENNURBS_CLASS_USERDATA_HEADER) skip.emplace_back(static_cast<size_t>(chunk.m_start_offset + 32), 4);
        }
        return ON_Write3dmBufferArchive::Internal_WriteOverride(count, data);
    }
};

// A component a standalone archive cannot hold is compared by its XML (render content) or,
// for anything else, by class name and openNURBS DataCRC -- weaker, and marked so.
Bytes canonical(const ON_Object& object) {
    std::unique_ptr<ON_Object> copy(object.Duplicate());
    Canonical a;
    if (copy && a.WriteObject(*copy)) return a.take();
    Out o;
    // RDK render content (materials, environments, textures) does not write standalone
    // (MEASURED on the owner's corpus): compare its complete XML, children included.
    if (const auto* rc = dynamic_cast<const ON_RenderContent*>(&object)) {
        o.bytes("XML:", 4);
        o.str(ON_wString(object.ClassId()->ClassName()));
        o.str(rc->XML(true));
        return o.b;
    }
    o.bytes("CRC:", 4);
    o.str(ON_wString(object.ClassId()->ClassName()));
    o.u32(object.DataCRC(0));
    return o.b;
}

}  // namespace

extern "C" {

void nhd_free(void* p) { onfree(p); }

void* nhd_new_model() {
    auto* m = new Model();
    m->model.AddDefaultLayer(L"Default", ON_Color::Black);
    return m;
}

void* nhd_open(const char* path, char** error) {
    Model* result = nullptr;
    guard(error, [&] {
        FILE* fp = ON::OpenFile(path, "rb");
        if (!fp) throw std::runtime_error("the file cannot be opened");
        auto m = std::make_unique<Model>();
        char buf[1 << 16];
        size_t k;
        while ((k = fread(buf, 1, sizeof buf, fp)) > 0) m->source.insert(m->source.end(), buf, buf + k);
        ON::CloseFile(fp);
        std::string why;
        if (!read_bytes(m->model, m->source, why)) throw std::runtime_error("openNURBS cannot read the file: " + why);
        result = m.release();
    });
    return result;
}

void nhd_close(void* model) { delete static_cast<Model*>(model); }

uint8_t* nhd_export(void* model, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] { r = give(export_model(static_cast<Model*>(model)->model), size); });
    return r;
}

// The exact geometry and attribute archives of one opened object.
uint8_t* nhd_object_archive(void* model, const uint8_t* id16, int attributes, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        ON_UUID id; std::memcpy(&id, id16, 16);
        const auto* c = geometry_component(static_cast<Model*>(model)->model, id);
        if (!c) throw std::runtime_error("no such object in the opened document");
        r = give(attributes ? archive_of(*c->Attributes(nullptr)) : archive_of(*c->Geometry(nullptr)), size);
    });
    return r;
}

// Default attributes archive for a new object (layer, name and the rest come from the plan).
uint8_t* nhd_default_attributes(size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] { ON_3dmObjectAttributes a; r = give(archive_of(a), size); });
    return r;
}

// Geometry summary: class name + geometry user strings (recipe/master keys live there).
uint8_t* nhd_geometry_info(const uint8_t* bytes, size_t n, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        auto g = typed_from<ON_Geometry>(Bytes(bytes, bytes + n), "geometry");
        Out o;
        o.str(ON_wString(g->ClassId()->ClassName()));
        put_strings(o, *g);
        ON_BoundingBox box = g->BoundingBox();
        for (int i = 0; i < 3; ++i) o.f64(box.m_min[i]);
        for (int i = 0; i < 3; ++i) o.f64(box.m_max[i]);
        if (const ON_Brep* brep = ON_Brep::Cast(g.get())) { o.u32(brep->m_F.Count()); o.u8(brep->IsSolid() ? 1 : 0); }
        else { o.u32(0); o.u8(0); }
        r = give(o.b, size);
    });
    return r;
}

// Set (value != null) or delete one geometry user string; returns the new exact archive.
uint8_t* nhd_geometry_set_user_string(const uint8_t* bytes, size_t n, const char* key, const char* value,
                                       size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        auto g = typed_from<ON_Geometry>(Bytes(bytes, bytes + n), "geometry");
        const ON_wString k{ON_String(key)};
        const bool ok = value ? g->SetUserString(k, ON_wString(ON_String(value))) : g->SetUserString(k, nullptr);
        if (!ok && value) throw std::runtime_error("geometry refused the user string");
        r = give(archive_of(*g), size);
    });
    return r;
}

// Exact transform (ON_Geometry::Transform on the NURBS/brep itself, never a mesh).
uint8_t* nhd_geometry_transform(const uint8_t* bytes, size_t n, const double* m16, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        auto g = typed_from<ON_Geometry>(Bytes(bytes, bytes + n), "geometry");
        ON_Xform x;
        for (int i = 0; i < 4; ++i) for (int j = 0; j < 4; ++j) x.m_xform[i][j] = m16[4 * i + j];
        if (!g->Transform(x)) throw std::runtime_error("the geometry refused the transform");
        r = give(archive_of(*g), size);
    });
    return r;
}

// Additive (host_automation): signed volume of a brep whose every face is its whole
// untrimmed surface (ON_Brep::FaceIsSurface), by the divergence theorem,
// V = 1/3 sum over faces of the integral of P . (Su x Sv) (negated for reversed faces),
// Gauss-Legendre 8x8 per knot span. Exact for bilinear planar faces (boxes).
// Positive = outward faces. Trimmed faces are refused (not implemented).
static double signed_volume_of(const ON_Brep& b) {
    static const double x[8] = {-0.9602898564975363, -0.7966664774136267, -0.5255324099163290,
        -0.1834346424956498, 0.1834346424956498, 0.5255324099163290, 0.7966664774136267, 0.9602898564975363};
    static const double w[8] = {0.1012285362903763, 0.2223810344533745, 0.3137066458778873,
        0.3626837833783620, 0.3626837833783620, 0.3137066458778873, 0.2223810344533745, 0.1012285362903763};
    double volume = 0.0;
    for (int fi = 0; fi < b.m_F.Count(); ++fi) {
        if (!b.FaceIsSurface(fi)) throw std::runtime_error("a trimmed face: signed volume not implemented");
        const ON_BrepFace& f = b.m_F[fi];
        const ON_Surface* srf = f.SurfaceOf();
        if (!srf) throw std::runtime_error("face without surface");
        const int cu = srf->SpanCount(0), cv = srf->SpanCount(1);
        std::vector<double> su(cu + 1), sv(cv + 1);
        srf->GetSpanVector(0, su.data()); srf->GetSpanVector(1, sv.data());
        double face = 0.0;
        for (int i = 0; i < cu; ++i) for (int j = 0; j < cv; ++j) {
            const double hu = 0.5 * (su[i + 1] - su[i]), hv = 0.5 * (sv[j + 1] - sv[j]);
            for (int a = 0; a < 8; ++a) for (int c = 0; c < 8; ++c) {
                ON_3dPoint p; ON_3dVector du, dv;
                srf->Ev1Der(su[i] + hu * (x[a] + 1.0), sv[j] + hv * (x[c] + 1.0), p, du, dv);
                face += w[a] * w[c] * hu * hv * (ON_3dVector(p) * ON_CrossProduct(du, dv));
            }
        }
        volume += f.m_bRev ? -face : face;
    }
    return volume / 3.0;
}

// Additive (host_automation, mirror): a reflection reverses orientation. MEASURED: the
// stand-alone ON_Brep::SolidOrientation cannot tell inward from outward (returns 2), so a
// closed brep is measured by its signed volume and flipped when negative. A closed brep
// whose orientation cannot be measured (trimmed faces) is refused, never left inverted.
uint8_t* nhd_brep_orient_outward(const uint8_t* bytes, size_t n, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        auto g = typed_from<ON_Geometry>(Bytes(bytes, bytes + n), "geometry");
        if (ON_Brep* b = ON_Brep::Cast(g.get())) {
            if (b->IsSolid() && signed_volume_of(*b) < 0.0) b->Flip();
        }
        r = give(archive_of(*g), size);
    });
    return r;
}

uint8_t* nhd_brep_signed_volume(const uint8_t* bytes, size_t n, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        auto g = typed_from<ON_Geometry>(Bytes(bytes, bytes + n), "geometry");
        const ON_Brep* b = ON_Brep::Cast(g.get());
        if (!b) throw std::runtime_error("not a brep");
        const double volume = signed_volume_of(*b);
        Bytes out(sizeof(double));
        std::memcpy(out.data(), &volume, sizeof(double));
        r = give(out, size);
    });
    return r;
}

// ON_NurbsCurve from its exact data: cv = (dim or dim+1 if rational) * count doubles.
uint8_t* nhd_nurbs_curve(int dim, int rational, int order, int count, const double* cv, const double* knots,
                         size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        ON_NurbsCurve c(dim, rational != 0, order, count);
        const int stride = dim + (rational ? 1 : 0);
        for (int i = 0; i < count; ++i)
            for (int k = 0; k < stride; ++k) c.CV(i)[k] = cv[stride * i + k];
        for (int i = 0; i < order + count - 2; ++i) c.m_knot[i] = knots[i];
        if (!c.IsValid()) throw std::runtime_error("invalid NURBS curve data");
        r = give(archive_of(c), size);
    });
    return r;
}

uint8_t* nhd_nurbs_surface(int rational, int order_u, int order_v, int count_u, int count_v, const double* cv,
                           const double* knots_u, const double* knots_v, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        ON_NurbsSurface s(3, rational != 0, order_u, order_v, count_u, count_v);
        const int stride = 3 + (rational ? 1 : 0);
        for (int i = 0; i < count_u; ++i)
            for (int j = 0; j < count_v; ++j)
                for (int k = 0; k < stride; ++k) s.CV(i, j)[k] = cv[stride * (i * count_v + j) + k];
        for (int i = 0; i < order_u + count_u - 2; ++i) s.m_knot[0][i] = knots_u[i];
        for (int i = 0; i < order_v + count_v - 2; ++i) s.m_knot[1][i] = knots_v[i];
        if (!s.IsValid()) throw std::runtime_error("invalid NURBS surface data");
        r = give(archive_of(s), size);
    });
    return r;
}

// Save. Plan: u32 units, f64 tolerance; u32 layers [id, flag(0 keep,1 edit,2 new), fields if 1/2];
// u32 objects [id, attr kind (0 source, 1 archive, 2 source+edits), [attr blob if 1],
//              geom kind (0 source, 1 archive), [geom blob if 1], [attr fields if attr kind != 0]].
// Objects of the opened file absent from the plan are deleted; source/source objects stay
// exactly as read and in their order; every other object is (re)added after them in plan order.
int nhd_save(void* model, const uint8_t* plan, size_t n, const char* path, char** error) {
    return guard(error, [&] {
        const Model& open = *static_cast<Model*>(model);
        ONX_Model fresh;
        if (open.source.empty()) {
            // A new document: settings as created; every layer comes from the plan.
            fresh.m_settings = open.model.m_settings;
        } else {
            std::string why;
            if (!read_bytes(fresh, open.source, why)) throw std::runtime_error("re-read of the opened file failed: " + why);
        }
        In in{plan, n};
        fresh.m_settings.m_ModelUnitsAndTolerances.m_unit_system.SetUnitSystem(ON::LengthUnitSystemFromUnsigned(in.u32()));
        fresh.m_settings.m_ModelUnitsAndTolerances.m_absolute_tolerance = in.f64();
        const uint32_t nl = in.u32();
        UuidSet planned_layers;
        for (uint32_t i = 0; i < nl; ++i) {
            const ON_UUID id = in.id();
            planned_layers.insert(id);
            const uint8_t flag = in.u8();
            if (flag == 0) {
                if (fresh.LayerFromId(id).IsEmpty()) throw std::runtime_error("a kept layer is not in the opened file");
                continue;
            }
            if (flag == 1) {
                ON_ModelComponentReference ref = fresh.LayerFromId(id);
                // `fresh` is this call's private model and `ref` its only outside reference;
                // ExclusiveModelComponent refuses because the model itself holds one.
                ON_Layer* l = const_cast<ON_Layer*>(ON_Layer::Cast(ref.ModelComponent()));
                if (!l) throw std::runtime_error("an edited layer is not in the opened file");
                take_layer(in, *l);
                continue;
            }
            ON_Layer l;
            l.SetId(id);
            take_layer(in, l);
            if (fresh.AddModelComponent(l, false).IsEmpty()) throw std::runtime_error("openNURBS refused a new layer");
        }
        ONX_ModelComponentIterator li(fresh, ON_ModelComponent::Type::Layer);
        for (const ON_ModelComponent* c = li.FirstComponent(); c; c = li.NextComponent())
            if (!planned_layers.count(c->Id())) throw std::runtime_error("not implemented yet: deleting a layer of the opened file");
        struct Add { ON_UUID id; std::unique_ptr<ON_Geometry> geom; std::unique_ptr<ON_3dmObjectAttributes> attrs; };
        std::vector<Add> adds;
        UuidSet kept;
        const uint32_t no = in.u32();
        for (uint32_t i = 0; i < no; ++i) {
            const ON_UUID id = in.id();
            const uint8_t attr_kind = in.u8();
            Bytes attr_bytes;
            if (attr_kind == 1) attr_bytes = in.blob();
            const uint8_t geom_kind = in.u8();
            Bytes geom_bytes;
            if (geom_kind == 1) geom_bytes = in.blob();
            if (attr_kind == 0 && geom_kind == 0) { kept.insert(id); continue; }
            const auto* c = geometry_component(fresh, id);
            Add a{id, nullptr, nullptr};
            if (geom_kind == 1) a.geom = typed_from<ON_Geometry>(geom_bytes, "geometry");
            else if (c) a.geom.reset(ON_Geometry::Cast(c->Geometry(nullptr)->Duplicate()));
            else throw std::runtime_error("an object's source geometry is not in the opened file");
            if (attr_kind == 1) a.attrs = typed_from<ON_3dmObjectAttributes>(attr_bytes, "object attributes");
            else if (c) a.attrs.reset(new ON_3dmObjectAttributes(*c->Attributes(nullptr)));
            else throw std::runtime_error("an object's source attributes are not in the opened file");
            if (attr_kind != 0) take_attributes(in, *a.attrs, fresh);
            a.attrs->m_uuid = id;
            adds.push_back(std::move(a));
        }
        if (in.at != n) throw std::runtime_error("host plan has trailing bytes");
        std::vector<ON_UUID> remove;
        ONX_ModelComponentIterator gi(fresh, ON_ModelComponent::Type::ModelGeometry);
        for (const ON_ModelComponent* c = gi.FirstComponent(); c; c = gi.NextComponent())
            if (!kept.count(c->Id())) remove.push_back(c->Id());
        for (const auto& id : remove) fresh.RemoveModelComponent(ON_ModelComponent::Type::ModelGeometry, id);
        for (auto& a : adds) {
            ON_ModelComponentReference ref = fresh.AddManagedModelGeometryComponent(a.geom.get(), a.attrs.get(), false);
            if (ref.IsEmpty()) throw std::runtime_error("openNURBS refused an object (duplicate id?)");
            a.geom.release(); a.attrs.release();
        }
        ON_wString text; ON_TextLog log(text);
        if (!fresh.Write(path, 8, &log)) throw std::runtime_error("native write failed: " + log_string(text));
    });
}

// Comparison records of a file: NHR1 | settings | per table: type, count, [key, bytes].
// Keys are component ids; history records (fresh id on every read, MEASURED by the native
// save work), id-less dimension styles and embedded files (fresh id on every read, MEASURED
// on the owner's corpus) are keyed by their order and compared without their id. Properties (revision
// history, application) are re-save noise and are not compared.
uint8_t* nhd_records(const char* path, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        ONX_Model m;
        ON_wString text; ON_TextLog log(text);
        if (!m.Read(path, &log)) throw std::runtime_error("openNURBS cannot read the file: " + log_string(text));
        Out o;
        o.bytes("NHR1", 4);
        {
            ON_Write3dmBufferArchive a(0, max_stream, archive_3dm_version, ON::Version());
            if (!m.m_settings.Write(a)) throw std::runtime_error("settings write failed");
            const auto* d = static_cast<const uint8_t*>(a.Buffer());
            o.blob(Bytes(d, d + a.SizeOfArchive()));
        }
        const ON_ModelComponent::Type types[] = {
            ON_ModelComponent::Type::Image, ON_ModelComponent::Type::TextureMapping,
            ON_ModelComponent::Type::RenderMaterial, ON_ModelComponent::Type::LinePattern,
            ON_ModelComponent::Type::Layer, ON_ModelComponent::Type::Group,
            ON_ModelComponent::Type::TextStyle, ON_ModelComponent::Type::DimStyle,
            ON_ModelComponent::Type::RenderLight, ON_ModelComponent::Type::HatchPattern,
            ON_ModelComponent::Type::InstanceDefinition, ON_ModelComponent::Type::ModelGeometry,
            ON_ModelComponent::Type::HistoryRecord, ON_ModelComponent::Type::RenderContent,
            ON_ModelComponent::Type::EmbeddedFile, ON_ModelComponent::Type::SectionStyle};
        for (auto t : types) {
            Out table; uint32_t count = 0;
            ONX_ModelComponentIterator it(m, t);
            for (const ON_ModelComponent* c = it.FirstComponent(); c; c = it.NextComponent()) {
                ON_UUID key = c->Id();
                const bool by_order = t == ON_ModelComponent::Type::HistoryRecord || t == ON_ModelComponent::Type::DimStyle
                    || t == ON_ModelComponent::Type::EmbeddedFile;
                if (by_order) { key = ON_nil_uuid; std::memcpy(&key, &count, 4); }
                table.id(key);
                if (const auto* g = ON_ModelGeometryComponent::Cast(c)) {
                    Bytes both = canonical(*g->Attributes(nullptr));
                    const Bytes gb = canonical(*g->Geometry(nullptr));
                    both.insert(both.end(), gb.begin(), gb.end());
                    table.blob(both);
                } else if (by_order) {
                    std::unique_ptr<ON_Object> copy(c->Duplicate());
                    auto* mc = dynamic_cast<ON_ModelComponent*>(copy.get());
                    if (mc) mc->ClearId();
                    table.blob(canonical(*copy));
                } else {
                    table.blob(canonical(*c));
                }
                ++count;
            }
            o.u32(static_cast<uint32_t>(t)); o.u32(count); o.bytes(table.b.data(), table.b.size());
        }
        r = give(o.b, size);
    });
    return r;
}

// Test fixture, "corpus style": several layers (one nested, one hidden), a rational NURBS
// circle, a cubic curve, a NURBS surface, a 3-face capped cylinder brep and a box brep,
// object names, colours, attribute and geometry user strings including the app's recipe
// and master keys, and a document user string. Built by openNURBS itself.
int nhd_write_fixture(const char* path, char** error) {
    return guard(error, [&] {
        ONX_Model model;
        model.m_settings.m_ModelUnitsAndTolerances.m_unit_system.SetUnitSystem(ON::LengthUnitSystem::Millimeters);
        model.m_settings.m_ModelUnitsAndTolerances.m_absolute_tolerance = 0.001;
        model.SetDocumentUserString(L"Narwhal3D:LayerStates", L"[]");
        const int base = model.AddDefaultLayer(L"Default", ON_Color::Black);
        auto layer = [&](const wchar_t* name, uint8_t tag, ON_Color color, const ON_UUID& parent, bool visible) {
            ON_Layer l; ON_UUID id = ON_nil_uuid; id.Data4[6] = 0xAA; id.Data4[7] = tag;
            l.SetId(id); l.SetName(name); l.SetColor(color); l.SetParentLayerId(parent); l.SetVisible(visible);
            return ON_Layer::Cast(model.AddModelComponent(l, false).ModelComponent())->Index();
        };
        const int parts = layer(L"Parts", 1, ON_Color(200, 0, 0), ON_nil_uuid, true);
        ON_UUID parts_id = ON_nil_uuid; parts_id.Data4[6] = 0xAA; parts_id.Data4[7] = 1;
        const int bolts = layer(L"Bolts", 2, ON_Color(0, 0, 200), parts_id, true);
        const int hidden = layer(L"Hidden", 3, ON_Color(90, 90, 90), ON_nil_uuid, false);
        auto add = [&](ON_Geometry* g, uint8_t tag, int li, const wchar_t* name) {
            ON_3dmObjectAttributes a;
            a.m_uuid = ON_nil_uuid; a.m_uuid.Data4[7] = tag;
            a.m_layer_index = li; a.m_name = name;
            a.SetColorSource(ON::color_from_object); a.m_color = ON_Color(10 * tag, 20, 30);
            a.SetUserString(L"Part", name);
            model.AddModelGeometryComponent(g, &a);
            delete g;
        };
        ON_NurbsCurve* circle = new ON_NurbsCurve();
        ON_Circle(ON_Plane::World_xy, 5.0).GetNurbForm(*circle);   // degree 2 rational, 9 CVs
        add(circle, 1, base, L"circle");
        ON_NurbsCurve* cubic = ON_NurbsCurve::New(3, false, 4, 6);
        const double knots[] = {0, 0, 0, 1, 2, 3, 3, 3};
        for (int i = 0; i < 8; ++i) cubic->m_knot[i] = knots[i];
        for (int i = 0; i < 6; ++i) cubic->SetCV(i, ON_3dPoint(10.0 * i, (i % 2) ? -10 : 0, 0));
        add(cubic, 2, parts, L"cubic");
        ON_NurbsSurface* surface = ON_NurbsSurface::New(3, false, 3, 3, 4, 4);
        const double sk[] = {0, 0, 1, 2, 2};
        for (int i = 0; i < 5; ++i) { surface->m_knot[0][i] = sk[i]; surface->m_knot[1][i] = sk[i]; }
        for (int i = 0; i < 4; ++i) for (int j = 0; j < 4; ++j)
            surface->SetCV(i, j, ON_3dPoint(i * 5.0, j * 5.0, ((i + j) % 3) * 2.0));
        add(surface, 3, parts, L"surface");
        ON_Circle base_circle(ON_Plane(ON_3dPoint(25, 5, 0), ON_3dVector::ZAxis), 5.0);
        ON_Brep* cylinder = ON_BrepCylinder(ON_Cylinder(base_circle, 10.0), true, true);   // 3 faces
        cylinder->SetUserString(L"Narwhal3D:Recipe",
            L"{\"kind\":\"cylinder\",\"radius\":5.0,\"height\":10.0,\"center\":[25,5,0]}");
        cylinder->SetUserString(L"Narwhal3D:Representation", L"analytic");
        add(cylinder, 4, bolts, L"cylinder");
        const double c8[8][3] = {{0,0,0},{10,0,0},{10,10,0},{0,10,0},{0,0,10},{10,0,10},{10,10,10},{0,10,10}};
        ON_3dPoint corners[8];
        for (int i = 0; i < 8; ++i) corners[i] = ON_3dPoint(c8[i][0], c8[i][1], c8[i][2]);
        ON_Brep* box = ON_BrepBox(corners);
        box->SetUserString(L"Narwhal3D:KernelShape", L"0b9a7a7e-1111-4222-8333-944455556666");
        box->SetUserString(L"Narwhal3D:Representation", L"analytic-master");
        box->SetUserString(L"Narwhal3D:Recipe", L"{\"kind\":\"box\",\"size\":[10,10,10]}");
        add(box, 5, hidden, L"box");
        ON_wString text; ON_TextLog log(text);
        if (!model.Write(path, 8, &log)) throw std::runtime_error("fixture write failed: " + log_string(text));
    });
}

}  // extern "C"

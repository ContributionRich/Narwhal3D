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
#include "../../narwhal_host/cpp/bounded_read.h"
#include "opennurbs_extensions.h"
#include <cmath>
#include <algorithm>
#include <cstdint>
#include <cstring>
#include <ctime>
#include <functional>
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

std::string log_string(const ON_wString& text) {
    // openNURBS' ON_String::Array() can be null for an empty ON_wString
    // (measured on macOS: an unreadable file with no log text segfaults in
    // std::string(const char*)), so do not hand a null pointer to strlen.
    // The converted text has to outlive the pointer into it.
    const ON_String utf8(text);
    const char* c = utf8.Array();
    return c ? std::string(c) : std::string();
}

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

// Every dimension style id an annotation archive of this process has named. A
// standalone archive has no tables, and openNURBS resets an annotation's style id it
// cannot find in the archive manifest to the default style (Read3dmReferencedComponentId,
// MEASURED: a text in style "Mech" came back in the default style), so object_from
// lists these ids in the reading archive's manifest. Callers hold the Rust-side openNURBS
// lock, so the registry needs no lock of its own.
static std::vector<ON_UUID>& annotation_styles() {
    static std::vector<ON_UUID> ids;
    return ids;
}
static void remember_style(const ON_UUID& id) {
    if (id == ON_nil_uuid) return;
    auto& ids = annotation_styles();
    if (std::find(ids.begin(), ids.end(), id) == ids.end()) ids.push_back(id);
}

// An object's complete archive: WriteObject of a private duplicate (userdata may
// DeleteAfterWrite, so the document's own object is never written).
// openNURBS writes an annotation's style overrides only when its parent style is in the
// writing archive's manifest (Internal_Write3dmDimStyleOverrides), so the annotation's
// style is listed there; the result is read back and refused if the overrides were lost.
static void list_style(const ON_BinaryArchive& archive, const ON_UUID& id) {
    ON_wString assigned;
    const_cast<ON_ComponentManifest&>(archive.Manifest())
        .AddComponentToManifest(ON_ModelComponent::Type::DimStyle, 0, ON_nil_uuid, id,
                                static_cast<const wchar_t*>(ON_IdToString(id)), assigned);
}

std::unique_ptr<ON_Object> object_from(const Bytes& bytes);

Bytes archive_of(const ON_Object& object) {
    const auto* annotation = dynamic_cast<const ON_Annotation*>(&object);
    if (annotation) remember_style(annotation->DimensionStyleId());
    std::unique_ptr<ON_Object> copy(object.Duplicate());
    if (!copy) throw std::runtime_error("object duplication failed");
    ON_Write3dmBufferArchive archive(0, max_stream, archive_3dm_version, ON::Version());
    if (annotation && annotation->DimensionStyleId() != ON_nil_uuid) list_style(archive, annotation->DimensionStyleId());
    if (!archive.WriteObject(*copy)) throw std::runtime_error("object serialization failed");
    const auto* d = static_cast<const uint8_t*>(archive.Buffer());
    Bytes out(d, d + archive.SizeOfArchive());
    if (annotation && annotation->HasDimensionStyleOverrides()) {
        auto back = object_from(out);
        const auto* b = ON_Annotation::Cast(back.get());
        if (!b || !b->HasDimensionStyleOverrides())
            throw std::runtime_error("an annotation's dimension style overrides could not be carried");
    }
    return out;
}

std::unique_ptr<ON_Object> object_from(const Bytes& bytes) {
    ON_Read3dmBufferArchive archive(bytes.size(), bytes.data(), false, archive_3dm_version, ON::Version());
    archive.SetReferencedComponentIndexMapping(false);   // a standalone archive has no tables
    for (const ON_UUID& id : annotation_styles()) list_style(archive, id);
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
// A block instance's definition and transform (u8 0 for any other geometry).
void put_instance(Out& o, const ON_Geometry& geom) {
    if (const ON_InstanceRef* iref = ON_InstanceRef::Cast(&geom)) {
        o.u8(1);
        o.id(iref->m_instance_definition_uuid);
        for (int i = 0; i < 4; ++i) for (int j = 0; j < 4; ++j) o.f64(iref->m_xform.m_xform[i][j]);
    } else {
        o.u8(0);
    }
}

void put_p3(Out& o, const ON_3dPoint& p) { o.f64(p.x); o.f64(p.y); o.f64(p.z); }
ON_3dPoint take_p3(In& in) { const double x = in.f64(), y = in.f64(); return ON_3dPoint(x, y, in.f64()); }

// A named construction plane: name, origin, x axis, y axis, grid spacing, snap spacing,
// grid line count, thick line frequency, depth buffered.
void put_cplane(Out& o, const ON_3dmConstructionPlane& c) {
    o.str(c.m_name);
    put_p3(o, c.m_plane.origin); put_p3(o, ON_3dPoint(c.m_plane.xaxis)); put_p3(o, ON_3dPoint(c.m_plane.yaxis));
    o.f64(c.m_grid_spacing); o.f64(c.m_snap_spacing);
    o.i32(c.m_grid_line_count); o.i32(c.m_grid_thick_frequency); o.u8(c.m_bDepthBuffer ? 1 : 0);
}
void take_cplane(In& in, ON_3dmConstructionPlane& c) {
    c.m_name = in.str();
    const ON_3dPoint origin = take_p3(in), x = take_p3(in), y = take_p3(in);
    ON_Plane plane(origin, ON_3dVector(x), ON_3dVector(y));
    if (!plane.IsValid()) throw std::runtime_error("a named construction plane's axes do not make a plane");
    c.m_plane = plane;
    c.m_grid_spacing = in.f64(); c.m_snap_spacing = in.f64();
    c.m_grid_line_count = in.i32(); c.m_grid_thick_frequency = in.i32(); c.m_bDepthBuffer = in.u8() != 0;
}

// A named view: viewport id, name, parallel projection, camera location, direction, up,
// frustum (left, right, bottom, top, near, far), target point; exported only: the display
// mode id (an edited view keeps its source's).
void put_view(Out& o, const ON_3dmView& v) {
    o.id(v.m_vp.ViewportId()); o.str(v.m_name); o.u8(v.m_vp.IsParallelProjection() ? 1 : 0);
    put_p3(o, v.m_vp.CameraLocation()); put_p3(o, ON_3dPoint(v.m_vp.CameraDirection())); put_p3(o, ON_3dPoint(v.m_vp.CameraUp()));
    double f[6] = {0, 0, 0, 0, 0, 0};
    v.m_vp.GetFrustum(&f[0], &f[1], &f[2], &f[3], &f[4], &f[5]);
    for (double x : f) o.f64(x);
    put_p3(o, v.m_vp.TargetPoint());
    o.id(v.m_display_mode_id);
}
void take_view(In& in, ON_3dmView& v) {
    v.m_vp.SetViewportId(in.id());
    v.m_name = in.str();
    const bool parallel = in.u8() != 0;
    const ON_3dPoint loc = take_p3(in), dir = take_p3(in), up = take_p3(in);
    double f[6]; for (double& x : f) x = in.f64();
    const ON_3dPoint target = take_p3(in);
    v.m_vp.SetProjection(parallel ? ON::parallel_view : ON::perspective_view);
    // Set both axes together: one axis may be parallel to the previous frame's other
    // axis (e.g. default Perspective -> Front), so intermediate frames need not exist.
    v.m_vp.SetCameraDirection(ON_3dVector(dir));
    v.m_vp.SetCameraUp(ON_3dVector(up));
    if (!v.m_vp.SetCameraLocation(loc) || !v.m_vp.IsValidCamera())
        throw std::runtime_error("a named view's camera is not valid");
    if (!v.m_vp.SetFrustum(f[0], f[1], f[2], f[3], f[4], f[5])) throw std::runtime_error("a named view's frustum is not valid");
    v.m_vp.SetTargetPoint(target);
    v.m_named_view_id = v.m_vp.ViewportId();
    int pl, pr, pb, pt, pn, pf;
    if (!v.m_vp.GetScreenPort(&pl, &pr, &pb, &pt, &pn, &pf)) {
        // a new view has no screen port: one with the frustum's aspect
        const int h = static_cast<int>(std::lround(1000.0 * (f[3] - f[2]) / (f[1] - f[0])));
        v.m_vp.SetScreenPort(0, 1000, std::max(h, 1), 0, 0, 0xff);
    }
    ON_wString why; ON_TextLog log(why);
    if (!v.m_vp.IsValid(&log)) throw std::runtime_error("a named view's viewport is not valid: " + log_string(why));
}

// The indices of the layout pages in the viewport table, in page order (#1779).
std::vector<int> layout_pages(const ONX_Model& m) {
    const auto& views = m.m_settings.m_views;
    std::vector<int> pages;
    for (int i = 0; i < views.Count(); ++i) if (views[i].m_view_type == ON::page_view_type) pages.push_back(i);
    std::stable_sort(pages.begin(), pages.end(), [&](int a, int b) {
        return views[a].m_page_settings.m_page_number < views[b].m_page_settings.m_page_number;
    });
    return pages;
}
// A new layout page: seen from the top, the whole page in the frame, in the page's units.
void show_page(ON_3dmView& v, const ON_UUID& id, double width, double height) {
    v.m_view_type = ON::page_view_type;
    v.m_vp.SetViewportId(id);
    v.m_vp.SetProjection(ON::parallel_view);
    v.m_vp.SetCameraDirection(-ON_3dVector::ZAxis);
    v.m_vp.SetCameraUp(ON_3dVector::YAxis);
    v.m_vp.SetCameraLocation(ON_3dPoint(width / 2, height / 2, 100.0));
    v.m_vp.SetFrustum(-width / 2, width / 2, -height / 2, height / 2, 1.0, 1000.0);
    v.m_vp.SetTargetPoint(ON_3dPoint(width / 2, height / 2, 0.0));
    v.m_vp.SetScreenPort(0, 1000, std::max(static_cast<int>(std::lround(1000.0 * height / width)), 1), 0, 0, 0xff);
    if (!v.m_vp.IsValid()) throw std::runtime_error("a layout page's view is not valid");
}

ON_UUID component_id(const ONX_Model& m, ON_ModelComponent::Type type, int index) {
    if (index < 0) return ON_nil_uuid;
    const ON_ModelComponent* c = m.ComponentFromIndex(type, index).ModelComponent();
    return c ? c->Id() : ON_nil_uuid;
}

// What a file uses that the document's own tables do not show, so Purge keeps it (#67):
// dimension styles a centre mark is drawn in; the current hatch pattern and those of section
// styles; the embedded files named by a material's other
// textures, by render content, or as a background or view image.
// Names are compared without their folder and case.
void put_held(Out& o, const ONX_Model& m) {
    auto each = [&](ON_ModelComponent::Type type, const std::function<void(const ON_ModelComponent&)>& f) {
        ONX_ModelComponentIterator it(m, type);
        for (const ON_ModelComponent* c = it.FirstComponent(); c; c = it.NextComponent()) f(*c);
    };
    std::vector<ON_UUID> styles, patterns;
    ON_wString uses;
    auto section = [&](const ON_SectionStyle* s) {
        if (s) patterns.push_back(component_id(m, ON_ModelComponent::Type::HatchPattern, s->HatchIndex()));
    };
    auto names = [&](const ON_wString& text) { uses += text; uses += L"\n"; };
    each(ON_ModelComponent::Type::Layer, [&](const ON_ModelComponent& c) { section(ON_Layer::Cast(&c)->CustomSectionStyle()); });
    each(ON_ModelComponent::Type::ModelGeometry, [&](const ON_ModelComponent& c) {
        const auto* g = ON_ModelGeometryComponent::Cast(&c);
        if (!g) return;
        if (const auto* a = g->Attributes(nullptr)) section(a->CustomSectionStyle());
        if (const auto* mark = ON_Centermark::Cast(g->Geometry(nullptr))) styles.push_back(mark->DimensionStyleId());
    });
    patterns.push_back(m.m_settings.CurrentHatchPatternId());
    each(ON_ModelComponent::Type::RenderMaterial, [&](const ON_ModelComponent& c) {
        const ON_Material* mat = ON_Material::Cast(&c);
        // the first bitmap texture is the one the document shows and edits (`texture`)
        const int shown = mat->FindTexture(nullptr, ON_Texture::TYPE::bitmap_texture);
        for (int i = 0; i < mat->m_textures.Count(); ++i)
            if (i != shown) names(mat->m_textures[i].m_image_file_reference.FullPath());
    });
    // render content (textures, environments, decals' textures) is this document data's XML
    for (int i = 0; i < m.m_userdata_table.Count(); ++i) {
        ON_wString xml;
        if (m.m_userdata_table[i] && ONX_Model::GetRDKDocumentInformation(*m.m_userdata_table[i], xml)) names(xml);
    }
    names(m.m_settings.m_RenderSettings.m_background_bitmap_filename);
    for (const auto* views : {&m.m_settings.m_views, &m.m_settings.m_named_views})
        for (int i = 0; i < views->Count(); ++i) {
            names((*views)[i].m_wallpaper_image.m_image_file_reference.FullPath());
            names((*views)[i].m_trace_image.m_image_file_reference.FullPath());
        }
    uses.MakeUpperOrdinal();
    o.u32(static_cast<uint32_t>(styles.size()));
    for (const ON_UUID& id : styles) o.id(id);
    o.u32(static_cast<uint32_t>(patterns.size()));
    for (const ON_UUID& id : patterns) o.id(id);
    std::vector<ON_wString> files;
    each(ON_ModelComponent::Type::EmbeddedFile, [&](const ON_ModelComponent& c) {
        const ON_wString full = ON_EmbeddedFile::Cast(&c)->Filename();
        ON_wString name = full.Mid(std::max(full.ReverseFind(L'/'), full.ReverseFind(L'\\')) + 1);
        name.MakeUpperOrdinal();
        ON_wString in_xml(name);
        in_xml.Replace(L"&", L"&AMP;");
        const bool background = c.Id() == m.m_settings.m_RenderSettings.m_embedded_image_file_id;
        if (background || name.IsEmpty() || uses.Find(name) >= 0 || uses.Find(in_xml) >= 0) files.push_back(full);
    });
    o.u32(static_cast<uint32_t>(files.size()));
    for (const ON_wString& name : files) o.str(name);
}

void put_attributes(Out& o, const ON_3dmObjectAttributes& a, const ONX_Model& m) {
    o.i32(a.m_layer_index);
    o.str(a.m_name);
    o.u8(static_cast<uint8_t>(a.Mode()));
    o.u8(a.IsVisible() ? 1 : 0);
    o.u8(static_cast<uint8_t>(a.ColorSource()));
    o.color(a.m_color);
    put_strings(o, a);
    // groups (by id), material source and material (by id)
    ON_SimpleArray<int> groups;
    a.GetGroupList(groups);
    o.u32(static_cast<uint32_t>(groups.Count()));
    for (int i = 0; i < groups.Count(); ++i) o.id(component_id(m, ON_ModelComponent::Type::Group, groups[i]));
    o.u8(static_cast<uint8_t>(a.MaterialSource()));
    o.id(component_id(m, ON_ModelComponent::Type::RenderMaterial, a.m_material_index));
    // linetype source and linetype (by id; nil: continuous)
    o.u8(static_cast<uint8_t>(a.LinetypeSource()));
    o.id(component_id(m, ON_ModelComponent::Type::LinePattern, a.m_linetype_index));
    // print colour source and colour, print width source and width (mm)
    o.u8(static_cast<uint8_t>(a.PlotColorSource()));
    o.color(a.m_plot_color);
    o.u8(static_cast<uint8_t>(a.PlotWeightSource()));
    o.f64(a.m_plot_weight_mm);
    o.f64(a.LinetypePatternScale());
    o.i32(a.m_display_order);
    // the object's own display modes: viewport id (nil: every other viewport), mode id
    o.u32(static_cast<uint32_t>(a.m_dmref.Count()));
    for (int i = 0; i < a.m_dmref.Count(); ++i) {
        o.id(a.m_dmref[i].m_viewport_id);
        o.id(a.m_dmref[i].m_display_material_id);
    }
    // ON::SectionLabelStyle (0 none, 1 dot, 2 text): a clipping plane's name label.
    o.u8(static_cast<uint8_t>(a.ClippingPlaneLabelStyle()));
    // ON::SectionAttributesSource, then the custom ON_SectionStyle (host_document
    // codec.rs Reader::section_style).
    o.u8(static_cast<uint8_t>(a.SectionAttributesSource()));
    ON_SectionStyle s;
    if (!a.CustomSectionStyle(&s)) {
        o.u8(0);
    } else {
        o.u8(1);
        o.u8(static_cast<uint8_t>(s.BackgroundFillMode()));
        const ON_Color fill = s.BackgroundFillColor(false), edge = s.BoundaryColor(false);
        o.u8(fill == ON_Color::UnsetColor ? 0 : 1);
        o.color(fill);
        o.u8(s.BoundaryVisible() ? 1 : 0);
        o.u8(edge == ON_Color::UnsetColor ? 0 : 1);
        o.color(edge);
        o.f64(s.BoundaryWidthScale());
        o.u8(s.HatchIndex() >= 0 ? 1 : 0);
    }
}

// A component's index by id (-1 for nil); a missing component is refused with `what`.
int index_of(const ONX_Model& model, ON_ModelComponent::Type type, const ON_UUID& id, const char* what) {
    if (id == ON_nil_uuid) return -1;
    const ON_ModelComponent* c = model.ComponentFromId(type, id).ModelComponent();
    if (!c) throw std::runtime_error(what);
    return c->Index();
}

void take_attributes(In& in, ON_3dmObjectAttributes& a, const ONX_Model& model) {
    const ON_UUID layer = in.id();
    const ON_Layer* l = ON_Layer::Cast(model.LayerFromId(layer).ModelComponent());
    if (!l) throw std::runtime_error("an object names a layer the document does not hold");
    a.m_layer_index = l->Index();
    a.m_name = in.str();
    // openNURBS couples the two (SetMode sets visibility, SetVisible sets the mode): the
    // visibility first, then the mode, so the mode the plan names is the one written.
    const ON::object_mode mode = ON::ObjectMode(in.u8());
    a.SetVisible(in.u8() != 0);
    a.SetMode(mode);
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
    a.RemoveFromAllGroups();
    const uint32_t ng = in.u32();
    for (uint32_t i = 0; i < ng; ++i) {
        const ON_ModelComponent* g = model.ComponentFromId(ON_ModelComponent::Type::Group, in.id()).ModelComponent();
        if (!g) throw std::runtime_error("an object names a group the document does not hold");
        a.AddToGroup(g->Index());
    }
    a.SetMaterialSource(ON::ObjectMaterialSource(in.u8()));
    const ON_UUID material = in.id();
    if (material == ON_nil_uuid) {
        a.m_material_index = -1;
    } else {
        const ON_ModelComponent* m = model.ComponentFromId(ON_ModelComponent::Type::RenderMaterial, material).ModelComponent();
        if (!m) throw std::runtime_error("an object names a material the document does not hold");
        a.m_material_index = m->Index();
    }
    a.SetLinetypeSource(ON::ObjectLinetypeSource(in.u8()));
    a.m_linetype_index = index_of(model, ON_ModelComponent::Type::LinePattern, in.id(),
                                  "an object names a linetype the document does not hold");
    a.SetPlotColorSource(ON::PlotColorSource(in.u8()));
    a.m_plot_color = in.color();
    a.SetPlotWeightSource(ON::PlotWeightSource(in.u8()));
    a.m_plot_weight_mm = in.f64();
    a.SetLinetypePatternScale(in.f64());
    a.m_display_order = in.i32();
    a.m_dmref.SetCount(0);
    const uint32_t modes = in.u32();
    for (uint32_t i = 0; i < modes; ++i) {
        ON_DisplayMaterialRef r;
        r.m_viewport_id = in.id();
        r.m_display_material_id = in.id();
        a.m_dmref.Append(r);
    }
    const uint8_t label = in.u8();
    if (label > 2) throw std::runtime_error("unknown clipping plane label style");
    a.SetClippingPlaneLabelStyle(static_cast<ON::SectionLabelStyle>(label));
    const uint8_t source = in.u8();
    if (source > 3) throw std::runtime_error("unknown section attributes source");
    a.SetSectionAttributesSource(static_cast<ON::SectionAttributesSource>(source));
    if (in.u8() == 0) {
        a.RemoveCustomSectionStyle();
    } else {
        // Onto the object's own style, so what the host does not edit (hatch scale and
        // rotation, print colours, boundary linetype) is kept.
        ON_SectionStyle s;
        a.CustomSectionStyle(&s);
        const uint8_t fill = in.u8();
        if (fill > 2) throw std::runtime_error("unknown section fill mode");
        s.SetBackgroundFillMode(static_cast<ON_SectionStyle::SectionBackgroundFillMode>(fill));
        const bool fill_set = in.u8() != 0;
        const ON_Color fill_color = in.color();
        s.SetBackgroundFillColor(fill_set ? fill_color : ON_Color::UnsetColor, false);
        s.SetBoundaryVisible(in.u8() != 0);
        const bool edge_set = in.u8() != 0;
        const ON_Color edge = in.color();
        s.SetBoundaryColor(edge_set ? edge : ON_Color::UnsetColor, false);
        s.SetBoundaryWidthScale(in.f64());
        if (in.u8() == 0) s.SetHatchIndex(ON_UNSET_INT_INDEX);
        a.SetCustomSectionStyle(s);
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
    // the stored print colour (ON_Color::UnsetColor: print in the layer colour) and width
    o.u8(l.m_plot_color == ON_Color::UnsetColor ? 0 : 1);
    o.color(l.m_plot_color == ON_Color::UnsetColor ? ON_Color::Black : l.m_plot_color);
    o.f64(l.m_plot_weight_mm);
}

void take_layer(In& in, ON_Layer& l) {
    l.SetName(in.str());
    l.SetParentLayerId(in.id());
    l.SetColor(in.color());
    l.SetVisible(in.u8() != 0);
    l.SetLocked(in.u8() != 0);
    const bool plot_set = in.u8() != 0;
    const ON_Color plot = in.color();
    l.SetPlotColor(plot_set ? plot : ON_Color::UnsetColor);
    l.SetPlotWeight(in.f64());
}

const ON_ModelGeometryComponent* geometry_component(const ONX_Model& m, const ON_UUID& id) {
    const ON_ModelGeometryComponent& c = m.ModelGeometryComponentFromId(id);
    if (!c.IsEmpty() && c.Geometry(nullptr) != nullptr) return &c;
    // Lights are geometry components of the light table (ON_ModelComponent::Type::RenderLight).
    const auto* l = ON_ModelGeometryComponent::Cast(
        m.ComponentFromId(ON_ModelComponent::Type::RenderLight, id).ModelComponent());
    return l == nullptr || l->Geometry(nullptr) == nullptr ? nullptr : l;
}

// The document as the host sees it: NHD1 | units | layers | objects.
Bytes export_model(const ONX_Model& m) {
    Out o;
    o.bytes("NHD1", 4);
    o.u32(static_cast<uint32_t>(m.m_settings.m_ModelUnitsAndTolerances.m_unit_system.UnitSystem()));
    o.f64(m.m_settings.m_ModelUnitsAndTolerances.m_absolute_tolerance);
    o.f64(m.m_settings.m_ModelUnitsAndTolerances.m_angle_tolerance);
    o.f64(m.m_settings.m_ModelUnitsAndTolerances.m_relative_tolerance);
    Out layers; uint32_t nl = 0;
    ONX_ModelComponentIterator li(m, ON_ModelComponent::Type::Layer);
    for (const ON_ModelComponent* c = li.FirstComponent(); c; c = li.NextComponent())
        if (const ON_Layer* l = ON_Layer::Cast(c)) { put_layer(layers, *l); ++nl; }
    o.u32(nl); o.bytes(layers.b.data(), layers.b.size());
    Out objects; uint32_t no = 0;
    // Model geometry, then the light table (lights are objects of the document too).
    for (const ON_ModelComponent::Type table : {ON_ModelComponent::Type::ModelGeometry, ON_ModelComponent::Type::RenderLight}) {
        ONX_ModelComponentIterator gi(m, table);
        for (const ON_ModelComponent* c = gi.FirstComponent(); c; c = gi.NextComponent()) {
            const auto* g = ON_ModelGeometryComponent::Cast(c);
            const ON_Geometry* geom = g ? g->Geometry(nullptr) : nullptr;
            const ON_3dmObjectAttributes* a = g ? g->Attributes(nullptr) : nullptr;
            if (!geom || !a) continue;
            objects.id(a->m_uuid);
            objects.str(ON_wString(geom->ClassId()->ClassName()));
            put_attributes(objects, *a, m);
            put_strings(objects, *geom);
            put_instance(objects, *geom);
            ++no;
        }
    }
    o.u32(no); o.bytes(objects.b.data(), objects.b.size());
    // the file's current layer (nil when the file names none)
    ON_UUID current = m.m_settings.CurrentLayerId();
    if (current == ON_nil_uuid) {
        const ON_Layer* l = ON_Layer::Cast(m.LayerFromIndex(m.m_settings.CurrentLayerIndex()).ModelComponent());
        if (l && m.m_settings.CurrentLayerIndex() >= 0) current = l->Id();
    }
    o.id(current);
    // groups: id, name
    Out groups; uint32_t ng = 0;
    ONX_ModelComponentIterator gri(m, ON_ModelComponent::Type::Group);
    for (const ON_ModelComponent* c = gri.FirstComponent(); c; c = gri.NextComponent()) {
        groups.id(c->Id()); groups.str(c->Name()); ++ng;
    }
    o.u32(ng); o.bytes(groups.b.data(), groups.b.size());
    // render materials: id, name, diffuse colour, transparency (0 opaque .. 1 clear),
    // the first bitmap texture's file name (empty: none)
    Out mats; uint32_t nm = 0;
    ONX_ModelComponentIterator mi(m, ON_ModelComponent::Type::RenderMaterial);
    for (const ON_ModelComponent* c = mi.FirstComponent(); c; c = mi.NextComponent())
        if (const ON_Material* mat = ON_Material::Cast(c)) {
            mats.id(mat->Id()); mats.str(mat->Name()); mats.color(mat->Diffuse());
            mats.f64(mat->Transparency());
            const int ti = mat->FindTexture(nullptr, ON_Texture::TYPE::bitmap_texture);
            mats.str(ti >= 0 ? mat->m_textures[ti].m_image_file_reference.FullPath() : ON_wString());
            ++nm;
        }
    o.u32(nm); o.bytes(mats.b.data(), mats.b.size());
    // embedded files: name, bytes
    Out emb; uint32_t ne = 0;
    ONX_ModelComponentIterator ei(m, ON_ModelComponent::Type::EmbeddedFile);
    for (const ON_ModelComponent* c = ei.FirstComponent(); c; c = ei.NextComponent())
        if (const ON_EmbeddedFile* f = ON_EmbeddedFile::Cast(c)) {
            ON_Buffer buf;
            if (!f->SaveToBuffer(buf)) throw std::runtime_error("an embedded file could not be read");
            Bytes data(static_cast<size_t>(buf.Size()));
            buf.SeekFromStart(0);
            if (!data.empty() && buf.Read(data.size(), data.data()) != data.size())
                throw std::runtime_error("an embedded file could not be read");
            emb.str(f->Filename()); emb.blob(data); ++ne;
        }
    o.u32(ne); o.bytes(emb.b.data(), emb.b.size());
    // each layer's render material (nil for none)
    Out lmats; uint32_t nlm = 0;
    ONX_ModelComponentIterator lmi(m, ON_ModelComponent::Type::Layer);
    for (const ON_ModelComponent* c = lmi.FirstComponent(); c; c = lmi.NextComponent())
        if (const ON_Layer* l = ON_Layer::Cast(c)) {
            lmats.id(l->Id()); lmats.id(component_id(m, ON_ModelComponent::Type::RenderMaterial, l->RenderMaterialIndex())); ++nlm;
        }
    o.u32(nlm); o.bytes(lmats.b.data(), lmats.b.size());
    // block definitions: id, name, member object ids
    Out defs; uint32_t nd = 0;
    ONX_ModelComponentIterator di(m, ON_ModelComponent::Type::InstanceDefinition);
    for (const ON_ModelComponent* c = di.FirstComponent(); c; c = di.NextComponent())
        if (const ON_InstanceDefinition* d = ON_InstanceDefinition::Cast(c)) {
            defs.id(d->Id()); defs.str(d->Name());
            const ON_SimpleArray<ON_UUID>& members = d->InstanceGeometryIdList();
            defs.u32(static_cast<uint32_t>(members.Count()));
            for (int i = 0; i < members.Count(); ++i) defs.id(members[i]);
            ++nd;
        }
    o.u32(nd); o.bytes(defs.b.data(), defs.b.size());
    // document user text, named construction planes, named views
    ON_ClassArray<ON_UserString> strings;
    m.GetDocumentUserStrings(strings);
    o.u32(static_cast<uint32_t>(strings.Count()));
    for (int i = 0; i < strings.Count(); ++i) { o.str(strings[i].m_key); o.str(strings[i].m_string_value); }
    o.u32(static_cast<uint32_t>(m.m_settings.m_named_cplanes.Count()));
    for (int i = 0; i < m.m_settings.m_named_cplanes.Count(); ++i) put_cplane(o, m.m_settings.m_named_cplanes[i]);
    o.u32(static_cast<uint32_t>(m.m_settings.m_named_views.Count()));
    for (int i = 0; i < m.m_settings.m_named_views.Count(); ++i) put_view(o, m.m_settings.m_named_views[i]);
    // model viewports, then the layout pages: [index, id, name, width, height in mm, objects on it]
    const auto& table = m.m_settings.m_views;
    const std::vector<int> pages = layout_pages(m);
    o.u32(static_cast<uint32_t>(table.Count()) - static_cast<uint32_t>(pages.size()));
    for (int i = 0; i < table.Count(); ++i) if (table[i].m_view_type != ON::page_view_type) put_view(o, table[i]);
    std::map<std::string, uint32_t> on_page;
    auto page_key = [](const ON_UUID& id) { return std::string(reinterpret_cast<const char*>(&id), 16); };
    if (!pages.empty()) {
        ONX_ModelComponentIterator gi(m, ON_ModelComponent::Type::ModelGeometry);
        for (const ON_ModelComponent* c = gi.FirstComponent(); c; c = gi.NextComponent()) {
            const auto* g = ON_ModelGeometryComponent::Cast(c);
            const auto* a = g ? g->Attributes(nullptr) : nullptr;
            if (a && a->m_space == ON::page_space) ++on_page[page_key(a->m_viewport_id)];
        }
    }
    o.u32(static_cast<uint32_t>(pages.size()));
    for (int i : pages) {
        const ON_3dmView& v = table[i];
        o.u32(static_cast<uint32_t>(i)); o.id(v.m_vp.ViewportId()); o.str(v.m_name);
        o.f64(v.m_page_settings.m_width_mm); o.f64(v.m_page_settings.m_height_mm);
        o.u32(on_page[page_key(v.m_vp.ViewportId())]);
    }
    // linetypes: id, name, segments [length, 1 line / 2 space], then AlwaysModelDistances
    // (1: the pattern is model units; 0: millimetres, ON_Linetype's print lengths)
    Out lts; uint32_t nlt = 0;
    ONX_ModelComponentIterator lti(m, ON_ModelComponent::Type::LinePattern);
    for (const ON_ModelComponent* c = lti.FirstComponent(); c; c = lti.NextComponent())
        if (const ON_Linetype* lt = ON_Linetype::Cast(c)) {
            lts.id(lt->Id()); lts.str(lt->Name());
            lts.u32(static_cast<uint32_t>(lt->SegmentCount()));
            for (int i = 0; i < lt->SegmentCount(); ++i) {
                const ON_LinetypeSegment seg = lt->Segment(i);
                lts.f64(seg.m_length); lts.u8(static_cast<uint8_t>(seg.m_seg_type));
            }
            lts.u8(lt->AlwaysModelDistances() ? 1 : 0);
            ++nlt;
        }
    o.u32(nlt); o.bytes(lts.b.data(), lts.b.size());
    // the model space linetype scale (ON_3dmSettings::m_linetype_display_scale)
    o.f64(m.m_settings.m_linetype_display_scale);
    // each layer's linetype (nil: continuous)
    Out llts; uint32_t nllt = 0;
    ONX_ModelComponentIterator llti(m, ON_ModelComponent::Type::Layer);
    for (const ON_ModelComponent* c = llti.FirstComponent(); c; c = llti.NextComponent())
        if (const ON_Layer* l = ON_Layer::Cast(c)) {
            llts.id(l->Id()); llts.id(component_id(m, ON_ModelComponent::Type::LinePattern, l->LinetypeIndex())); ++nllt;
        }
    o.u32(nllt); o.bytes(llts.b.data(), llts.b.size());
    // dimension styles: id, name, text height, arrow size; then the current style's id
    Out dss; uint32_t nds = 0;
    ONX_ModelComponentIterator dsi(m, ON_ModelComponent::Type::DimStyle);
    for (const ON_ModelComponent* c = dsi.FirstComponent(); c; c = dsi.NextComponent())
        if (const ON_DimStyle* ds = ON_DimStyle::Cast(c)) {
            dss.id(ds->Id()); dss.str(ds->Name()); dss.f64(ds->TextHeight()); dss.f64(ds->ArrowSize()); ++nds;
        }
    o.u32(nds); o.bytes(dss.b.data(), dss.b.size());
    o.id(m.m_settings.CurrentDimensionStyleId());
    // hatch patterns: id, name, fill type (0 solid, 1 lines), line count, the lines
    Out hps; uint32_t nhp = 0;
    ONX_ModelComponentIterator hpi(m, ON_ModelComponent::Type::HatchPattern);
    for (const ON_ModelComponent* c = hpi.FirstComponent(); c; c = hpi.NextComponent())
        if (const ON_HatchPattern* hp = ON_HatchPattern::Cast(c)) {
            hps.id(hp->Id()); hps.str(hp->Name()); hps.u8(static_cast<uint8_t>(hp->FillType()));
            const int nl = hp->HatchLineCount();
            hps.u32(static_cast<uint32_t>(nl));
            // each line: angle (radians), base x y, offset x y, dash count, dashes
            for (int k = 0; k < nl; ++k) {
                const ON_HatchLine* hl = hp->HatchLine(k);
                const ON_2dPoint b = hl ? hl->Base() : ON_2dPoint::Origin;
                const ON_2dVector f = hl ? hl->Offset() : ON_2dVector::ZeroVector;
                hps.f64(hl ? hl->AngleRadians() : 0.0);
                hps.f64(b.x); hps.f64(b.y); hps.f64(f.x); hps.f64(f.y);
                const int nd = hl ? hl->DashCount() : 0;
                hps.u32(static_cast<uint32_t>(nd));
                for (int d = 0; d < nd; ++d) hps.f64(hl->Dash(d));
            }
            ++nhp;
        }
    o.u32(nhp); o.bytes(hps.b.data(), hps.b.size());
    // annotation settings: hatch scaling enabled, model space hatch scale
    o.u8(m.m_settings.m_AnnotationSettings.IsHatchScalingEnabled() ? 1 : 0);
    o.f64(m.m_settings.m_AnnotationSettings.WorldViewHatchScale());
    put_held(o, m);
    return o.b;
}

// Sets each (layer, parent) link openNURBS dropped because the parent was not in the model
// yet; skips a link to an absent layer or one that would make a cycle.
void set_layer_parents(ONX_Model& model, const std::vector<std::pair<ON_UUID, ON_UUID>>& links) {
    for (const auto& [id, parent] : links) {
        ON_ModelComponentReference ref = model.LayerFromId(id);
        ON_Layer* l = const_cast<ON_Layer*>(ON_Layer::Cast(ref.ModelComponent()));
        if (!l || l->ParentLayerId() == parent || model.LayerFromId(parent).IsEmpty()) continue;
        bool cycle = false;
        ON_UUID at = parent;
        for (int guard = 0; at != ON_nil_uuid && guard < 100000; ++guard) {
            if (at == id) { cycle = true; break; }
            const ON_Layer* up = ON_Layer::Cast(model.LayerFromId(at).ModelComponent());
            at = up ? up->ParentLayerId() : ON_nil_uuid;
        }
        if (!cycle) l->SetParentLayerId(parent);
    }
}

// openNURBS resolves a layer's parent id against the layers added before it, so a sublayer
// stored ahead of its parent comes back top-level (#1554). Read the layer table again, raw,
// and give every such layer back the parent the file names, when that layer is present and
// the link makes no cycle.
void restore_layer_parents(ONX_Model& model, const Bytes& bytes) {
    BoundedReadArchive a(bytes.size(), bytes.data());
    int version = 0; ON_String comments; ON_3dmProperties properties; ON_3dmSettings settings;
    if (!a.Read3dmStartSection(&version, comments) || !a.Read3dmProperties(properties) ||
        !a.Read3dmSettings(settings))
        return;
    if (a.BeginRead3dmBitmapTable() && !a.EndRead3dmBitmapTable()) return;
    if (a.BeginRead3dmTextureMappingTable() && !a.EndRead3dmTextureMappingTable()) return;
    if (a.BeginRead3dmMaterialTable() && !a.EndRead3dmMaterialTable()) return;
    if (a.BeginRead3dmLinetypeTable() && !a.EndRead3dmLinetypeTable()) return;
    if (!a.BeginRead3dmLayerTable()) return;
    std::vector<std::pair<ON_UUID, ON_UUID>> links;
    for (;;) {
        ON_Layer* raw = nullptr;
        if (a.Read3dmLayer(&raw) <= 0 || !raw) { delete raw; break; }
        if (raw->ParentLayerId() != ON_nil_uuid) links.emplace_back(raw->Id(), raw->ParentLayerId());
        delete raw;
    }
    a.EndRead3dmLayerTable();
    set_layer_parents(model, links);
}

bool read_bytes(ONX_Model& model, const Bytes& bytes, std::string& why) {
    BoundedReadArchive archive(bytes.size(), bytes.data());
    ON_wString text; ON_TextLog log(text);
    if (model.Read(archive, &log)) { restore_layer_parents(model, bytes); return true; }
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
    // (MEASURED on a real-model corpus): compare its complete XML, children included.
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
    // MEASURED today's model.NarwhalModel.__init__: a new document is millimeters with
    // the documented 0.01 mm absolute tolerance (a bare openNURBS model says 0.001).
    m->model.m_settings.m_ModelUnitsAndTolerances.m_unit_system.SetUnitSystem(ON::LengthUnitSystem::Millimeters);
    m->model.m_settings.m_ModelUnitsAndTolerances.m_absolute_tolerance = 0.01;
    m->model.AddDefaultLayer(L"Default", ON_Color::Black);
    return m;
}

void* nhd_open(const char* path, char** error) {
    Model* result = nullptr;
    guard(error, [&] {
        auto m = std::make_unique<Model>();
        if (!read_file_bytes(path, m->source)) throw std::runtime_error("the file cannot be opened");
        std::string why;
        if (!read_bytes(m->model, m->source, why)) throw std::runtime_error("openNURBS cannot read the file: " + why);
        result = m.release();
    });
    return result;
}

// `YYYYmmdd-HHMMSS` of `secs` (Unix time) in LOCAL time, as the app's autosave stamps
// (datetime.now().strftime). Writes 16 bytes (NUL included); 0 on success.
int nhd_local_stamp(int64_t secs, char* out) {
    const std::time_t t = static_cast<std::time_t>(secs);
    std::tm tm{};
#if defined(_WIN32)
    if (localtime_s(&tm, &t) != 0) return 1;
#else
    if (!localtime_r(&t, &tm)) return 1;
#endif
    return std::strftime(out, 16, "%Y%m%d-%H%M%S", &tm) == 15 ? 0 : 1;
}

void nhd_close(void* model) { delete static_cast<Model*>(model); }

// The opened model is read-only after open: every entry point below takes `const void*`.
uint8_t* nhd_export(const void* model, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] { r = give(export_model(static_cast<const Model*>(model)->model), size); });
    return r;
}

// The exact geometry and attribute archives of one opened object.
uint8_t* nhd_object_archive(const void* model, const uint8_t* id16, int attributes, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        ON_UUID id; std::memcpy(&id, id16, 16);
        const auto* c = geometry_component(static_cast<const Model*>(model)->model, id);
        if (!c) throw std::runtime_error("no such object in the opened document");
        r = give(attributes ? archive_of(*c->Attributes(nullptr)) : archive_of(*c->Geometry(nullptr)), size);
    });
    return r;
}

// ImportAnnotationStyles (#1785): dimension style `id16` of the opened file with ALL its
// settings, its lengths times `scale` (into length unit `unit`), as style `as16` named
// `name` (UTF-8). u8 1: it draws its arrows
// with blocks of the file; u8 0: f64 text height, f64 arrow size, archive.
uint8_t* nhd_dim_style_v1(const void* model, const uint8_t* id16, double scale, uint32_t unit, const uint8_t* as16,
                          const char* name, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        ON_UUID id, as; std::memcpy(&id, id16, 16); std::memcpy(&as, as16, 16);
        const auto& m = static_cast<const Model*>(model)->model;
        const auto* found = ON_DimStyle::Cast(m.ComponentFromId(ON_ModelComponent::Type::DimStyle, id).ModelComponent());
        if (!found) throw std::runtime_error("no such dimension style in the file");
        const auto block = ON_Arrowhead::arrow_type::UserBlock;
        Out o;
        if (found->ArrowType1() == block || found->ArrowType2() == block || found->LeaderArrowType() == block) {
            o.u8(1);
        } else {
            ON_DimStyle s(*found);
            s.ClearIndex(); s.SetId(as); s.SetName(ON_wString(name));
            if (scale != 1.0) {
                s.Scale(scale);
                if (s.UnitSystemIsSet()) s.SetUnitSystem(ON::LengthUnitSystemFromUnsigned(unit));
            }
            o.u8(0); o.f64(s.TextHeight()); o.f64(s.ArrowSize());
            const Bytes a = archive_of(s);
            o.bytes(a.data(), a.size());
        }
        r = give(o.b, size);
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
        put_instance(o, *g);
        r = give(o.b, size);
    });
    return r;
}

// The What report's geometry facts: class, kind (1 curve, 2 surface, 3 brep, 4 extrusion,
// 5 mesh, 6 point, 7 point cloud, 8 block instance, 0 other), degree u/v and control-point
// count u/v of the exact NURBS form (-1 where none), closed u/v, periodic u/v, face count,
// vertex count, solid, bounding box.
// Audit: openNURBS IsValid of the geometry: "0" when valid, else "1" and its log (UTF-8).
uint8_t* nhd_geometry_validity(const uint8_t* bytes, size_t n, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        auto g = typed_from<ON_Geometry>(Bytes(bytes, bytes + n), "geometry");
        ON_wString why;
        ON_TextLog log(why);
        std::string text = "0";  // "0": valid; "1" + the log: not valid
        if (!g->IsValid(&log)) { text = "1" + log_string(why); if (text.size() == 1) text += "openNURBS reports the geometry is not valid"; }
        r = give(Bytes(text.begin(), text.end()), size);
    });
    return r;
}

// Rescue3dmFile (#2019): the object records of an archive whose chunks fit together, one
// verdict byte each: 0 right, 1 a wrong checksum, 2 cannot be read, 3 a class openNURBS does
// not know, 4 not valid; then whether the archive lacks its layer, and its id. Should a record
// leave the reader at another place than the next one, the archive is opened again there.
// Fails when the archive without its objects cannot be read, or has a wrong checksum:
// openNURBS refuses a file with one.
uint8_t* nhd_check_objects(const uint8_t* bytes, size_t n, const uint64_t* starts, size_t count,
                           size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        std::unique_ptr<BoundedReadArchive> a;
        std::unique_ptr<ONX_Model> model;
        const auto open = [&] {
            model = std::make_unique<ONX_Model>();
            a = std::make_unique<BoundedReadArchive>(n, bytes);
            if (!model->IncrementalReadBegin(*a, true, 0, nullptr) || a->BadCRCCount() > 0 || !a->BeginRead3dmObjectTable())
                throw std::runtime_error("the tables before the objects cannot be read");
        };
        Out o;
        for (size_t i = 0; i < count; ++i) {
            if (!a || a->CurrentPosition() != starts[i]) {
                open();
                const ON__UINT64 at = a->CurrentPosition();
                if (starts[i] < at || !a->SeekForward(starts[i] - at))
                    throw std::runtime_error("an object record is not in the object table");
            }
            const unsigned int bad = a->BadCRCCount(), critical = a->CriticalErrorCount();
            ON_Object* raw = nullptr;
            ON_3dmObjectAttributes attributes;
            const int rc = a->Read3dmObject(&raw, &attributes, 0);
            std::unique_ptr<ON_Object> object(raw);
            uint8_t verdict = 0;
            if (a->BadCRCCount() != bad) verdict = 1;
            else if (rc == 3) verdict = 3;
            else if (rc != 1 || a->CriticalErrorCount() != critical || !ON_Geometry::Cast(object.get())) verdict = 2;
            else if (!object->IsValid()) verdict = 4;
            o.u8(verdict);
            o.u8(model->ComponentFromIndex(ON_ModelComponent::Type::Layer, attributes.m_layer_index).IsEmpty() ? 1 : 0);
            o.id(attributes.m_uuid);
        }
        r = give(o.b, size);
    });
    return r;
}

// A model of archive version `version` that holds one layer, `name`.
uint8_t* nhd_layer_archive(int version, const char* name, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        ONX_Model model;
        model.AddDefaultLayer(ON_wString(name), ON_Color::Black);
        ON_Write3dmBufferArchive a(0, max_stream, version, ON::Version());
        if (!model.Write(a, version, nullptr)) throw std::runtime_error("openNURBS cannot write a layer for this version");
        const auto* d = static_cast<const uint8_t*>(a.Buffer());
        r = give(Bytes(d, d + a.SizeOfArchive()), size);
    });
    return r;
}

// Whether openNURBS opens the archive: ONX_Model::Read refuses one wrong checksum anywhere.
int nhd_archive_opens(const uint8_t* bytes, size_t n, int* opens, char** error) {
    return guard(error, [&] {
        BoundedReadArchive a(n, bytes);
        ONX_Model model;
        *opens = model.Read(a, nullptr) ? 1 : 0;
    });
}

uint8_t* nhd_geometry_what(const uint8_t* bytes, size_t n, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        auto g = typed_from<ON_Geometry>(Bytes(bytes, bytes + n), "geometry");
        Out o;
        o.str(ON_wString(g->ClassId()->ClassName()));
        int kind = 0, deg[2] = {-1, -1}, cvs[2] = {-1, -1};
        bool closed[2] = {false, false}, periodic[2] = {false, false}, solid = false;
        uint32_t faces = 0, vertices = 0;
        if (const ON_Curve* c = ON_Curve::Cast(g.get())) {
            kind = 1;
            ON_NurbsCurve nc;
            if (c->GetNurbForm(nc) >= 1) { deg[0] = nc.Degree(); cvs[0] = nc.CVCount(); }
            closed[0] = c->IsClosed(); periodic[0] = c->IsPeriodic();
        } else if (const ON_Brep* b = ON_Brep::Cast(g.get())) {
            kind = 3; faces = static_cast<uint32_t>(b->m_F.Count()); vertices = static_cast<uint32_t>(b->m_V.Count());
            solid = b->IsSolid();
            if (b->m_F.Count() == 1) {
                ON_NurbsSurface ns;
                if (b->m_F[0].GetNurbForm(ns) >= 1)
                    for (int d = 0; d < 2; ++d) { deg[d] = ns.Degree(d); cvs[d] = ns.CVCount(d); }
            }
        } else if (const ON_Surface* sf = ON_Surface::Cast(g.get())) {
            kind = ON_Extrusion::Cast(sf) ? 4 : 2;
            ON_NurbsSurface ns;
            if (sf->GetNurbForm(ns) >= 1)
                for (int d = 0; d < 2; ++d) { deg[d] = ns.Degree(d); cvs[d] = ns.CVCount(d); }
            for (int d = 0; d < 2; ++d) { closed[d] = sf->IsClosed(d); periodic[d] = sf->IsPeriodic(d); }
            if (const ON_Extrusion* e = ON_Extrusion::Cast(sf)) { solid = e->IsSolid(); faces = static_cast<uint32_t>(e->FaceCount()); }
        } else if (const ON_Mesh* m = ON_Mesh::Cast(g.get())) {
            kind = 5; faces = static_cast<uint32_t>(m->FaceCount()); vertices = static_cast<uint32_t>(m->VertexCount());
            closed[0] = m->IsClosed(); solid = m->IsSolid();
        } else if (ON_Point::Cast(g.get())) {
            kind = 6; vertices = 1;
        } else if (const ON_PointCloud* pc = ON_PointCloud::Cast(g.get())) {
            kind = 7; vertices = static_cast<uint32_t>(pc->PointCount());
        } else if (ON_InstanceRef::Cast(g.get())) {
            kind = 8;
        }
        o.u8(static_cast<uint8_t>(kind));
        for (int d = 0; d < 2; ++d) o.i32(deg[d]);
        for (int d = 0; d < 2; ++d) o.i32(cvs[d]);
        for (int d = 0; d < 2; ++d) o.u8(closed[d] ? 1 : 0);
        for (int d = 0; d < 2; ++d) o.u8(periodic[d] ? 1 : 0);
        o.u32(faces); o.u32(vertices); o.u8(solid ? 1 : 0);
        ON_BoundingBox box = g->BoundingBox();
        for (int i = 0; i < 3; ++i) o.f64(box.m_min[i]);
        for (int i = 0; i < 3; ++i) o.f64(box.m_max[i]);
        // Curve shape facts, as rhino3dm's IsCircle()/IsArc()/IsEllipse()/IsLinear()/
        // IsPolyline() (ON_ZERO_TOLERANCE), TryGetCircle/TryGetArc(1e-9), IsRational,
        // PolylineCurve.PointCount, PolyCurve.SegmentCount (narwhal3d bridge._curve_details).
        if (const ON_Curve* c = ON_Curve::Cast(g.get())) {
            // rhino3dm: IsCircle() = IsArc(tol) && arc.IsCircle(); TryGet*(1e-9).
            uint8_t flags = 0;
            ON_Arc probe;
            if (c->IsArc(nullptr, &probe, ON_ZERO_TOLERANCE)) { flags |= 2; if (probe.IsCircle()) flags |= 1; }
            if (c->IsEllipse(nullptr, nullptr, ON_ZERO_TOLERANCE)) flags |= 4;
            if (c->IsLinear(ON_ZERO_TOLERANCE)) flags |= 8;
            if (c->IsPolyline(nullptr, nullptr)) flags |= 16;
            ON_NurbsCurve nc;
            if (c->GetNurbForm(nc) >= 1 && nc.IsRational()) flags |= 32;
            double center[3] = {0, 0, 0}, radius = -1;
            ON_Arc arc;
            if ((flags & 2) && c->IsArc(nullptr, &arc, 1e-9) && ((flags & 1) == 0 || arc.IsCircle())) {
                for (int i = 0; i < 3; ++i) center[i] = arc.Center()[i];
                radius = arc.Radius();
            }
            o.u8(flags);
            for (double v : center) o.f64(v);
            o.f64(radius);
            const ON_PolylineCurve* pl = ON_PolylineCurve::Cast(c);
            const ON_PolyCurve* pc = ON_PolyCurve::Cast(c);
            o.i32(pl ? pl->PointCount() : -1);
            o.i32(pc ? pc->Count() : -1);
        }
        // Extrusion facts (bridge._extrusion_rows): caps, profiles, path.
        if (const ON_Extrusion* e = ON_Extrusion::Cast(g.get())) {
            o.u8(e->IsCapped() == 3 || e->IsCapped() == 2 ? 1 : 0);  // top (end)
            o.u8(e->IsCapped() == 3 || e->IsCapped() == 1 ? 1 : 0);  // bottom (start)
            const int n = e->ProfileCount();
            o.i32(n);
            std::unique_ptr<ON_Curve> prof(n >= 1 ? e->Profile3d(0, 0.0) : nullptr);
            o.str(prof ? ON_wString(prof->ClassId()->ClassName()) : ON_wString());
            o.u8(prof && prof->IsClosed() ? 1 : 0);
            const ON_PolyCurve* ppc = prof ? ON_PolyCurve::Cast(prof.get()) : nullptr;
            o.i32(ppc ? ppc->Count() : -1);
            for (int i = 0; i < 3; ++i) o.f64(e->PathStart()[i]);
            for (int i = 0; i < 3; ++i) o.f64(e->PathEnd()[i]);
        }
        r = give(o.b, size);
    });
    return r;
}

// bridge.brep_data's raw input for a brep or extrusion (rhino3dm ToBrep(False) =
// BrepForm()): every edge's ToNurbsCurve (ON_BrepEdge::NurbsCurve), every face's
// ToNurbsSurface (GetNurbForm at 0.0) with homogeneous CVs (GetCV, as rhino3dm's Points),
// m_bRev, and each loop's outer flag and trims (m_ei, m_bRev3d). Nothing is resampled.
uint8_t* nhd_brep_data_raw(const uint8_t* bytes, size_t n, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        auto g = typed_from<ON_Geometry>(Bytes(bytes, bytes + n), "geometry");
        std::unique_ptr<ON_Brep> owned;
        const ON_Brep* brep = ON_Brep::Cast(g.get());
        if (!brep) {
            if (const ON_Extrusion* e = ON_Extrusion::Cast(g.get())) owned.reset(e->BrepForm());
            brep = owned.get();
        }
        if (!brep) throw std::runtime_error("not a brep or extrusion");
        Out o;
        o.u32(static_cast<uint32_t>(brep->m_E.Count()));
        for (int i = 0; i < brep->m_E.Count(); ++i) {
            std::unique_ptr<ON_NurbsCurve> nc(brep->m_E[i].NurbsCurve());
            if (!nc) throw std::runtime_error("an edge has no NURBS form");
            o.u32(static_cast<uint32_t>(nc->Degree()));
            o.u8(nc->IsRational() ? 1 : 0);
            o.u8(nc->IsPeriodic() ? 1 : 0);
            o.u32(static_cast<uint32_t>(nc->CVCount()));
            for (int k = 0; k < nc->CVCount(); ++k) {
                ON_4dPoint p; nc->GetCV(k, p);
                o.f64(p.x); o.f64(p.y); o.f64(p.z); o.f64(p.w);
            }
            o.u32(static_cast<uint32_t>(nc->KnotCount()));
            for (int k = 0; k < nc->KnotCount(); ++k) o.f64(nc->Knot(k));
        }
        o.u32(static_cast<uint32_t>(brep->m_F.Count()));
        for (int fi = 0; fi < brep->m_F.Count(); ++fi) {
            const ON_BrepFace& f = brep->m_F[fi];
            ON_NurbsSurface ns;
            if (!f.GetNurbForm(ns, 0.0)) throw std::runtime_error("a face has no NURBS form");
            o.u32(static_cast<uint32_t>(ns.Degree(0))); o.u32(static_cast<uint32_t>(ns.Degree(1)));
            o.u32(static_cast<uint32_t>(ns.CVCount(0))); o.u32(static_cast<uint32_t>(ns.CVCount(1)));
            o.u8(ns.IsRational() ? 1 : 0);
            o.u8(f.m_bRev ? 1 : 0);
            // kernel.facet_like_summary: the underlying surface IsPlanar() or degree <= 1
            // in both directions (surface_is_bilinear).
            const ON_Surface* us = f.SurfaceOf();
            o.u8(us && us->IsPlanar() ? 1 : 0);
            o.u8(us && us->Degree(0) <= 1 && us->Degree(1) <= 1 ? 1 : 0);
            for (int i = 0; i < ns.CVCount(0); ++i)
                for (int j = 0; j < ns.CVCount(1); ++j) {
                    ON_4dPoint p; ns.GetCV(i, j, p);
                    o.f64(p.x); o.f64(p.y); o.f64(p.z); o.f64(p.w);
                }
            for (int d = 0; d < 2; ++d) {
                o.u32(static_cast<uint32_t>(ns.KnotCount(d)));
                for (int k = 0; k < ns.KnotCount(d); ++k) o.f64(ns.Knot(d, k));
            }
            o.u32(static_cast<uint32_t>(f.m_li.Count()));
            for (int li = 0; li < f.m_li.Count(); ++li) {
                const ON_BrepLoop& loop = brep->m_L[f.m_li[li]];
                o.u8(loop.m_type == ON_BrepLoop::outer ? 1 : 0);
                o.u32(static_cast<uint32_t>(loop.m_ti.Count()));
                for (int ti = 0; ti < loop.m_ti.Count(); ++ti) {
                    const ON_BrepTrim& t = brep->m_T[loop.m_ti[ti]];
                    o.i32(t.m_ei);
                    o.u8(t.m_bRev3d ? 1 : 0);
                }
            }
        }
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
// A non-uniform scale or shear moves analytic forms (arcs, revolutions, extrusions) off their
// own definitions, so the geometry is first converted to its EXACT NURBS form (rational where
// needed; nothing is faceted). A brep face whose NURBS parameterisation differs from the
// original is accepted only when every trim is an iso line there, which maps exactly.
static ON_Curve* exact_curve(const ON_Curve* c) {
    ON_NurbsCurve* n = c->NurbsCurve();
    if (!n) throw std::runtime_error("not implemented yet: an exact NURBS form of this curve");
    n->SetDomain(c->Domain()[0], c->Domain()[1]);
    return n;
}

static void exact_brep(ON_Brep& b) {
    for (int si = 0; si < b.m_S.Count(); ++si) {
        ON_Surface* s = b.m_S[si];
        if (!s || ON_NurbsSurface::Cast(s)) continue;
        ON_NurbsSurface* n = ON_NurbsSurface::New();
        const int rc = s->GetNurbForm(*n);
        if (rc <= 0) { delete n; throw std::runtime_error("not implemented yet: an exact NURBS form of this surface"); }
        if (rc == 2) {
            for (int fi = 0; fi < b.m_F.Count(); ++fi) {
                if (b.m_F[fi].m_si != si) continue;
                for (int lk = 0; lk < b.m_F[fi].m_li.Count(); ++lk) for (int tk = 0; tk < b.m_L[b.m_F[fi].m_li[lk]].m_ti.Count(); ++tk) {
                    const int ti = b.m_L[b.m_F[fi].m_li[lk]].m_ti[tk];
                    ON_BrepTrim& t = b.m_T[ti];
                    const ON_Curve* c2 = t.TrimCurveOf();
                    ON_3dPoint a = t.PointAtStart(), z = t.PointAtEnd();
                    (void)c2;
                    const bool iso = t.IsLinear() && (a.x == z.x || a.y == z.y);
                    if (!iso) { delete n; throw std::runtime_error("not implemented yet: re-parameterising a non-iso trim for an exact NURBS face"); }
                    double u0, v0, u1, v1;
                    s->GetNurbFormParameterFromSurfaceParameter(a.x, a.y, &u0, &v0);
                    s->GetNurbFormParameterFromSurfaceParameter(z.x, z.y, &u1, &v1);
                    ON_LineCurve* line = new ON_LineCurve(ON_2dPoint(u0, v0), ON_2dPoint(u1, v1));
                    line->SetDomain(t.ProxyCurveDomain()[0], t.ProxyCurveDomain()[1]);
                    const int ci = b.AddTrimCurve(line);
                    t.ChangeTrimCurve(ci);
                }
            }
        }
        delete s;
        b.m_S[si] = n;
    }
    for (int ci = 0; ci < b.m_C3.Count(); ++ci) {
        ON_Curve* c = b.m_C3[ci];
        if (!c || ON_NurbsCurve::Cast(c)) continue;
        b.m_C3[ci] = exact_curve(c);
        delete c;
    }
    for (int ei = 0; ei < b.m_E.Count(); ++ei) b.m_E[ei].SetProxyCurve(b.m_C3[b.m_E[ei].m_c3i], b.m_E[ei].ProxyCurveDomain());
    for (int fi = 0; fi < b.m_F.Count(); ++fi) b.m_F[fi].SetProxySurface(b.m_S[b.m_F[fi].m_si]);
    b.SetTrimBoundingBoxes();
    b.DestroyMesh(ON::any_mesh);
}

static std::unique_ptr<ON_Geometry> exact_nurbs_form(std::unique_ptr<ON_Geometry> g) {
    if (auto e = ON_Extrusion::Cast(g.get())) {
        std::unique_ptr<ON_Brep> b(e->BrepForm());
        if (!b) throw std::runtime_error("not implemented yet: an exact brep form of this extrusion");
        exact_brep(*b);
        return b;
    }
    if (auto b = ON_Brep::Cast(g.get())) { exact_brep(*b); return g; }
    if (auto c = ON_Curve::Cast(g.get())) {
        if (ON_NurbsCurve::Cast(c)) return g;
        return std::unique_ptr<ON_Geometry>(exact_curve(c));
    }
    if (auto s = ON_Surface::Cast(g.get())) {
        if (ON_NurbsSurface::Cast(s)) return g;
        ON_NurbsSurface* n = s->NurbsSurface();
        if (!n) throw std::runtime_error("not implemented yet: an exact NURBS form of this surface");
        return std::unique_ptr<ON_Geometry>(n);
    }
    return g;  // points, point clouds and meshes transform exactly as they are
}

// The openNURBS version this library writes archives with (ON::Version(), as the
// standalone object encoding records it next to the archive bytes).
int nhd_opennurbs_version() { return static_cast<int>(ON::Version()); }

uint8_t* nhd_geometry_transform(const uint8_t* bytes, size_t n, const double* m16, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        auto g = typed_from<ON_Geometry>(Bytes(bytes, bytes + n), "geometry");
        ON_Xform x;
        for (int i = 0; i < 4; ++i) for (int j = 0; j < 4; ++j) x.m_xform[i][j] = m16[4 * i + j];
        if (x.IsSimilarity() == 0) g = exact_nurbs_form(std::move(g));
        if (!g->Transform(x)) throw std::runtime_error("the geometry refused the transform");
        if (!g->IsValid()) throw std::runtime_error("the transformed geometry is not valid");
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
// stand-alone ON_Brep::SolidOrientation cannot tell inward from outward (returns 2), so the
// host measures a closed brep's signed volume (here when untrimmed, else through OCCT via
// nhd_brep_nhf) and flips it when negative.
uint8_t* nhd_brep_flip(const uint8_t* bytes, size_t n, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        auto g = typed_from<ON_Geometry>(Bytes(bytes, bytes + n), "geometry");
        ON_Brep* b = ON_Brep::Cast(g.get());
        if (!b) throw std::runtime_error("not a brep");
        b->Flip();
        r = give(archive_of(*g), size);
    });
    return r;
}

// Additive (narwhal_host Dir UReverse / VReverse / SwapUV): a one-face brep with its face's
// parameters changed exactly (ON_BrepFace::Transpose when bit 1 of `ops` is set, then
// ON_BrepFace::Reverse(0) for bit 2 and Reverse(1) for bit 4; trims follow). Those keep the
// face's orientation by toggling m_bRev; an open brep's face then gets its original m_bRev
// back, so its normal turns with du x dv as a surface's does. A closed brep keeps its
// outward orientation.
uint8_t* nhd_brep_face_params(const uint8_t* bytes, size_t n, uint32_t ops, size_t* size,
                              char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        auto g = typed_from<ON_Geometry>(Bytes(bytes, bytes + n), "geometry");
        ON_Brep* b = ON_Brep::Cast(g.get());
        if (!b) throw std::runtime_error("not a brep");
        if (b->m_F.Count() != 1) throw std::runtime_error("not a one-face brep");
        ON_BrepFace& f = b->m_F[0];
        const bool rev = f.m_bRev;
        const bool solid = b->IsSolid();
        if ((ops & 1) && !f.Transpose()) throw std::runtime_error("the face could not be transposed");
        if ((ops & 2) && !f.Reverse(0)) throw std::runtime_error("the face U could not be reversed");
        if ((ops & 4) && !f.Reverse(1)) throw std::runtime_error("the face V could not be reversed");
        if (!solid) f.m_bRev = rev;
        r = give(archive_of(*g), size);
    });
    return r;
}

// A mesh's vertices (u32 count, 3 f64 each) and faces (u32 count, 4 u32 each; a triangle
// repeats its last index).
uint8_t* nhd_mesh_faces_v1(const uint8_t* bytes, size_t n, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        auto m = typed_from<ON_Mesh>(Bytes(bytes, bytes + n), "mesh");
        Out o;
        o.u32(static_cast<uint32_t>(m->VertexCount()));
        for (int i = 0; i < m->VertexCount(); ++i) {
            const ON_3dPoint p = m->Vertex(i);
            o.f64(p.x); o.f64(p.y); o.f64(p.z);
        }
        o.u32(static_cast<uint32_t>(m->FaceCount()));
        for (int i = 0; i < m->FaceCount(); ++i) {
            if (!m->m_F[i].IsValid(m->VertexCount())) throw std::runtime_error("the mesh has an invalid face");
            for (int k = 0; k < 4; ++k) o.u32(static_cast<uint32_t>(m->m_F[i].vi[k]));
        }
        r = give(o.b, size);
    });
    return r;
}

// The mesh with the faces whose flag is set turned (ON_MeshFace::Flip). Vertices, colours,
// texture data and the face count and order stay. Stored vertex normals follow: one
// whose faces all turned is reversed, one between turned and unturned faces becomes the mean
// of their normals (openNURBS archives no face normals).
uint8_t* nhd_mesh_turn_faces_v1(const uint8_t* bytes, size_t n, const uint8_t* turn, size_t faces,
                                size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        auto m = typed_from<ON_Mesh>(Bytes(bytes, bytes + n), "mesh");
        const int fc = m->FaceCount(), vc = m->VertexCount();
        if (faces != static_cast<size_t>(fc)) throw std::runtime_error("one flag per mesh face is needed");
        const bool vertex_normals = m->HasVertexNormals();
        std::vector<uint8_t> seen(static_cast<size_t>(vc), 0);   // 1: an unturned face, 2: a turned one
        std::vector<ON_3dVector> mean(static_cast<size_t>(vc), ON_3dVector::ZeroVector);
        for (int i = 0; i < fc; ++i) {
            ON_MeshFace& f = m->m_F[i];
            if (!f.IsValid(vc)) throw std::runtime_error("the mesh has an invalid face");
            if (turn[i]) f.Flip();
            const ON_3dVector normal = ON_CrossProduct(m->Vertex(f.vi[2]) - m->Vertex(f.vi[0]),
                                                       m->Vertex(f.vi[3]) - m->Vertex(f.vi[1])).UnitVector();
            for (int k = 0; k < (f.IsQuad() ? 4 : 3); ++k) {
                seen[f.vi[k]] |= turn[i] ? 2 : 1;
                mean[f.vi[k]] += normal;
            }
        }
        if (vertex_normals) for (int i = 0; i < vc; ++i) {
            if (seen[i] == 2) m->m_N[i] = -m->m_N[i];
            else if (seen[i] == 3 && mean[i].Unitize()) m->m_N[i] = ON_3fVector(mean[i]);
        }
        // An n-gon's outline follows its first face.
        ON_MeshNgon** ngons = m->m_Ngon.Array();
        for (int i = 0; i < m->m_Ngon.Count(); ++i) {
            ON_MeshNgon* g = ngons[i];
            if (g && g->m_Fcount > 0 && g->m_fi && g->m_fi[0] < faces && turn[g->m_fi[0]]) g->ReverseOuterBoundary();
        }
        m->DestroyTopology();
        m->DestroyRuntimeCache();
        r = give(archive_of(*m), size);
    });
    return r;
}


// The brep's faces as "NHF1" for geometry_core's exact OCCT import (format documented at
// narwhal_occt_adapter_faces_from_nurbs): each face's surface in its EXACT parameterisation
// (a NURBS form only when it keeps the surface's parameters; a revolution as OCCT's
// (angle, profile) surface with the trims mapped by the exact affine angle map) and every
// trim as a NURBS pcurve. Anything else is refused by name, never approximated.
static void nhf_curve(Out& o, const ON_NurbsCurve& c, int dim) {
    o.u8(c.IsRational() ? 1 : 0);
    o.u32(static_cast<uint32_t>(c.Order())); o.u32(static_cast<uint32_t>(c.CVCount()));
    for (int i = 0; i < c.CVCount(); ++i) {
        const double* cv = c.CV(i);
        const double w = c.IsRational() ? cv[c.Dimension()] : 1.0;
        for (int k = 0; k < dim; ++k) o.f64(k < c.Dimension() ? cv[k] / w : 0.0);
        o.f64(w);
    }
    for (int i = 0; i < c.KnotCount(); ++i) o.f64(c.Knot(i));
}

// topo: "NHF2" -- the vertices, the edges' exact 3-D curves, and per trim its edge (or
// singular vertex) and direction against the edge (geometry_core brep_from_nhf2_v1).
Bytes brep_nhf(const ON_Brep& b, bool topo = false) {
    Out o;
    o.bytes(topo ? "NHF2" : "NHF1", 4);
    if (topo) {
        o.u32(static_cast<uint32_t>(b.m_V.Count()));
        for (int i = 0; i < b.m_V.Count(); ++i) { const ON_3dPoint p = b.m_V[i].point; o.f64(p.x); o.f64(p.y); o.f64(p.z); }
        o.u32(static_cast<uint32_t>(b.m_E.Count()));
        for (int i = 0; i < b.m_E.Count(); ++i) {
            const ON_BrepEdge& e = b.m_E[i];
            ON_NurbsCurve c;
            // 1: same parameterisation, 2: same point locus (the pcurves are made same-parameter)
            if (e.GetNurbForm(c) < 1) throw std::runtime_error("not implemented yet: an edge curve without an exact NURBS form");
            if (e.m_vi[0] < 0 || e.m_vi[1] < 0) throw std::runtime_error("an edge without vertices");
            o.u32(static_cast<uint32_t>(e.m_vi[0])); o.u32(static_cast<uint32_t>(e.m_vi[1]));
            nhf_curve(o, c, 3);
            o.f64(c.Domain()[0]); o.f64(c.Domain()[1]);
        }
    }
    o.u32(static_cast<uint32_t>(b.m_F.Count()));
    for (int fi = 0; fi < b.m_F.Count(); ++fi) {
        const ON_BrepFace& f = b.m_F[fi];
        if (f.ProxySurfaceIsTransposed()) throw std::runtime_error("not implemented yet: a transposed face for the OCCT import");
        const ON_Surface* srf = f.SurfaceOf();
        if (!srf) throw std::runtime_error("a face without a surface");
        o.u8(f.m_bRev ? 1 : 0);
        // exact affine map of trim coordinates into the OCCT surface's (u, v)
        bool swap = false; double u0 = 0.0, us = 1.0;
        if (const ON_RevSurface* rev = ON_RevSurface::Cast(srf)) {
            ON_NurbsCurve profile;
            if (!rev->m_curve || rev->m_curve->GetNurbForm(profile) != 1)
                throw std::runtime_error("not implemented yet: a revolution whose profile has no same-parameter NURBS form");
            o.u8(2);
            const ON_3dPoint p = rev->m_axis.from; const ON_3dVector d = rev->m_axis.Direction();
            o.f64(p.x); o.f64(p.y); o.f64(p.z); o.f64(d.x); o.f64(d.y); o.f64(d.z);
            nhf_curve(o, profile, 3);
            // transposed: swapping the trims' (u, v) also reverses every loop's winding, which
            // is exactly the reversal of the normal d(profile) x d(angle) against OCCT's
            swap = rev->m_bTransposed;
            us = rev->m_angle.Length() / rev->m_t.Length();
            u0 = rev->m_angle[0] - rev->m_t[0] * us;
        } else if (const ON_PlaneSurface* ps = ON_PlaneSurface::Cast(srf)) {
            // kind 3: the exact affine plane P(u, v) = O + u a + v b of the face's own
            // parameters (ON_PlaneSurface maps its domain onto its extents linearly)
            const ON_Interval d0 = ps->Domain(0), d1 = ps->Domain(1);
            const ON_Interval e0 = ps->Extents(0), e1 = ps->Extents(1);
            if (d0.Length() == 0.0 || d1.Length() == 0.0) throw std::runtime_error("a plane face with an empty domain");
            const double sx = e0.Length() / d0.Length(), sy = e1.Length() / d1.Length();
            const ON_Plane& pl = ps->m_plane;
            const ON_3dPoint org = pl.PointAt(e0[0] - d0[0] * sx, e1[0] - d1[0] * sy);
            const ON_3dVector a = pl.xaxis * sx, bv = pl.yaxis * sy;
            o.u8(3);
            for (double v : {org.x, org.y, org.z, a.x, a.y, a.z, bv.x, bv.y, bv.z}) o.f64(v);
        } else {
            ON_NurbsSurface ns;
            if (srf->GetNurbForm(ns) != 1)
                throw std::runtime_error(std::string("not implemented yet: an exact OCCT import of a ") +
                                         srf->ClassId()->ClassName() + " face");
            o.u8(1);
            o.u8(ns.IsRational() ? 1 : 0);
            o.u32(static_cast<uint32_t>(ns.Order(0))); o.u32(static_cast<uint32_t>(ns.Order(1)));
            o.u32(static_cast<uint32_t>(ns.CVCount(0))); o.u32(static_cast<uint32_t>(ns.CVCount(1)));
            for (int i = 0; i < ns.CVCount(0); ++i)
                for (int j = 0; j < ns.CVCount(1); ++j) {
                    const double* cv = ns.CV(i, j);
                    const double w = ns.IsRational() ? cv[3] : 1.0;
                    o.f64(cv[0] / w); o.f64(cv[1] / w); o.f64(cv[2] / w); o.f64(w);
                }
            for (int dir = 0; dir < 2; ++dir)
                for (int i = 0; i < ns.KnotCount(dir); ++i) o.f64(ns.Knot(dir, i));
        }
        o.u32(static_cast<uint32_t>(f.m_li.Count()));
        for (int lk = 0; lk < f.m_li.Count(); ++lk) {
            const ON_BrepLoop& loop = b.m_L[f.m_li[lk]];
            o.u32(static_cast<uint32_t>(loop.m_ti.Count()));
            for (int tk = 0; tk < loop.m_ti.Count(); ++tk) {
                const ON_BrepTrim& t = b.m_T[loop.m_ti[tk]];
                ON_NurbsCurve c;
                if (t.GetNurbForm(c) <= 0) throw std::runtime_error("not implemented yet: a trim without a NURBS form");
                c.ChangeDimension(2);
                for (int i = 0; i < c.CVCount(); ++i) {
                    double* cv = c.CV(i);
                    const double w = c.IsRational() ? cv[2] : 1.0;
                    if (swap) std::swap(cv[0], cv[1]);
                    cv[0] = u0 * w + us * cv[0];   // exact on homogeneous coordinates
                }
                o.u8(t.m_type == ON_BrepTrim::singular ? 1 : 0);
                if (topo) {
                    if (t.m_ei < 0) {
                        if (t.m_vi[0] < 0) throw std::runtime_error("a singular trim without a vertex");
                        o.u32(0xFFFFFFFFu); o.u32(static_cast<uint32_t>(t.m_vi[0]));
                    } else o.u32(static_cast<uint32_t>(t.m_ei));
                    o.u8(t.m_bRev3d ? 1 : 0);
                }
                nhf_curve(o, c, 2);
            }
        }
    }
    return o.b;
}

// The mesh with `count` triangles added after its faces (3 u32 each, on its own vertices, of
// which there must be `vertices`). Everything stored stays, vertex normals included.
uint8_t* nhd_mesh_add_triangles_v1(const uint8_t* bytes, size_t n, size_t vertices, const uint32_t* triangles,
                                   size_t count, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        auto m = typed_from<ON_Mesh>(Bytes(bytes, bytes + n), "mesh");
        if (vertices != static_cast<size_t>(m->VertexCount())) throw std::runtime_error("the mesh has other vertices");
        m->m_F.Reserve(m->m_F.UnsignedCount() + count);
        for (size_t i = 0; i < count; ++i) {
            const uint32_t* t = triangles + 3 * i;
            if (t[0] >= vertices || t[1] >= vertices || t[2] >= vertices)
                throw std::runtime_error("a triangle names a missing vertex");
            ON_MeshFace& f = m->m_F.AppendNew();
            for (int k = 0; k < 3; ++k) f.vi[k] = static_cast<int>(t[k]);
            f.vi[3] = f.vi[2];
        }
        m->DestroyTopology();
        m->DestroyRuntimeCache();
        m->SetClosed(-1);   // unknown: asked again when needed
        r = give(archive_of(*m), size);
    });
    return r;
}


// The mesh with its faces replaced by `count` faces (4 u32 each on its own vertices; a
// triangle repeats its last index) and the vertices no face uses removed, with their normals,
// colours and texture data (ON_Mesh::CullUnusedVertices). Everything else stays; stored face
// normals are recomputed. A mesh with n-gons is refused: their face lists would go stale.
uint8_t* nhd_mesh_set_faces_v1(const uint8_t* bytes, size_t n, const uint32_t* faces, size_t count,
                               size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        auto m = typed_from<ON_Mesh>(Bytes(bytes, bytes + n), "mesh");
        if (m->NgonCount() > 0) throw std::runtime_error("the mesh has n-gons");
        if (count == 0) throw std::runtime_error("a mesh needs faces");
        const int vc = m->VertexCount();
        ON_SimpleArray<ON_MeshFace> next(static_cast<int>(count));
        for (size_t i = 0; i < count; ++i) {
            ON_MeshFace& f = next.AppendNew();
            for (int k = 0; k < 4; ++k) f.vi[k] = static_cast<int>(faces[4 * i + k]);
            if (!f.IsValid(vc)) throw std::runtime_error("a face names a missing vertex or repeats one");
        }
        const bool face_normals = m->HasFaceNormals();
        m->m_F = next;
        m->m_FN.Destroy();
        m->DestroyTopology();
        m->DestroyRuntimeCache();
        m->CullUnusedVertices();
        if (face_normals) m->ComputeFaceNormals();
        m->SetClosed(-1);   // unknown: asked again when needed
        r = give(archive_of(*m), size);
    });
    return r;
}

// The mesh with its vertices moved to `points` (3 f64 each, one per vertex), in single and
// double precision as the mesh stores them. A mesh with single-precision vertices only gets
// double-precision ones too when a place needs them. Faces, normals, colours, texture data and
// n-gons stay as they are.
uint8_t* nhd_mesh_move_vertices_v1(const uint8_t* bytes, size_t n, const double* points, size_t count,
                                   size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        auto m = typed_from<ON_Mesh>(Bytes(bytes, bytes + n), "mesh");
        if (count != static_cast<size_t>(m->VertexCount())) throw std::runtime_error("one place per vertex is needed");
        const auto rounds = [](double x) { return static_cast<double>(static_cast<float>(x)) != x; };
        if (!m->HasDoublePrecisionVertices() && std::any_of(points, points + 3 * count, rounds))
            m->UpdateDoublePrecisionVertices();
        for (size_t i = 0; i < count; ++i) {
            const ON_3dPoint p(points[3 * i], points[3 * i + 1], points[3 * i + 2]);
            if (!p.IsValid()) throw std::runtime_error("a vertex cannot go there");
            m->SetVertex(static_cast<int>(i), p);
        }
        m->DestroyTopology();
        m->DestroyRuntimeCache();
        m->SetClosed(-1);   // unknown: asked again when needed
        r = give(archive_of(*m), size);
    });
    return r;
}

// Face and vertex normals recomputed from the faces as they wind (ComputeFaceNormals,
// ComputeVertexNormals); vertices and faces stay. u8 1 then the archive, or u8 0 alone
// when the stored vertex normals already agree with the new ones to 1e-6.
uint8_t* nhd_mesh_rebuild_normals_v1(const uint8_t* bytes, size_t n, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        auto m = typed_from<ON_Mesh>(Bytes(bytes, bytes + n), "mesh");
        const ON_SimpleArray<ON_3fVector> old = m->m_N;
        m->m_N.Destroy();
        m->m_FN.Destroy();
        if (!m->ComputeFaceNormals() || !m->ComputeVertexNormals())
            throw std::runtime_error("the normals cannot be computed");
        bool same = old.Count() == m->m_N.Count();
        for (int i = 0; same && i < old.Count(); ++i)
            same = (old[i] - m->m_N[i]).Length() <= 1e-6;
        Out o;
        o.u8(same ? 0 : 1);
        if (!same) {
            m->DestroyRuntimeCache();
            const Bytes a = archive_of(*m);
            o.bytes(a.data(), a.size());
        }
        r = give(o.b, size);
    });
    return r;
}

// Heightfield vertex colours: `rgb` (3 bytes per vertex, vertex order) as the mesh's m_C.
uint8_t* nhd_mesh_set_colors_v1(const uint8_t* bytes, size_t n, const uint8_t* rgb, size_t count,
                                size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        auto m = typed_from<ON_Mesh>(Bytes(bytes, bytes + n), "mesh");
        if (count != static_cast<size_t>(m->VertexCount()))
            throw std::runtime_error("one colour per vertex");
        m->m_C.Destroy();
        m->m_C.Reserve(static_cast<int>(count));
        for (size_t i = 0; i < count; ++i)
            m->m_C.Append(ON_Color(rgb[3 * i], rgb[3 * i + 1], rgb[3 * i + 2]));
        m->DestroyRuntimeCache();
        r = give(archive_of(*m), size);
    });
    return r;
}

// The mesh's vertex colours (m_C), 3 bytes each; empty when it has none.
uint8_t* nhd_mesh_colors_v1(const uint8_t* bytes, size_t n, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        auto m = typed_from<ON_Mesh>(Bytes(bytes, bytes + n), "mesh");
        Bytes out;
        for (int i = 0; i < m->m_C.Count(); ++i) {
            out.push_back(static_cast<uint8_t>(m->m_C[i].Red()));
            out.push_back(static_cast<uint8_t>(m->m_C[i].Green()));
            out.push_back(static_cast<uint8_t>(m->m_C[i].Blue()));
        }
        r = give(out, size);
    });
    return r;
}

// RebuildMesh (#1591): the texture coordinates (m_T, m_TC and the deprecated tag; kept when
// bit 0 of `keep`), vertex colours (m_C; kept when bit 1), surface parameters (m_S) and
// principal curvatures (m_K) removed, then face and vertex normals computed again from the
// faces as they wind. Vertices and faces stay. u8 1 then the archive, or u8 0 alone when
// nothing was removed and the stored vertex normals already agree to 1e-6.
uint8_t* nhd_mesh_rebuild_v1(const uint8_t* bytes, size_t n, uint32_t keep, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        auto m = typed_from<ON_Mesh>(Bytes(bytes, bytes + n), "mesh");
        const bool keep_texture = (keep & 1) != 0, keep_colours = (keep & 2) != 0;
        bool removed = m->m_S.Count() > 0 || m->m_K.Count() > 0;
        if (!keep_texture) {
            removed = removed || m->m_T.Count() > 0 || m->m_TC.Count() > 0;
            m->m_T.Destroy();
            m->m_TC.Destroy();
            m->m_Ttag = ON_MappingTag();
            m->InvalidateTextureCoordinateBoundingBox();
        }
        if (!keep_colours) {
            removed = removed || m->m_C.Count() > 0;
            m->m_C.Destroy();
            m->m_Ctag = ON_MappingTag();
        }
        m->m_S.Destroy();
        m->m_K.Destroy();
        m->InvalidateCurvatureStats();
        const ON_SimpleArray<ON_3fVector> old = m->m_N;
        m->m_N.Destroy();
        m->m_FN.Destroy();
        if (!m->ComputeFaceNormals() || !m->ComputeVertexNormals())
            throw std::runtime_error("the normals cannot be computed");
        bool same = !removed && old.Count() == m->m_N.Count();
        for (int i = 0; same && i < old.Count(); ++i)
            same = (old[i] - m->m_N[i]).Length() <= 1e-6;
        Out o;
        o.u8(same ? 0 : 1);
        if (!same) {
            m->DestroyRuntimeCache();
            const Bytes a = archive_of(*m);
            o.bytes(a.data(), a.size());
        }
        r = give(o.b, size);
    });
    return r;
}

// RemovePerFaceColors (#1795): the object without its face colours. A brep and a SubD keep
// one colour per face (PerFaceColor). A mesh has none of its own in openNURBS: its faces
// are coloured where the corners of every face share one vertex colour (m_C); colours that
// blend across a face are vertex colours and stay. All else stays. u8 0: no face colours;
// u8 1, u32 the coloured faces, then the archive; u8 2: a mesh with blended vertex colours.
uint8_t* nhd_remove_face_colors_v1(const uint8_t* bytes, size_t n, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        auto g = typed_from<ON_Geometry>(Bytes(bytes, bytes + n), "geometry");
        uint8_t state = 0;
        uint32_t faces = 0;
        if (const ON_Brep* b = ON_Brep::Cast(g.get())) {
            faces = b->ClearPerFaceColors();
            state = faces > 0 ? 1 : 0;
        } else if (ON_Mesh* m = ON_Mesh::Cast(g.get()); m && m->HasVertexColors()) {
            state = 1;
            for (int f = 0; state == 1 && f < m->m_F.Count(); ++f) {
                const int* v = m->m_F[f].vi;
                for (int k = 0; k < 4; ++k) {
                    if (v[k] < 0 || v[k] >= m->m_C.Count())
                        throw std::runtime_error("a mesh face has a vertex that does not exist");
                    if (m->m_C[v[k]] != m->m_C[v[0]]) state = 2;
                }
            }
            if (state == 1) {
                faces = static_cast<uint32_t>(m->m_F.Count());
                m->m_C.Destroy();
                m->m_Ctag = ON_MappingTag();
            }
        } else if (const ON_SubD* d = ON_SubD::Cast(g.get())) {
            faces = d->ClearPerFaceColors();
            state = faces > 0 ? 1 : 0;
        }
        Out o;
        o.u8(state);
        if (state == 1) {
            o.u32(faces);
            const Bytes a = archive_of(*g);
            o.bytes(a.data(), a.size());
        }
        r = give(o.b, size);
    });
    return r;
}

// SelOpenSubD, SelClosedSubD (#1923, #1924): one byte, 1 when the SubD's active level is a
// solid (ON_SubD::IsSolid: a closed oriented manifold), else 0. Not a SubD is an error.
uint8_t* nhd_subd_is_solid_v1(const uint8_t* bytes, size_t n, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        auto d = typed_from<ON_SubD>(Bytes(bytes, bytes + n), "SubD");
        Out o;
        o.u8(d->IsSolid() ? 1 : 0);
        r = give(o.b, size);
    });
    return r;
}


// ---- SubD cage shim (SubD S3): openNURBS ON_SubD is the file format and the parity oracle
// of native/subd_core. Tags cross as codes: vertex 0 Smooth, 1 Crease, 2 Corner, 3 Dart;
// edge 0 Smooth (ON SmoothX included: it is derived), 1 Crease.

static uint8_t subd_vertex_code(ON_SubDVertexTag t) {
    switch (t) {
    case ON_SubDVertexTag::Smooth: return 0;
    case ON_SubDVertexTag::Crease: return 1;
    case ON_SubDVertexTag::Corner: return 2;
    case ON_SubDVertexTag::Dart: return 3;
    default: throw std::runtime_error("a SubD vertex has no tag");
    }
}

static uint8_t subd_edge_code(ON_SubDEdgeTag t) {
    switch (t) {
    case ON_SubDEdgeTag::Smooth:
    case ON_SubDEdgeTag::SmoothX: return 0;
    case ON_SubDEdgeTag::Crease: return 1;
    default: throw std::runtime_error("a SubD edge has no tag");
    }
}

// The SubD the cage record v1 can hold: its level-0 control net, nothing else. Semi-sharp
// creases (ON_SubDEdgeSharpness) and a higher active level are refused by name.
static std::unique_ptr<ON_SubD> cage_subd(const uint8_t* bytes, size_t n) {
    auto d = typed_from<ON_SubD>(Bytes(bytes, bytes + n), "SubD");
    if (d->HasSharpEdges())
        throw std::runtime_error("the SubD has semi-sharp creases, which the cage record v1 cannot hold");
    if (d->ActiveLevelIndex() != 0)
        throw std::runtime_error("the SubD's active level is not its control net (level 0)");
    return d;
}

// The level-0 control net: u32 vertices, each u32 id, u8 tag, 3 f64; u32 edges, each u32 id,
// u32 v0 id, u32 v1 id, u8 tag; u32 faces, each u32 id, u32 corners, the corner vertex ids.
uint8_t* nhd_subd_cage_v1(const uint8_t* bytes, size_t n, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        auto d = cage_subd(bytes, n);
        Out o;
        o.u32(d->VertexCount());
        ON_SubDVertexIterator vit = d->VertexIterator();
        for (const ON_SubDVertex* v = vit.FirstVertex(); v; v = vit.NextVertex()) {
            o.u32(v->m_id);
            o.u8(subd_vertex_code(v->m_vertex_tag));
            for (int k = 0; k < 3; ++k) o.f64(v->m_P[k]);
        }
        o.u32(d->EdgeCount());
        ON_SubDEdgeIterator eit = d->EdgeIterator();
        for (const ON_SubDEdge* e = eit.FirstEdge(); e; e = eit.NextEdge()) {
            if (!e->m_vertex[0] || !e->m_vertex[1]) throw std::runtime_error("a SubD edge lacks a vertex");
            o.u32(e->m_id);
            o.u32(e->m_vertex[0]->m_id);
            o.u32(e->m_vertex[1]->m_id);
            o.u8(subd_edge_code(e->m_edge_tag));
        }
        o.u32(d->FaceCount());
        ON_SubDFaceIterator fit = d->FaceIterator();
        for (const ON_SubDFace* f = fit.FirstFace(); f; f = fit.NextFace()) {
            o.u32(f->m_id);
            const unsigned c = f->EdgeCount();
            o.u32(c);
            for (unsigned i = 0; i < c; ++i) {
                const ON_SubDVertex* v = f->Vertex(i);
                if (!v) throw std::runtime_error("a SubD face lacks a corner");
                o.u32(v->m_id);
            }
        }
        r = give(o.b, size);
    });
    return r;
}

// The ON_SubD of a cage: vertices (3 f64 each) with their tag codes, edges (vertex index
// pairs) with crease codes, faces as corner counts and corner vertex indices. Smooth edges
// are left for openNURBS to tag (Smooth or SmoothX); every vertex keeps the tag it is given,
// and a tag openNURBS changes is refused. The result is the SubD archive.
uint8_t* nhd_subd_from_cage_v1(const double* points, const uint8_t* vertex_tags, uint32_t vertex_count,
                               const uint32_t* edge_vertices, const uint8_t* edge_creases,
                               uint32_t edge_count, const uint32_t* face_sizes, uint32_t face_count,
                               const uint32_t* face_corners, size_t corner_count, size_t* size,
                               char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        static const ON_SubDVertexTag vtag[4] = {ON_SubDVertexTag::Smooth, ON_SubDVertexTag::Crease,
                                                 ON_SubDVertexTag::Corner, ON_SubDVertexTag::Dart};
        ON_SubD d;
        std::vector<ON_SubDVertex*> vs(vertex_count);
        for (uint32_t i = 0; i < vertex_count; ++i) {
            if (vertex_tags[i] > 3) throw std::runtime_error("unknown SubD vertex tag");
            for (int k = 0; k < 3; ++k)
                if (!std::isfinite(points[3 * i + k])) throw std::runtime_error("a cage point is not finite");
            vs[i] = d.AddVertex(vtag[vertex_tags[i]], points + 3 * i);
            if (!vs[i]) throw std::runtime_error("openNURBS refused a cage vertex");
        }
        std::map<std::pair<uint32_t, uint32_t>, ON_SubDEdge*> edges;
        for (uint32_t i = 0; i < edge_count; ++i) {
            const uint32_t a = edge_vertices[2 * i], b = edge_vertices[2 * i + 1];
            if (a >= vertex_count || b >= vertex_count || a == b)
                throw std::runtime_error("a cage edge names a missing vertex");
            if (edge_creases[i] > 1) throw std::runtime_error("unknown SubD edge tag");
            ON_SubDEdge* e = d.AddEdge(edge_creases[i] ? ON_SubDEdgeTag::Crease : ON_SubDEdgeTag::Unset,
                                       vs[a], vs[b]);
            if (!e) throw std::runtime_error("openNURBS refused a cage edge");
            if (!edges.emplace(std::make_pair(std::min(a, b), std::max(a, b)), e).second)
                throw std::runtime_error("the cage repeats an edge");
        }
        size_t at = 0;
        for (uint32_t f = 0; f < face_count; ++f) {
            const uint32_t c = face_sizes[f];
            if (c < 3 || c > corner_count - at) throw std::runtime_error("a cage face is truncated");
            ON_SimpleArray<ON_SubDEdgePtr> loop(static_cast<int>(c));
            for (uint32_t i = 0; i < c; ++i) {
                const uint32_t a = face_corners[at + i], b = face_corners[at + (i + 1) % c];
                auto e = edges.find(std::make_pair(std::min(a, b), std::max(a, b)));
                if (e == edges.end()) throw std::runtime_error("a cage face uses an edge the cage lacks");
                const ON__UINT_PTR dir = e->second->m_vertex[0] == vs[a] ? 0 : 1;
                loop.Append(ON_SubDEdgePtr::Create(e->second, dir));
            }
            if (!d.AddFace(loop)) throw std::runtime_error("openNURBS refused a cage face");
            at += c;
        }
        if (at != corner_count) throw std::runtime_error("the cage has corners no face uses");
        d.UpdateAllTagsAndSectorCoefficients(true);
        ON_SubDVertexIterator vit = d.VertexIterator();
        uint32_t i = 0;
        for (const ON_SubDVertex* v = vit.FirstVertex(); v; v = vit.NextVertex(), ++i)
            if (i >= vertex_count || subd_vertex_code(v->m_vertex_tag) != vertex_tags[i])
                throw std::runtime_error("openNURBS does not accept the cage's vertex tags");
        if (!d.IsValid()) throw std::runtime_error("openNURBS finds the cage SubD invalid");
        const Bytes a = archive_of(d);
        Out o;
        o.bytes(a.data(), a.size());
        r = give(o.b, size);
    });
    return r;
}

// The openNURBS geometry hash (ids, topology, creases, vertex tags, control points): two SubDs
// with the same hash have the same surface. 60 bytes: vertex, edge and face SHA-1.
uint8_t* nhd_subd_geometry_hash_v1(const uint8_t* bytes, size_t n, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        auto d = typed_from<ON_SubD>(Bytes(bytes, bytes + n), "SubD");
        const ON_SubDHash h = d->SubDHash(ON_SubDHashType::Geometry, true);
        Out o;
        o.bytes(h.VertexHash().m_digest, 20);
        o.bytes(h.EdgeHash().m_digest, 20);
        o.bytes(h.FaceHash().m_digest, 20);
        r = give(o.b, size);
    });
    return r;
}

// The limit-surface oracle: for each level 0..=levels (GlobalSubdivide), u32 vertices, each
// u32 id, u8 tag, 3 f64 control point, 3 f64 limit point, u32 id of the sector face, 3 f64
// limit normal in that sector (the vertex's first face).
uint8_t* nhd_subd_limit_v1(const uint8_t* bytes, size_t n, uint32_t levels, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        if (levels > 4) throw std::runtime_error("at most 4 subdivision levels");
        auto d = cage_subd(bytes, n);
        Out o;
        for (uint32_t level = 0; level <= levels; ++level) {
            if (level > 0 && !d->GlobalSubdivide(1)) throw std::runtime_error("openNURBS could not subdivide");
            o.u32(d->VertexCount());
            ON_SubDVertexIterator vit = d->VertexIterator();
            for (const ON_SubDVertex* v = vit.FirstVertex(); v; v = vit.NextVertex()) {
                const ON_SubDFace* f = v->Face(0);
                if (!f) throw std::runtime_error("a SubD vertex has no face");
                const ON_3dPoint p = v->SurfacePoint();
                const ON_3dVector nrm = v->SurfaceNormal(f, false);
                if (!p.IsValid() || !nrm.IsValid()) throw std::runtime_error("openNURBS has no limit point");
                o.u32(v->m_id);
                o.u8(subd_vertex_code(v->m_vertex_tag));
                for (int k = 0; k < 3; ++k) o.f64(v->m_P[k]);
                for (int k = 0; k < 3; ++k) o.f64(p[k]);
                o.u32(f->m_id);
                for (int k = 0; k < 3; ++k) o.f64(nrm[k]);
            }
        }
        r = give(o.b, size);
    });
    return r;
}

// Reference SubDs made by openNURBS itself, not from a cage (ON_SubD::CreateSubDBox): the
// box with 8 corners (24 f64, bottom quad then top), face counts and edge sharpness (0
// smooth, above 4 a crease; between: semi-sharp). The archive.
uint8_t* nhd_subd_reference_box_v1(const double* corners, uint32_t x, uint32_t y, uint32_t z,
                                   double sharpness, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        ON_3dPoint c[8];
        for (int i = 0; i < 8; ++i) c[i] = ON_3dPoint(corners + 3 * i);
        ON_SubD d;
        const bool ok = sharpness > ON_SubDEdgeSharpness::MaximumValue
            ? ON_SubD::CreateSubDBox(c, ON_SubDEdgeTag::Crease, x, y, z, &d) != nullptr
            : ON_SubD::CreateSubDBox(c, sharpness, x, y, z, &d) != nullptr;
        if (!ok) throw std::runtime_error("openNURBS made no SubD box");
        const Bytes a = archive_of(d);
        Out o;
        o.bytes(a.data(), a.size());
        r = give(o.b, size);
    });
    return r;
}
// SplitMeshEdge (#1592), InsertPoint (#1789): the mesh with one vertex appended at the sum of
// weights[i] times its vertices corners[i] (two on an edge, three in a face; positive weights
// with the sum 1), its normal, colour, texture coordinates, surface parameter and curvature
// mixed the same way. Faces stay: the caller cuts them with nhd_mesh_set_faces_v1. A mesh with
// n-gons is refused.
uint8_t* nhd_mesh_add_vertex_v1(const uint8_t* bytes, size_t n, const uint32_t* corners,
                                const double* weights, size_t count, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        auto m = typed_from<ON_Mesh>(Bytes(bytes, bytes + n), "mesh");
        if (m->NgonCount() > 0) throw std::runtime_error("the mesh has n-gons");
        const int vc = m->VertexCount();
        if (count != 2 && count != 3) throw std::runtime_error("the vertex lies on two or three others");
        double sum = 0.0;
        for (size_t i = 0; i < count; ++i) {
            for (size_t j = 0; j < i; ++j)
                if (corners[i] == corners[j]) throw std::runtime_error("the face repeats a vertex");
            if (corners[i] >= static_cast<uint32_t>(vc))
                throw std::runtime_error("the edge names a missing vertex");
            if (!(weights[i] > 0.0 && weights[i] < 1.0))
                throw std::runtime_error("the split is not inside the edge");
            sum += weights[i];
        }
        if (!(std::abs(sum - 1.0) <= 1e-12)) throw std::runtime_error("the weights do not add up to 1");
        // The mix of one number of each corner.
        auto mix = [&](auto&& of) {
            double x = 0.0;
            for (size_t i = 0; i < count; ++i) x += weights[i] * of(static_cast<int>(corners[i]));
            return x;
        };
        auto mix3 = [&](auto&& of) {
            return ON_3dPoint(mix([&](int i) { return static_cast<double>(of(i).x); }),
                              mix([&](int i) { return static_cast<double>(of(i).y); }),
                              mix([&](int i) { return static_cast<double>(of(i).z); }));
        };
        const ON_3dPoint p = mix3([&](int i) { return m->Vertex(i); });
        if (m->m_dV.Count() == vc) m->m_dV.Append(p);
        else m->m_dV.Destroy();
        m->m_V.Append(ON_3fPoint(p));
        if (m->m_N.Count() == vc) {
            ON_3fVector v(mix3([&](int i) { return m->m_N[i]; }));
            if (!v.Unitize()) v = m->m_N[static_cast<int>(corners[0])];
            m->m_N.Append(v);
        }
        if (m->m_C.Count() == vc) {
            auto part = [&](auto&& of) { return static_cast<int>(std::lround(mix(of))); };
            const ON_Color c(part([&](int i) { return m->m_C[i].Red(); }),
                             part([&](int i) { return m->m_C[i].Green(); }),
                             part([&](int i) { return m->m_C[i].Blue(); }),
                             part([&](int i) { return m->m_C[i].Alpha(); }));
            m->m_C.Append(c);
        }
        if (m->m_T.Count() == vc) {
            const ON_2fPoint t(static_cast<float>(mix([&](int i) { return m->m_T[i].x; })),
                               static_cast<float>(mix([&](int i) { return m->m_T[i].y; })));
            m->m_T.Append(t);
        }
        for (int k = 0; k < m->m_TC.Count(); ++k) {
            ON_SimpleArray<ON_3fPoint>& tc = m->m_TC[k].m_T;
            if (tc.Count() == vc) {
                const ON_3fPoint q(mix3([&](int i) { return tc[i]; }));
                tc.Append(q);
            }
        }
        if (m->m_S.Count() == vc) {
            const ON_2dPoint s(mix([&](int i) { return m->m_S[i].x; }),
                               mix([&](int i) { return m->m_S[i].y; }));
            m->m_S.Append(s);
        }
        if (m->m_K.Count() == vc) {
            ON_SurfaceCurvature k;
            k.k1 = mix([&](int i) { return m->m_K[i].k1; });
            k.k2 = mix([&](int i) { return m->m_K[i].k2; });
            m->m_K.Append(k);
        }
        if (m->m_H.Count() == vc) m->m_H.Append(false);  // shown: m_hidden_count stays right
        m->InvalidateVertexBoundingBox();
        m->DestroyTopology();
        m->DestroyRuntimeCache();
        r = give(archive_of(*m), size);
    });
    return r;
}
// MeshTrim (#1744): the mesh with `count` vertices appended, each at its own place (3 f64)
// inside a triangle of three vertices (3 u32) that have the given shares in it (3 f64, 0 to
// 1, together 1): its normal, colour, texture coordinates, surface parameter and curvature
// are those of the three in these shares. Faces stay: the caller cuts them with
// nhd_mesh_set_faces_v1. A mesh with n-gons is refused.
uint8_t* nhd_mesh_add_inner_vertices_v1(const uint8_t* bytes, size_t n, const uint32_t* corners,
                                        const double* shares, const double* points, size_t count,
                                        size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        auto m = typed_from<ON_Mesh>(Bytes(bytes, bytes + n), "mesh");
        if (m->NgonCount() > 0) throw std::runtime_error("the mesh has n-gons");
        const int vc = m->VertexCount();
        const bool dv = m->m_dV.Count() == vc, nn = m->m_N.Count() == vc, cc = m->m_C.Count() == vc,
                   tt = m->m_T.Count() == vc, ss = m->m_S.Count() == vc, kk = m->m_K.Count() == vc,
                   hh = m->m_H.Count() == vc;
        std::vector<bool> tc;
        for (int k = 0; k < m->m_TC.Count(); ++k) tc.push_back(m->m_TC[k].m_T.Count() == vc);
        if (!dv) m->m_dV.Destroy();
        for (size_t i = 0; i < count; ++i) {
            int c[3];
            double w[3], sum = 0.0;
            for (int j = 0; j < 3; ++j) {
                if (corners[3 * i + j] >= static_cast<uint32_t>(vc))
                    throw std::runtime_error("a new vertex names a missing one");
                c[j] = static_cast<int>(corners[3 * i + j]);
                w[j] = shares[3 * i + j];
                if (!(w[j] >= 0.0 && w[j] <= 1.0)) throw std::runtime_error("a share is not between 0 and 1");
                sum += w[j];
            }
            if (!(std::fabs(sum - 1.0) <= 1e-9)) throw std::runtime_error("the shares do not add up to 1");
            const ON_3dPoint p(points[3 * i], points[3 * i + 1], points[3 * i + 2]);
            if (!p.IsValid()) throw std::runtime_error("a vertex cannot go there");
            auto mix = [&](auto get) { return w[0] * get(c[0]) + w[1] * get(c[1]) + w[2] * get(c[2]); };
            if (dv) m->m_dV.Append(p);
            m->m_V.Append(ON_3fPoint(p));
            if (nn) {
                ON_3dVector v(mix([&](int j) { return static_cast<double>(m->m_N[j].x); }),
                              mix([&](int j) { return static_cast<double>(m->m_N[j].y); }),
                              mix([&](int j) { return static_cast<double>(m->m_N[j].z); }));
                m->m_N.Append(v.Unitize() ? ON_3fVector(v) : ON_3fVector(m->m_N[c[0]]));
            }
            if (cc) {
                auto channel = [&](auto get) {
                    return static_cast<int>(std::lround(mix([&](int j) { return static_cast<double>(get(m->m_C[j])); })));
                };
                m->m_C.Append(ON_Color(channel([](const ON_Color& x) { return x.Red(); }),
                                       channel([](const ON_Color& x) { return x.Green(); }),
                                       channel([](const ON_Color& x) { return x.Blue(); }),
                                       channel([](const ON_Color& x) { return x.Alpha(); })));
            }
            if (tt)
                m->m_T.Append(ON_2fPoint(
                    static_cast<float>(mix([&](int j) { return static_cast<double>(m->m_T[j].x); })),
                    static_cast<float>(mix([&](int j) { return static_cast<double>(m->m_T[j].y); }))));
            for (int k = 0; k < m->m_TC.Count(); ++k) {
                if (!tc[k]) continue;
                ON_SimpleArray<ON_3fPoint>& t = m->m_TC[k].m_T;
                const ON_3dPoint q(mix([&](int j) { return static_cast<double>(t[j].x); }),
                                   mix([&](int j) { return static_cast<double>(t[j].y); }),
                                   mix([&](int j) { return static_cast<double>(t[j].z); }));
                t.Append(ON_3fPoint(q));
            }
            if (ss) {
                const ON_2dPoint q(mix([&](int j) { return m->m_S[j].x; }), mix([&](int j) { return m->m_S[j].y; }));
                m->m_S.Append(q);
            }
            if (kk) {
                ON_SurfaceCurvature k;
                k.k1 = mix([&](int j) { return m->m_K[j].k1; });
                k.k2 = mix([&](int j) { return m->m_K[j].k2; });
                m->m_K.Append(k);
            }
            if (hh) m->m_H.Append(false);  // shown: m_hidden_count stays right
        }
        m->InvalidateVertexBoundingBox();
        m->DestroyTopology();
        m->DestroyRuntimeCache();
        r = give(archive_of(*m), size);
    });
    return r;
}

// Unweld (#1681, #1682): the mesh with a copy of vertex sources[i] appended for each i, with
// its double-precision place, normal, colour, texture coordinates, surface parameter,
// curvature and hidden flag. Faces stay: the caller moves corners onto the copies with
// nhd_mesh_set_faces_v1. A mesh with n-gons is refused.
uint8_t* nhd_mesh_copy_vertices_v1(const uint8_t* bytes, size_t n, const uint32_t* sources, size_t count,
                                   size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        auto m = typed_from<ON_Mesh>(Bytes(bytes, bytes + n), "mesh");
        if (m->NgonCount() > 0) throw std::runtime_error("the mesh has n-gons");
        const int vc = m->VertexCount();
        for (size_t at = 0; at < count; ++at) {
            if (sources[at] >= static_cast<uint32_t>(vc)) throw std::runtime_error("no such vertex");
            const int i = static_cast<int>(sources[at]), now = m->VertexCount();
            if (m->m_dV.Count() == now) { const ON_3dPoint p = m->m_dV[i]; m->m_dV.Append(p); }
            else m->m_dV.Destroy();
            const ON_3fPoint v = m->m_V[i];
            m->m_V.Append(v);
            if (m->m_N.Count() == now) { const ON_3fVector x = m->m_N[i]; m->m_N.Append(x); }
            if (m->m_C.Count() == now) { const ON_Color x = m->m_C[i]; m->m_C.Append(x); }
            if (m->m_T.Count() == now) { const ON_2fPoint x = m->m_T[i]; m->m_T.Append(x); }
            for (int k = 0; k < m->m_TC.Count(); ++k) {
                ON_SimpleArray<ON_3fPoint>& tc = m->m_TC[k].m_T;
                if (tc.Count() == now) { const ON_3fPoint x = tc[i]; tc.Append(x); }
            }
            if (m->m_S.Count() == now) { const ON_2dPoint x = m->m_S[i]; m->m_S.Append(x); }
            if (m->m_K.Count() == now) { const ON_SurfaceCurvature x = m->m_K[i]; m->m_K.Append(x); }
            if (m->m_H.Count() == now) m->m_H.Append(false);
        }
        m->InvalidateVertexBoundingBox();
        m->DestroyTopology();
        m->DestroyRuntimeCache();
        r = give(archive_of(*m), size);
    });
    return r;
}

// A curve or points as "NHC1" for geometry_core wire_from_nhc_v1: u8 kind 1 = one curve
// (its exact NURBS form, NHF curve layout, then f64 t0, t1), kind 2 = points (u32 count,
// xyz each). A curve with no exact NURBS form is refused by name.
uint8_t* nhd_curve_nhc(const uint8_t* bytes, size_t n, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        auto g = typed_from<ON_Geometry>(Bytes(bytes, bytes + n), "geometry");
        Out o;
        o.bytes("NHC1", 4);
        if (const ON_Curve* c = ON_Curve::Cast(g.get())) {
            ON_NurbsCurve nc;
            // 1: same parameterisation, 2: same point locus -- both exact
            if (c->GetNurbForm(nc) < 1) throw std::runtime_error("not implemented yet: a curve without an exact NURBS form");
            nc.ChangeDimension(3);
            o.u8(1);
            nhf_curve(o, nc, 3);
            o.f64(nc.Domain()[0]); o.f64(nc.Domain()[1]);
        } else if (const ON_Point* p = ON_Point::Cast(g.get())) {
            o.u8(2); o.u32(1); o.f64(p->point.x); o.f64(p->point.y); o.f64(p->point.z);
        } else if (const ON_PointCloud* pc = ON_PointCloud::Cast(g.get())) {
            if (pc->PointCount() == 0) throw std::runtime_error("an empty point cloud");
            o.u8(2); o.u32(static_cast<uint32_t>(pc->PointCount()));
            for (int i = 0; i < pc->PointCount(); ++i) { const ON_3dPoint q = pc->m_P[i]; o.f64(q.x); o.f64(q.y); o.f64(q.z); }
        } else throw std::runtime_error("not a curve or points");
        r = give(o.b, size);
    });
    return r;
}

uint8_t* nhd_brep_nhf(const uint8_t* bytes, size_t n, int topo, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        auto g = typed_from<ON_Geometry>(Bytes(bytes, bytes + n), "geometry");
        std::unique_ptr<ON_Brep> owned;
        const ON_Brep* b = ON_Brep::Cast(g.get());
        if (!b) if (const ON_Extrusion* e = ON_Extrusion::Cast(g.get())) { owned.reset(e->BrepForm()); b = owned.get(); }
        // an untrimmed surface: its brep form is one face on the same surface (exact)
        if (!b) if (const ON_Surface* s = ON_Surface::Cast(g.get())) { owned.reset(s->BrepForm()); b = owned.get(); }
        if (!b) throw std::runtime_error("not a brep");
        r = give(brep_nhf(*b, topo != 0), size);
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
static int save_model(const void* model, const uint8_t* plan, size_t n, const char* path,
                      const std::function<void(const ON_Write3dmBufferArchive&)>& done, char** error) {
    return guard(error, [&] {
        const Model& open = *static_cast<const Model*>(model);
        // Removed source components, kept alive while `fresh` borrows their objects (declared
        // first so they outlive it).
        std::map<std::string, ON_ModelComponentReference> held;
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
        fresh.m_settings.m_ModelUnitsAndTolerances.m_angle_tolerance = in.f64();
        fresh.m_settings.m_ModelUnitsAndTolerances.m_relative_tolerance = in.f64();
        const uint32_t nl = in.u32();
        UuidSet planned_layers;
        std::vector<std::pair<ON_UUID, ON_UUID>> new_parents;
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
            if (l.ParentLayerId() != ON_nil_uuid) new_parents.emplace_back(id, l.ParentLayerId());
            if (fresh.AddModelComponent(l, false).IsEmpty()) throw std::runtime_error("openNURBS refused a new layer");
        }
        // a new sublayer planned ahead of its parent lost the parent on adding (#1554)
        set_layer_parents(fresh, new_parents);
        // layers of the opened file the plan no longer holds were deleted (the host refuses a
        // layer that still has objects or children, so nothing is orphaned here)
        std::vector<ON_UUID> deleted_layers;
        ONX_ModelComponentIterator li(fresh, ON_ModelComponent::Type::Layer);
        for (const ON_ModelComponent* c = li.FirstComponent(); c; c = li.NextComponent())
            if (!planned_layers.count(c->Id())) deleted_layers.push_back(c->Id());
        for (const ON_UUID& id : deleted_layers)
            if (fresh.RemoveModelComponent(ON_ModelComponent::Type::Layer, id).IsEmpty())
                throw std::runtime_error("openNURBS refused to delete a layer");
        // groups: [id, flag 0 keep / 1 rename / 2 new, name]; groups absent were deleted
        const uint32_t ngroups = in.u32();
        UuidSet planned_groups;
        for (uint32_t i = 0; i < ngroups; ++i) {
            const ON_UUID id = in.id();
            planned_groups.insert(id);
            const uint8_t flag = in.u8();
            if (flag == 0) {
                if (fresh.ComponentFromId(ON_ModelComponent::Type::Group, id).IsEmpty())
                    throw std::runtime_error("a kept group is not in the opened file");
                continue;
            }
            const ON_wString name = in.str();
            if (flag == 1) {
                ON_ModelComponentReference ref = fresh.ComponentFromId(ON_ModelComponent::Type::Group, id);
                ON_Group* g = const_cast<ON_Group*>(ON_Group::Cast(ref.ModelComponent()));
                if (!g) throw std::runtime_error("a renamed group is not in the opened file");
                g->SetName(name);
                continue;
            }
            ON_Group g;
            g.SetId(id);
            g.SetName(name);
            if (fresh.AddModelComponent(g, false).IsEmpty()) throw std::runtime_error("openNURBS refused a new group");
        }
        std::vector<ON_UUID> deleted_groups;
        ONX_ModelComponentIterator gri(fresh, ON_ModelComponent::Type::Group);
        for (const ON_ModelComponent* c = gri.FirstComponent(); c; c = gri.NextComponent())
            if (!planned_groups.count(c->Id())) deleted_groups.push_back(c->Id());
        for (const ON_UUID& id : deleted_groups)
            if (fresh.RemoveModelComponent(ON_ModelComponent::Type::Group, id).IsEmpty())
                throw std::runtime_error("openNURBS refused to delete a group");
        // render materials: [id, flag 0 keep / 1 edit / 2 new, name, diffuse colour,
        // transparency]
        const uint32_t nmat = in.u32();
        UuidSet planned_materials;
        for (uint32_t i = 0; i < nmat; ++i) {
            const ON_UUID id = in.id();
            planned_materials.insert(id);
            const uint8_t flag = in.u8();
            if (flag == 0) {
                if (fresh.ComponentFromId(ON_ModelComponent::Type::RenderMaterial, id).IsEmpty())
                    throw std::runtime_error("a kept material is not in the opened file");
                continue;
            }
            const ON_wString name = in.str();
            const ON_Color color = in.color();
            const double transparency = in.f64();
            if (!(transparency >= 0.0 && transparency <= 1.0))
                throw std::runtime_error("material transparency outside 0..1");
            const ON_wString texture = in.str();
            auto set_texture = [&](ON_Material& mt) {
                const int ti = mt.FindTexture(nullptr, ON_Texture::TYPE::bitmap_texture);
                if (ti >= 0) mt.m_textures.Remove(ti);
                if (!texture.IsEmpty() && mt.AddTexture(texture, ON_Texture::TYPE::bitmap_texture) < 0)
                    throw std::runtime_error("openNURBS refused a material texture");
            };
            if (flag == 1) {
                ON_ModelComponentReference ref = fresh.ComponentFromId(ON_ModelComponent::Type::RenderMaterial, id);
                ON_Material* mat = const_cast<ON_Material*>(ON_Material::Cast(ref.ModelComponent()));
                if (!mat) throw std::runtime_error("an edited material is not in the opened file");
                mat->SetName(name);
                mat->SetDiffuse(color);
                mat->SetTransparency(transparency);
                set_texture(*mat);
                continue;
            }
            ON_Material mat;
            mat.SetId(id); mat.SetName(name); mat.SetDiffuse(color);
            mat.SetTransparency(transparency);
            set_texture(mat);
            if (fresh.AddModelComponent(mat, false).IsEmpty()) throw std::runtime_error("openNURBS refused a new material");
        }
        // embedded files: the whole table [name, bytes] replaces the file's
        {
            std::vector<ON_UUID> old;
            ONX_ModelComponentIterator ei(fresh, ON_ModelComponent::Type::EmbeddedFile);
            for (const ON_ModelComponent* c = ei.FirstComponent(); c; c = ei.NextComponent()) old.push_back(c->Id());
            for (const ON_UUID& id : old)
                if (fresh.RemoveModelComponent(ON_ModelComponent::Type::EmbeddedFile, id).IsEmpty())
                    throw std::runtime_error("openNURBS refused to replace an embedded file");
            const uint32_t nef = in.u32();
            for (uint32_t i = 0; i < nef; ++i) {
                const ON_wString name = in.str();
                const Bytes data = in.blob();
                ON_Buffer buf;
                if (!data.empty() && buf.Write(data.size(), data.data()) != data.size())
                    throw std::runtime_error("an embedded file could not be written");
                buf.SeekFromStart(0);
                ON_EmbeddedFile ef;
                if (!ef.LoadFromBuffer(buf)) throw std::runtime_error("openNURBS refused an embedded file");
                ef.SetFilename(name);
                // A new component: openNURBS assigns its id and index.
                if (fresh.AddModelComponent(ef, true).IsEmpty())
                    throw std::runtime_error("openNURBS refused an embedded file");
            }
        }
        // materials absent from the plan were deleted (the host reassigns or refuses users)
        std::vector<ON_UUID> deleted_materials;
        ONX_ModelComponentIterator mti(fresh, ON_ModelComponent::Type::RenderMaterial);
        for (const ON_ModelComponent* c = mti.FirstComponent(); c; c = mti.NextComponent())
            if (!planned_materials.count(c->Id())) deleted_materials.push_back(c->Id());
        for (const ON_UUID& id : deleted_materials)
            if (fresh.RemoveModelComponent(ON_ModelComponent::Type::RenderMaterial, id).IsEmpty())
                throw std::runtime_error("openNURBS refused to delete a material");
        // layer materials: flag 0 keep / 1 [layer id, material id (nil: default)]
        if (in.u8() != 0) {
            const uint32_t nlm = in.u32();
            for (uint32_t i = 0; i < nlm; ++i) {
                ON_ModelComponentReference ref = fresh.LayerFromId(in.id());
                const ON_UUID mid = in.id();
                ON_Layer* l = const_cast<ON_Layer*>(ON_Layer::Cast(ref.ModelComponent()));
                if (!l) throw std::runtime_error("a layer material names a layer the document does not hold");
                int index = -1;
                if (mid != ON_nil_uuid) {
                    const ON_ModelComponent* m = fresh.ComponentFromId(ON_ModelComponent::Type::RenderMaterial, mid).ModelComponent();
                    if (!m) throw std::runtime_error("a layer names a material the document does not hold");
                    index = m->Index();
                }
                l->SetRenderMaterialIndex(index);
            }
        }
        // linetypes: [id, flag 0 keep / 1 rename / 2 new, name, (new) segments]
        const uint32_t nlt = in.u32();
        UuidSet planned_linetypes;
        for (uint32_t i = 0; i < nlt; ++i) {
            const ON_UUID id = in.id();
            planned_linetypes.insert(id);
            const uint8_t flag = in.u8();
            if (flag == 0) {
                if (fresh.ComponentFromId(ON_ModelComponent::Type::LinePattern, id).IsEmpty())
                    throw std::runtime_error("a kept linetype is not in the opened file");
                continue;
            }
            const ON_wString name = in.str();
            if (flag == 1) {
                ON_ModelComponentReference ref = fresh.ComponentFromId(ON_ModelComponent::Type::LinePattern, id);
                ON_Linetype* lt = const_cast<ON_Linetype*>(ON_Linetype::Cast(ref.ModelComponent()));
                if (!lt) throw std::runtime_error("a renamed linetype is not in the opened file");
                lt->SetName(name);
                continue;
            }
            ON_Linetype lt;
            lt.SetId(id); lt.SetName(name);
            const uint32_t nseg = in.u32();
            for (uint32_t k = 0; k < nseg; ++k) {
                const double length = in.f64();
                const uint8_t type = in.u8();
                lt.AppendSegment(ON_LinetypeSegment(length, type == 1 ? ON_LinetypeSegment::eSegType::stLine
                                                                      : ON_LinetypeSegment::eSegType::stSpace));
            }
            if (!lt.IsValid()) throw std::runtime_error("a new linetype is not valid");
            if (fresh.AddModelComponent(lt, false).IsEmpty()) throw std::runtime_error("openNURBS refused a new linetype");
        }
        {   // linetypes absent from the plan were purged (the host checks nothing uses them)
            std::vector<ON_UUID> gone;
            ONX_ModelComponentIterator it(fresh, ON_ModelComponent::Type::LinePattern);
            for (const ON_ModelComponent* c = it.FirstComponent(); c; c = it.NextComponent())
                if (!planned_linetypes.count(c->Id())) gone.push_back(c->Id());
            for (const ON_UUID& id : gone)
                if (fresh.RemoveModelComponent(ON_ModelComponent::Type::LinePattern, id).IsEmpty())
                    throw std::runtime_error("openNURBS refused to delete a linetype");
        }
        // layer linetypes: flag 0 keep / 1 [layer id, linetype id (nil: continuous)]
        if (in.u8() != 0) {
            const uint32_t n2 = in.u32();
            for (uint32_t i = 0; i < n2; ++i) {
                ON_ModelComponentReference ref = fresh.LayerFromId(in.id());
                const int index = index_of(fresh, ON_ModelComponent::Type::LinePattern, in.id(),
                                           "a layer names a linetype the document does not hold");
                ON_Layer* l = const_cast<ON_Layer*>(ON_Layer::Cast(ref.ModelComponent()));
                if (!l) throw std::runtime_error("a layer linetype names a layer the document does not hold");
                l->SetLinetypeIndex(index);
            }
        }
        // dimension styles: [id, flag 0 keep / 1 edit / 2 new or replaced, (2) name, archive,
        // text height, arrow size]; current id
        // after them the hatch patterns and styles purged from the opened file
        const uint32_t nds = in.u32();
        for (uint32_t i = 0; i < nds; ++i) {
            const ON_UUID id = in.id();
            const uint8_t flag = in.u8();
            if (flag == 0) continue;
            if (flag == 2) {
                const ON_wString name = in.str();
                auto style = typed_from<ON_DimStyle>(in.blob(), "dimension style");
                style->ClearIndex(); style->SetId(id); style->SetName(name);
                style->SetTextHeight(in.f64()); style->SetArrowSize(in.f64());
                if (!fresh.ComponentFromId(ON_ModelComponent::Type::DimStyle, id).IsEmpty()
                    && fresh.RemoveModelComponent(ON_ModelComponent::Type::DimStyle, id).IsEmpty())
                    throw std::runtime_error("openNURBS refused to replace a dimension style");
                const ON_ModelComponent* c = fresh.AddModelComponent(*style, false).ModelComponent();
                if (!c || c->Id() != id || c->Name() != name) throw std::runtime_error("openNURBS refused a new dimension style");
                continue;
            }
            const double text_height = in.f64(), arrow_size = in.f64();
            ON_ModelComponentReference ref = fresh.ComponentFromId(ON_ModelComponent::Type::DimStyle, id);
            ON_DimStyle* ds = const_cast<ON_DimStyle*>(ON_DimStyle::Cast(ref.ModelComponent()));
            if (!ds) throw std::runtime_error("an edited dimension style is not in the opened file");
            ds->SetTextHeight(text_height);
            ds->SetArrowSize(arrow_size);
        }
        if (in.u8() != 0) {
            const ON_UUID current = in.id();
            const ON_ModelComponent* c = fresh.ComponentFromId(ON_ModelComponent::Type::DimStyle, current).ModelComponent();
            if (!c) throw std::runtime_error("the current dimension style is not in the document");
            fresh.m_settings.SetCurrentDimensionStyleId(current);
        }
        // Styles and patterns purged from the opened file: [id, name]. By name when the id is
        // not there: openNURBS makes up a style, with a new id at every read, for a file that
        // has none.
        auto purged = [&](ON_ModelComponent::Type type) {
            std::vector<ON_UUID> ids;
            for (uint32_t i = 0, count = in.u32(); i < count; ++i) {
                const ON_UUID id = in.id();
                const ON_wString name = in.str();
                ON_UUID found = ON_nil_uuid;
                ONX_ModelComponentIterator it(fresh, type);
                for (const ON_ModelComponent* c = it.FirstComponent(); c; c = it.NextComponent())
                    if (c->Id() == id || (found == ON_nil_uuid && c->Name() == name)) found = c->Id();
                if (found == ON_nil_uuid) throw std::runtime_error("a purged entry is not in the opened file");
                ids.push_back(found);
            }
            return ids;
        };
        auto drop = [&](ON_ModelComponent::Type type, const std::vector<ON_UUID>& gone, const char* refused) {
            for (const ON_UUID& id : gone)
                if (fresh.RemoveModelComponent(type, id).IsEmpty()) throw std::runtime_error(refused);
        };
        drop(ON_ModelComponent::Type::DimStyle, purged(ON_ModelComponent::Type::DimStyle), "openNURBS refused to delete a dimension style");
        const std::vector<ON_UUID> gone_patterns = purged(ON_ModelComponent::Type::HatchPattern);
        // MEASURED: openNURBS writes a section style's hatch pattern as the bare index of this
        // model (ON_SectionStyle::Write), not as the pattern's place in the new file as a
        // hatch's is. So a style behind a removed pattern gets the new place itself.
        std::map<int, int> moved_patterns;
        {
            int place = 0;
            ONX_ModelComponentIterator it(fresh, ON_ModelComponent::Type::HatchPattern);
            for (const ON_ModelComponent* c = it.FirstComponent(); c; c = it.NextComponent())
                if (std::find(gone_patterns.begin(), gone_patterns.end(), c->Id()) == gone_patterns.end()) moved_patterns[c->Index()] = place++;
        }
        drop(ON_ModelComponent::Type::HatchPattern, gone_patterns, "openNURBS refused to delete a hatch pattern");
        auto follow_pattern = [&](auto& holder) {  // a layer or an object's attributes
            const ON_SectionStyle* own = holder.CustomSectionStyle();
            if (!own) return;
            const auto at = moved_patterns.find(own->HatchIndex());
            if (at == moved_patterns.end() || at->second == at->first) return;
            ON_SectionStyle style(*own);
            style.SetHatchIndex(at->second);
            holder.SetCustomSectionStyle(style);
        };
        {
            ONX_ModelComponentIterator it(fresh, ON_ModelComponent::Type::Layer);
            for (const ON_ModelComponent* c = it.FirstComponent(); c; c = it.NextComponent())
                follow_pattern(*const_cast<ON_Layer*>(ON_Layer::Cast(c)));
        }
        if (in.u8() == 1) {  // current layer
            const ON_UUID current = in.id();
            if (fresh.ComponentFromId(ON_ModelComponent::Type::Layer, current).IsEmpty())
                throw std::runtime_error("the current layer is not in the document");
            fresh.m_settings.SetCurrentLayerId(current);
        }
        // block definitions: [id, flag 0 keep / 2 new, name, member ids]; absent: purged
        const uint32_t nb = in.u32();
        UuidSet planned_blocks;
        for (uint32_t i = 0; i < nb; ++i) {
            const ON_UUID id = in.id();
            planned_blocks.insert(id);
            if (in.u8() == 0) {
                if (fresh.ComponentFromId(ON_ModelComponent::Type::InstanceDefinition, id).IsEmpty())
                    throw std::runtime_error("a kept block definition is not in the opened file");
                continue;
            }
            ON_InstanceDefinition d;
            d.SetId(id);
            d.SetName(in.str());
            ON_SimpleArray<ON_UUID> members;
            const uint32_t nm = in.u32();
            for (uint32_t k = 0; k < nm; ++k) members.Append(in.id());
            d.SetInstanceGeometryIdList(members);
            if (fresh.AddModelComponent(d, false).IsEmpty()) throw std::runtime_error("openNURBS refused a new block definition");
        }
        {
            std::vector<ON_UUID> gone;
            ONX_ModelComponentIterator it(fresh, ON_ModelComponent::Type::InstanceDefinition);
            for (const ON_ModelComponent* c = it.FirstComponent(); c; c = it.NextComponent())
                if (!planned_blocks.count(c->Id())) gone.push_back(c->Id());
            for (const ON_UUID& id : gone)
                if (fresh.RemoveModelComponent(ON_ModelComponent::Type::InstanceDefinition, id).IsEmpty())
                    throw std::runtime_error("openNURBS refused to delete a block definition");
        }
        struct Add { ON_UUID id; std::unique_ptr<ON_Geometry> geom; std::unique_ptr<ON_3dmObjectAttributes> attrs; bool kept = false; };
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
            if (attr_kind == 0 && geom_kind == 0) { kept.insert(id); adds.push_back(Add{id, nullptr, nullptr, true}); continue; }
            const auto* c = geometry_component(fresh, id);
            Add a{id, nullptr, nullptr, false};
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
        // document user text: flag 0 keep / 1 replace with [key, value]...
        if (in.u8() != 0) {
            ON_ClassArray<ON_UserString> old;
            fresh.GetDocumentUserStrings(old);
            for (int i = 0; i < old.Count(); ++i) fresh.SetDocumentUserString(old[i].m_key, nullptr);
            const uint32_t ns = in.u32();
            for (uint32_t i = 0; i < ns; ++i) {
                const ON_wString k = in.str(), v = in.str();
                if (!fresh.SetDocumentUserString(k, v)) throw std::runtime_error("document user text refused");
            }
        }
        // named construction planes: flag 0 keep / 1 replace with the list
        if (in.u8() != 0) {
            const uint32_t nc = in.u32();
            ON_ClassArray<ON_3dmConstructionPlane> planes;
            for (uint32_t i = 0; i < nc; ++i) take_cplane(in, planes.AppendNew());
            fresh.m_settings.m_named_cplanes = planes;
        }
        // named views: flag 0 keep / 1 replace with [source index or -1, fields]; an edited
        // view starts from its source (display mode, page settings ... kept)
        if (in.u8() != 0) {
            const uint32_t nv = in.u32();
            const ON_ClassArray<ON_3dmView> source = fresh.m_settings.m_named_views;
            ON_ClassArray<ON_3dmView> views;
            for (uint32_t i = 0; i < nv; ++i) {
                const int32_t from = in.i32();
                ON_3dmView& v = views.AppendNew();
                if (from >= 0) {
                    if (from >= source.Count()) throw std::runtime_error("a named view's source is not in the opened file");
                    v = source[from];
                }
                take_view(in, v);
            }
            fresh.m_settings.m_named_views = views;
        }
        // Live viewport table; named views remain independent. Preserve page/display
        // settings of existing panes while updating their camera and standard mode id.
        const uint32_t nvp = in.u32();
        const ON_ClassArray<ON_3dmView> table = fresh.m_settings.m_views;
        ON_ClassArray<ON_3dmView> panes;
        int next = 0;
        for (uint32_t i = 0; i < nvp; ++i) {
            ON_3dmView& v = panes.AppendNew();
            while (next < table.Count() && table[next].m_view_type == ON::page_view_type) ++next;
            if (next < table.Count()) v = table[next++];
            take_view(in, v);
            v.m_display_mode_id = in.id();
        }
        // layout pages: flag 0 keep / 1 replace with [source index or -1, id, name, width, height in mm]
        if (in.u8() == 0) {
            for (int i = 0; i < table.Count(); ++i)
                if (table[i].m_view_type == ON::page_view_type) panes.Append(table[i]);
        } else {
            const double mm = ON::UnitScale(ON::LengthUnitSystem::Millimeters,
                                            fresh.m_settings.m_PageUnitsAndTolerances.m_unit_system.UnitSystem());
            const uint32_t np = in.u32();
            for (uint32_t i = 0; i < np; ++i) {
                const int32_t from = in.i32();
                const ON_UUID id = in.id();
                const ON_wString name = in.str();
                const double width = in.f64(), height = in.f64();
                if (!(width > 0.0) || !(height > 0.0)) throw std::runtime_error("a layout page needs a size");
                ON_3dmView& v = panes.AppendNew();
                if (from >= table.Count()) throw std::runtime_error("a layout page's source is not in the opened file");
                if (from >= 0) v = table[from];
                if (from < 0) show_page(v, id, width * mm, height * mm);
                else if (v.m_vp.ViewportId() != id) v.m_vp.ChangeViewportId(id);
                v.m_name = name;
                v.m_page_settings.m_width_mm = width; v.m_page_settings.m_height_mm = height;
                v.m_page_settings.m_page_number = static_cast<int>(i);
            }
        }
        fresh.m_settings.m_views = panes;
        // annotation settings: hatch scaling enabled, model space hatch scale
        {
            const bool hatch_on = in.u8() != 0;
            const double hatch_scale = in.f64();
            if (!(hatch_scale > 0.0) || !ON_IsValid(hatch_scale)) throw std::runtime_error("the hatch scale must be above zero");
            fresh.m_settings.m_AnnotationSettings.EnableHatchScaling(hatch_on);
            fresh.m_settings.m_AnnotationSettings.SetWorldViewHatchScale(hatch_scale);
        }
        if (in.at != n) throw std::runtime_error("host plan has trailing bytes");

        // Every object is re-added in the plan's (the document's) order: an edited object
        // keeps its place. Kept objects are the very source objects (not copies), borrowed.
        auto key = [](const ON_UUID& id) { return std::string(reinterpret_cast<const char*>(&id), 16); };
        for (const ON_ModelComponent::Type table : {ON_ModelComponent::Type::ModelGeometry, ON_ModelComponent::Type::RenderLight}) {
            std::vector<ON_UUID> all;
            ONX_ModelComponentIterator gi(fresh, table);
            for (const ON_ModelComponent* c = gi.FirstComponent(); c; c = gi.NextComponent()) all.push_back(c->Id());
            for (const auto& id : all) {
                ON_ModelComponentReference ref = fresh.RemoveModelComponent(table, id);
                if (kept.count(id)) held.emplace(key(id), ref);
            }
        }
        for (auto& a : adds) {
            ON_ModelComponentReference ref;
            if (a.kept) {
                const auto it = held.find(key(a.id));
                const auto* g = it == held.end() ? nullptr : ON_ModelGeometryComponent::Cast(it->second.ModelComponent());
                if (!g) throw std::runtime_error("a kept object is not in the opened file");
                follow_pattern(*const_cast<ON_3dmObjectAttributes*>(g->Attributes(nullptr)));
                ref = fresh.AddModelGeometryComponentForExperts(
                    false, const_cast<ON_Geometry*>(g->Geometry(nullptr)),
                    false, const_cast<ON_3dmObjectAttributes*>(g->Attributes(nullptr)), false);
            } else {
                follow_pattern(*a.attrs);
                ref = fresh.AddManagedModelGeometryComponent(a.geom.get(), a.attrs.get(), false);
                if (!ref.IsEmpty()) { a.geom.release(); a.attrs.release(); }
            }
            if (ref.IsEmpty()) throw std::runtime_error("openNURBS refused an object (duplicate id?)");
        }
        // Written to memory first: openNURBS writes a few bytes at a time and goes back to
        // every chunk to fill in its length, which on a file was most of the time of a save
        // (#1263).
        ON_Write3dmBufferArchive archive(open.source.size(), 0, 0, ON::Version());
        archive.SetArchiveFullPath(ON_wString(path));
        ON_wString text; ON_TextLog log(text);
        if (!fresh.Write(archive, 8, &log)) throw std::runtime_error("native write failed: " + log_string(text));
        done(archive);
    });
}

// Test hook: as on a full disk, no more than this many bytes of a save get into its file.
static thread_local size_t write_limit = SIZE_MAX;
void nhd_testing_write_limit(size_t bytes) { write_limit = bytes; }

// The model as the file `path`, written to `file` (the same, or a temporary one beside it).
int nhd_save(const void* model, const uint8_t* plan, size_t n, const char* path, const char* file,
             char** error) {
    return save_model(model, plan, n, path, [&](const ON_Write3dmBufferArchive& archive) {
        FILE* fp = ON::OpenFile(ON_wString(file), L"wb");
        if (!fp) throw std::runtime_error("native write failed: the file cannot be opened for writing");
        const size_t size = archive.SizeOfArchive();
        const bool whole = fwrite(archive.Buffer(), 1, std::min(size, write_limit), fp) == size && fflush(fp) == 0;
        if (ON::CloseFile(fp) != 0 || !whole)
            throw std::runtime_error("native write failed: the file could not be written completely");
    }, error);
}

// Test hook: the bytes nhd_save would write to `path`, without writing them.
uint8_t* nhd_testing_save_bytes(const void* model, const uint8_t* plan, size_t n, const char* path,
                                size_t* size, char** error) {
    uint8_t* r = nullptr;
    save_model(model, plan, n, path, [&](const ON_Write3dmBufferArchive& archive) {
        const auto* d = static_cast<const uint8_t*>(archive.Buffer());
        r = give(Bytes(d, d + archive.SizeOfArchive()), size);
    }, error);
    return r;
}

// Comparison records of a file: NHR1 | settings | per table: type, count, [key, bytes].
// Keys are component ids; history records (fresh id on every read, MEASURED by the native
// save work), id-less dimension styles and embedded files (fresh id on every read, MEASURED
// on a real-model corpus) are keyed by their order and compared without their id. Properties (revision
// history, application) are re-save noise and are not compared.
uint8_t* nhd_records(const char* path, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        ONX_Model m;
        ON_wString text; ON_TextLog log(text);
        if (!m.Read(ON_wString(path), &log)) throw std::runtime_error("openNURBS cannot read the file: " + log_string(text));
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

// Test fixture for ImportAnnotationStyles, a file in inches or millimetres: "Mech" (id AC 1,
// unlike the structures fixture's), "Shop" (id AC 2, that fixture's "Arch"), "Default" and "Blocks"
// (its arrow is a block).
int nhd_testing_write_styles_fixture(const char* path, int inches, char** error) {
    return guard(error, [&] {
        ONX_Model model;
        const auto unit = inches ? ON::LengthUnitSystem::Inches : ON::LengthUnitSystem::Millimeters;
        model.m_settings.m_ModelUnitsAndTolerances.m_unit_system.SetUnitSystem(unit);
        model.AddDefaultLayer(L"Default", ON_Color::Black);
        const auto style = [&](uint8_t tag, const wchar_t* name, double height, auto&& more) {
            ON_DimStyle s(ON_DimStyle::Default);
            ON_UUID id = ON_nil_uuid; id.Data4[6] = 0xAC; id.Data4[7] = tag;
            s.SetId(id); s.SetName(name); s.SetUnitSystem(unit);
            s.SetTextHeight(height); s.SetArrowSize(height / 2);
            s.SetSuffix(L" pcs"); s.SetLengthResolution(5); s.SetExtOffset(0.75);
            s.SetArrowType1And2(ON_Arrowhead::arrow_type::Dot);
            more(s);
            if (model.AddModelComponent(s, false).IsEmpty()) throw std::runtime_error("style");
        };
        const auto plain = [](ON_DimStyle&) {};
        style(1, L"Mech", 8.0, plain);
        style(2, L"Shop", 6.0, plain);
        style(3, L"Default", 4.0, plain);
        style(4, L"Blocks", 4.0, [](ON_DimStyle& s) {
            ON_UUID b = ON_nil_uuid; b.Data4[7] = 9;
            s.SetArrowType1(ON_Arrowhead::arrow_type::UserBlock); s.SetArrowBlockId1(b);
        });
        ON_TextLog log;
        if (!model.Write(ON_wString(path), archive_3dm_version, &log)) throw std::runtime_error("write");
    });
}

// Test support: style `name` of a .3dm file in words, settings host_document does not model included.
uint8_t* nhd_testing_dim_style(const char* path, const char* name, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        ONX_Model m;
        if (!m.Read(ON_wString(path), nullptr)) throw std::runtime_error("read");
        const auto* s = ON_DimStyle::Cast(m.ComponentFromName(ON_ModelComponent::Type::DimStyle, ON_nil_uuid, ON_wString(name)).ModelComponent());
        if (!s) throw std::runtime_error("no such dimension style");
        ON_wString t;
        t.Format(L"height %.6g arrow %.6g offset %.6g digits %d suffix '%ls' arrowhead %d unit %u",
                 s->TextHeight(), s->ArrowSize(), s->ExtOffset(), s->LengthResolution(),
                 static_cast<const wchar_t*>(s->Suffix()), static_cast<int>(s->ArrowType1()),
                 static_cast<unsigned>(s->UnitSystem()));
        const ON_String u(t);
        const auto* p = reinterpret_cast<const uint8_t*>(static_cast<const char*>(u));
        r = give(Bytes(p, p + u.Length()), size);
    });
    return r;
}

// Test fixture: a model viewport "Top" after two layout pages, stored out of their order. "Sheet A"
// (page 0, 420 x 297 mm) has a line on it; "Sheet B" (page 1, 297 x 210 mm, printer "Plotter") has not.
int nhd_testing_write_layout_fixture(const char* path, char** error) {
    return guard(error, [&] {
        ONX_Model model;
        model.m_settings.m_ModelUnitsAndTolerances.m_unit_system.SetUnitSystem(ON::LengthUnitSystem::Millimeters);
        model.m_settings.m_PageUnitsAndTolerances.m_unit_system.SetUnitSystem(ON::LengthUnitSystem::Millimeters);
        model.AddDefaultLayer(L"Default", ON_Color::Black);
        const auto id = [](uint8_t tag) { ON_UUID u = ON_nil_uuid; u.Data4[6] = 0xAE; u.Data4[7] = tag; return u; };
        const auto page = [&](uint8_t tag, const wchar_t* name, int number, double w, double h) {
            ON_3dmView v; show_page(v, id(tag), w, h); v.m_name = name;
            v.m_page_settings.m_width_mm = w; v.m_page_settings.m_height_mm = h; v.m_page_settings.m_page_number = number;
            v.m_page_settings.m_printer_name = L"Plotter";
            model.m_settings.m_views.Append(v);
        };
        page(2, L"Sheet B", 1, 297.0, 210.0);
        page(1, L"Sheet A", 0, 420.0, 297.0);
        ON_3dmView top; show_page(top, id(3), 100.0, 100.0); top.m_view_type = ON::model_view_type; top.m_name = L"Top";
        model.m_settings.m_views.Append(top);
        ON_3dmObjectAttributes* a = new ON_3dmObjectAttributes();
        a->m_uuid = id(9); a->m_space = ON::page_space; a->m_viewport_id = id(1);
        model.AddManagedModelGeometryComponent(new ON_LineCurve(ON_3dPoint(0, 0, 0), ON_3dPoint(9, 0, 0)), a, false);
        ON_TextLog log;
        if (!model.Write(ON_wString(path), archive_3dm_version, &log)) throw std::runtime_error("write");
    });
}

// Test support: the viewport table of a .3dm file in words, one view a line.
uint8_t* nhd_testing_view_table(const char* path, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        ONX_Model m;
        if (!m.Read(ON_wString(path), nullptr)) throw std::runtime_error("read");
        ON_wString t;
        for (int i = 0; i < m.m_settings.m_views.Count(); ++i) {
            const ON_3dmView& v = m.m_settings.m_views[i];
            if (v.m_view_type != ON::page_view_type) { t += L"model "; t += v.m_name; t += L"\n"; continue; }
            double l, rt, b, tp; v.m_vp.GetFrustum(&l, &rt, &b, &tp);
            ON_wString line;
            line.Format(L"page %d '%ls' %.6g x %.6g mm shown %.6g x %.6g printer '%ls'\n", v.m_page_settings.m_page_number,
                        static_cast<const wchar_t*>(v.m_name), v.m_page_settings.m_width_mm, v.m_page_settings.m_height_mm,
                        rt - l, tp - b, static_cast<const wchar_t*>(v.m_page_settings.m_printer_name));
            t += line;
        }
        const ON_String u(t);
        const auto* p = reinterpret_cast<const uint8_t*>(static_cast<const char*>(u));
        r = give(Bytes(p, p + u.Length()), size);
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
        model.m_settings.SetCurrentLayerId(ON_Layer::Cast(model.LayerFromIndex(base).ModelComponent())->Id());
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
        ON_Mesh* mesh = new ON_Mesh(2, 4, false, false);   // a quad and a triangle
        const double mv[4][3] = {{0, 0, 20}, {4, 0, 20}, {4, 4, 20}, {0, 4, 20}};
        for (int i = 0; i < 4; ++i) mesh->SetVertex(i, ON_3dPoint(mv[i][0], mv[i][1], mv[i][2]));
        mesh->SetQuad(0, 0, 1, 2, 3);
        mesh->SetTriangle(1, 0, 2, 3);
        add(mesh, 6, base, L"mesh");
        ON_PointCloud* cloud = new ON_PointCloud();
        cloud->AppendPoint(ON_3dPoint(1, 2, 3));
        cloud->AppendPoint(ON_3dPoint(4, 5, 6));
        add(cloud, 7, base, L"cloud");
        ON_Extrusion* ext = ON_Extrusion::Cylinder(ON_Cylinder(ON_Circle(ON_Plane(ON_3dPoint(60, 0, 0), ON_3dVector::ZAxis), 2.0), 3.0), true, true);
        add(ext, 8, base, L"extrusion");
        add(new ON_Point(ON_3dPoint(-1, -2, -3)), 9, base, L"point");
        ON_wString text; ON_TextLog log(text);
        if (!model.Write(path, 8, &log)) throw std::runtime_error("fixture write failed: " + log_string(text));
    });
}

// ---- today's document-fragment clipboard (narwhal3d/document_clipboard.py) -----------
// Its records are rhino3dm CommonObject.Encode archives: a standalone WriteObject buffer
// plus the archive's 3dm and openNURBS versions. Only openNURBS reads and writes those.

// The 3dm / openNURBS versions every archive_of buffer is written with.
extern "C" void nhd_archive_versions(uint32_t* v3dm, uint32_t* von) {
    *v3dm = archive_3dm_version;
    *von = ON::Version();
}

// A layer (kind 0: [id, take_layer fields]), group (1: [id, name]) or material (2: [id,
// name, diffuse, transparency, bitmap texture]) built from the host's fields and archived.
extern "C" uint8_t* nhd_clip_component(uint32_t kind, const uint8_t* plan, size_t n, size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        In in{plan, n};
        if (kind == 0) {
            ON_Layer l; l.SetId(in.id()); take_layer(in, l);
            r = give(archive_of(l), size);
        } else if (kind == 1) {
            ON_Group g; g.SetId(in.id()); g.SetName(in.str());
            r = give(archive_of(g), size);
        } else if (kind == 2) {
            ON_Material m; m.SetId(in.id()); m.SetName(in.str()); m.SetDiffuse(in.color());
            m.SetTransparency(in.f64());
            const ON_wString texture = in.str();
            if (!texture.IsEmpty() && m.AddTexture(texture, ON_Texture::TYPE::bitmap_texture) < 0)
                throw std::runtime_error("openNURBS refused a material texture");
            r = give(archive_of(m), size);
        } else {
            throw std::runtime_error("unknown clipboard component kind");
        }
    });
    return r;
}

// Reads one record archive written with ITS versions (`v3dm`, `von`: any writer, e.g.
// rhino3dm's archive3dm 60), never assuming the mirror's. kind 0: geometry, returned
// re-archived as archive_of writes it; 1 layer [id, name, parent, color, visible, locked,
// plot set, plot color, plot weight]; 2 group [id, name]; 3 material [id, name, diffuse,
// transparency, texture].
extern "C" uint8_t* nhd_clip_read(const uint8_t* bytes, size_t n, int v3dm, uint32_t von, uint32_t kind,
                                  size_t* size, char** error) {
    uint8_t* r = nullptr;
    guard(error, [&] {
        // (Bogus versions such as rhino3dm's Decode refuses, 6..49, openNURBS' reader
        // refuses itself -- MEASURED by the fragment test with no guard here.)
        if (n == 0) throw std::runtime_error("empty record archive");
        ON_Read3dmBufferArchive archive(n, bytes, false, v3dm, von);
        archive.SetReferencedComponentIndexMapping(false);
        for (const ON_UUID& id : annotation_styles()) list_style(archive, id);
        ON_Object* raw = nullptr;
        const int rc = archive.ReadObject(&raw);
        std::unique_ptr<ON_Object> owned(raw);
        if (rc != 1 || !owned) throw std::runtime_error("record archive read failed");
        Out o;
        if (kind == 0) {
            const ON_Geometry* g = ON_Geometry::Cast(owned.get());
            if (!g) throw std::runtime_error("record is not geometry");
            r = give(archive_of(*g), size);
            return;
        } else if (kind == 1) {
            const ON_Layer* l = ON_Layer::Cast(owned.get());
            if (!l) throw std::runtime_error("record is not a layer");
            o.id(l->Id()); o.str(l->Name()); o.id(l->ParentLayerId()); o.color(l->Color());
            o.u8(l->IsVisible() ? 1 : 0); o.u8(l->IsLocked() ? 1 : 0);
            o.u8(l->m_plot_color == ON_Color::UnsetColor ? 0 : 1);
            o.color(l->m_plot_color == ON_Color::UnsetColor ? ON_Color::Black : l->m_plot_color);
            o.f64(l->m_plot_weight_mm);
        } else if (kind == 2) {
            const ON_Group* g = ON_Group::Cast(owned.get());
            if (!g) throw std::runtime_error("record is not a group");
            o.id(g->Id()); o.str(g->Name());
        } else if (kind == 3) {
            const ON_Material* m = ON_Material::Cast(owned.get());
            if (!m) throw std::runtime_error("record is not a material");
            o.id(m->Id()); o.str(m->Name()); o.color(m->Diffuse()); o.f64(m->Transparency());
            const int ti = m->FindTexture(nullptr, ON_Texture::TYPE::bitmap_texture);
            o.str(ti >= 0 ? m->m_textures[ti].m_image_file_reference.FullPath() : ON_wString());
        } else {
            throw std::runtime_error("unknown clipboard record kind");
        }
        r = give(o.b, size);
    });
    return r;
}

}  // extern "C"
#include "display.inc"

// The structures fixture: a render material, two groups, hidden and locked
// objects, a nested block (Outer holds a curve and an instance of Inner), two instances, and
// one of each annotation class (text, linear dimension, leader, text dot). Ids are fixed:
// objects 00..00tt, groups ..BB tt, materials ..CC tt, blocks ..DD tt.
// The audit fixture: a valid line (tag 1), a NURBS curve whose knots decrease (tag 2,
// invalid), an instance of a block definition the file does not hold (tag 3), an instance
// (tag 4) of definition "Loop" whose member (0x20) is an instance of Loop itself,.
extern "C" int nhd_write_audit_fixture(const char* path, char** error) {
    return guard(error, [&] {
        ONX_Model model;
        model.m_settings.m_ModelUnitsAndTolerances.m_unit_system.SetUnitSystem(ON::LengthUnitSystem::Millimeters);
        const int base = model.AddDefaultLayer(L"Default", ON_Color::Black);
        model.m_settings.SetCurrentLayerId(ON_Layer::Cast(model.LayerFromIndex(base).ModelComponent())->Id());
        auto add = [&](ON_Geometry* g, uint8_t tag) {
            ON_3dmObjectAttributes a;
            a.m_uuid = ON_nil_uuid; a.m_uuid.Data4[7] = tag; a.m_layer_index = base;
            if (model.AddModelGeometryComponent(g, &a).IsEmpty()) throw std::runtime_error("the audit fixture refused an object");
            delete g;
        };
        add(new ON_LineCurve(ON_3dPoint(0, 0, 0), ON_3dPoint(1, 0, 0)), 1);
        ON_NurbsCurve* bad = ON_NurbsCurve::New(3, false, 2, 3);
        bad->m_knot[0] = 0; bad->m_knot[1] = 2; bad->m_knot[2] = 1;
        for (int i = 0; i < 3; ++i) bad->SetCV(i, ON_3dPoint(i, 1, 0));
        add(bad, 2);
        ON_InstanceRef* ref = new ON_InstanceRef();
        ref->m_instance_definition_uuid = ON_nil_uuid; ref->m_instance_definition_uuid.Data4[7] = 0x77;
        ref->m_xform = ON_Xform::IdentityTransformation;
        add(ref, 3);
        // a block definition whose member is an instance of itself, and an instance of it
        ON_UUID loop = ON_nil_uuid; loop.Data4[6] = 0x66; loop.Data4[7] = 1;
        ON_UUID member = ON_nil_uuid; member.Data4[7] = 0x20;
        {
            ON_InstanceRef* self_ref = new ON_InstanceRef();
            self_ref->m_instance_definition_uuid = loop; self_ref->m_xform = ON_Xform::IdentityTransformation;
            ON_3dmObjectAttributes a;
            a.m_uuid = member; a.m_layer_index = base; a.SetMode(ON::idef_object);
            if (model.AddModelGeometryComponent(self_ref, &a).IsEmpty()) throw std::runtime_error("the audit fixture refused the member");
            delete self_ref;
            ON_InstanceDefinition d; d.SetId(loop); d.SetName(L"Loop");
            ON_SimpleArray<ON_UUID> members; members.Append(member);
            d.SetInstanceGeometryIdList(members);
            if (model.AddModelComponent(d, false).IsEmpty()) throw std::runtime_error("the audit fixture refused the definition");
            ON_InstanceRef* top = new ON_InstanceRef();
            top->m_instance_definition_uuid = loop; top->m_xform = ON_Xform::IdentityTransformation;
            add(top, 4);
        }
        if (!model.Write(path, 8)) throw std::runtime_error("cannot write the audit fixture");
    });
}

// Testing: one line inside `levels` nested poly-curves, for the nesting limit of the reader.
extern "C" int nhd_write_nested_fixture(const char* path, int levels, char** error) {
    return guard(error, [&] {
        ONX_Model model;
        model.AddDefaultLayer(L"Default", ON_Color::Black);
        ON_Curve* curve = new ON_LineCurve(ON_3dPoint(0.0, 0.0, 0.0), ON_3dPoint(1.0, 0.0, 0.0));
        for (int i = 0; i < levels; ++i) {
            ON_PolyCurve* outer = new ON_PolyCurve();
            if (!outer->Append(curve)) throw std::runtime_error("a poly-curve segment was refused");
            curve = outer;
        }
        model.AddManagedModelGeometryComponent(curve, new ON_3dmObjectAttributes());
        if (!model.Write(path, 8)) throw std::runtime_error("cannot write the nested fixture");
    });
}

// Testing: whether openNURBS reads `levels` nested XML nodes (render settings are stored so).
extern "C" int nhd_reads_nested_xml(int levels) {
    ON_wString xml;
    for (int i = 0; i < levels; ++i) xml += L"<a>";
    for (int i = 0; i < levels; ++i) xml += L"</a>";
    ON_XMLRootNode root;
    return root.ReadFromStream(xml.Array(), false, false) != ON_XMLNode::ReadError ? 1 : 0;
}

// The reference re-save: a fresh ONX_Model reads the file and writes it as version 8,
// nothing else (what a plain openNURBS Read + Write(path, 8) produces). Testing only: the
// host save of an unedited document must equal it record for record.
extern "C" int nhd_reference_resave(const char* src, const char* dst, char** error) {
    return guard(error, [&] {
        ONX_Model model;
        ON_wString text;
        ON_TextLog log(text);
        if (!model.Read(ON_wString(src), &log)) throw std::runtime_error("reference read failed: " + log_string(text));
        if (!model.Write(ON_wString(dst), 8, &log)) throw std::runtime_error("reference write failed: " + log_string(text));
    });
}

// A line from (0,0,0) to (10,0,0) whose object linetype "Dash1" is 1 line, 1 space, in a
// model of `units` (ON::LengthUnitSystem); the linetype's AlwaysModelDistances and the model
// space linetype scale as given. Tests of linetype unit conversion and segment extraction.
extern "C" int nhd_write_linetype_fixture(const char* path, uint32_t units, int model_distances,
                                          double scale, char** error) {
    return guard(error, [&] {
        ONX_Model model;
        model.m_settings.m_ModelUnitsAndTolerances.m_unit_system.SetUnitSystem(ON::LengthUnitSystemFromUnsigned(units));
        model.m_settings.m_ModelUnitsAndTolerances.m_absolute_tolerance = 0.001;
        model.m_settings.m_linetype_display_scale = scale;
        const int base = model.AddDefaultLayer(L"Default", ON_Color::Black);
        model.m_settings.SetCurrentLayerId(ON_Layer::Cast(model.LayerFromIndex(base).ModelComponent())->Id());
        ON_Linetype lt; ON_UUID ltid = ON_nil_uuid; ltid.Data4[6] = 0xAB; ltid.Data4[7] = 9;
        lt.SetId(ltid); lt.SetName(L"Dash1");
        lt.AppendSegment(ON_LinetypeSegment(1.0, ON_LinetypeSegment::eSegType::stLine));
        lt.AppendSegment(ON_LinetypeSegment(1.0, ON_LinetypeSegment::eSegType::stSpace));
        lt.SetAlwaysModelDistances(model_distances != 0);
        const int lt_index = ON_Linetype::Cast(model.AddModelComponent(lt, false).ModelComponent())->Index();
        ON_3dmObjectAttributes a;
        a.m_uuid = ON_nil_uuid; a.m_uuid.Data4[7] = 1; a.m_layer_index = base;
        a.SetLinetypeSource(ON::linetype_from_object); a.m_linetype_index = lt_index;
        a.SetColorSource(ON::color_from_object); a.m_color = ON_Color(10, 20, 30);
        a.SetName(L"Dashed line", true);
        ON_LineCurve* line = new ON_LineCurve(ON_3dPoint(0, 0, 0), ON_3dPoint(10, 0, 0));
        model.AddModelGeometryComponent(line, &a);
        delete line;
        ON_wString text;
        ON_TextLog log(text);
        if (!model.Write(path, 8, &log)) throw std::runtime_error("linetype fixture write failed: " + log_string(text));
    });
}

extern "C" int nhd_write_structures_fixture(const char* path, char** error) {
    return guard(error, [&] {
        ONX_Model model;
        model.m_settings.m_ModelUnitsAndTolerances.m_unit_system.SetUnitSystem(ON::LengthUnitSystem::Millimeters);
        model.m_settings.m_ModelUnitsAndTolerances.m_absolute_tolerance = 0.001;
        const int base = model.AddDefaultLayer(L"Default", ON_Color(0, 128, 0));
        model.m_settings.SetCurrentLayerId(ON_Layer::Cast(model.LayerFromIndex(base).ModelComponent())->Id());
        auto tagged = [](uint8_t kind, uint8_t tag) { ON_UUID id = ON_nil_uuid; if (kind) id.Data4[6] = kind; id.Data4[7] = tag; return id; };
        ON_Material red; red.SetId(tagged(0xCC, 1)); red.SetName(L"Red"); red.SetDiffuse(ON_Color(200, 10, 10));
        const int red_index = ON_Material::Cast(model.AddModelComponent(red, false).ModelComponent())->Index();
        auto group = [&](uint8_t tag, const wchar_t* name) {
            ON_Group g; g.SetId(tagged(0xBB, tag)); g.SetName(name);
            return ON_Group::Cast(model.AddModelComponent(g, false).ModelComponent())->Index();
        };
        const int pair = group(1, L"Pair");
        const int solo = group(2, L"Solo");
        auto add = [&](ON_Geometry* g, uint8_t tag, const std::function<void(ON_3dmObjectAttributes&)>& set) {
            ON_3dmObjectAttributes a;
            a.m_uuid = tagged(0, tag); a.m_layer_index = base;
            set(a);
            model.AddModelGeometryComponent(g, &a);
            delete g;
        };
        add(new ON_Point(ON_3dPoint(1, 0, 0)), 1, [&](ON_3dmObjectAttributes& a) {
            a.AddToGroup(pair); a.SetMaterialSource(ON::material_from_object); a.m_material_index = red_index;
            a.SetColorSource(ON::color_from_material);
        });
        add(new ON_Point(ON_3dPoint(2, 0, 0)), 2, [&](ON_3dmObjectAttributes& a) { a.AddToGroup(pair); a.SetMode(ON::hidden_object); });
        add(new ON_Point(ON_3dPoint(3, 0, 0)), 3, [&](ON_3dmObjectAttributes& a) { a.SetMode(ON::locked_object); a.AddToGroup(solo); });
        auto member = [&](ON_Geometry* g, uint8_t tag, bool by_parent) {
            add(g, tag, [&](ON_3dmObjectAttributes& a) {
                a.SetMode(ON::idef_object);
                if (by_parent) { a.SetColorSource(ON::color_from_parent); a.SetMaterialSource(ON::material_from_parent); }
            });
        };
        auto block = [&](uint8_t tag, const wchar_t* name, std::initializer_list<uint8_t> members) {
            ON_InstanceDefinition d; d.SetId(tagged(0xDD, tag)); d.SetName(name);
            ON_SimpleArray<ON_UUID> ids; for (uint8_t m : members) ids.Append(tagged(0, m));
            d.SetInstanceGeometryIdList(ids);
            model.AddModelComponent(d, false);
        };
        auto instance = [&](uint8_t def, const ON_Xform& x) {
            ON_InstanceRef* r = new ON_InstanceRef(); r->m_instance_definition_uuid = tagged(0xDD, def); r->m_xform = x; return r;
        };
        member(new ON_LineCurve(ON_3dPoint(0, 0, 0), ON_3dPoint(1, 0, 0)), 0x10, true);
        block(1, L"Inner", {0x10});
        member(new ON_LineCurve(ON_3dPoint(0, 0, 0), ON_3dPoint(0, 1, 0)), 0x11, false);
        member(instance(1, ON_Xform::TranslationTransformation(1, 0, 0)), 0x12, true);
        block(2, L"Outer", {0x11, 0x12});
        add(instance(2, ON_Xform::TranslationTransformation(100, 0, 0)), 4, [&](ON_3dmObjectAttributes& a) {
            a.SetColorSource(ON::color_from_object); a.m_color = ON_Color(1, 2, 3);
            a.SetMaterialSource(ON::material_from_object); a.m_material_index = red_index;
        });
        add(instance(1, ON_Xform::DiagonalTransformation(2.0)), 5, [](ON_3dmObjectAttributes&) {});
        const ON_DimStyle* style = &ON_DimStyle::Default;
        ON_Text* text = new ON_Text();
        if (!text->Create(L"Hello", style, ON_Plane(ON_3dPoint(0, 0, 50), ON_3dVector::ZAxis))) throw std::runtime_error("text");
        add(text, 6, [](ON_3dmObjectAttributes&) {});
        ON_DimLinear* dim = ON_DimLinear::CreateAligned(ON_3dPoint(0, 0, 0), ON_3dPoint(30, 0, 0), ON_3dPoint(15, 5, 0),
                                                        ON_3dVector::ZAxis, style->Id(), nullptr);
        if (!dim) throw std::runtime_error("dimension");
        add(dim, 7, [](ON_3dmObjectAttributes&) {});
        ON_Leader* leader = new ON_Leader();
        const ON_3dPoint lp[3] = {ON_3dPoint(0, 0, 0), ON_3dPoint(5, 5, 0), ON_3dPoint(10, 5, 0)};
        if (!leader->Create(L"Note", style, 3, lp, ON_Plane::World_xy, false, 0.0)) throw std::runtime_error("leader");
        add(leader, 8, [](ON_3dmObjectAttributes&) {});
        ON_TextDot* dot = new ON_TextDot(); dot->SetCenterPoint(ON_3dPoint(5, 5, 5)); dot->SetPrimaryText(L"Dot");
        add(dot, 9, [](ON_3dmObjectAttributes&) {});
        ON_Linetype dashed; ON_UUID ltid = ON_nil_uuid; ltid.Data4[6] = 0xAB; ltid.Data4[7] = 1;
        dashed.SetId(ltid); dashed.SetName(L"Dashed");
        dashed.AppendSegment(ON_LinetypeSegment(2.0, ON_LinetypeSegment::eSegType::stLine));
        dashed.AppendSegment(ON_LinetypeSegment(1.0, ON_LinetypeSegment::eSegType::stSpace));
        const int dashed_index = ON_Linetype::Cast(model.AddModelComponent(dashed, false).ModelComponent())->Index();
        ON_ModelComponentReference cref = model.LayerFromIndex(base);
        const_cast<ON_Layer*>(ON_Layer::Cast(cref.ModelComponent()))->SetLinetypeIndex(dashed_index);
        ON_DimStyle mech(ON_DimStyle::Default); ON_UUID dsid = ON_nil_uuid; dsid.Data4[6] = 0xAC; dsid.Data4[7] = 1;
        mech.SetId(dsid); mech.SetName(L"Mech"); mech.SetTextHeight(3.5); mech.SetArrowSize(2.5);
        model.AddModelComponent(mech, false);
        ON_DimStyle arch(ON_DimStyle::Default); ON_UUID asid = dsid; asid.Data4[7] = 2;
        arch.SetId(asid); arch.SetName(L"Arch"); arch.SetTextHeight(2.0); arch.SetArrowSize(1.5);
        arch.SetDrawTextMask(true); arch.SetMaskBorder(0.25);
        model.AddModelComponent(arch, false);
        model.m_settings.SetCurrentDimensionStyleId(dsid);
        ON_HatchPattern grid; ON_UUID hpid = ON_nil_uuid; hpid.Data4[6] = 0xAD; hpid.Data4[7] = 1;
        grid.SetId(hpid); grid.SetName(L"Grid"); grid.SetFillType(ON_HatchPattern::HatchFillType::Lines);
        ON_SimpleArray<double> solid_line, dash; dash.Append(0.5); dash.Append(-0.25);
        grid.AddHatchLine(ON_HatchLine(0.0, ON_2dPoint::Origin, ON_2dVector(0.0, 1.0), solid_line));
        grid.AddHatchLine(ON_HatchLine(ON_PI / 2, ON_2dPoint(0.1, 0.0), ON_2dVector(0.0, 1.0), dash));
        model.AddModelComponent(grid, false);
        model.SetDocumentUserString(L"Owner", L"Shop");
        model.SetDocumentUserString(L"Job", L"42");
        ON_3dmConstructionPlane cp;
        cp.m_name = L"Tilted";
        cp.m_plane = ON_Plane(ON_3dPoint(1, 2, 3), ON_3dVector(1, 0, 0), ON_3dVector(0, 0.6, 0.8));
        cp.m_grid_spacing = 2.5; cp.m_snap_spacing = 0.5; cp.m_grid_line_count = 40; cp.m_grid_thick_frequency = 4;
        model.m_settings.m_named_cplanes.Append(cp);
        ON_3dmView view;
        view.m_name = L"Front";
        view.m_vp.SetProjection(ON::parallel_view);
        view.m_vp.SetCameraLocation(ON_3dPoint(0, -100, 0));
        view.m_vp.SetCameraDirection(ON_3dVector(0, 1, 0));
        view.m_vp.SetCameraUp(ON_3dVector(0, 0, 1));
        view.m_vp.SetFrustum(-20, 20, -10, 10, 1, 1000);
        view.m_vp.SetTargetPoint(ON_3dPoint(0, 0, 0));
        ON_UUID vid = ON_nil_uuid; vid.Data4[6] = 0xEE; vid.Data4[7] = 1;
        view.m_vp.SetViewportId(vid);
        view.m_named_view_id = vid;
        view.m_display_mode_id = vid; view.m_display_mode_id.Data4[7] = 2;
        model.m_settings.m_named_views.Append(view);
        ON_wString log_text; ON_TextLog log(log_text);
        if (!model.Write(path, 8, &log)) throw std::runtime_error("fixture write failed: " + log_string(log_text));
    });
}

// A fixture `.3dm` with one centermark (ON_Centermark) at (5, 5, 0), radius 2, and one
// line: the native host makes no centermark objects, so SelDimCentermark reads one here.
extern "C" int nhd_write_centermark_fixture(const char* path, char** error) {
    return guard(error, [&] {
        ONX_Model model;
        model.m_settings.m_ModelUnitsAndTolerances.m_unit_system.SetUnitSystem(ON::LengthUnitSystem::Millimeters);
        model.m_settings.m_ModelUnitsAndTolerances.m_absolute_tolerance = 0.001;
        const int base = model.AddDefaultLayer(L"Default", ON_Color(0, 0, 0));
        ON_3dmObjectAttributes a; a.m_layer_index = base;
        ON_Centermark* mark = new ON_Centermark();
        if (!mark->Create(ON_DimStyle::Default.Id(), ON_Plane::World_xy, ON_3dPoint(5, 5, 0), 2.0))
            throw std::runtime_error("centermark");
        a.m_uuid = ON_nil_uuid; a.m_uuid.Data4[7] = 1;
        model.AddModelGeometryComponent(mark, &a); delete mark;
        ON_LineCurve* line = new ON_LineCurve(ON_3dPoint(0, 0, 0), ON_3dPoint(1, 0, 0));
        a.m_uuid.Data4[7] = 2;
        model.AddModelGeometryComponent(line, &a); delete line;
        ON_wString log_text; ON_TextLog log(log_text);
        if (!model.Write(path, 8, &log)) throw std::runtime_error("fixture write failed: " + log_string(log_text));
    });
}

// The factor that converts lengths in unit system `from` to `to` (0 when either has none).
extern "C" double nhd_unit_scale(uint32_t from, uint32_t to) {
    const ON::LengthUnitSystem a = ON::LengthUnitSystemFromUnsigned(from), b = ON::LengthUnitSystemFromUnsigned(to);
    if (a == ON::LengthUnitSystem::None || b == ON::LengthUnitSystem::None ||
        a == ON::LengthUnitSystem::CustomUnits || b == ON::LengthUnitSystem::CustomUnits ||
        a == ON::LengthUnitSystem::Unset || b == ON::LengthUnitSystem::Unset || static_cast<uint32_t>(a) != from ||
        static_cast<uint32_t>(b) != to)
        return 0.0;
    return ON::UnitScale(a, b);
}
#include "purge_fixture.inc"
#include "annotation.inc"

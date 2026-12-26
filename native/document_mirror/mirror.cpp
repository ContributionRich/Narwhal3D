// Native document mirror record producer (openNURBS SDK only).
//
// Reads a document with this crate's own PIC openNURBS 8.35 copy and produces the
// canonical record stream (NWMRC01) that the Rust half (src/lib.rs) digests, compares
// and plans. The CPython extension that mirrored a live rhino3dm File3dm was retired
// with the previous desktop host. Geometry is an exact openNURBS archive throughout: nothing is
// tessellated, approximated or reconstructed.
#include "opennurbs.h"
#include "opennurbs_extensions.h"
#include "include/owned_mirror_facade.h"
#include "mirror_abi.h"
#include <algorithm>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <limits>
#include <memory>
#include <stdexcept>
#include <set>
#include <shared_mutex>
#include <exception>
#include <string>
#include <vector>

extern "C" {
int nwm_compare(const unsigned char*, size_t, const unsigned char*, size_t, NwmBuffer*);
int nwm_digests(const unsigned char*, size_t, NwmBuffer*);
int nwm_plan(const unsigned char*, size_t, const unsigned char*, size_t, const unsigned char*, size_t, NwmBuffer*);
int nwm_uncarried(const unsigned char*, size_t, NwmBuffer*);
void nwm_sha256(const unsigned char*, size_t, unsigned char*);
void nwm_free(NwmBuffer);
struct NwmCache;
NwmCache* nwm_cache_new();
void nwm_cache_free(NwmCache*);
int nwm_cache_load(NwmCache*, const unsigned char*, size_t, NwmBuffer*);
int nwm_cache_publish(NwmCache*, const unsigned char*, size_t, const unsigned char*, size_t, const unsigned char*, size_t, NwmBuffer*);
int nwm_cache_compare(const NwmCache*, const unsigned char*, size_t, const unsigned char*, size_t, const unsigned char*, size_t, NwmBuffer*);
}
// Ours (static openNURBS): the mirror's own render settings only.
ON_XMLNode& ON_GetRdkDocNode(const ON_3dmRenderSettings& rs);
// Ours (static openNURBS, opennurbs_render_content.cpp): what ONX_ModelPrivate's reader calls
// on each render content it adds to a model. Only ever applied to the mirror's own copies.
void SetModel(const ON_RenderContent& rc, ONX_Model& model);
// SDK-only core helpers defined in owned_mirror_facade.cpp.
void nwm_owned_mirror_sdk_set_hooks(
    std::vector<unsigned char> (*records_fn)(const ONX_Model&),
    std::unique_ptr<ONX_Model> (*clone_fn)(const ONX_Model&));
std::shared_ptr<ONX_Model> nwm_owned_mirror_sdk_borrow_model(uint64_t token);
void nwm_owned_mirror_sdk_write_private(
    const ONX_Model& source,
    const std::string& target,
    const std::string& written_for,
    std::unique_ptr<ONX_Model> (*clone_fn)(const ONX_Model&));
std::string nwm_owned_mirror_last_error();

namespace {
constexpr size_t max_stream = 512u * 1024 * 1024;
constexpr size_t max_object = 16u * 1024 * 1024;
constexpr unsigned max_rows = 100000;
constexpr int archive_3dm_version = 80;
constexpr const char* capsule_name = "Narwhal3D.DocumentMirror.v1";
using Bytes = std::vector<unsigned char>;

void append(Bytes& out, const void* data, size_t size) {
    if (size > max_stream - out.size()) throw std::runtime_error("mirror stream limit");
    if (!size) return;
    const auto* begin = static_cast<const unsigned char*>(data);
    out.insert(out.end(), begin, begin + size);
}
void u32(Bytes& out, uint32_t v) {
    const unsigned char d[] = {static_cast<unsigned char>(v), static_cast<unsigned char>(v >> 8),
                               static_cast<unsigned char>(v >> 16), static_cast<unsigned char>(v >> 24)};
    append(out, d, 4);
}
void blob(Bytes& out, const void* data, size_t size) {
    if (size > std::numeric_limits<uint32_t>::max()) throw std::runtime_error("mirror field limit");
    u32(out, static_cast<uint32_t>(size));
    append(out, data, size);
}
// MEASURED (owner corpus, 2026-12-15): a document object or embedded file may be far larger
// than a record field (a 375 MB mesh, a 41 MB embedded image), which the 16 MiB object cap
// refused at build. An archive is bounded by the stream cap; a field past the record field
// limit is carried as the SHA-256 of every byte, so the comparison stays exact.
constexpr unsigned char large_field_tag[] = {'N', 'W', 'M', '-', 'S', 'H', 'A', '2', '5', '6', 0};
void field(Bytes& out, unsigned char tag, const Bytes& value) {
    out.push_back(tag);
    if (value.size() <= max_object) return blob(out, value.data(), value.size());
    Bytes digest(large_field_tag, large_field_tag + sizeof large_field_tag);
    digest.resize(sizeof large_field_tag + 32);
    nwm_sha256(value.data(), value.size(), digest.data() + sizeof large_field_tag);
    blob(out, digest.data(), digest.size());
}
Bytes utf8(const ON_wString& text) {
    const ON_String s(text);
    return Bytes(s.Array(), s.Array() + s.Length());
}
Bytes id_bytes(const ON_UUID& id) {
    char text[37] = {};
    ON_UuidToString(id, text);
    return Bytes(text, text + 36);
}
Bytes i32(int v) {
    Bytes out;
    u32(out, static_cast<uint32_t>(v));
    return out;
}

// Same canonicalization as the qualified document observer's comparison witness: chunk
// CRC words and userdata copy counters are bookkeeping, every payload byte remains.
class Archive : public ON_Write3dmBufferArchive {
public:
    explicit Archive(bool canonical) : ON_Write3dmBufferArchive(0, max_stream, archive_3dm_version, ON::Version()), canonical(canonical) {}
    std::vector<std::pair<size_t, size_t>> bookkeeping;
    const bool canonical;
protected:
    size_t Internal_WriteOverride(size_t count, const void* data) override {
        ON_3DM_BIG_CHUNK chunk;
        const auto position = CurrentPosition();
        if (position > max_stream || count > max_stream - position) return 0;
        if (canonical && count == 8 && GetCurrentChunk(chunk) > 0 && chunk.m_bLongChunk
            && position + count == chunk.m_start_offset) {
            const auto crc = chunk.SizeofCRC();
            if (crc && chunk.m_end_offset >= crc)
                bookkeeping.emplace_back(static_cast<size_t>(chunk.m_end_offset - crc), static_cast<size_t>(crc));
            if (chunk.m_typecode == TCODE_OPENNURBS_CLASS_USERDATA_HEADER)
                bookkeeping.emplace_back(static_cast<size_t>(chunk.m_start_offset + 32), 4);
        }
        return ON_Write3dmBufferArchive::Internal_WriteOverride(count, data);
    }
};

// Zero the chunk CRC words and userdata copy counters the archive stack identified.
void canonicalize(Bytes& out, const std::vector<std::pair<size_t, size_t>>& bookkeeping) {
    for (const auto& f : bookkeeping) {
        if (f.first > out.size() || f.second > out.size() - f.first)
            throw std::runtime_error("invalid native archive bookkeeping boundary");
        std::fill(out.begin() + f.first, out.begin() + f.first + f.second, 0);
    }
}

// canonical=true: comparison witness (never imported). canonical=false: a complete,
// CRC-checked archive used ONLY to carry an object into our runtime.
Bytes write_copy(const ON_Object& object, std::unique_ptr<ON_Object> copy, bool canonical, bool goo_carried = false);
Bytes annotation_archive(const ON_Annotation&, const ONX_Model&, bool);
std::unique_ptr<ON_Object> read_annotation(const ON_Annotation&, const ONX_Model&);
// goo_carried: top-level unknown plug-in userdata is carried (every goo-bearing slot; not embedded files).
Bytes serialize(const ON_Object& object, bool canonical, const ONX_Model* context = nullptr, bool goo_carried = false) {
    if (const auto* annotation = dynamic_cast<const ON_Annotation*>(&object)) {
        if (annotation->HasDimensionStyleOverrides()) {
            if (!context) throw std::runtime_error("annotation overrides require a source model context");
            return annotation_archive(*annotation, *context, canonical);
        }
    }
    // Userdata may DeleteAfterWrite: always write a private duplicate made by the
    // object's OWN runtime, never the document object itself.
    return write_copy(object, std::unique_ptr<ON_Object>(object.Duplicate()), canonical, goo_carried);
}

// OURS: a dimension style is digested WITHOUT its id. MEASURED: a 3dm whose dimstyle
// table was empty when written stores the default dimstyle with no id, and every reader
// (rhino3dm's and ours) assigns a FRESH id on each read; the historical fixture is such a
// file. Dimstyles are identified by index; every other archived byte is compared.
Bytes serialize_without_id(const ON_ModelComponent& component) {
    std::unique_ptr<ON_Object> copy(component.Duplicate());
    auto* private_copy = dynamic_cast<ON_ModelComponent*>(copy.get());
    if (!private_copy || !private_copy->ClearId())
        throw std::runtime_error("mirror cannot clear a private dimension style copy's id");
    return write_copy(component, std::move(copy), true, true);
}

// Unknown plug-in userdata (goo) from EITHER runtime. MEASURED: IsUnknownUserData() and
// UserDataClassUuid() are non-virtual class-id POINTER compares, so on the other runtime's
// goo both answer as if it were known; our top-level writer then skips it (its class uuid
// is ON_UnknownUserData's) and source and copy would compare equal with it missing.
bool is_goo(const ON_UserData& item) {
    return item.IsUnknownUserData() || dynamic_cast<const ON_UnknownUserData*>(&item) != nullptr;
}

// OURS: an annotation's override dimension style, read WITHOUT the mutating accessor.
// MEASURED (opennurbs_annotationbase.h/.cpp): ON_Annotation exposes it only through
// DimensionStyle(parent), which rewrites the override from the parent when the parent's
// content hash changed, and so must never be called on live state; the member itself is
// private. An explicit template instantiation may name a private member
// ([temp.spec.general]: access checking does not apply to the names in an explicit
// instantiation), so this reads the same declared member the annotation's own writer
// (Internal_Write3dmDimStyleOverrides) writes, by the compiler's layout of the pinned header --
// no offset is hard-coded. The pointee is only read through RTTI, its userdata list and
// virtual calls, as for any live object; nothing is written.
template <auto Member, class Tag> struct ExposeMember {
    friend constexpr auto exposed(Tag) { return Member; }
};
struct OverrideStyleTag { friend constexpr auto exposed(OverrideStyleTag); };
template struct ExposeMember<&ON_Annotation::m_override_dimstyle, OverrideStyleTag>;
const ON_DimStyle* override_style(const ON_Annotation& annotation) {
    return annotation.*exposed(OverrideStyleTag{});
}
ON_DimStyle* override_style(ON_Annotation& annotation) {
    return annotation.*exposed(OverrideStyleTag{});
}

// MEASURED (opennurbs_userdata.cpp ON_UnknownUserData::Read): reading goo overwrites its
// m_3dm_version with the READING archive's version, replacing the header value
// ReadObjectUserData had just copied. That value is provenance, not bookkeeping:
// ON_UnknownUserData::Convert decodes the opaque payload with
// SetArchive3dmVersion(m_3dm_version), and the writer stores it as the header's
// file_format_ver, which a reader that knows the class decodes the payload with. Our
// transport is version 80, so goo first written by an older archive would come back
// claiming 80. Restore each copied item's value from its source item, after proving
// identity and payload equal. Items this walk does not reach keep the read value, and
// the exact archive comparison still refuses them; nothing is zeroed or skipped.
void restore_userdata_order(const ON_Object& source, ON_Object& target);
void restore_goo(const ON_Object& source, ON_Object& target);
// A NESTED object (written by its holder's Write through WriteObject, so with its own
// userdata): provenance as above and, MEASURED (ReadObjectUserData prepends), the order the
// read reversed. Pointers come from the same position in source and copy.
void restore_nested(const ON_Object* from, const ON_Object* to) {
    if (!from || !to) return;
    // Our own freshly read copy: its nested objects are reached through const accessors only.
    auto* copy = const_cast<ON_Object*>(to);
    restore_goo(*from, *copy);
    restore_userdata_order(*from, *copy);
}
void restore_goo(const ON_Object& source, ON_Object& target) {
    for (auto* item = target.FirstUserData(); item; item = item->Next()) {
        auto* goo = ON_UnknownUserData::Cast(item);
        if (!goo) continue;
        const auto* original = dynamic_cast<const ON_UnknownUserData*>(source.GetUserData(goo->m_userdata_uuid));
        if (!original || original->m_unknownclass_uuid != goo->m_unknownclass_uuid
            || original->m_sizeof_buffer != goo->m_sizeof_buffer
            || original->m_3dm_opennurbs_version_number != goo->m_3dm_opennurbs_version_number
            || (goo->m_sizeof_buffer > 0 && std::memcmp(original->m_buffer, goo->m_buffer, goo->m_sizeof_buffer) != 0))
            throw std::runtime_error("unknown native userdata changed in transfer");
        goo->m_3dm_version = original->m_3dm_version;
    }
    // Every nested WriteObject openNURBS 8.35 archives (MEASURED by source: every
    // WriteObject call outside the table writers): Brep 2d/3d curves and surfaces
    // (ON_CurveArray/ON_SurfaceArray::Write) and per-face render/analysis meshes
    // (opennurbs_brep_io.cpp), revolution and sum surface curves, polycurve segments,
    // curve-on-surface curves and surface, extrusion profile and cached meshes under the
    // SDK's named cache ids (opennurbs_beam.cpp, ON_MeshCacheItem::Write), hatch loop
    // curves, material textures,
    // texture mapping custom primitives (opennurbs_mesh.cpp) and an annotation's override
    // style. NOT reachable through any declaration the SDK headers make, so left to the exact
    // archive comparison (refused at build if their goo version changed): history record
    // geometry values (ON_GeometryValue, defined only in opennurbs_object_history.cpp), a
    // linked block definition's layer copies (ON_ReferencedComponentSettingsImpl, defined
    // only in opennurbs_instance.cpp) and cached meshes under custom ids (ON_MeshCacheItem,
    // defined only in opennurbs_mesh.cpp; the ids are not enumerable). ON_V5_BrepRegionTopologyUserData is attached only for
    // version-50 archives (Internal_AttachV5RegionTopologyAsUserData) and never crosses.
    const auto curves = [&](const ON_CurveArray& from, const ON_CurveArray& to) {
        if (from.Count() != to.Count()) return;
        for (int i = 0; i < to.Count(); ++i) restore_nested(from[i], to[i]);
    };
    if (const auto* brep = dynamic_cast<const ON_Brep*>(&source)) {
        auto* copy = dynamic_cast<ON_Brep*>(&target);
        if (!copy) return;
        curves(brep->m_C2, copy->m_C2);
        curves(brep->m_C3, copy->m_C3);
        if (brep->m_S.Count() == copy->m_S.Count())
            for (int i = 0; i < copy->m_S.Count(); ++i) restore_nested(brep->m_S[i], copy->m_S[i]);
        if (brep->m_F.Count() == copy->m_F.Count())
            for (int i = 0; i < copy->m_F.Count(); ++i)
                for (const auto type : {ON::render_mesh, ON::analysis_mesh})
                    restore_nested(brep->m_F[i].Mesh(type), copy->m_F[i].Mesh(type));
    } else if (const auto* rev = dynamic_cast<const ON_RevSurface*>(&source)) {
        auto* copy = dynamic_cast<ON_RevSurface*>(&target);
        if (copy) restore_nested(rev->m_curve, copy->m_curve);
    } else if (const auto* sum = dynamic_cast<const ON_SumSurface*>(&source)) {
        auto* copy = dynamic_cast<ON_SumSurface*>(&target);
        for (int i = 0; copy && i < 2; ++i) restore_nested(sum->m_curve[i], copy->m_curve[i]);
    } else if (const auto* poly = dynamic_cast<const ON_PolyCurve*>(&source)) {
        auto* copy = dynamic_cast<ON_PolyCurve*>(&target);
        if (copy && poly->Count() == copy->Count())
            for (int i = 0; i < copy->Count(); ++i) restore_nested(poly->SegmentCurve(i), copy->SegmentCurve(i));
    } else if (const auto* cos = dynamic_cast<const ON_CurveOnSurface*>(&source)) {
        auto* copy = dynamic_cast<ON_CurveOnSurface*>(&target);
        if (copy) {
            restore_nested(cos->m_c2, copy->m_c2);
            restore_nested(cos->m_c3, copy->m_c3);
            restore_nested(cos->m_s, copy->m_s);
        }
    } else if (const auto* extrusion = dynamic_cast<const ON_Extrusion*>(&source)) {
        auto* copy = dynamic_cast<ON_Extrusion*>(&target);
        if (!copy) return;
        restore_nested(extrusion->m_profile, copy->m_profile);
        for (const ON_UUID& id : {ON_MeshCache::RenderMeshId, ON_MeshCache::AnalysisMeshId, ON_MeshCache::PreviewMeshId,
                                  ON_MeshCache::CoarseMeshId, ON_MeshCache::FineMeshId})
            restore_nested(extrusion->m_mesh_cache.Mesh(id), copy->m_mesh_cache.Mesh(id));
    } else if (const auto* hatch = dynamic_cast<const ON_Hatch*>(&source)) {
        auto* copy = dynamic_cast<ON_Hatch*>(&target);
        if (copy && hatch->LoopCount() == copy->LoopCount())
            for (int i = 0; i < copy->LoopCount(); ++i)
                if (hatch->Loop(i) && copy->Loop(i)) restore_nested(hatch->Loop(i)->Curve(), copy->Loop(i)->Curve());
    } else if (const auto* material = dynamic_cast<const ON_Material*>(&source)) {
        auto* copy = dynamic_cast<ON_Material*>(&target);
        if (copy && material->m_textures.Count() == copy->m_textures.Count())
            for (int i = 0; i < copy->m_textures.Count(); ++i) restore_nested(&material->m_textures[i], &copy->m_textures[i]);
    } else if (const auto* mapping = dynamic_cast<const ON_TextureMapping*>(&source)) {
        auto* copy = dynamic_cast<ON_TextureMapping*>(&target);
        if (copy) restore_nested(mapping->CustomMappingPrimitive(), copy->CustomMappingPrimitive());
    } else if (const auto* annotation = dynamic_cast<const ON_Annotation*>(&source)) {
        // The override style is written by the annotation's own runtime (WriteObject inside
        // Internal_Write3dmDimStyleOverrides), so its goo crosses, but is read back stamped
        // with the transport's version and in reversed userdata order.
        auto* copy = dynamic_cast<ON_Annotation*>(&target);
        const ON_DimStyle* from = override_style(*annotation);
        ON_DimStyle* to = copy ? override_style(*copy) : nullptr;
        if (from && to) {
            restore_goo(*from, *to);
            restore_userdata_order(*from, *to);
        }
    }
}

// OUR runtime's copy of unknown plug-in userdata from EITHER runtime, every field kept.
// MEASURED (opennurbs_archive.cpp WriteObjectUserData): our writer skips the other
// runtime's goo -- ON_UnknownUserData::Cast is a class-id pointer compare, so it is not
// recognised as goo, and its class uuid is ON_UnknownUserData's, which is never written --
// while our own goo is written with its original class id, application id, payload and the
// m_3dm_version / openNURBS version it was first written with.
std::unique_ptr<ON_UnknownUserData> clone_goo(const ON_UserData& item) {
    const auto* from = dynamic_cast<const ON_UnknownUserData*>(&item);
    if (!from) throw std::runtime_error("unknown native userdata has an unexpected class");
    if (from->m_sizeof_buffer < 0 || (from->m_sizeof_buffer > 0 && !from->m_buffer)
        || static_cast<size_t>(from->m_sizeof_buffer) > max_object)
        throw std::runtime_error("unknown native userdata has an invalid payload");
    auto goo = std::make_unique<ON_UnknownUserData>();
    goo->m_userdata_uuid = from->m_userdata_uuid;
    goo->m_application_uuid = from->m_application_uuid;
    goo->m_userdata_copycount = from->m_userdata_copycount;
    goo->m_userdata_xform = from->m_userdata_xform;
    goo->m_unknownclass_uuid = from->m_unknownclass_uuid;
    goo->m_3dm_version = from->m_3dm_version;
    goo->m_3dm_opennurbs_version_number = from->m_3dm_opennurbs_version_number;
    if (from->m_sizeof_buffer > 0) {
        goo->m_buffer = onmalloc(static_cast<size_t>(from->m_sizeof_buffer));
        if (!goo->m_buffer) throw std::bad_alloc();
        std::memcpy(goo->m_buffer, from->m_buffer, static_cast<size_t>(from->m_sizeof_buffer));
        goo->m_sizeof_buffer = from->m_sizeof_buffer;
    }
    return goo;
}

// MEASURED (opennurbs_archive.cpp ReadObjectUserData -> ON_Object::AttachUserData, which
// PREPENDS): reading an object reverses the order of its userdata list, and every writer
// writes the list in order. Put the copy's top-level items back in the source's order (by
// userdata id). Anything unmatched is left as read; the exact comparison still refuses it.
void restore_userdata_order(const ON_Object& source, ON_Object& target) {
    std::vector<ON_UserData*> order;
    for (const auto* item = source.FirstUserData(); item; item = item->Next()) {
        auto* match = target.GetUserData(item->m_userdata_uuid);
        if (!match) return;
        order.push_back(match);
    }
    size_t count = 0;
    for (const auto* u = target.FirstUserData(); u; u = u->Next()) ++count;
    if (count != order.size() || count < 2) return;
    for (auto* u : order) if (!target.DetachUserData(u)) throw std::runtime_error("mirror cannot order userdata");
    for (auto it = order.rbegin(); it != order.rend(); ++it)
        if (!target.AttachUserData(*it)) throw std::runtime_error("mirror cannot order userdata");
}

// The private duplicate `copy` of `object` gets the source's top-level userdata exactly: each
// item's copy count, in the SOURCE's order, with every goo item replaced by our runtime's
// clone (goo_carried), so our writer writes it. Without goo_carried, goo refuses by name.
void carry_userdata(const ON_Object& object, ON_Object& target, bool goo_carried) {
    ON_Object* copy = &target;
    std::vector<ON_UserData*> order;
    std::vector<std::unique_ptr<ON_UnknownUserData>> clones;
    for (const auto* item = object.FirstUserData(); item; item = item->Next()) {
        if (is_goo(*item)) {
            if (!goo_carried) throw std::runtime_error("unknown native userdata is not mirrored yet");
            clones.push_back(clone_goo(*item));
            order.push_back(clones.back().get());
            continue;
        }
        auto* copied = copy->GetUserData(item->m_userdata_uuid);
        if (!copied) throw std::runtime_error("native userdata cannot be copied for the mirror");
        copied->m_userdata_copycount = item->m_userdata_copycount;
        order.push_back(copied);
    }
    if (!clones.empty()) {
        std::vector<ON_UserData*> held;
        for (auto* u = copy->FirstUserData(); u; u = u->Next()) held.push_back(u);
        for (auto* u : held) {
            if (!copy->DetachUserData(u)) throw std::runtime_error("mirror cannot replace unknown native userdata");
            if (std::find(order.begin(), order.end(), u) == order.end()) delete u;   // the copy's own goo
        }
        for (auto it = order.rbegin(); it != order.rend(); ++it) {   // AttachUserData prepends
            if (!copy->AttachUserData(*it)) throw std::runtime_error("mirror cannot attach unknown native userdata");
            for (auto& clone : clones) if (clone.get() == *it) clone.release();
        }
    }
}

// One canonical write of an object in OUR runtime: (archive bytes, bookkeeping).
std::pair<Bytes, std::vector<std::pair<size_t, size_t>>> canonical_write(const ON_Object& object) {
    Archive archive(true);
    if (!archive.WriteObject(object)) throw std::runtime_error("mirror serialization failed or exceeded limit");
    const auto* data = static_cast<const unsigned char*>(archive.Buffer());
    return {Bytes(data, data + archive.SizeOfArchive()), archive.bookkeeping};
}

// MEASURED (opennurbs_subd_archive.cpp ON_SubDimple::Write, minor version 3): a SubD archive
// holds its RUNTIME GeometryContentSerialNumber, a process-wide counter openNURBS itself calls
// "a bad idea" and keeps only so older readers can read the file. It is not document content:
// two reads of one file in one process recorded different SubD bytes, and every owner
// document holding a SubD reported a native mismatch in that one field. The comparison zeroes
// exactly those 8 bytes, located by writing our runtime's copy with two known serial numbers;
// unless our copy reproduces every other byte of the record, nothing is zeroed.
void canonicalize_subd_serial(Bytes& out, const Bytes& raw) {
    ON_Read3dmBufferArchive in(raw.size(), raw.data(), false, archive_3dm_version, ON::Version());
    in.SetReferencedComponentIndexMapping(false);
    ON_Object* read = nullptr;
    const int rc = in.ReadObject(&read);
    std::unique_ptr<ON_Object> owned(read);
    ON_SubD* subd = rc == 1 ? ON_SubD::Cast(owned.get()) : nullptr;
    if (!subd) return;
    const ON__UINT64 first = subd->GeometryContentSerialNumber();
    auto a = canonical_write(*subd);
    const ON__UINT64 second = subd->ChangeGeometryContentSerialNumberForExperts(true);
    auto b = canonical_write(*subd);
    canonicalize(a.first, a.second);
    canonicalize(b.first, b.second);
    if (first == second || a.first.size() != out.size() || b.first.size() != out.size()) return;
    unsigned char want_a[8], want_b[8];
    for (int i = 0; i < 8; ++i) {
        want_a[i] = static_cast<unsigned char>(first >> (8 * i));
        want_b[i] = static_cast<unsigned char>(second >> (8 * i));
    }
    size_t at = SIZE_MAX;
    for (size_t p = 0; p + 8 <= out.size(); ++p)
        if (!std::memcmp(&a.first[p], want_a, 8) && !std::memcmp(&b.first[p], want_b, 8)) {
            if (at != SIZE_MAX) return;                     // ambiguous: zero nothing
            at = p;
        }
    if (at == SIZE_MAX) return;
    for (size_t p = 0; p < out.size(); ++p) {
        const bool serial = p >= at && p < at + 8;
        // The second write locates the field only: what the new serial changes beyond it
        // (MEASURED: the face-packing sync flag) is a consequence of that write, not of `out`.
        if (!serial && a.first[p] != out[p]) return;
    }
    std::fill(out.begin() + at, out.begin() + at + 8, 0);
}

Bytes write_copy(const ON_Object& object, std::unique_ptr<ON_Object> copy, bool canonical, bool goo_carried) {
    if (!copy) throw std::runtime_error("mirror duplication failed");
    if (auto* brep = dynamic_cast<ON_Brep*>(copy.get())) { (void)brep->IsSolid(); (void)brep->BoundingBox(); }
    carry_userdata(object, *copy, goo_carried);
    Archive archive(canonical);
    if (!archive.WriteObject(*copy)) throw std::runtime_error("mirror serialization failed or exceeded limit");
    const auto* data = static_cast<const unsigned char*>(archive.Buffer());
    Bytes out(data, data + archive.SizeOfArchive());
    // Either runtime's SubD (the class registry differs, the class name does not).
    const bool subd = canonical && !std::strcmp(copy->ClassId()->ClassName(), "ON_SubD");
    const Bytes raw = subd ? out : Bytes();
    canonicalize(out, archive.bookkeeping);
    if (subd) canonicalize_subd_serial(out, raw);
    return out;
}

// Re-create an object in OUR runtime. T::Cast uses our class registry, so success also
// proves the object did not come from the other openNURBS copy.
template <class T> std::unique_ptr<T> materialize(const ON_Object& live, const ONX_Model* context = nullptr,
                                                  bool goo_carried = false) {
    if (const auto* annotation = dynamic_cast<const ON_Annotation*>(&live)) {
        if (annotation->HasDimensionStyleOverrides()) {
            if (!context) throw std::runtime_error("annotation overrides require a source model context");
            auto owned = read_annotation(*annotation, *context);
            T* typed = T::Cast(owned.get());
            if (!typed) throw std::runtime_error("mirror annotation class changed");
            owned.release();
            return std::unique_ptr<T>(typed);
        }
    }
    const Bytes bytes = serialize(live, false, nullptr, goo_carried);
    ON_Read3dmBufferArchive archive(bytes.size(), bytes.data(), false, archive_3dm_version, ON::Version());
    // MEASURED: opennurbs_model_component.cpp Read3dmReferencedComponentIndex
    // replaces a material reference with the default and drops group-array entries
    // when no manifest mapping exists. This standalone object archive has no tables:
    // preserve its original indices, not a full-file reader's reference fixups.
    // Table ownership/write refusal and exact archive convergence remain independent.
    archive.SetReferencedComponentIndexMapping(false);
    ON_Object* raw = nullptr;
    const int rc = archive.ReadObject(&raw);
    std::unique_ptr<ON_Object> owned(raw);
    if (rc != 1 || !owned) throw std::runtime_error("mirror archive read failed");
    T* typed = T::Cast(owned.get());
    if (!typed) throw std::runtime_error("mirror archive produced an unexpected class");
    // The SDK standalone annotation reader substitutes an absent style-table id.
    // Retain the source reference, not an invented style/table. Preserve overrides;
    // the full archive convergence check still refuses any other changed payload.
    if (const auto* source = dynamic_cast<const ON_Annotation*>(&live)) {
        auto* annotation = ON_Annotation::Cast(owned.get());
        if (!annotation) throw std::runtime_error("mirror annotation class changed");
        annotation->SetDimensionStyleIdForExperts(source->DimensionStyleId(), true);
    }
    restore_goo(live, *owned);
    restore_userdata_order(live, *owned);
    owned.release();
    return std::unique_ptr<T>(typed);
}

// Non-ON_Object document state (settings, properties) through its own archive IO. Our
// runtime's non-virtual Write reads either runtime's layout-identical memory; only bytes
// cross into the mirror, through our runtime's Read.
template <class T> Bytes archive_value(const T& value, bool canonical) {
    Archive archive(canonical);
    if (!value.Write(archive)) throw std::runtime_error("mirror document serialization failed");
    const auto* data = static_cast<const unsigned char*>(archive.Buffer());
    Bytes out(data, data + archive.SizeOfArchive());
    canonicalize(out, archive.bookkeeping);
    return out;
}
template <class T> void read_value(T& value, const Bytes& bytes) {
    ON_Read3dmBufferArchive archive(bytes.size(), bytes.data(), false, archive_3dm_version, ON::Version());
    if (!value.Read(archive)) throw std::runtime_error("mirror document state read failed");
}
Bytes document_strings(const ONX_Model& model) {
    ON_ClassArray<ON_UserString> strings;
    model.GetDocumentUserStrings(strings);
    Bytes out;
    for (int i = 0; i < strings.Count(); ++i) {
        const auto key = [&] { const ON_String k(strings[i].m_key); return Bytes(k.Array(), k.Array() + k.Length()); }();
        const auto value = [&] { const ON_String v(strings[i].m_string_value); return Bytes(v.Array(), v.Array() + v.Length()); }();
        out.push_back(0);
        blob(out, key.data(), key.size());
        blob(out, value.data(), value.size());
    }
    return out;
}

// User strings read through RTTI from either runtime. Order is kept (it is state).
void user_strings(Bytes& out, const ON_Object& object, unsigned char scope) {
    for (const auto* item = object.FirstUserData(); item; item = item->Next()) {
        const auto* list = dynamic_cast<const ON_UserStringList*>(item);
        if (!list) continue;
        for (int i = 0; i < list->m_e.Count(); ++i) {
            out.push_back(scope);
            const auto key = utf8(list->m_e[i].m_key), value = utf8(list->m_e[i].m_string_value);
            blob(out, key.data(), key.size());
            blob(out, value.data(), value.size());
        }
    }
}

struct Row { const ON_ModelGeometryComponent* component; const ON_Geometry* geometry; const ON_3dmObjectAttributes* attributes; };

std::vector<Row> rows(const ONX_Model& model) {
    // A light is an ON_ModelGeometryComponent like any object, but ONX_Model files it in its
    // own RenderLight table (ON_ModelGeometryComponent::ComponentType of an ON_Light). Every
    // writer emits that table from the same component (geometry + attributes), so lights are
    // rows too, after the model geometry, in table order.
    const unsigned count = model.ActiveComponentCount(ON_ModelComponent::Type::ModelGeometry) +
                           model.ActiveComponentCount(ON_ModelComponent::Type::RenderLight);
    if (count > max_rows) throw std::runtime_error("mirror row limit");
    std::vector<Row> out;
    for (const auto type : {ON_ModelComponent::Type::ModelGeometry, ON_ModelComponent::Type::RenderLight}) {
        ONX_ModelComponentIterator it(model, type);
        for (auto ref = it.FirstComponentReference(); !ref.IsEmpty(); ref = it.NextComponentReference()) {
            // Cross-library ON_ClassId::Cast cannot work (pointer compare); RTTI can.
            const auto* c = dynamic_cast<const ON_ModelGeometryComponent*>(ref.ModelComponent());
            if (!c) throw std::runtime_error("unsupported native model component");
            const auto* g = c->Geometry(nullptr);
            const auto* a = c->Attributes(nullptr);
            if (!g || !a) throw std::runtime_error("incomplete native object");
            out.push_back({c, g, a});
        }
    }
    if (out.size() != count) throw std::runtime_error("mirror membership changed while reading");
    return out;
}

std::vector<const ON_Layer*> layers(const ONX_Model& model) {
    std::vector<const ON_Layer*> out;
    ONX_ModelComponentIterator it(model, ON_ModelComponent::Type::Layer);
    for (auto ref = it.FirstComponentReference(); !ref.IsEmpty(); ref = it.NextComponentReference()) {
        const auto* layer = dynamic_cast<const ON_Layer*>(ref.ModelComponent());
        if (!layer) throw std::runtime_error("unsupported native layer component");
        out.push_back(layer);
    }
    return out;
}

// ONE extraction for both the live document and the mirror.
// The model-component tables carried generically (record kind 6), in stream order.
// RenderContent and EmbeddedFile are carried too, though neither is an archive object:
// openNURBS creates both from the RDK document user data and every writer regenerates that
// from them (see copy_render_content and copy_embedded_file). Each other
// component is copied as its exact archive, keeping its index and references; the full
// convergence check compares every archive between the live document and the mirror.
struct ComponentTable { const char* name; ON_ModelComponent::Type type; unsigned code; };
const ComponentTable kComponentTables[] = {
    {"Group", ON_ModelComponent::Type::Group, 1},
    {"RenderMaterial", ON_ModelComponent::Type::RenderMaterial, 2},
    {"LinePattern", ON_ModelComponent::Type::LinePattern, 3},
    {"TextStyle", ON_ModelComponent::Type::TextStyle, 4},
    {"HatchPattern", ON_ModelComponent::Type::HatchPattern, 5},
    {"InstanceDefinition", ON_ModelComponent::Type::InstanceDefinition, 6},
    {"Image", ON_ModelComponent::Type::Image, 7},
    {"TextureMapping", ON_ModelComponent::Type::TextureMapping, 8},
    {"HistoryRecord", ON_ModelComponent::Type::HistoryRecord, 9},
    {"SectionStyle", ON_ModelComponent::Type::SectionStyle, 12},
    {"EmbeddedFile", ON_ModelComponent::Type::EmbeddedFile, 14},
    {"RenderContent", ON_ModelComponent::Type::RenderContent, 13},
};

std::vector<const ON_ModelComponent*> components(const ONX_Model& model, ON_ModelComponent::Type type) {
    std::vector<const ON_ModelComponent*> out;
    ONX_ModelComponentIterator it(model, type);
    for (ON_ModelComponentReference ref = it.FirstComponentReference(); !ref.IsEmpty();
         ref = it.NextComponentReference()) {
        const auto* component = ref.ModelComponent();
        if (!component) throw std::runtime_error("null model component");
        out.push_back(component);
    }
    return out;
}

// A component's record id: its UUID, or (nil UUID) a synthetic id from table and index.
// An embedded file is always identified by index: MEASURED, no writer persists its id and
// every read assigns a FRESH one, so two reads of the same file disagreed on every embedded
// file record (the shadow compared a native write with a save it read separately). The
// index is persistent: every writer emits embedded files in component order.
Bytes component_id(const ComponentTable& table, const ON_ModelComponent& component) {
    if (table.type != ON_ModelComponent::Type::EmbeddedFile && !ON_UuidIsNil(component.Id()))
        return id_bytes(component.Id());
    char synthetic[37] = {};
    std::snprintf(synthetic, sizeof synthetic, "00000000-0000-%04x-0000-%012x", table.code,
                  static_cast<unsigned>(component.Index()));
    return Bytes(synthetic, synthetic + 36);
}

// MEASURED from source (opennurbs_extensions.cpp, opennurbs_embedded_file.cpp): an embedded
// file is a model component created by the RDK document reader (GetEntireRDKDocument) and
// written back by every writer, in component order, inside the regenerated RDK document
// user data (SetRDKDocumentInformation -> ON_EmbeddedFile::Write). Write emits the original
// file name and the UNCOMPRESSED bytes (WriteCompressedBuffer); it carries neither the
// component identity nor CompressedLength(), which Read sets to the size of the archive
// segment it consumed and LoadFromFile/LoadFromBuffer leave zero. The mirror therefore
// carries the archive (name + bytes), the identity (id, name, index) and the compressed
// length exactly, and refuses what it cannot reproduce.
const ON_EmbeddedFile& embedded_file(const ON_ModelComponent& component) {
    const auto* file = dynamic_cast<const ON_EmbeddedFile*>(&component);
    if (!file) throw std::runtime_error("unsupported native embedded file component");
    // ON_EmbeddedFile::Write refuses a file in error state; every writer would then emit a
    // count that disagrees with the files written (SetRDKDocumentInformation ignores it).
    if (file->Error()) throw std::runtime_error("an embedded file in error state is not mirrored");
    return *file;
}

// CompressedLength() depends on the archive the bytes were read from, not on the file:
// MEASURED, the same 300 bytes read back 298 from a version-8 save (the RDK user data
// archive is written with the version Write was given, 4-byte sizes) and 302 from a
// version-80 archive (8-byte sizes). The copy is therefore READ by our runtime from the
// source's own Write, in each archive family in turn, and kept only when it reproduces the
// source's value; a file read from anything else (another compressor) is refused.
std::unique_ptr<ON_ModelComponent> copy_embedded_file(const ON_ModelComponent& live) {
    const auto& source = embedded_file(live);
    // No writer persists userdata on an embedded file (SetRDKDocumentInformation calls
    // ON_EmbeddedFile::Write, never WriteObject): it could not be carried, so refuse it.
    if (source.FirstUserData()) throw std::runtime_error("embedded file userdata is not mirrored");
    const size_t compressed = source.CompressedLength();
    std::string tried;
    for (const int version : {archive_3dm_version, 5}) {
        ON_Write3dmBufferArchive out(0, max_stream, version, ON::Version());
        if (!source.Write(out)) throw std::runtime_error("mirror cannot serialize an embedded file");
        // MEASURED: Read applies ON_FileSystemPath::CleanPath to the stored name ("C:/a/b.bin"
        // reads back "/a/b.bin" on Linux): keep the name exactly as the source writes it.
        ON_wString name;
        ON_Read3dmBufferArchive names(out.SizeOfArchive(), out.Buffer(), false, version, ON::Version());
        if (!names.ReadString(name)) throw std::runtime_error("mirror cannot read an embedded file name");
        auto file = std::make_unique<ON_EmbeddedFile>();
        ON_Read3dmBufferArchive in(out.SizeOfArchive(), out.Buffer(), false, version, ON::Version());
        if (!file->Read(in) || file->Error() || in.CurrentPosition() != out.SizeOfArchive())
            throw std::runtime_error("mirror cannot read an embedded file");
        if (compressed == 0) {
            // Loaded, not read, at the source: load the same bytes the same way.
            ON_Buffer buffer;
            if (!file->SaveToBuffer(buffer) || !buffer.SeekFromStart(0) || !file->LoadFromBuffer(buffer))
                throw std::runtime_error("mirror cannot reload an embedded file");
        }
        file->SetFilename(name);                            // exact, not cleaned
        if (file->CompressedLength() != compressed) {
            tried += (tried.empty() ? "" : ", ") + std::to_string(file->CompressedLength());
            continue;
        }
        if (!file->SetId(source.Id())) throw std::runtime_error("mirror cannot preserve an embedded file id");
        if (source.NameIsSet() && !file->SetName(source.NameAsPointer()))
            throw std::runtime_error("mirror cannot preserve an embedded file name");
        return file;
    }
    throw std::runtime_error("embedded file compressed length is not reproducible exactly (source " +
                             std::to_string(compressed) + "; archive families give " + tried + ")");
}

// MEASURED from source (opennurbs_extensions.cpp PopulateRDKComponents/UpdateRDKUserData,
// opennurbs_render_content.cpp): a render content is a model component the reader creates
// from the RDK document XML (NewRenderContentFromNode, then its name made unused); its state
// is its XML node hierarchy, one ON_RenderContent per <material>/<environment>/<texture>
// node, plus the component identity. Every writer replaces the content sections of the RDK
// document XML with the components (CreateXMLFromRenderContent), writing each one's XML after
// copying its component name and id into its instance-name/instance-id
// (SetRenderContentNodeRecursive), recursively over the children. ON_RenderContent has no
// archive Write: the mirror carries the host's own text of the hierarchy (the virtual
// XML(true), the form SetXML reads and every writer emits) and the identity of the content
// and of each child, which may differ from the instance-name/instance-id held in the XML.
// MEASURED (opennurbs_xml.cpp ConvertDoubleToString): that text holds numbers as %.15g, the
// precision every writer persists; the RDK document XML already crosses in the same form.
bool child_has_userdata(const ON_RenderContent& rc) {
    auto it = rc.GetChildIterator();
    for (const ON_RenderContent* child = it.GetNextChild(); child; child = it.GetNextChild())
        if (child->FirstUserData() || child_has_userdata(*child)) return true;
    return false;
}

const ON_RenderContent& render_content(const ON_ModelComponent& component) {
    const auto* rc = dynamic_cast<const ON_RenderContent*>(&component);
    if (!rc) throw std::runtime_error("unsupported native render content component");
    // No writer persists userdata on a render content or on any of its children: every writer
    // emits only the XML (CreateXMLFromRenderContent -> SetRenderContentNodeRecursive), and
    // the reader builds contents from that XML alone. MEASURED (nwm_test_render_content_same_runtime):
    // a native write and read loses it, so it could not be carried; refuse it by name.
    if (rc->FirstUserData() || child_has_userdata(*rc)) throw std::runtime_error("render content userdata is not mirrored");
    return *rc;
}

// Children of a content, depth first: identity of each, as the component holds it.
void content_children(Bytes& out, const ON_RenderContent& rc) {
    auto it = rc.GetChildIterator();
    for (const ON_RenderContent* child = it.GetNextChild(); child; child = it.GetNextChild()) {
        out.push_back('(');
        blob(out, id_bytes(child->Id()).data(), 36);
        const auto name = utf8(ON_wString(child->NameIsSet() ? child->NameAsPointer() : L""));
        out.push_back(child->NameIsSet() ? 1 : 0);
        blob(out, name.data(), name.size());
        content_children(out, *child);
        out.push_back(')');
    }
}

Bytes content_archive(const ON_RenderContent& rc) {
    Bytes out;
    const char* kind = dynamic_cast<const ON_RenderMaterial*>(&rc) ? "material"
                     : dynamic_cast<const ON_RenderEnvironment*>(&rc) ? "environment"
                     : dynamic_cast<const ON_RenderTexture*>(&rc) ? "texture" : nullptr;
    if (!kind) throw std::runtime_error("unsupported render content kind");
    blob(out, kind, std::strlen(kind));
    const auto xml = utf8(rc.XML(true));          // the owning runtime's own text
    blob(out, xml.data(), xml.size());
    out.push_back(rc.NameIsSet() ? 1 : 0);
    content_children(out, rc);
    return out;
}

void copy_identity(const ON_RenderContent& source, ON_RenderContent& target) {
    if (!target.SetId(source.Id())) throw std::runtime_error("mirror cannot preserve a render content id");
    if (source.NameIsSet() ? !target.SetName(source.NameAsPointer()) : !target.ClearName())
        throw std::runtime_error("mirror cannot preserve a render content name");
    auto from = source.GetChildIterator();
    auto to = target.GetChildIterator();
    const ON_RenderContent* a = from.GetNextChild();
    ON_RenderContent* b = to.GetNextChild();
    for (; a && b; a = from.GetNextChild(), b = to.GetNextChild()) copy_identity(*a, *b);
    if (a || b) throw std::runtime_error("mirror render content children changed");
}

std::unique_ptr<ON_ModelComponent> copy_render_content(const ON_ModelComponent& live) {
    const auto& source = render_content(live);
    const auto make = [&]() -> std::unique_ptr<ON_RenderContent> {
        if (dynamic_cast<const ON_RenderMaterial*>(&source)) return std::make_unique<ON_RenderMaterial>();
        if (dynamic_cast<const ON_RenderEnvironment*>(&source)) return std::make_unique<ON_RenderEnvironment>();
        if (dynamic_cast<const ON_RenderTexture*>(&source)) return std::make_unique<ON_RenderTexture>();
        throw std::runtime_error("unsupported render content kind");
    };
    // SetXML (our runtime) builds the children exactly as the reader's
    // NewRenderContentFromNode does, then takes name and id from the XML. MEASURED
    // (opennurbs_xml.cpp): ON_XMLNode::ReadFromStream ATTACHES each attribute at the front of
    // the node's property list (AttachProperty) while a node copy keeps the order, so one
    // read of the text reverses the attribute order of every node -- and the text every
    // writer emits follows that order. Read twice: the order the source holds.
    auto reversed = make();
    if (!reversed->SetXML(source.XML(true)))
        throw std::runtime_error("mirror cannot read a render content's XML");
    auto rc = make();
    if (!rc->SetXML(reversed->XML(true)))
        throw std::runtime_error("mirror cannot read a render content's XML");
    copy_identity(source, *rc);
    return rc;
}

// The comparison archive of a carried component.
Bytes component_archive(const ComponentTable& table, const ON_ModelComponent& component) {
    if (table.type == ON_ModelComponent::Type::RenderContent) return content_archive(render_content(component));
    if (table.type != ON_ModelComponent::Type::EmbeddedFile) return serialize(component, true, nullptr, true);
    const auto& file = embedded_file(component);
    Bytes out = serialize(file, true);
    const uint64_t compressed = file.CompressedLength();
    u32(out, static_cast<uint32_t>(compressed)); u32(out, static_cast<uint32_t>(compressed >> 32));
    return out;
}

std::unique_ptr<ON_ModelComponent> copy_component(const ComponentTable& table, const ON_ModelComponent& live) {
    if (table.type == ON_ModelComponent::Type::EmbeddedFile) return copy_embedded_file(live);
    if (table.type == ON_ModelComponent::Type::RenderContent) return copy_render_content(live);
    // MEASURED (opennurbs_bitmap.cpp): ON_Bitmap is registered as ON_VIRTUAL_OBJECT_IMPLEMENT(
    // ON_Bitmap, ON_Object, ...), so the class registry does not know it is a model component
    // and ON_ModelComponent::Cast refuses every image (an embedded bitmap made a document
    // holding one unbuildable). Cast through ON_Bitmap, which the C++ type makes a component.
    if (table.type == ON_ModelComponent::Type::Image) return materialize<ON_Bitmap>(live, nullptr, true);
    return materialize<ON_ModelComponent>(live, nullptr, true);
}

std::vector<const ON_DimStyle*> dimstyles(const ONX_Model& model) {
    std::vector<const ON_DimStyle*> out;
    ONX_ModelComponentIterator it(model, ON_ModelComponent::Type::DimStyle);
    for (auto ref = it.FirstComponentReference(); !ref.IsEmpty(); ref = it.NextComponentReference()) {
        const auto* style = dynamic_cast<const ON_DimStyle*>(ref.ModelComponent());
        if (!style) throw std::runtime_error("unsupported native dimension style component");
        out.push_back(style);
    }
    return out;
}

// OURS: a minimal complete V8 file, not a table prefix followed by ReadObject.
// MEASURED: Internal_Write3dmDimStyleOverrides requires the parent in Manifest().
// Keep all owning-runtime objects behind virtual Duplicate/Write; parent styles enter
// our model only through their standalone CRC-checked archive. In particular, neither
// DimensionStyle(parent) nor ONX_Model::Write is ever called on live state.
Bytes annotation_archive(const ON_Annotation& source, const ONX_Model& live, bool canonical) {
    const ON_UUID parent_id = source.DimensionStyleId();
    const ON_DimStyle* parent = nullptr;
    for (const auto* candidate : dimstyles(live)) {
        if (candidate->Id() != parent_id) continue;
        if (parent) throw std::runtime_error("annotation override parent dimstyle is ambiguous");
        parent = candidate;
    }
    if (!parent) {
        // System parents are immutable SDK constants; they need not be live table rows.
        const auto& system = ON_DimStyle::SystemDimstyleFromId(parent_id);
        if (ON_UuidIsNil(parent_id) || system.Id() != parent_id)
            throw std::runtime_error("annotation override parent dimstyle is missing from source model");
        parent = &system;
    }
    if (parent->IsDeleted() || parent->ParentIdIsNotNil() || parent->HasOverrides())
        throw std::runtime_error("annotation override parent dimstyle is not a plain active parent");
    auto style = materialize<ON_DimStyle>(*parent, nullptr, true);
    // A private one-style table has index zero; the source table is never changed.
    // UUID references, not source table indices, identify the annotation parent.
    if (!style->SetIndex(0)) throw std::runtime_error("mirror cannot index private parent dimstyle");
    ONX_Model private_model;
    auto ref = private_model.AddModelComponentForExperts(style.get(), true, false, false);
    if (ref.IsEmpty()) throw std::runtime_error("mirror cannot retain private parent dimstyle");
    style.release();
    if (ref.ModelComponent()->Id() != parent_id)
        throw std::runtime_error("mirror private parent dimstyle identity changed");
    std::unique_ptr<ON_Object> copy(source.Duplicate());
    if (!copy) throw std::runtime_error("mirror annotation duplication failed");
    carry_userdata(source, *copy, true);
    Archive archive(canonical);
    const auto require = [](bool ok) {
        if (!ok) throw std::runtime_error("mirror annotation context archive failed or exceeded limit");
    };
    // Same table order as ONX_Model::Write, without its RDK/revision mutations.
    require(archive.Write3dmStartSection(archive_3dm_version, "Narwhal3D private annotation transfer"));
    require(archive.Write3dmProperties(private_model.m_properties));
    require(archive.Write3dmSettings(private_model.m_settings));
    require(archive.BeginWrite3dmBitmapTable());
    require(archive.EndWrite3dmBitmapTable());
    require(archive.BeginWrite3dmTextureMappingTable());
    require(archive.EndWrite3dmTextureMappingTable());
    require(archive.BeginWrite3dmMaterialTable());
    require(archive.EndWrite3dmMaterialTable());
    require(archive.BeginWrite3dmLinetypeTable());
    require(archive.EndWrite3dmLinetypeTable());
    require(archive.BeginWrite3dmLayerTable());
    ON_Layer private_layer(ON_Layer::Default);
    require(private_layer.SetId(ON_UuidFromString("4d7e7f4a-a82d-4cad-9d48-0a6828e47210")));
    require(private_layer.SetIndex(0));
    require(archive.Write3dmLayer(private_layer));
    require(archive.EndWrite3dmLayerTable());
    require(archive.BeginWrite3dmGroupTable());
    require(archive.EndWrite3dmGroupTable());
    require(archive.BeginWrite3dmDimStyleTable());
    require(archive.Write3dmDimStyleComponent(ref));
    require(archive.EndWrite3dmDimStyleTable());
    require(archive.BeginWrite3dmLightTable());
    require(archive.EndWrite3dmLightTable());
    require(archive.BeginWrite3dmHatchPatternTable());
    require(archive.EndWrite3dmHatchPatternTable());
    require(archive.BeginWrite3dmInstanceDefinitionTable());
    require(archive.EndWrite3dmInstanceDefinitionTable());
    require(archive.BeginWrite3dmObjectTable());
    require(archive.Write3dmObject(*copy, nullptr));
    require(archive.EndWrite3dmObjectTable());
    require(archive.BeginWrite3dmHistoryRecordTable());
    require(archive.EndWrite3dmHistoryRecordTable());
    require(archive.Write3dmEndMark());
    const auto* data = static_cast<const unsigned char*>(archive.Buffer());
    Bytes out(data, data + archive.SizeOfArchive());
    canonicalize(out, archive.bookkeeping);
    return out;
}

std::unique_ptr<ON_Object> read_annotation(const ON_Annotation& source, const ONX_Model& live) {
    const auto bytes = annotation_archive(source, live, false);
    // A complete-file reader must discover the versions from its start/properties sections.
    ON_Read3dmBufferArchive archive(bytes.size(), bytes.data(), false, 0, 0);
    ONX_Model private_model;
    ON_wString read_messages;
    ON_TextLog read_log(read_messages);
    if (!private_model.Read(archive, 0, 0, &read_log)) {
        const ON_String message(read_messages);
        throw std::runtime_error(std::string("mirror annotation model archive read failed (critical=") + std::to_string(archive.CriticalErrorCount()) + ", crc=" + std::to_string(archive.BadCRCCount()) + "): "
            + (message.Array() ? message.Array() : "no SDK diagnostic"));
    }
    const auto transferred = rows(private_model);
    if (transferred.size() != 1) throw std::runtime_error("mirror annotation model membership changed");
    const auto* annotation = ON_Annotation::Cast(transferred[0].geometry);
    if (!annotation || !annotation->HasDimensionStyleOverrides()
        || annotation->DimensionStyleId() != source.DimensionStyleId())
        throw std::runtime_error("mirror annotation override or parent identity lost");
    // Comparison uses the same manifest-bearing writer, so raw override flags and
    // values participate; the old standalone witness silently omitted all of them.
    // Both sides are written against the SOURCE parent: only the annotation varies.
    // MEASURED: the private model's parent is never the source parent byte-for-byte.
    // BeginRead3dmDimStyleTable (opennurbs_archive.cpp) calls SetUnitSystemFromContext
    // on every table dimstyle, and that never leaves None (falls back to Millimeters),
    // so a None-unit parent cannot survive a complete-file read. The mirror's own
    // parent is the separately transferred, separately compared dimstyle-table row;
    // the private parent exists only to carry the overrides and is discarded here.
    // The private model's annotation was read from a version-80 archive: goo provenance and
    // userdata order are restored on our copy (as materialize does), then it must converge.
    std::unique_ptr<ON_Object> result(annotation->Duplicate());
    auto* copy = ON_Annotation::Cast(result.get());
    if (!copy) throw std::runtime_error("mirror private annotation duplication failed");
    restore_goo(source, *copy);
    restore_userdata_order(source, *copy);
    if (annotation_archive(*copy, live, true) != annotation_archive(source, live, true))
        throw std::runtime_error("mirror annotation override archive did not converge");
    return result;
}

// Plug-in user tables (e.g. RDK document data). POD + an onmemdup'd byte buffer: reading
// either runtime's entry copies no reference-counted state.
Bytes plugin_data(const ONX_Model_UserData& entry) {
    Bytes out;
    u32(out, entry.m_goo.m_typecode);
    u32(out, static_cast<uint32_t>(entry.m_goo.m_value));
    u32(out, entry.m_usertable_3dm_version);
    u32(out, entry.m_usertable_opennurbs_version);
    if (entry.m_goo.m_value > 0 && entry.m_goo.m_goo) append(out, entry.m_goo.m_goo, static_cast<size_t>(entry.m_goo.m_value));
    return out;
}

// The RDK document XML (sun, ground plane, safe frame, dithering, skylight, linear workflow,
// render channels, post effects, ... and the content sections), as our runtime holds it: the
// host snapshot's section 4 read by ON_XMLNode::ReadFromStream, or the mirror's copy of it.
// MEASURED (test_render_settings_reach_the_digest): ON_3dmSettings::Write omits it, so a
// render setting held only in this XML reached no record. The content sections are kept:
// every writer replaces them from the render content components (each its own record), so
// they are derived there; both sides hold the same snapshot text and any change rebuilds.
Bytes rdk_document_xml(const ONX_Model& doc) {
    return utf8(ON_GetRdkDocNode(doc.m_settings.m_RenderSettings).String());
}

// `document` supplies settings/properties/document strings: the model itself for a mirror,
// or a model OUR runtime built from the host-runtime snapshot (host_snapshot) of the live document.
// `with_document` false omits that record (a partial stream); `only` limits the OBJECT
// records to those ids (a partial publication stream). Tables are always complete.
Bytes records(const ONX_Model& model, const ONX_Model* document = nullptr,
              const std::set<std::string>* only = nullptr, bool with_document = true) {
    const ONX_Model& doc = document ? *document : model;
    const auto layer_list = layers(model);
    const auto style_list = dimstyles(model);
    const auto row_list = rows(model);
    Bytes out;
    append(out, "NWMRC01\0", 8);
    u32(out, 0);                            // record count, patched below
    uint32_t count = 0;
    if (with_document) {
        ++count;
        out.push_back(3); out.push_back(4);
        field(out, 11, archive_value(doc.m_settings, true));
        {
            // OURS: the path a file was READ FROM (TCODE_PROPERTIES_AS_FILE_NAME) is reader
            // metadata, not document content; MEASURED it is the only properties difference
            // between a native read and rhino3dm's read of the same file. Our runtime's copy.
            ON_3dmProperties properties(doc.m_properties);
            properties.m_3dmArchiveFullPathName = ON_wString::EmptyString;
            field(out, 12, archive_value(properties, true));
        }
        field(out, 5, document_strings(doc));
        field(out, 15, rdk_document_xml(doc));
    }
    for (const auto* layer : layer_list) {
        ++count;
        out.push_back(1); out.push_back(6);
        field(out, 1, id_bytes(layer->Id()));
        // NameAsPointer: Name() returns an ON_wString COPY, and copying a string owned by
        // the other runtime touches its refcount/empty sentinel (MEASURED crash class).
        field(out, 2, utf8(ON_wString(layer->NameIsSet() ? layer->NameAsPointer() : L"")));
        field(out, 3, i32(layer->Index()));
        field(out, 9, ON_UuidIsNil(layer->ParentLayerId()) ? Bytes() : id_bytes(layer->ParentLayerId()));
        Bytes strings; user_strings(strings, *layer, 0);
        field(out, 5, strings);
        field(out, 10, serialize(*layer, true, nullptr, true));
    }
    for (const auto* style : style_list) {
        ++count;
        out.push_back(4); out.push_back(4);
        char synthetic[37] = {};             // identified by index (see serialize_without_id)
        std::snprintf(synthetic, sizeof synthetic, "00000000-0000-0000-0000-%012x", static_cast<unsigned>(style->Index()));
        field(out, 1, Bytes(synthetic, synthetic + 36));
        field(out, 2, utf8(ON_wString(style->NameIsSet() ? style->NameAsPointer() : L"")));
        field(out, 3, i32(style->Index()));
        field(out, 10, serialize_without_id(*style));
    }
    for (const auto& table : kComponentTables) {
        for (const auto* component : components(model, table.type)) {
            ++count;
            out.push_back(6); out.push_back(5);
            field(out, 1, component_id(table, *component));
            field(out, 14, Bytes(table.name, table.name + std::strlen(table.name)));
            field(out, 2, utf8(ON_wString(component->NameIsSet() ? component->NameAsPointer() : L"")));
            field(out, 3, i32(component->Index()));
            // The index a component holds must be the one its model's manifest assigned it
            // (references resolve through the manifest); an index the manifest does not
            // know is a corrupt copy, never a record.
            if (component->Index() != ON_UNSET_INT_INDEX &&
                model.Manifest().ItemFromIndex(table.type, component->Index()).Id() != component->Id())
                throw std::runtime_error(std::string(table.name) + " " + std::to_string(component->Index()) +
                                         " is not at its index in the model manifest");
            try {
                field(out, 10, component_archive(table, *component));
            } catch (const std::exception& exc) {
                throw std::runtime_error(std::string(exc.what()) + " (" + table.name + " " +
                                         std::to_string(component->Index()) + ")");
            }
        }
    }
    for (int i = 0; i < model.m_userdata_table.Count(); ++i) {
        const auto* entry = model.m_userdata_table[i];
        if (!entry) throw std::runtime_error("null plug-in user table entry");
        ++count;
        out.push_back(5); out.push_back(2);
        field(out, 1, id_bytes(entry->m_uuid));
        // OURS: the RDK document entry is DERIVED state -- MEASURED (ONX_Model::Write ->
        // UpdateRDKUserData) every writer, in either runtime, regenerates it from the
        // render settings (already in the settings record), render content and mesh
        // modifiers. Its raw bytes differ between "as read" and "after a write" by design.
        static const ON_UUID rdk = ON_UuidFromString("16592d58-4a2f-401d-bf5e-3b87741c1b1b");
        field(out, 13, entry->m_uuid == rdk ? Bytes{'d', 'e', 'r', 'i', 'v', 'e', 'd'} : plugin_data(*entry));
    }
    for (const auto& row : row_list) {
        const auto& a = *row.attributes;
        const auto id = id_bytes(a.m_uuid);
        if (only && !only->count(std::string(id.begin(), id.end()))) continue;
        ++count;
        out.push_back(2); out.push_back(8);
        field(out, 1, id);
        field(out, 2, utf8(a.m_name));
        field(out, 3, i32(a.m_layer_index));
        const auto layer_ref = model.ComponentFromIndex(ON_ModelComponent::Type::Layer, a.m_layer_index);
        field(out, 4, layer_ref.IsEmpty() ? Bytes() : id_bytes(layer_ref.ModelComponent()->Id()));
        Bytes strings; user_strings(strings, *row.geometry, 0); user_strings(strings, a, 1);
        field(out, 5, strings);
        const auto* cls = row.geometry->ClassId();
        std::string class_text = std::string(cls ? cls->ClassName() : "?") + " ";
        if (cls) { char u[37] = {}; ON_UuidToString(cls->Uuid(), u); class_text += u; }
        field(out, 6, Bytes(class_text.begin(), class_text.end()));
        field(out, 7, serialize(*row.geometry, true, &model, true));
        field(out, 8, serialize(a, true, nullptr, true));
    }
    for (int i = 0; i < 4; ++i) out[8 + i] = static_cast<unsigned char>(count >> (8 * i));
    return out;
}

Bytes ids(const ONX_Model& model) {
    Bytes out;
    for (const auto& row : rows(model)) { auto id = id_bytes(row.attributes->m_uuid); append(out, id.data(), id.size()); }
    return out;
}

struct Mirror {
    std::shared_ptr<ONX_Model> model;
    std::vector<std::string> uncarried;     // live tables this mirror does NOT carry
    unsigned long long generation = 0, rebuilds = 0, publications = 0;
    std::string last_report;
    NwmCache* cache = nwm_cache_new();      // Rust-owned per-id digests of the MIRROR side
    std::string fingerprint;                // live document-state fingerprint at the last check
    unsigned long long full_period = 64, since_full = 0;
    uint64_t facade_token = 0;              // owned C facade handle when opened via read()
    // Every access to the mirror holds this lock (lock_mirror / without_gil); mutators and
    // ONX_Model::Write (const, but UpdateRDKUserData and NewRevision change the model) hold it
    // exclusively. The Mirror itself lives as long as its capsule, and every caller holds a
    // strong reference to the capsule for the whole call, so it cannot be freed meanwhile.
    std::shared_mutex lock;
    Mirror() = default;
    Mirror(const Mirror&) = delete;
    Mirror& operator=(const Mirror&) = delete;
    ~Mirror() {
        if (facade_token != 0) (void)narwhal_owned_mirror_facade_close_v1(facade_token);
        nwm_cache_free(cache);
    }
};

void append_object(ONX_Model& mirror, const Row& row, const ONX_Model* source = nullptr) {
    auto geometry = materialize<ON_Geometry>(*row.geometry, source, true);
    auto attributes = materialize<ON_3dmObjectAttributes>(*row.attributes, nullptr, true);
    // Same-identity transfer, not a merge: the managed convenience insertion calls
    // UpdateReferencedComponents, replacing material indices and dropping groups
    // absent from this discardable model (opennurbs_3dm_attributes.cpp). Keep the
    // original references; uncarried-table writer refusal remains independent.
    if (ON_UuidIsNil(attributes->m_uuid))
        throw std::runtime_error("mirror refused an object without an identity");
    std::unique_ptr<ON_ModelGeometryComponent> component(ON_ModelGeometryComponent::CreateForExperts(
        true, geometry.get(), true, attributes.get(), nullptr));
    if (!component) throw std::runtime_error("mirror refused an object component");
    // The component now owns both allocations, including on insertion failure.
    geometry.release(); attributes.release();
    auto ref = mirror.AddModelComponentForExperts(component.get(), true, false, false);
    if (ref.IsEmpty()) throw std::runtime_error("mirror refused an object");
    component.release();
}

// MEASURED (opennurbs_3dm_settings.cpp): settings archive the userdata of the render settings
// and of every named and current view's viewport (WriteObjectUserData), so goo there keeps
// its provenance in a file -- but our Read stamps it with the reading archive's version and
// reverses each list, and an assignment (ON_Object::CopyUserData, which attaches by
// prepending) reverses each list again. Both sides of the settings record come from such a
// copy, so only restoring them keeps the provenance and order every writer persists.
void restore_settings(const ON_3dmSettings& from, ON_3dmSettings& to) {
    restore_nested(&from.m_RenderSettings, &to.m_RenderSettings);
    const std::pair<const ON_ClassArray<ON_3dmView>*, ON_ClassArray<ON_3dmView>*> views[] = {
        {&from.m_named_views, &to.m_named_views}, {&from.m_views, &to.m_views}};
    for (const auto& [a, b] : views)
        if (a->Count() == b->Count())
            for (int i = 0; i < b->Count(); ++i) restore_nested(&(*a)[i].m_vp, &(*b)[i].m_vp);
}

// MEASURED (opennurbs_archive_manifest.cpp ON_ComponentManifestTableIndex::RemoveItem): removing
// an indexed component nulls its manifest slot and frees its id and name; the next component
// takes the index limit (Internal_AddModelComponent). A live table with deleted entries (the
// SDK's Groups.Delete, Layers.Delete, ...) therefore holds index gaps, and only the gap itself
// survives. A placeholder of the table's type, added and removed, reproduces each gap exactly:
// the mirror's manifest then assigns every carried component the index the live document gave
// it. Trailing gaps are not reproduced: nothing follows them, and no writer persists an index.
void reserve_index_gaps(ONX_Model& mirror, ON_ModelComponent::Type type, unsigned limit, const char* name) {
    while (mirror.ComponentIndexLimit(type) < limit) {
        const unsigned before = mirror.ComponentIndexLimit(type);
        auto placeholder = std::make_unique<ON_ModelComponent>(type);
        placeholder->SetId();
        auto ref = mirror.AddModelComponentForExperts(placeholder.get(), true, true, true);
        if (ref.IsEmpty()) throw std::runtime_error(std::string("mirror cannot reserve a ") + name + " index gap");
        placeholder.release();
        const ON_UUID id = ref.ModelComponent()->Id();
        ref = ON_ModelComponentReference::Empty;
        if (mirror.RemoveModelComponent(type, id).IsEmpty() || mirror.ComponentIndexLimit(type) != before + 1)
            throw std::runtime_error(std::string("mirror cannot reserve a ") + name + " index gap");
    }
    if (mirror.ComponentIndexLimit(type) != limit)
        throw std::runtime_error(std::string(name) + " index gaps are not mirrored yet");
}

std::unique_ptr<ONX_Model> build_model(const ONX_Model& live, const ONX_Model& doc) {
    auto mirror = std::make_unique<ONX_Model>();
    // `doc` is OUR runtime's model: plain copies are safe here (never live memory).
    mirror->m_settings = doc.m_settings;
    restore_settings(doc.m_settings, mirror->m_settings);
    mirror->m_properties = doc.m_properties;
    {
        ON_ClassArray<ON_UserString> strings;
        doc.GetDocumentUserStrings(strings);
        for (int i = 0; i < strings.Count(); ++i) {
            const ON_wString key(static_cast<const wchar_t*>(strings[i].m_key));
            const ON_wString value(static_cast<const wchar_t*>(strings[i].m_string_value));
            if (!mirror->SetDocumentUserString(key, value)) throw std::runtime_error("mirror refused a document user string");
        }
    }
    for (const auto* live_layer : layers(live)) {
        auto layer = materialize<ON_Layer>(*live_layer, nullptr, true);
        // MEASURED: the archive does not carry the model index (it reads back unset);
        // the model assigns the next index. A live table with deleted layers has gaps.
        // MEASURED: AddManagedModelComponent calls ON_Layer::UpdateReferencedComponents,
        // which substitutes default materials when their table is not carried. This is
        // a same-identity copy, not a merge. Keep references intact; do not claim their
        // target tables are owned. Require contiguous indices before expert insertion.
        if (live_layer->Index() < 0) throw std::runtime_error("mirror cannot preserve a layer index");
        reserve_index_gaps(*mirror, ON_ModelComponent::Type::Layer, static_cast<unsigned>(live_layer->Index()), "layer");
        if (!layer->SetIndex(live_layer->Index()))
            throw std::runtime_error("mirror cannot preserve a layer index");
        auto ref = mirror->AddModelComponentForExperts(layer.get(), true, false, false);
        if (ref.IsEmpty()) throw std::runtime_error("mirror refused a layer");
        layer.release();
        if (ref.ModelComponent()->Index() != live_layer->Index())
            throw std::runtime_error("layer index gaps are not mirrored yet");
    }
    for (const auto* live_style : dimstyles(live)) {
        auto style = materialize<ON_DimStyle>(*live_style, nullptr, true);
        if (live_style->Index() < 0) throw std::runtime_error("mirror cannot preserve a dimension style index");
        reserve_index_gaps(*mirror, ON_ModelComponent::Type::DimStyle, static_cast<unsigned>(live_style->Index()), "dimension style");
        auto ref = mirror->AddManagedModelComponent(style.get(), false);
        if (ref.IsEmpty()) throw std::runtime_error("mirror refused a dimension style");
        style.release();
        if (ref.ModelComponent()->Index() != live_style->Index())
            throw std::runtime_error("dimension style index gaps are not mirrored yet");
    }
    for (const auto& table : kComponentTables) {
        for (const auto* live_component : components(live, table.type)) {
            auto component = copy_component(table, *live_component);
            if (live_component->Index() == ON_UNSET_INT_INDEX) {
                // Unindexed tables (history records): same identity, no index to keep.
                auto ref = mirror->AddModelComponentForExperts(component.get(), true, false, false);
                if (ref.IsEmpty()) throw std::runtime_error(std::string("mirror refused a ") + table.name);
                component.release();
                continue;
            }
            // Same-identity copy with the live index (references elsewhere use it); a
            // table with deleted entries has index gaps, reproduced exactly (reserve_index_gaps).
            if (live_component->Index() < 0)
                throw std::runtime_error(std::string("mirror cannot preserve a ") + table.name + " index");
            reserve_index_gaps(*mirror, table.type, static_cast<unsigned>(live_component->Index()), table.name);
            if (!component->SetIndex(live_component->Index()))
                throw std::runtime_error(std::string("mirror cannot preserve a ") + table.name + " index");
            auto ref = mirror->AddModelComponentForExperts(component.get(), true, false, false);
            if (ref.IsEmpty()) throw std::runtime_error(std::string("mirror refused a ") + table.name);
            component.release();
            if (const auto* rc = ON_RenderContent::Cast(ref.ModelComponent())) SetModel(*rc, *mirror);
            if (ref.ModelComponent()->Index() != live_component->Index())
                throw std::runtime_error(std::string(table.name) + " index gaps are not mirrored yet");
        }
    }
    for (int i = 0; i < live.m_userdata_table.Count(); ++i) {
        if (!live.m_userdata_table[i]) throw std::runtime_error("null plug-in user table entry");
        // Our runtime's copy constructor: POD fields + ON_3dmGoo::operator= (onmemdup).
        mirror->m_userdata_table.Append(new ONX_Model_UserData(*live.m_userdata_table[i]));
    }
    for (const auto& row : rows(live)) append_object(*mirror, row, &live);
    return mirror;
}

std::string log_string(const ON_wString& text) {
    const ON_String s(text);
    return s.Array() ? std::string(s.Array(), static_cast<size_t>(s.Length())) : std::string("(no openNURBS log)");
}

struct Owned {
    NwmBuffer b{nullptr, 0};
    ~Owned() { nwm_free(b); }
    std::string text() const { return b.ptr ? std::string(reinterpret_cast<const char*>(b.ptr), b.len) : std::string(); }
};

}  // namespace

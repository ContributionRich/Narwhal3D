// SPDX-License-Identifier: GPL-3.0-or-later
/*
 * A1 tables: openNURBS SDK glue for exact archive-backed layer snapshot and
 * private layer-table replacement with hierarchy and index gaps.
 *
 * Uses direct same-runtime openNURBS SDK operations (ONX_Model, ON_Layer,
 * ON_Read3dmBufferArchive, ON_Write3dmBufferArchive) and placeholder add+remove
 * manifest gap logic. No CPython initialization or Python callbacks.
 */

#if defined(__has_include)
#if __has_include("opennurbs.h")
#include "opennurbs.h"
#elif __has_include("../lib/opennurbs/opennurbs.h")
#include "../lib/opennurbs/opennurbs.h"
#elif __has_include("lib/opennurbs/opennurbs.h")
#include "lib/opennurbs/opennurbs.h"
#else
#error "opennurbs.h not found in include paths"
#endif
#else
#include "opennurbs.h"
#endif

#include "include/layer_archive.h"

#include <algorithm>
#include <array>
#include <cstddef>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <limits>
#include <memory>
#include <stdexcept>
#include <string>
#include <utility>
#include <vector>

#if defined(_WIN32)
#define NLAR_CPP_EXPORT extern "C" __declspec(dllexport)
#else
#define NLAR_CPP_EXPORT extern "C" __attribute__((visibility("default")))
#endif

namespace narwhal::layer_archive {
namespace {

constexpr int kArchive3dmVersion = 80;
using Bytes = std::vector<uint8_t>;

void uuid_to_bytes(const ON_UUID& id, uint8_t out[16]) {
    out[0] = static_cast<uint8_t>((id.Data1 >> 24) & 0xFFu);
    out[1] = static_cast<uint8_t>((id.Data1 >> 16) & 0xFFu);
    out[2] = static_cast<uint8_t>((id.Data1 >> 8) & 0xFFu);
    out[3] = static_cast<uint8_t>(id.Data1 & 0xFFu);
    out[4] = static_cast<uint8_t>((id.Data2 >> 8) & 0xFFu);
    out[5] = static_cast<uint8_t>(id.Data2 & 0xFFu);
    out[6] = static_cast<uint8_t>((id.Data3 >> 8) & 0xFFu);
    out[7] = static_cast<uint8_t>(id.Data3 & 0xFFu);
    std::memcpy(out + 8, id.Data4, 8);
}

ON_UUID bytes_to_uuid(const uint8_t in[16]) {
    ON_UUID id = ON_nil_uuid;
    id.Data1 = (static_cast<unsigned int>(in[0]) << 24)
             | (static_cast<unsigned int>(in[1]) << 16)
             | (static_cast<unsigned int>(in[2]) << 8)
             | static_cast<unsigned int>(in[3]);
    id.Data2 = static_cast<unsigned short>(
        (static_cast<unsigned int>(in[4]) << 8) | static_cast<unsigned int>(in[5]));
    id.Data3 = static_cast<unsigned short>(
        (static_cast<unsigned int>(in[6]) << 8) | static_cast<unsigned int>(in[7]));
    std::memcpy(id.Data4, in + 8, 8);
    return id;
}

std::array<uint8_t, 4> color_to_rgba(const ON_Color& c) {
    return {
        static_cast<uint8_t>(c.Red()),
        static_cast<uint8_t>(c.Green()),
        static_cast<uint8_t>(c.Blue()),
        static_cast<uint8_t>(c.Alpha()),
    };
}

ON_Color rgba_to_color(const uint8_t rgba[4]) {
    return ON_Color(
        static_cast<int>(rgba[0]),
        static_cast<int>(rgba[1]),
        static_cast<int>(rgba[2]),
        static_cast<int>(rgba[3]));
}

std::string to_utf8(const ON_wString& text) {
    const ON_String s(text);
    if (!s.Array() || s.Length() <= 0) {
        return {};
    }
    return std::string(s.Array(), static_cast<size_t>(s.Length()));
}

ON_wString to_wide(const std::string& utf8_text) {
    if (utf8_text.empty()) {
        return ON_wString::EmptyString;
    }
    return ON_wString(utf8_text.c_str());
}

bool is_unknown_userdata(const ON_UserData& item) {
    return item.IsUnknownUserData()
        || dynamic_cast<const ON_UnknownUserData*>(&item) != nullptr;
}

std::unique_ptr<ON_UnknownUserData> clone_unknown_userdata(const ON_UserData& item) {
    const auto* from = dynamic_cast<const ON_UnknownUserData*>(&item);
    if (!from) {
        throw std::runtime_error("unknown native userdata has an unexpected class");
    }
    if (from->m_sizeof_buffer < 0
        || (from->m_sizeof_buffer > 0 && !from->m_buffer)
        || static_cast<size_t>(from->m_sizeof_buffer) > NLAR_MAX_ARCHIVE_BYTES) {
        throw std::runtime_error("unknown native userdata has an invalid payload");
    }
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
        if (!goo->m_buffer) {
            throw std::bad_alloc();
        }
        std::memcpy(goo->m_buffer, from->m_buffer, static_cast<size_t>(from->m_sizeof_buffer));
        goo->m_sizeof_buffer = from->m_sizeof_buffer;
    }
    return goo;
}

void validate_unknown_userdata_budget(const ON_Object& source, size_t budget) {
    size_t total = 0;
    for (const auto* item = source.FirstUserData(); item; item = item->Next()) {
        if (!is_unknown_userdata(*item)) {
            continue;
        }
        const auto* from = dynamic_cast<const ON_UnknownUserData*>(item);
        if (!from) {
            throw std::runtime_error("unknown native userdata has an unexpected class");
        }
        if (ON_UuidIsNil(from->m_userdata_uuid)
            || ON_UuidIsNil(from->m_application_uuid)
            || from->m_3dm_version <= 3
            || (from->m_3dm_version > 5 && from->m_3dm_version < 50)
            || from->m_3dm_opennurbs_version_number < 200701010u) {
            throw std::runtime_error("unknown userdata provenance cannot be archived faithfully");
        }
        if (from->m_sizeof_buffer < 0 || (from->m_sizeof_buffer > 0 && !from->m_buffer)) {
            throw std::runtime_error("unknown native userdata has an invalid payload");
        }
        const size_t sz = static_cast<size_t>(from->m_sizeof_buffer);
        if (sz > budget || total > budget - sz) {
            throw std::runtime_error("unknown userdata payload exceeds byte budget");
        }
        total += sz;
    }
}

// Carry source's top-level userdata (including copycount == 0 unknown userdata)
// onto target in source's exact original order.
void carry_userdata(const ON_Object& source, ON_Object& target, size_t budget) {
    validate_unknown_userdata_budget(source, budget);
    std::vector<ON_UserData*> order;
    std::vector<std::unique_ptr<ON_UnknownUserData>> clones;
    bool has_unknown = false;
    for (const auto* item = source.FirstUserData(); item; item = item->Next()) {
        if (is_unknown_userdata(*item)) {
            has_unknown = true;
            clones.push_back(clone_unknown_userdata(*item));
            order.push_back(clones.back().get());
            continue;
        }
        auto* copied = target.GetUserData(item->m_userdata_uuid);
        if (!copied) {
            throw std::runtime_error("native userdata cannot be duplicated");
        }
        copied->m_userdata_copycount = item->m_userdata_copycount;
        order.push_back(copied);
    }
    if (!has_unknown && order.size() < 2) {
        return;
    }
    std::vector<ON_UserData*> held;
    for (auto* u = target.FirstUserData(); u; u = u->Next()) {
        held.push_back(u);
    }
    std::vector<std::unique_ptr<ON_UserData>> owned_held;
    owned_held.reserve(held.size());
    for (auto* u : held) {
        if (!target.DetachUserData(u)) {
            for (auto& back : owned_held) {
                if (target.AttachUserData(back.get())) {
                    back.release();
                }
            }
            throw std::runtime_error("failed to detach duplicated userdata");
        }
        owned_held.emplace_back(u);
    }
    // Discard any copy-created unknown userdata not in `order`.
    for (auto& h : owned_held) {
        if (std::find(order.begin(), order.end(), h.get()) == order.end()) {
            h.reset();
        }
    }
    // AttachUserData prepends, so iterate in reverse order to match source order.
    for (auto it = order.rbegin(); it != order.rend(); ++it) {
        if (!target.AttachUserData(*it)) {
            throw std::runtime_error("failed to attach carried userdata");
        }
        for (auto& clone : clones) {
            if (clone.get() == *it) {
                clone.release();
            }
        }
        for (auto& h : owned_held) {
            if (h.get() == *it) {
                h.release();
            }
        }
    }
}

void restore_unknown_userdata_provenance(const ON_Object& source, ON_Object& target) {
    for (auto* item = target.FirstUserData(); item; item = item->Next()) {
        auto* goo = ON_UnknownUserData::Cast(item);
        if (!goo) {
            continue;
        }
        const auto* original =
            dynamic_cast<const ON_UnknownUserData*>(source.GetUserData(goo->m_userdata_uuid));
        if (!original
            || original->m_unknownclass_uuid != goo->m_unknownclass_uuid
            || original->m_sizeof_buffer != goo->m_sizeof_buffer
            || (goo->m_sizeof_buffer > 0
                && std::memcmp(original->m_buffer, goo->m_buffer, goo->m_sizeof_buffer) != 0)) {
            throw std::runtime_error("unknown userdata mutated during transfer");
        }
        goo->m_3dm_version = original->m_3dm_version;
        goo->m_3dm_opennurbs_version_number = original->m_3dm_opennurbs_version_number;
    }
}

// Restore m_3dm_version for ON_UnknownUserData items decoded purely from an
// archive buffer (where ReadObject overwrites m_3dm_version with the reading
// transport version). Walks actual TCODE_OPENNURBS_CLASS_USERDATA chunks via
// ON_Read3dmBufferArchive so opaque payload bytes cannot trigger false matches.
void restore_unknown_userdata_versions_from_bytes(ON_Object& obj, const Bytes& bytes) {
    bool has_goo = false;
    for (const auto* u = obj.FirstUserData(); u; u = u->Next()) {
        if (ON_UnknownUserData::Cast(u)) {
            has_goo = true;
            break;
        }
    }
    if (!has_goo) {
        return;
    }

    ON_Read3dmBufferArchive chunk_in(
        bytes.size(), bytes.data(), false, kArchive3dmVersion, ON::Version());
    unsigned int outer_tcode = 0;
    ON__INT64 outer_val = 0;
    if (!chunk_in.BeginRead3dmBigChunk(&outer_tcode, &outer_val)) {
        return;
    }
    if (outer_tcode == TCODE_OPENNURBS_CLASS) {
        for (;;) {
            unsigned int sub_tcode = 0;
            ON__INT64 sub_val = 0;
            if (!chunk_in.BeginRead3dmBigChunk(&sub_tcode, &sub_val)) {
                break;
            }
            if (sub_tcode == TCODE_OPENNURBS_CLASS_END) {
                (void)chunk_in.EndRead3dmChunk(true);
                break;
            }
            if (sub_tcode == TCODE_OPENNURBS_CLASS_USERDATA) {
                int major = 0;
                int minor = 0;
                if (chunk_in.Read3dmChunkVersion(&major, &minor) && major == 2) {
                    unsigned int hdr_tcode = 0;
                    ON__INT64 hdr_val = 0;
                    if (chunk_in.BeginRead3dmBigChunk(&hdr_tcode, &hdr_val)) {
                        if (hdr_tcode == TCODE_OPENNURBS_CLASS_USERDATA_HEADER) {
                            ON_UUID class_id = ON_nil_uuid;
                            ON_UUID item_id = ON_nil_uuid;
                            int copycount = 0;
                            ON_Xform xf = ON_Xform::IdentityTransformation;
                            ON_UUID app_id = ON_nil_uuid;
                            bool is_unknown = false;
                            int file_format_ver = 0;
                            bool ok = chunk_in.ReadUuid(class_id)
                                   && chunk_in.ReadUuid(item_id)
                                   && chunk_in.ReadInt(&copycount)
                                   && chunk_in.ReadXform(xf);
                            if (ok && minor >= 1) {
                                ok = chunk_in.ReadUuid(app_id);
                            }
                            if (ok && minor >= 2) {
                                ok = chunk_in.ReadBool(&is_unknown)
                                  && chunk_in.ReadInt(&file_format_ver);
                            }
                            if (ok && minor >= 2 && is_unknown && file_format_ver > 0) {
                                if (auto* goo = ON_UnknownUserData::Cast(obj.GetUserData(item_id))) {
                                    if (goo->m_unknownclass_uuid == class_id) {
                                        goo->m_3dm_version = file_format_ver;
                                    }
                                }
                            }
                        }
                        (void)chunk_in.EndRead3dmChunk(true);
                    }
                }
            }
            if (!chunk_in.EndRead3dmChunk(true)) {
                break;
            }
        }
    }
    (void)chunk_in.EndRead3dmChunk(true);
}

void restore_userdata_order(ON_Object& obj) {
    std::vector<ON_UserData*> items;
    for (ON_UserData* u = obj.FirstUserData(); u; u = u->Next()) {
        items.push_back(u);
    }
    if (items.size() < 2) {
        return;
    }
    std::vector<std::unique_ptr<ON_UserData>> detached;
    detached.reserve(items.size());
    for (ON_UserData* u : items) {
        if (!obj.DetachUserData(u)) {
            for (auto& d : detached) {
                if (obj.AttachUserData(d.get())) {
                    d.release();
                }
            }
            throw std::runtime_error("layer userdata detach failed");
        }
        detached.emplace_back(u);
    }
    // ReadObjectUserData calls AttachUserData (prepends), so detached holds items
    // in reverse write order. Attaching from front to back restores original order.
    for (auto& d : detached) {
        if (!obj.AttachUserData(d.get())) {
            throw std::runtime_error("layer userdata attach failed");
        }
        d.release();
    }
}

void restore_userdata_order_from_source(const ON_Object& source, ON_Object& target) {
    std::vector<ON_UserData*> order;
    for (const auto* item = source.FirstUserData(); item; item = item->Next()) {
        auto* match = target.GetUserData(item->m_userdata_uuid);
        if (!match) {
            return;
        }
        order.push_back(match);
    }
    size_t count = 0;
    for (const auto* u = target.FirstUserData(); u; u = u->Next()) {
        ++count;
    }
    if (count != order.size() || count < 2) {
        return;
    }
    std::vector<std::unique_ptr<ON_UserData>> detached;
    detached.reserve(order.size());
    for (ON_UserData* u : order) {
        if (!target.DetachUserData(u)) {
            for (auto& d : detached) {
                if (target.AttachUserData(d.get())) {
                    d.release();
                }
            }
            throw std::runtime_error("userdata detach failed");
        }
        detached.emplace_back(u);
    }
    for (auto it = detached.rbegin(); it != detached.rend(); ++it) {
        if (!target.AttachUserData(it->get())) {
            throw std::runtime_error("userdata attach failed");
        }
        it->release();
    }
}

Bytes serialize_object(const ON_Object& obj, size_t budget) {
    validate_unknown_userdata_budget(obj, budget);
    std::unique_ptr<ON_Object> copy(obj.Duplicate());
    if (!copy) {
        throw std::runtime_error("layer archive duplication failed");
    }
    carry_userdata(obj, *copy, budget);
    ON_Write3dmBufferArchive archive(0, budget, kArchive3dmVersion, ON::Version());
    if (!archive.WriteObject(*copy)) {
        throw std::runtime_error("layer archive WriteObject failed");
    }
    const size_t size = archive.SizeOfArchive();
    if (size > budget) {
        throw std::runtime_error("layer archive size exceeds limit");
    }
    const auto* ptr = static_cast<const uint8_t*>(archive.Buffer());
    if (size > 0 && !ptr) {
        throw std::runtime_error("layer archive buffer unavailable");
    }
    return Bytes(ptr, ptr + size);
}

template <class T>
std::unique_ptr<T> deserialize_object(const Bytes& bytes) {
    ON_Read3dmBufferArchive archive(
        bytes.size(), bytes.data(), false, kArchive3dmVersion, ON::Version());
    archive.SetReferencedComponentIndexMapping(false);
    ON_Object* raw = nullptr;
    const int rc = archive.ReadObject(&raw);
    std::unique_ptr<ON_Object> owned(raw);
    if (rc != 1 || !owned) {
        throw std::runtime_error("layer archive ReadObject failed");
    }
    T* typed = T::Cast(owned.get());
    if (!typed) {
        throw std::runtime_error("layer archive ReadObject produced unexpected class");
    }
    restore_unknown_userdata_versions_from_bytes(*typed, bytes);
    restore_userdata_order(*typed);
    owned.release();
    return std::unique_ptr<T>(typed);
}

template <class T>
std::unique_ptr<T> duplicate_with_userdata(const T& source) {
    validate_unknown_userdata_budget(source, NLAR_MAX_TOTAL_BYTES);
    std::unique_ptr<ON_Object> raw(source.Duplicate());
    if (!raw) {
        throw std::runtime_error("object duplication failed");
    }
    T* typed = T::Cast(raw.get());
    if (!typed) {
        throw std::runtime_error("object duplication produced unexpected class");
    }
    carry_userdata(source, *typed, NLAR_MAX_TOTAL_BYTES);
    raw.release();
    return std::unique_ptr<T>(typed);
}

void reserve_index_gaps(
    ONX_Model& target,
    ON_ModelComponent::Type type,
    unsigned limit,
    const char* table_name) {
    while (target.ComponentIndexLimit(type) < limit) {
        const unsigned before = target.ComponentIndexLimit(type);
        auto placeholder = std::make_unique<ON_ModelComponent>(type);
        placeholder->SetId();
        auto ref = target.AddModelComponentForExperts(placeholder.get(), true, true, true);
        if (ref.IsEmpty()) {
            throw std::runtime_error(std::string("cannot reserve ") + table_name + " index gap");
        }
        placeholder.release();
        const ON_UUID id = ref.ModelComponent()->Id();
        ref = ON_ModelComponentReference::Empty;
        if (target.RemoveModelComponent(type, id).IsEmpty()
            || target.ComponentIndexLimit(type) != before + 1) {
            throw std::runtime_error(std::string("cannot remove placeholder for ") + table_name);
        }
    }
    if (target.ComponentIndexLimit(type) != limit) {
        throw std::runtime_error(std::string(table_name) + " index limit mismatch");
    }
}

std::unique_ptr<ON_ModelComponent> copy_embedded_file(const ON_ModelComponent& live) {
    const auto* source = dynamic_cast<const ON_EmbeddedFile*>(&live);
    if (!source) {
        throw std::runtime_error("unsupported embedded file component");
    }
    if (source->Error()) {
        throw std::runtime_error("embedded file in error state cannot be transferred");
    }
    if (source->FirstUserData()) {
        throw std::runtime_error("embedded file userdata cannot be transferred");
    }
    const size_t compressed = source->CompressedLength();
    for (const int version : {kArchive3dmVersion, 5}) {
        ON_Write3dmBufferArchive out(0, NLAR_MAX_TOTAL_BYTES, version, ON::Version());
        if (!source->Write(out)) {
            throw std::runtime_error("failed to write embedded file");
        }
        ON_wString name;
        ON_Read3dmBufferArchive names(
            out.SizeOfArchive(), out.Buffer(), false, version, ON::Version());
        if (!names.ReadString(name)) {
            throw std::runtime_error("failed to read embedded file name");
        }
        auto file = std::make_unique<ON_EmbeddedFile>();
        ON_Read3dmBufferArchive in(
            out.SizeOfArchive(), out.Buffer(), false, version, ON::Version());
        if (!file->Read(in) || file->Error() || in.CurrentPosition() != out.SizeOfArchive()) {
            throw std::runtime_error("failed to read embedded file payload");
        }
        if (compressed == 0) {
            ON_Buffer buffer;
            if (!file->SaveToBuffer(buffer)
                || !buffer.SeekFromStart(0)
                || !file->LoadFromBuffer(buffer)) {
                throw std::runtime_error("failed to reload embedded file payload");
            }
        }
        file->SetFilename(name);
        if (file->CompressedLength() != compressed) {
            continue;
        }
        if (!file->SetId(source->Id())) {
            throw std::runtime_error("failed to preserve embedded file id");
        }
        if (source->NameIsSet() && !file->SetName(source->NameAsPointer())) {
            throw std::runtime_error("failed to preserve embedded file name");
        }
        return file;
    }
    throw std::runtime_error("embedded file compressed length is not reproducible");
}

bool render_child_has_userdata(const ON_RenderContent& rc) {
    auto it = rc.GetChildIterator();
    for (const ON_RenderContent* child = it.GetNextChild(); child; child = it.GetNextChild()) {
        if (child->FirstUserData() || render_child_has_userdata(*child)) {
            return true;
        }
    }
    return false;
}

void copy_render_identity(const ON_RenderContent& source, ON_RenderContent& target) {
    if (!target.SetId(source.Id())) {
        throw std::runtime_error("failed to preserve render content id");
    }
    if (source.NameIsSet() ? !target.SetName(source.NameAsPointer()) : !target.ClearName()) {
        throw std::runtime_error("failed to preserve render content name");
    }
    auto from = source.GetChildIterator();
    auto to = target.GetChildIterator();
    const ON_RenderContent* a = from.GetNextChild();
    ON_RenderContent* b = to.GetNextChild();
    for (; a && b; a = from.GetNextChild(), b = to.GetNextChild()) {
        copy_render_identity(*a, *b);
    }
    if (a || b) {
        throw std::runtime_error("render content children changed during transfer");
    }
}

std::unique_ptr<ON_ModelComponent> copy_render_content(const ON_ModelComponent& live) {
    const auto* source = dynamic_cast<const ON_RenderContent*>(&live);
    if (!source) {
        throw std::runtime_error("unsupported render content component");
    }
    if (source->FirstUserData() || render_child_has_userdata(*source)) {
        throw std::runtime_error("render content userdata cannot be transferred");
    }
    const auto make = [&]() -> std::unique_ptr<ON_RenderContent> {
        if (dynamic_cast<const ON_RenderMaterial*>(source)) {
            return std::make_unique<ON_RenderMaterial>();
        }
        if (dynamic_cast<const ON_RenderEnvironment*>(source)) {
            return std::make_unique<ON_RenderEnvironment>();
        }
        if (dynamic_cast<const ON_RenderTexture*>(source)) {
            return std::make_unique<ON_RenderTexture>();
        }
        throw std::runtime_error("unsupported render content kind");
    };
    auto reversed = make();
    if (!reversed->SetXML(source->XML(true))) {
        throw std::runtime_error("failed to read render content XML");
    }
    auto rc = make();
    if (!rc->SetXML(reversed->XML(true))) {
        throw std::runtime_error("failed to round-trip render content XML");
    }
    copy_render_identity(*source, *rc);
    return rc;
}

struct OwnedToken {
    uint64_t token = 0;
    OwnedToken() = default;
    explicit OwnedToken(uint64_t t) : token(t) {}
    OwnedToken(const OwnedToken&) = delete;
    OwnedToken& operator=(const OwnedToken&) = delete;
    ~OwnedToken() {
        if (token != 0) {
            (void)narwhal_layer_archive_release_v1(token);
        }
    }
    uint64_t release() {
        uint64_t t = token;
        token = 0;
        return t;
    }
};

struct DecodedUserString {
    std::string key;
    std::string value;
};

struct DecodedLayer {
    uint8_t id[16]{};
    uint8_t parent_id[16]{};
    uint32_t slot_index = 0;
    uint32_t flags = 0;
    uint8_t color_rgba[4]{};
    uint8_t plot_color_rgba[4]{};
    int32_t linetype_index = -1;
    int32_t render_material_index = -1;
    double plot_weight = 0.0;
    std::string name;
    std::vector<DecodedUserString> user_strings;
    Bytes archive_bytes;
};

struct DecodedPayload {
    uint32_t kind = 0;
    uint8_t current_layer_id[16]{};
    uint32_t slot_limit = 0;
    std::vector<uint32_t> gap_slots;
    std::vector<DecodedLayer> layers;
};

struct ByteReader {
    const uint8_t* data = nullptr;
    size_t len = 0;
    size_t at = 0;

    void take(size_t n, const uint8_t** out) {
        if (n > len - at) {
            throw std::runtime_error("truncated NWLYR01 payload");
        }
        *out = data + at;
        at += n;
    }

    uint32_t read_u32() {
        const uint8_t* p = nullptr;
        take(4, &p);
        return static_cast<uint32_t>(p[0])
             | (static_cast<uint32_t>(p[1]) << 8)
             | (static_cast<uint32_t>(p[2]) << 16)
             | (static_cast<uint32_t>(p[3]) << 24);
    }

    int32_t read_i32() {
        const uint32_t u = read_u32();
        int32_t v = 0;
        std::memcpy(&v, &u, 4);
        return v;
    }

    uint64_t read_u64() {
        const uint8_t* p = nullptr;
        take(8, &p);
        uint64_t v = 0;
        for (int i = 0; i < 8; ++i) {
            v |= static_cast<uint64_t>(p[i]) << (8 * i);
        }
        return v;
    }

    double read_f64() {
        const uint64_t bits = read_u64();
        double v = 0.0;
        std::memcpy(&v, &bits, 8);
        return v;
    }

    std::string read_utf8(size_t n) {
        const uint8_t* p = nullptr;
        take(n, &p);
        return std::string(reinterpret_cast<const char*>(p), n);
    }
};

DecodedPayload read_token_payload(uint64_t token) {
    NlarReadResult rr{};
    if (narwhal_layer_archive_read_v1(token, nullptr, 0, &rr) != NLAR_CAPACITY) {
        throw std::runtime_error("layer archive read length query failed");
    }
    Bytes buf(rr.required_bytes);
    NlarReadResult rr2{};
    const int32_t rc = narwhal_layer_archive_read_v1(
        token, buf.empty() ? nullptr : buf.data(), buf.size(), &rr2);
    if (rc != NLAR_OK || rr2.written_bytes != buf.size()) {
        throw std::runtime_error("layer archive read failed");
    }

    ByteReader r{buf.data(), buf.size(), 0};
    const uint8_t* magic = nullptr;
    r.take(8, &magic);
    if (std::memcmp(magic, "NWLYR01\0", 8) != 0) {
        throw std::runtime_error("invalid NWLYR01 magic");
    }
    if (r.read_u32() != NLAR_ABI_VERSION) {
        throw std::runtime_error("unexpected NWLYR01 ABI version");
    }
    DecodedPayload out;
    out.kind = r.read_u32();
    const uint8_t* cur_id = nullptr;
    r.take(16, &cur_id);
    std::memcpy(out.current_layer_id, cur_id, 16);
    out.slot_limit = r.read_u32();
    const uint32_t layer_count = r.read_u32();
    const uint32_t gap_count = r.read_u32();
    const uint32_t reserved = r.read_u32();
    if (reserved != 0) {
        throw std::runtime_error("non-zero NWLYR01 reserved header");
    }
    out.gap_slots.reserve(gap_count);
    for (uint32_t i = 0; i < gap_count; ++i) {
        out.gap_slots.push_back(r.read_u32());
    }
    out.layers.reserve(layer_count);
    for (uint32_t i = 0; i < layer_count; ++i) {
        DecodedLayer layer;
        const uint8_t* id_p = nullptr;
        const uint8_t* par_p = nullptr;
        const uint8_t* col_p = nullptr;
        const uint8_t* pcol_p = nullptr;
        r.take(16, &id_p);
        r.take(16, &par_p);
        std::memcpy(layer.id, id_p, 16);
        std::memcpy(layer.parent_id, par_p, 16);
        layer.slot_index = r.read_u32();
        layer.flags = r.read_u32();
        r.take(4, &col_p);
        r.take(4, &pcol_p);
        std::memcpy(layer.color_rgba, col_p, 4);
        std::memcpy(layer.plot_color_rgba, pcol_p, 4);
        layer.linetype_index = r.read_i32();
        layer.render_material_index = r.read_i32();
        layer.plot_weight = r.read_f64();
        const uint32_t name_len = r.read_u32();
        layer.name = r.read_utf8(name_len);
        const uint32_t us_count = r.read_u32();
        layer.user_strings.reserve(us_count);
        for (uint32_t j = 0; j < us_count; ++j) {
            const uint32_t k_len = r.read_u32();
            std::string key = r.read_utf8(k_len);
            const uint32_t v_len = r.read_u32();
            std::string val = r.read_utf8(v_len);
            layer.user_strings.push_back({std::move(key), std::move(val)});
        }
        const uint32_t arch_len = r.read_u32();
        if (arch_len > 0) {
            const uint8_t* arch_p = nullptr;
            r.take(arch_len, &arch_p);
            layer.archive_bytes.assign(arch_p, arch_p + arch_len);
        }
        out.layers.push_back(std::move(layer));
    }
    if (r.at != r.len) {
        throw std::runtime_error("trailing bytes in NWLYR01 payload");
    }
    return out;
}

std::vector<int32_t> collect_object_layer_indices(const ONX_Model& model) {
    std::vector<int32_t> out;
    for (const auto type : {ON_ModelComponent::Type::ModelGeometry,
                            ON_ModelComponent::Type::RenderLight}) {
        ONX_ModelComponentIterator it(model, type);
        for (auto ref = it.FirstComponentReference(); !ref.IsEmpty();
             ref = it.NextComponentReference()) {
            const auto* geom_comp = dynamic_cast<const ON_ModelGeometryComponent*>(ref.ModelComponent());
            if (!geom_comp) {
                throw std::runtime_error("unsupported model geometry component");
            }
            const auto* attrs = geom_comp->Attributes(nullptr);
            if (!attrs) {
                throw std::runtime_error("missing object attributes");
            }
            out.push_back(static_cast<int32_t>(attrs->m_layer_index));
        }
    }
    return out;
}

struct MarshaledUserString {
    std::string key;
    std::string value;
};

struct MarshaledLayer {
    uint8_t id[16]{};
    uint8_t parent_id[16]{};
    uint32_t slot_index = 0;
    uint32_t flags = 0;
    uint8_t color_rgba[4]{};
    uint8_t plot_color_rgba[4]{};
    int32_t linetype_index = -1;
    int32_t render_material_index = -1;
    double plot_weight = 0.0;
    std::string name;
    std::vector<MarshaledUserString> user_strings;
    std::vector<NlarUserString> c_user_strings;
    Bytes archive_bytes;
};

struct MarshaledTable {
    uint8_t current_layer_id[16]{};
    uint32_t slot_limit = 0;
    std::vector<MarshaledLayer> storage;
    std::vector<NlarLayerRecord> c_records;

    void finalize_c_records() {
        c_records.clear();
        c_records.reserve(storage.size());
        for (auto& layer : storage) {
            layer.c_user_strings.clear();
            layer.c_user_strings.reserve(layer.user_strings.size());
            for (const auto& us : layer.user_strings) {
                NlarUserString cus{};
                cus.abi_version = NLAR_ABI_VERSION;
                cus.record_size = sizeof(NlarUserString);
                cus.key_ptr = us.key.empty()
                    ? nullptr
                    : reinterpret_cast<const uint8_t*>(us.key.data());
                cus.key_len = us.key.size();
                cus.value_ptr = us.value.empty()
                    ? nullptr
                    : reinterpret_cast<const uint8_t*>(us.value.data());
                cus.value_len = us.value.size();
                cus.flags = 0;
                cus.reserved = 0;
                layer.c_user_strings.push_back(cus);
            }

            NlarLayerRecord rec{};
            rec.abi_version = NLAR_ABI_VERSION;
            rec.record_size = sizeof(NlarLayerRecord);
            std::memcpy(rec.id, layer.id, 16);
            std::memcpy(rec.parent_id, layer.parent_id, 16);
            rec.slot_index = layer.slot_index;
            rec.flags = layer.flags;
            std::memcpy(rec.color_rgba, layer.color_rgba, 4);
            std::memcpy(rec.plot_color_rgba, layer.plot_color_rgba, 4);
            rec.linetype_index = layer.linetype_index;
            rec.render_material_index = layer.render_material_index;
            rec.plot_weight = layer.plot_weight;
            rec.name_ptr = layer.name.empty()
                ? nullptr
                : reinterpret_cast<const uint8_t*>(layer.name.data());
            rec.name_len = layer.name.size();
            rec.user_strings_ptr = layer.c_user_strings.empty()
                ? nullptr
                : layer.c_user_strings.data();
            rec.user_string_count = layer.c_user_strings.size();
            rec.archive_ptr = layer.archive_bytes.empty()
                ? nullptr
                : layer.archive_bytes.data();
            rec.archive_len = layer.archive_bytes.size();
            rec.reserved = 0;
            c_records.push_back(rec);
        }
    }
};

MarshaledTable marshal_model_layers(const ONX_Model& model) {
    MarshaledTable table;
    uuid_to_bytes(model.m_settings.CurrentLayerId(), table.current_layer_id);
    table.slot_limit = model.ComponentIndexLimit(ON_ModelComponent::Type::Layer);

    size_t total_bytes = 0;
    const auto charge_budget = [&](size_t add) {
        if (add > NLAR_MAX_TOTAL_BYTES || total_bytes > NLAR_MAX_TOTAL_BYTES - add) {
            throw std::runtime_error("marshaled layer table exceeds total byte limit");
        }
        total_bytes += add;
    };

    ONX_ModelComponentIterator it(model, ON_ModelComponent::Type::Layer);
    for (auto ref = it.FirstComponentReference(); !ref.IsEmpty();
         ref = it.NextComponentReference()) {
        if (table.storage.size() >= NLAR_MAX_LAYERS) {
            throw std::runtime_error("marshaled layer count exceeds limit");
        }
        const auto* layer = dynamic_cast<const ON_Layer*>(ref.ModelComponent());
        if (!layer) {
            throw std::runtime_error("unsupported layer component");
        }
        if (layer->Index() < 0) {
            throw std::runtime_error("layer index is negative");
        }
        if (model.Manifest()
                .ItemFromIndex(ON_ModelComponent::Type::Layer, layer->Index())
                .Id()
            != layer->Id()) {
            throw std::runtime_error("layer manifest index mismatch");
        }

        MarshaledLayer m;
        uuid_to_bytes(layer->Id(), m.id);
        uuid_to_bytes(layer->ParentLayerId(), m.parent_id);
        m.slot_index = static_cast<uint32_t>(layer->Index());
        m.flags = (layer->IsVisible() ? NLAR_FLAG_VISIBLE : 0u)
                | (layer->IsLocked() ? NLAR_FLAG_LOCKED : 0u);
        const auto col = color_to_rgba(layer->Color());
        // Preserve raw m_plot_color (ON_Color::UnsetColor == [255,255,255,255] means inherit Color()).
        const auto pcol = color_to_rgba(layer->m_plot_color);
        std::memcpy(m.color_rgba, col.data(), 4);
        std::memcpy(m.plot_color_rgba, pcol.data(), 4);
        m.linetype_index = static_cast<int32_t>(layer->LinetypeIndex());
        m.render_material_index = static_cast<int32_t>(layer->RenderMaterialIndex());
        m.plot_weight = layer->PlotWeight();
        m.name = to_utf8(
            ON_wString(layer->NameIsSet() ? layer->NameAsPointer() : L""));
        if (m.name.size() > NLAR_MAX_NAME_BYTES) {
            throw std::runtime_error("layer name exceeds byte limit");
        }
        charge_budget(m.name.size());

        ON_ClassArray<ON_UserString> us;
        layer->GetUserStrings(us);
        if (us.Count() > static_cast<int>(NLAR_MAX_USER_STRINGS_PER_LAYER)) {
            throw std::runtime_error("layer user string count exceeds limit");
        }
        m.user_strings.reserve(static_cast<size_t>(us.Count()));
        for (int i = 0; i < us.Count(); ++i) {
            std::string key = to_utf8(us[i].m_key);
            std::string value = to_utf8(us[i].m_string_value);
            if (key.size() > NLAR_MAX_USER_TEXT_BYTES || value.size() > NLAR_MAX_USER_TEXT_BYTES) {
                throw std::runtime_error("layer user string exceeds byte limit");
            }
            charge_budget(key.size());
            charge_budget(value.size());
            m.user_strings.push_back({std::move(key), std::move(value)});
        }

        Bytes archive_bytes = serialize_object(*layer, NLAR_MAX_ARCHIVE_BYTES);
        if (archive_bytes.size() > NLAR_MAX_ARCHIVE_BYTES) {
            throw std::runtime_error("layer archive exceeds byte limit");
        }
        charge_budget(archive_bytes.size());
        m.archive_bytes = std::move(archive_bytes);
        table.storage.push_back(std::move(m));
    }

    table.finalize_c_records();
    return table;
}

void copy_non_layer_tables(const ONX_Model& source, ONX_Model& target) {
    target.m_settings = source.m_settings;
    target.m_properties = source.m_properties;

    ON_ClassArray<ON_UserString> doc_strings;
    source.GetDocumentUserStrings(doc_strings);
    for (int i = 0; i < doc_strings.Count(); ++i) {
        if (!target.SetDocumentUserString(
                doc_strings[i].m_key, doc_strings[i].m_string_value)) {
            throw std::runtime_error("failed to copy document user string");
        }
    }

    const ON_ModelComponent::Type indexed_tables[] = {
        ON_ModelComponent::Type::DimStyle,
        ON_ModelComponent::Type::Group,
        ON_ModelComponent::Type::RenderMaterial,
        ON_ModelComponent::Type::LinePattern,
        ON_ModelComponent::Type::TextStyle,
        ON_ModelComponent::Type::HatchPattern,
        ON_ModelComponent::Type::InstanceDefinition,
        ON_ModelComponent::Type::Image,
        ON_ModelComponent::Type::TextureMapping,
        ON_ModelComponent::Type::HistoryRecord,
        ON_ModelComponent::Type::SectionStyle,
        ON_ModelComponent::Type::EmbeddedFile,
        ON_ModelComponent::Type::RenderContent,
    };

    for (const auto type : indexed_tables) {
        ONX_ModelComponentIterator it(source, type);
        for (auto ref = it.FirstComponentReference(); !ref.IsEmpty();
             ref = it.NextComponentReference()) {
            const auto* comp = ref.ModelComponent();
            if (!comp) {
                throw std::runtime_error("null source component");
            }
            std::unique_ptr<ON_ModelComponent> copy;
            if (type == ON_ModelComponent::Type::EmbeddedFile) {
                copy = copy_embedded_file(*comp);
            } else if (type == ON_ModelComponent::Type::RenderContent) {
                copy = copy_render_content(*comp);
            } else {
                const Bytes archived = serialize_object(*comp, NLAR_MAX_ARCHIVE_BYTES);
                copy = (type == ON_ModelComponent::Type::Image)
                    ? std::unique_ptr<ON_ModelComponent>(deserialize_object<ON_Bitmap>(archived))
                    : deserialize_object<ON_ModelComponent>(archived);
                restore_unknown_userdata_provenance(*comp, *copy);
                restore_userdata_order_from_source(*comp, *copy);
            }
            if (!copy->SetId(comp->Id())) {
                throw std::runtime_error("failed to preserve component id");
            }
            if (comp->Index() != ON_UNSET_INT_INDEX) {
                if (comp->Index() < 0) {
                    throw std::runtime_error("negative component index");
                }
                reserve_index_gaps(
                    target, type, static_cast<unsigned>(comp->Index()), "component");
                if (!copy->SetIndex(comp->Index())) {
                    throw std::runtime_error("failed to preserve component index");
                }
            }
            auto added = target.AddModelComponentForExperts(
                copy.get(), true, false, false);
            if (added.IsEmpty()) {
                throw std::runtime_error("failed to add copied component");
            }
            copy.release();
        }
    }

    for (int i = 0; i < source.m_userdata_table.Count(); ++i) {
        if (!source.m_userdata_table[i]) {
            throw std::runtime_error("null plug-in user table entry");
        }
        target.m_userdata_table.Append(
            new ONX_Model_UserData(*source.m_userdata_table[i]));
    }

    for (const auto type : {ON_ModelComponent::Type::ModelGeometry,
                            ON_ModelComponent::Type::RenderLight}) {
        ONX_ModelComponentIterator it(source, type);
        for (auto ref = it.FirstComponentReference(); !ref.IsEmpty();
             ref = it.NextComponentReference()) {
            const auto* comp = dynamic_cast<const ON_ModelGeometryComponent*>(ref.ModelComponent());
            if (!comp) {
                throw std::runtime_error("unsupported model geometry component");
            }
            const auto* geom = comp->Geometry(nullptr);
            const auto* attrs = comp->Attributes(nullptr);
            if (!geom || !attrs) {
                throw std::runtime_error("incomplete model geometry component");
            }
            std::unique_ptr<ON_Geometry> g_copy = duplicate_with_userdata(*geom);
            std::unique_ptr<ON_3dmObjectAttributes> a_copy = duplicate_with_userdata(*attrs);
            std::unique_ptr<ON_ModelGeometryComponent> obj_comp(
                ON_ModelGeometryComponent::CreateForExperts(
                    true, g_copy.get(), true, a_copy.get(), nullptr));
            if (!obj_comp) {
                throw std::runtime_error("CreateForExperts refused object");
            }
            g_copy.release();
            a_copy.release();
            auto added = target.AddModelComponentForExperts(
                obj_comp.get(), true, false, false);
            if (added.IsEmpty()) {
                throw std::runtime_error("AddModelComponentForExperts refused object");
            }
            obj_comp.release();
        }
    }
}

void sync_layer_user_strings(
    ON_Layer& layer,
    const std::vector<DecodedUserString>& desired) {
    ON_ClassArray<ON_UserString> current;
    layer.GetUserStrings(current);
    bool exact_match = static_cast<size_t>(current.Count()) == desired.size();
    if (exact_match) {
        for (size_t i = 0; i < desired.size(); ++i) {
            if (to_utf8(current[static_cast<int>(i)].m_key) != desired[i].key
                || to_utf8(current[static_cast<int>(i)].m_string_value) != desired[i].value) {
                exact_match = false;
                break;
            }
        }
    }
    if (exact_match) {
        return;
    }
    ON_ClassArray<ON_wString> keys;
    layer.GetUserStringKeys(keys);
    for (int i = 0; i < keys.Count(); ++i) {
        (void)layer.SetUserString(keys[i], nullptr);
    }
    for (const auto& us : desired) {
        if (!layer.SetUserString(to_wide(us.key), to_wide(us.value))) {
            throw std::runtime_error("failed to set layer user string");
        }
    }
    if (static_cast<size_t>(layer.UserStringCount()) != desired.size()) {
        throw std::runtime_error("layer user string count mismatch (case-collapsed key)");
    }
}

std::unique_ptr<ONX_Model> build_private_replacement_model(
    const ONX_Model& source_model,
    const DecodedPayload& payload) {
    auto replaced = std::make_unique<ONX_Model>();
    copy_non_layer_tables(source_model, *replaced);

    for (const auto& rec : payload.layers) {
        reserve_index_gaps(
            *replaced, ON_ModelComponent::Type::Layer, rec.slot_index, "layer");

        std::unique_ptr<ON_Layer> layer;
        if (!rec.archive_bytes.empty()) {
            layer = deserialize_object<ON_Layer>(rec.archive_bytes);
        } else {
            layer = std::make_unique<ON_Layer>();
        }

        const ON_UUID layer_id = bytes_to_uuid(rec.id);
        const ON_UUID parent_id = bytes_to_uuid(rec.parent_id);
        if (!layer->SetId(layer_id)) {
            throw std::runtime_error("failed to set layer UUID");
        }
        layer->SetParentLayerId(parent_id);
        if (!layer->SetName(to_wide(rec.name))) {
            throw std::runtime_error("failed to set layer name");
        }
        layer->SetVisible((rec.flags & NLAR_FLAG_VISIBLE) != 0);
        layer->SetLocked((rec.flags & NLAR_FLAG_LOCKED) != 0);
        layer->SetColor(rgba_to_color(rec.color_rgba));
        layer->SetPlotColor(rgba_to_color(rec.plot_color_rgba));
        (void)layer->SetLinetypeIndex(rec.linetype_index);
        (void)layer->SetRenderMaterialIndex(rec.render_material_index);
        layer->SetPlotWeight(rec.plot_weight);
        sync_layer_user_strings(*layer, rec.user_strings);

        if (!layer->SetIndex(static_cast<int>(rec.slot_index))) {
            throw std::runtime_error("failed to set layer slot index");
        }
        auto ref = replaced->AddModelComponentForExperts(
            layer.get(), true, false, false);
        if (ref.IsEmpty()) {
            throw std::runtime_error("AddModelComponentForExperts refused layer");
        }
        layer.release();
        if (ref.ModelComponent()->Index() != static_cast<int>(rec.slot_index)
            || ref.ModelComponent()->Id() != layer_id) {
            throw std::runtime_error("replaced layer index or id drifted");
        }
    }

    if (replaced->ComponentIndexLimit(ON_ModelComponent::Type::Layer) < payload.slot_limit) {
        reserve_index_gaps(
            *replaced, ON_ModelComponent::Type::Layer, payload.slot_limit, "layer");
    }

    replaced->m_settings.SetCurrentLayerId(bytes_to_uuid(payload.current_layer_id));
    return replaced;
}

}  // namespace

NlarResult export_snapshot(const ONX_Model& model) {
    MarshaledTable table = marshal_model_layers(model);
    std::vector<int32_t> obj_layers = collect_object_layer_indices(model);

    NlarSnapshotRequest req{};
    req.abi_version = NLAR_ABI_VERSION;
    req.record_size = sizeof(NlarSnapshotRequest);
    std::memcpy(req.current_layer_id, table.current_layer_id, 16);
    req.slot_limit = table.slot_limit;
    req.flags = 0;
    req.layers_ptr = table.c_records.empty() ? nullptr : table.c_records.data();
    req.layer_count = table.c_records.size();
    req.object_layer_indices_ptr = obj_layers.empty() ? nullptr : obj_layers.data();
    req.object_layer_index_count = obj_layers.size();
    req.reserved = 0;

    NlarResult res{};
    res.abi_version = NLAR_ABI_VERSION;
    res.record_size = sizeof(NlarResult);
    const int32_t rc = narwhal_layer_archive_snapshot_v1(&req, &res);
    if (rc != NLAR_OK) {
        res.status = rc;
        res.token = 0;
        if (rc == NLAR_MALFORMED) {
            res.error_code = NLAR_ERR_NONE;
            res.required_bytes = 0;
        }
    }
    return res;
}

std::unique_ptr<ONX_Model> execute_replace_request(
    const ONX_Model& source_model,
    const NlarReplaceRequest& req,
    NlarResult* out_status) {
    NlarResult res{};
    res.abi_version = NLAR_ABI_VERSION;
    res.record_size = sizeof(NlarResult);
    const int32_t rc = narwhal_layer_archive_replace_v1(&req, &res);
    if (rc != NLAR_OK || res.token == 0) {
        const int32_t effective_rc = (rc != NLAR_OK) ? rc : NLAR_FAILED;
        res.status = effective_rc;
        res.token = 0;
        if (effective_rc == NLAR_MALFORMED) {
            res.error_code = NLAR_ERR_NONE;
            res.required_bytes = 0;
        }
        if (out_status) {
            *out_status = res;
        }
        return nullptr;
    }

    try {
        OwnedToken owned_replace(res.token);
        const DecodedPayload payload = read_token_payload(owned_replace.token);
        auto model = build_private_replacement_model(source_model, payload);
        if (out_status) {
            res.status = NLAR_OK;
            res.token = 0;  // Private token already released before returning.
            *out_status = res;
        }
        return model;
    } catch (...) {
        if (out_status) {
            NlarResult fail{};
            fail.abi_version = NLAR_ABI_VERSION;
            fail.record_size = sizeof(NlarResult);
            fail.status = NLAR_FAILED;
            fail.error_code = NLAR_ERR_NONE;
            *out_status = fail;
        }
        throw;
    }
}

std::unique_ptr<ONX_Model> replace_layers_from_token(
    const ONX_Model& source_model,
    uint64_t snapshot_token,
    NlarResult* out_status = nullptr) {
    std::vector<int32_t> obj_layers = collect_object_layer_indices(source_model);

    NlarReplaceRequest req{};
    req.abi_version = NLAR_ABI_VERSION;
    req.record_size = sizeof(NlarReplaceRequest);
    req.source_token = snapshot_token;
    std::memset(req.current_layer_id, 0, 16);
    req.slot_limit = 0;
    req.flags = 0;
    req.layers_ptr = nullptr;
    req.layer_count = 0;
    req.object_layer_indices_ptr = obj_layers.empty() ? nullptr : obj_layers.data();
    req.object_layer_index_count = obj_layers.size();
    req.reserved = 0;

    return execute_replace_request(source_model, req, out_status);
}

std::unique_ptr<ONX_Model> replace_layers_from_records(
    const ONX_Model& source_model,
    const MarshaledTable& table,
    NlarResult* out_status = nullptr) {
    std::vector<int32_t> obj_layers = collect_object_layer_indices(source_model);

    NlarReplaceRequest req{};
    req.abi_version = NLAR_ABI_VERSION;
    req.record_size = sizeof(NlarReplaceRequest);
    req.source_token = 0;
    std::memcpy(req.current_layer_id, table.current_layer_id, 16);
    req.slot_limit = table.slot_limit;
    req.flags = 0;
    req.layers_ptr = table.c_records.empty() ? nullptr : table.c_records.data();
    req.layer_count = table.c_records.size();
    req.object_layer_indices_ptr = obj_layers.empty() ? nullptr : obj_layers.data();
    req.object_layer_index_count = obj_layers.size();
    req.reserved = 0;

    return execute_replace_request(source_model, req, out_status);
}

}  // namespace narwhal::layer_archive

/*
 * Native C++ SDK self-test against real openNURBS (callable without CPython).
 * Returns 0 on success, or the failing source line number (>0) / -1 on exception.
 */
NLAR_CPP_EXPORT int narwhal_layer_archive_sdk_self_test_v1(void) {
    using namespace narwhal::layer_archive;
    try {
        ON::Begin();

        ONX_Model source;
        auto material = std::make_unique<ON_Material>();
        material->SetId(ON_UuidFromString("44444444-0000-0000-0000-000000000001"));
        material->SetName(L"Public brass");
        if (source.AddManagedModelComponent(material.get(), false).IsEmpty()) {
            return __LINE__;
        }
        material.release();

        // Embedded file component to verify non-layer RDK component preservation
        auto embedded = std::make_unique<ON_EmbeddedFile>();
        const uint8_t ef_data[] = {'E', 'F', '1', '2'};
        ON_Buffer ef_buf;
        if (!ef_buf.Write(sizeof(ef_data), ef_data)
            || !ef_buf.SeekFromStart(0)
            || !embedded->LoadFromBuffer(ef_buf)) {
            return __LINE__;
        }
        embedded->SetFilename(L"texture.bin");
        const ON_UUID id_ef = ON_UuidFromString("45454545-0000-0000-0000-000000000001");
        if (!embedded->SetId(id_ef) || !embedded->SetName(L"texture.bin") || !embedded->SetIndex(0)) {
            return __LINE__;
        }
        if (source.AddModelComponentForExperts(embedded.get(), true, false, false).IsEmpty()) {
            return __LINE__;
        }
        embedded.release();

        const ON_UUID id_a = ON_UuidFromString("11111111-0000-0000-0000-000000000001");
        const ON_UUID id_b = ON_UuidFromString("22222222-0000-0000-0000-000000000002");

        // Slot 0: Root A (display red, plot color unset -> inherits display color)
        auto layer_a = std::make_unique<ON_Layer>();
        if (!layer_a->SetId(id_a) || !layer_a->SetName(L"Root A") || !layer_a->SetIndex(0)) {
            return __LINE__;
        }
        layer_a->SetVisible(true);
        layer_a->SetLocked(false);
        layer_a->SetColor(ON_Color(255, 0, 0, 0));
        if (source.AddModelComponentForExperts(layer_a.get(), true, false, false).IsEmpty()) {
            return __LINE__;
        }
        layer_a.release();

        // Slot 1: deleted gap
        auto gap_layer = std::make_unique<ON_Layer>();
        const ON_UUID id_gap = ON_UuidFromString("99999999-0000-0000-0000-000000000009");
        if (!gap_layer->SetId(id_gap) || !gap_layer->SetName(L"Deleted1") || !gap_layer->SetIndex(1)) {
            return __LINE__;
        }
        if (source.AddModelComponentForExperts(gap_layer.get(), true, false, false).IsEmpty()) {
            return __LINE__;
        }
        gap_layer.release();
        if (source.RemoveModelComponent(ON_ModelComponent::Type::Layer, id_gap).IsEmpty()) {
            return __LINE__;
        }

        // Slot 2: Child B with parent A, visible=false, locked=true, explicit plot color, usertext k=v,
        // plus two opaque ON_UnknownUserData items (v70 copycount=1, and v60 copycount=0)
        auto layer_b = std::make_unique<ON_Layer>();
        if (!layer_b->SetId(id_b) || !layer_b->SetName(L"Child B") || !layer_b->SetIndex(2)) {
            return __LINE__;
        }
        layer_b->SetParentLayerId(id_a);
        layer_b->SetVisible(false);
        layer_b->SetLocked(true);
        layer_b->SetColor(ON_Color(200, 100, 50, 0));
        layer_b->SetPlotColor(ON_Color(10, 20, 30, 0));
        if (!layer_b->SetUserString(L"k", L"v")) {
            return __LINE__;
        }

        const ON_UUID goo1_id = ON_UuidFromString("55555555-0000-0000-0000-000000000001");
        auto goo1 = std::make_unique<ON_UnknownUserData>();
        goo1->m_userdata_uuid = goo1_id;
        goo1->m_application_uuid = ON_UuidFromString("55555555-0000-0000-0000-000000000002");
        goo1->m_unknownclass_uuid = ON_UuidFromString("55555555-0000-0000-0000-000000000003");
        goo1->m_userdata_copycount = 1;
        goo1->m_3dm_version = 70;
        goo1->m_3dm_opennurbs_version_number = ON::Version();
        const char goo1_bytes[] = {'N', 'W', 'G', 'O', 'O'};
        goo1->m_buffer = onmalloc(sizeof(goo1_bytes));
        if (!goo1->m_buffer) {
            return __LINE__;
        }
        std::memcpy(goo1->m_buffer, goo1_bytes, sizeof(goo1_bytes));
        goo1->m_sizeof_buffer = static_cast<int>(sizeof(goo1_bytes));

        const ON_UUID goo2_id = ON_UuidFromString("55555555-0000-0000-0000-000000000011");
        auto goo2 = std::make_unique<ON_UnknownUserData>();
        goo2->m_userdata_uuid = goo2_id;
        goo2->m_application_uuid = ON_UuidFromString("55555555-0000-0000-0000-000000000012");
        goo2->m_unknownclass_uuid = ON_UuidFromString("55555555-0000-0000-0000-000000000013");
        goo2->m_userdata_copycount = 0;
        goo2->m_3dm_version = 60;
        goo2->m_3dm_opennurbs_version_number = ON::Version();
        const char goo2_bytes[] = {'Z', '0', 'G', 'O', 'O'};
        goo2->m_buffer = onmalloc(sizeof(goo2_bytes));
        if (!goo2->m_buffer) {
            return __LINE__;
        }
        std::memcpy(goo2->m_buffer, goo2_bytes, sizeof(goo2_bytes));
        goo2->m_sizeof_buffer = static_cast<int>(sizeof(goo2_bytes));

        // Attach goo2 first then goo1 (AttachUserData prepends -> order is goo1, goo2, ...userstrings)
        if (!layer_b->AttachUserData(goo2.get())) {
            return __LINE__;
        }
        goo2.release();
        if (!layer_b->AttachUserData(goo1.get())) {
            return __LINE__;
        }
        goo1.release();

        if (source.AddModelComponentForExperts(layer_b.get(), true, false, false).IsEmpty()) {
            return __LINE__;
        }
        layer_b.release();

        source.m_settings.SetCurrentLayerId(id_b);

        // Object referencing Child B at slot 2, carrying copycount == 0 v70 goo on attributes
        auto line = std::make_unique<ON_LineCurve>(ON_3dPoint(0, 0, 0), ON_3dPoint(10, 0, 0));
        auto attrs = std::make_unique<ON_3dmObjectAttributes>();
        attrs->m_uuid = ON_UuidFromString("66666666-0000-0000-0000-000000000001");
        attrs->m_name = L"OnChildB";
        attrs->m_layer_index = 2;
        const ON_UUID obj_goo_id = ON_UuidFromString("66666666-0000-0000-0000-000000000099");
        auto obj_goo = std::make_unique<ON_UnknownUserData>();
        obj_goo->m_userdata_uuid = obj_goo_id;
        obj_goo->m_application_uuid = ON_UuidFromString("66666666-0000-0000-0000-00000000009A");
        obj_goo->m_unknownclass_uuid = ON_UuidFromString("66666666-0000-0000-0000-00000000009B");
        obj_goo->m_userdata_copycount = 0;
        obj_goo->m_3dm_version = 70;
        obj_goo->m_3dm_opennurbs_version_number = ON::Version();
        const char obj_goo_bytes[] = {'O', 'B', 'J', '0'};
        obj_goo->m_buffer = onmalloc(sizeof(obj_goo_bytes));
        if (!obj_goo->m_buffer) {
            return __LINE__;
        }
        std::memcpy(obj_goo->m_buffer, obj_goo_bytes, sizeof(obj_goo_bytes));
        obj_goo->m_sizeof_buffer = static_cast<int>(sizeof(obj_goo_bytes));
        if (!attrs->AttachUserData(obj_goo.get())) {
            return __LINE__;
        }
        obj_goo.release();

        if (source.AddManagedModelGeometryComponent(line.get(), attrs.get()).IsEmpty()) {
            return __LINE__;
        }
        line.release();
        attrs.release();

        // 1) Snapshot export
        const NlarResult snap_res = export_snapshot(source);
        if (snap_res.status != NLAR_OK || snap_res.token == 0) {
            return __LINE__;
        }
        OwnedToken owned_snap(snap_res.token);

        // Verify insufficient capacity leaves output bytes untouched
        uint8_t sentinel[4] = {0xAA, 0xBB, 0xCC, 0xDD};
        NlarReadResult cap_res{};
        if (narwhal_layer_archive_read_v1(
                owned_snap.token, sentinel, sizeof(sentinel), &cap_res)
            != NLAR_CAPACITY) {
            return __LINE__;
        }
        if (cap_res.written_bytes != 0 || cap_res.required_bytes != snap_res.required_bytes) {
            return __LINE__;
        }
        if (sentinel[0] != 0xAA || sentinel[1] != 0xBB || sentinel[2] != 0xCC || sentinel[3] != 0xDD) {
            return __LINE__;
        }

        // 2) Private replacement from validated snapshot token
        NlarResult rep_res{};
        auto replaced = replace_layers_from_token(source, owned_snap.token, &rep_res);
        if (!replaced || rep_res.status != NLAR_OK) {
            return __LINE__;
        }

        // 3) Independent SDK readback on private replacement model
        if (replaced->ActiveComponentCount(ON_ModelComponent::Type::Layer) != 2) {
            return __LINE__;
        }
        if (replaced->ComponentIndexLimit(ON_ModelComponent::Type::Layer) != 3) {
            return __LINE__;
        }
        if (!replaced->ComponentFromIndex(ON_ModelComponent::Type::Layer, 1).IsEmpty()) {
            return __LINE__;
        }
        const auto ref_a = replaced->ComponentFromIndex(ON_ModelComponent::Type::Layer, 0);
        const auto ref_b = replaced->ComponentFromIndex(ON_ModelComponent::Type::Layer, 2);
        const auto* out_a = ON_Layer::Cast(ref_a.ModelComponent());
        const auto* out_b = ON_Layer::Cast(ref_b.ModelComponent());
        if (!out_a || !out_b) {
            return __LINE__;
        }
        if (out_a->Id() != id_a || out_a->Index() != 0 || !ON_UuidIsNil(out_a->ParentLayerId())) {
            return __LINE__;
        }
        if (!out_a->IsVisible() || out_a->IsLocked()) {
            return __LINE__;
        }
        if (out_b->Id() != id_b || out_b->Index() != 2 || out_b->ParentLayerId() != id_a) {
            return __LINE__;
        }
        if (out_b->IsVisible() || !out_b->IsLocked()) {
            return __LINE__;
        }
        ON_wString val;
        if (!out_b->GetUserString(L"k", val) || !ON_wString::EqualOrdinal(val, L"v", false)) {
            return __LINE__;
        }
        const auto* out_goo1 = ON_UnknownUserData::Cast(out_b->GetUserData(goo1_id));
        if (!out_goo1
            || out_goo1->m_3dm_version != 70
            || out_goo1->m_3dm_opennurbs_version_number != ON::Version()
            || out_goo1->m_sizeof_buffer != static_cast<int>(sizeof(goo1_bytes))
            || std::memcmp(out_goo1->m_buffer, goo1_bytes, sizeof(goo1_bytes)) != 0) {
            return __LINE__;
        }
        const auto* out_goo2 = ON_UnknownUserData::Cast(out_b->GetUserData(goo2_id));
        if (!out_goo2
            || out_goo2->m_3dm_version != 60
            || out_goo2->m_3dm_opennurbs_version_number != ON::Version()
            || out_goo2->m_userdata_copycount != 0
            || out_goo2->m_sizeof_buffer != static_cast<int>(sizeof(goo2_bytes))
            || std::memcmp(out_goo2->m_buffer, goo2_bytes, sizeof(goo2_bytes)) != 0) {
            return __LINE__;
        }
        // Check plot color inheritance vs explicit plot color override.
        if (out_a->m_plot_color != ON_Color::UnsetColor) {
            return __LINE__;
        }
        {
            ON_Layer probe_a(*out_a);
            probe_a.SetColor(ON_Color(0, 0, 255, 0));
            if (probe_a.PlotColor() != ON_Color(0, 0, 255, 0)) {
                return __LINE__;
            }
            ON_Layer probe_b(*out_b);
            probe_b.SetColor(ON_Color(0, 0, 255, 0));
            if (probe_b.PlotColor() != ON_Color(10, 20, 30, 0)) {
                return __LINE__;
            }
        }
        // Verify userdata order preserved (goo1 precedes goo2)
        int pos_goo1 = -1;
        int pos_goo2 = -1;
        int ud_idx = 0;
        for (const auto* u = out_b->FirstUserData(); u; u = u->Next(), ++ud_idx) {
            if (u->m_userdata_uuid == goo1_id) {
                pos_goo1 = ud_idx;
            } else if (u->m_userdata_uuid == goo2_id) {
                pos_goo2 = ud_idx;
            }
        }
        if (pos_goo1 < 0 || pos_goo2 < 0 || pos_goo1 >= pos_goo2) {
            return __LINE__;
        }
        if (replaced->m_settings.CurrentLayerId() != id_b) {
            return __LINE__;
        }

        // Unrelated material, embedded file, and object records preserved intact
        const auto mat_ref = replaced->ComponentFromIndex(ON_ModelComponent::Type::RenderMaterial, 0);
        const auto* out_mat = ON_Material::Cast(mat_ref.ModelComponent());
        if (!out_mat || out_mat->Id() != ON_UuidFromString("44444444-0000-0000-0000-000000000001")) {
            return __LINE__;
        }
        const auto ef_ref = replaced->ComponentFromIndex(ON_ModelComponent::Type::EmbeddedFile, 0);
        const auto* out_ef = dynamic_cast<const ON_EmbeddedFile*>(ef_ref.ModelComponent());
        if (!out_ef || out_ef->Id() != id_ef) {
            return __LINE__;
        }
        const auto obj_ref = replaced->ComponentFromId(
            ON_ModelComponent::Type::ModelGeometry,
            ON_UuidFromString("66666666-0000-0000-0000-000000000001"));
        const auto* out_obj = ON_ModelGeometryComponent::Cast(obj_ref.ModelComponent());
        if (!out_obj || !out_obj->Attributes(nullptr)
            || out_obj->Attributes(nullptr)->m_layer_index != 2) {
            return __LINE__;
        }
        const auto* out_obj_goo = ON_UnknownUserData::Cast(
            out_obj->Attributes(nullptr)->GetUserData(obj_goo_id));
        if (!out_obj_goo
            || out_obj_goo->m_userdata_copycount != 0
            || out_obj_goo->m_3dm_version != 70
            || out_obj_goo->m_3dm_opennurbs_version_number != ON::Version()
            || out_obj_goo->m_sizeof_buffer != static_cast<int>(sizeof(obj_goo_bytes))
            || std::memcmp(out_obj_goo->m_buffer, obj_goo_bytes, sizeof(obj_goo_bytes)) != 0) {
            return __LINE__;
        }

        // 4) Refusals return nullptr and never produce a replacement model
        MarshaledTable bad = marshal_model_layers(source);
        // 4a: missing parent
        uint8_t missing_parent[16]{};
        uuid_to_bytes(ON_UuidFromString("77777777-0000-0000-0000-000000000007"), missing_parent);
        std::memcpy(bad.storage[1].parent_id, missing_parent, 16);
        bad.finalize_c_records();
        NlarResult err_res{};
        if (replace_layers_from_records(source, bad, &err_res) != nullptr
            || err_res.status != NLAR_VALIDATION_FAILED
            || err_res.error_code != NLAR_ERR_MISSING_PARENT) {
            return __LINE__;
        }

        // 4b: cycle A <-> B
        std::memcpy(bad.storage[1].parent_id, bad.storage[0].id, 16);
        std::memcpy(bad.storage[0].parent_id, bad.storage[1].id, 16);
        bad.finalize_c_records();
        if (replace_layers_from_records(source, bad, &err_res) != nullptr
            || err_res.status != NLAR_VALIDATION_FAILED
            || err_res.error_code != NLAR_ERR_PARENT_CYCLE) {
            return __LINE__;
        }

        // 4c: duplicate UUID
        bad = marshal_model_layers(source);
        std::memcpy(bad.storage[1].id, bad.storage[0].id, 16);
        std::memset(bad.storage[1].parent_id, 0, 16);
        bad.finalize_c_records();
        if (replace_layers_from_records(source, bad, &err_res) != nullptr
            || err_res.status != NLAR_VALIDATION_FAILED
            || err_res.error_code != NLAR_ERR_DUPLICATE_UUID) {
            return __LINE__;
        }

        // 4d: dangling object layer index (object on slot 2 while replacement only has slot 0)
        bad = marshal_model_layers(source);
        bad.storage.pop_back();
        uuid_to_bytes(id_a, bad.current_layer_id);
        bad.finalize_c_records();
        if (replace_layers_from_records(source, bad, &err_res) != nullptr
            || err_res.status != NLAR_VALIDATION_FAILED
            || err_res.error_code != NLAR_ERR_DANGLING_OBJECT_LAYER) {
            return __LINE__;
        }

        return 0;
    } catch (...) {
        return -1;
    }
}
